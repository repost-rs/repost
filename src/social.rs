use std::collections::HashSet;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, Method, header},
    response::{IntoResponse, Response},
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::{
    App, Error, Result, User,
    auth::Identity,
    identity, now,
    payroof::Asset,
    pricing::{PaymentAmount, decode_amounts, validate_chains, validate_choices},
    token, touch, user_by_id, valid_address, visitor_cookie,
};

const FEED_TOUCH_LIMIT: usize = 20;

#[derive(Serialize)]
pub struct Post {
    slug: String,
    author: String,
    body: Option<String>,
    payment_amounts: Vec<PaymentAmount>,
    subscribers_only: bool,
    subscription_amounts: Vec<PaymentAmount>,
    created_at: i64,
    reposted_by: Option<String>,
    comment_count: i64,
    comments_enabled: bool,
    accepting_comments: bool,
    #[serde(skip)]
    post_id: i64,
    #[serde(skip)]
    author_id: i64,
    #[serde(skip)]
    link_owner_id: i64,
}

#[derive(Deserialize)]
pub struct FeedQuery {
    #[serde(default)]
    following: bool,
}

#[derive(Serialize)]
pub struct Profile {
    user: User,
    following: bool,
    subscribed: bool,
    posts: Vec<Post>,
}

#[derive(Deserialize)]
pub struct Settings {
    bio: String,
    commission_bps: i64,
    payout_address: Option<String>,
    payment_chains: Option<Vec<String>>,
    subscription_amounts: Option<Vec<PaymentAmount>>,
    withdrawal_minimums: Option<Vec<PaymentAmount>>,
    comments_enabled: Option<bool>,
}

#[derive(Serialize)]
pub struct Following {
    following: bool,
}

#[derive(Deserialize)]
pub struct NewPost {
    body: String,
    #[serde(default)]
    subscribers_only: bool,
    #[serde(default)]
    payment_amounts: Vec<PaymentAmount>,
    #[serde(default = "default_comments")]
    comments_enabled: bool,
}

fn default_comments() -> bool {
    true
}

#[derive(Deserialize)]
pub struct PostPricing {
    payment_amounts: Vec<PaymentAmount>,
}

#[derive(Serialize)]
pub struct Slug {
    slug: String,
}

#[derive(Serialize)]
pub struct Earning {
    asset: String,
    amount: String,
    payout_address: Option<String>,
    role: String,
    order_id: String,
}

// Share the access rule across feeds, post detail and comment routes.
macro_rules! readable_sql {
    () => {
        "COALESCE(((p.payment_amounts = '[]' AND NOT p.subscribers_only)
                  OR p.author_id = ?1
                  OR EXISTS (SELECT 1 FROM subscriptions s
                             WHERE s.user_id = ?1 AND s.author_id = p.author_id AND s.expires_at > ?2)
                  OR (NOT p.subscribers_only AND EXISTS (SELECT 1 FROM purchases b
                             WHERE b.user_id = ?1 AND b.post_id = p.id))), 0)"
    };
}

// The source of the displayed link determines repost attribution, not access.
const POST_FIELDS: &str = concat!(
    "SELECT l.slug, a.handle, CASE WHEN ",
    readable_sql!(),
    "
                THEN p.body END,
           p.created_at,
           CASE WHEN l.owner_id != p.author_id THEN owner.handle END,
           p.id, p.author_id, l.owner_id, p.subscribers_only,
           p.payment_amounts, a.subscription_amounts,
           (SELECT COUNT(*) FROM post_comments c WHERE c.post_id=p.id),
           p.comments_enabled, p.comments_enabled AND a.comments_enabled
    FROM posts p
    JOIN users a ON a.id = p.author_id
    JOIN links l ON l.post_id = p.id
    JOIN users owner ON owner.id = l.owner_id
"
);

fn post_row(row: &Row<'_>) -> rusqlite::Result<Post> {
    let body: Option<String> = row.get(2)?;
    Ok(Post {
        slug: row.get(0)?,
        author: row.get(1)?,
        comment_count: if body.is_some() { row.get(11)? } else { 0 },
        body,
        created_at: row.get(3)?,
        reposted_by: row.get(4)?,
        post_id: row.get(5)?,
        author_id: row.get(6)?,
        link_owner_id: row.get(7)?,
        subscribers_only: row.get(8)?,
        payment_amounts: row_amounts(row, 9)?,
        subscription_amounts: row_amounts(row, 10)?,
        comments_enabled: row.get(12)?,
        accepting_comments: row.get(13)?,
    })
}

pub(crate) fn comment_target(
    db: &Connection,
    viewer: Option<i64>,
    slug: &str,
) -> Result<(i64, i64, bool, bool)> {
    db.query_row(
        concat!("SELECT p.id,p.author_id,", readable_sql!(),
            ", p.comments_enabled AND a.comments_enabled
             FROM links l JOIN posts p ON p.id=l.post_id JOIN users a ON a.id=p.author_id WHERE l.slug=?3"),
        params![viewer, now(), slug],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    ).optional()?.ok_or_else(Error::not_found)
}

fn row_amounts(row: &Row<'_>, index: usize) -> rusqlite::Result<Vec<PaymentAmount>> {
    let raw: String = row.get(index)?;
    decode_amounts(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            std::io::Error::other(error.1).into(),
        )
    })
}

fn visible_get(method: &Method, headers: &HeaderMap, origin: &str) -> bool {
    if method != Method::GET
        || ["purpose", "sec-purpose", "x-purpose", "x-moz"]
            .into_iter()
            .any(|name| headers.contains_key(name))
    {
        return false;
    }
    let site = headers.get("sec-fetch-site");
    if site.is_some_and(|value| value != "same-origin") {
        return false;
    }
    // The API is also readable without browser provenance, but those
    // requests must not set a visitor cookie or claim a first touch.
    match headers.get(header::ORIGIN) {
        Some(value) => value == origin,
        None => site.is_some(),
    }
}

fn record_views(
    app: &App,
    db: &mut Connection,
    mut viewer: Identity,
    posts: &[Post],
) -> Result<Option<HeaderValue>> {
    if posts.is_empty() {
        return Ok(None);
    }
    let cookie = if viewer.user.is_none() && viewer.visitor.is_none() {
        let visitor = token();
        let cookie =
            HeaderValue::from_str(&visitor_cookie(app, &visitor)).map_err(|_| Error::internal())?;
        viewer.visitor = Some(visitor);
        Some(cookie)
    } else {
        None
    };
    let tx = db.transaction()?;
    record_display_order(&tx, &viewer, posts)?;
    tx.commit()?;
    Ok(cookie)
}

fn record_display_order(db: &Connection, viewer: &Identity, posts: &[Post]) -> Result<()> {
    let mut seen = HashSet::new();
    for post in posts {
        if seen.insert(post.post_id) {
            let referrer = (post.link_owner_id != post.author_id).then_some(post.link_owner_id);
            touch(db, viewer, post.author_id, post.post_id, referrer)?;
        }
    }
    Ok(())
}

fn view_response<T: Serialize>(body: T, cookie: Option<HeaderValue>) -> Response {
    let mut response = Json(body).into_response();
    if let Some(cookie) = cookie {
        response.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    response
}

fn listed_posts(
    db: &Connection,
    viewer: Option<i64>,
    profile: Option<i64>,
    following: bool,
) -> Result<Vec<Post>> {
    let sql = format!(
        "{POST_FIELDS}
         LEFT JOIN reposts r ON r.post_id = p.id AND r.user_id = l.owner_id
         WHERE (l.owner_id = p.author_id OR r.user_id IS NOT NULL)
           AND (?3 IS NULL OR l.owner_id = ?3)
           AND (NOT ?4 OR EXISTS (
               SELECT 1 FROM follows f WHERE f.follower_id = ?1 AND f.author_id = l.owner_id
           ))
         ORDER BY COALESCE(r.created_at, p.created_at) DESC, p.id DESC, l.owner_id DESC
         LIMIT 50"
    );
    let mut stmt = db.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![viewer, now(), profile, following], post_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn post_by_slug(db: &Connection, viewer: Option<i64>, slug: &str) -> Result<Post> {
    let sql = format!("{POST_FIELDS} WHERE l.slug = ?3");
    db.prepare_cached(&sql)?
        .query_row(params![viewer, now(), slug], post_row)
        .optional()?
        .ok_or_else(Error::not_found)
}

fn link_target(db: &Connection, slug: &str) -> Result<(i64, i64, i64)> {
    db.query_row(
        "SELECT p.id, p.author_id, l.owner_id FROM links l JOIN posts p ON p.id = l.post_id
         WHERE l.slug = ?1",
        [slug],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .optional()?
    .ok_or_else(Error::not_found)
}

fn user_id(db: &Connection, handle: &str) -> Result<i64> {
    db.query_row("SELECT id FROM users WHERE handle = ?1", [handle], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or_else(Error::not_found)
}

fn link_for(db: &Connection, post_id: i64, owner_id: i64) -> Result<String> {
    link_with(db, post_id, owner_id, new_slug)
}

const SLUG_LEN: usize = 20;
const SLUG_ALPHABET: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
const SLUG_RANDOM_LIMIT: usize = 256 / SLUG_ALPHABET.len() * SLUG_ALPHABET.len();

fn new_slug() -> Result<String> {
    let mut slug = String::with_capacity(SLUG_LEN);
    while slug.len() < SLUG_LEN {
        let mut random = [0_u8; 32];
        getrandom::fill(&mut random).map_err(|error| {
            tracing::error!(%error, "could not generate a post link");
            Error::internal()
        })?;
        for byte in random {
            let byte = usize::from(byte);
            // Use a whole number of alphabet-sized buckets to avoid modulo bias.
            if byte < SLUG_RANDOM_LIMIT {
                slug.push(char::from(SLUG_ALPHABET[byte % SLUG_ALPHABET.len()]));
                if slug.len() == SLUG_LEN {
                    break;
                }
            }
        }
    }
    Ok(slug)
}

fn link_with(
    db: &Connection,
    post_id: i64,
    owner_id: i64,
    mut generate: impl FnMut() -> Result<String>,
) -> Result<String> {
    let existing = || {
        db.query_row(
            "SELECT slug FROM links WHERE post_id = ?1 AND owner_id = ?2",
            params![post_id, owner_id],
            |row| row.get(0),
        )
        .optional()
    };
    if let Some(slug) = existing()? {
        return Ok(slug);
    }
    for _ in 0..8 {
        let slug = generate()?;
        if db.execute(
            "INSERT INTO links (slug, post_id, owner_id) VALUES (?1, ?2, ?3)
             ON CONFLICT DO NOTHING",
            params![slug, post_id, owner_id],
        )? == 1
        {
            return Ok(slug);
        }
        // Another process may already have created this pair. Otherwise retry the slug.
        if let Some(slug) = existing()? {
            return Ok(slug);
        }
    }
    tracing::error!("could not allocate a unique post link");
    Err(Error::internal())
}

pub async fn feed(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
    Query(query): Query<FeedQuery>,
) -> Result<Response> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?;
    let posts = listed_posts(&db, viewer.user, None, query.following)?;
    let cookie = if visible_get(&method, &headers, &app.origin) {
        record_views(
            &app,
            &mut db,
            viewer,
            &posts[..posts.len().min(FEED_TOUCH_LIMIT)],
        )?
    } else {
        None
    };
    Ok(view_response(posts, cookie))
}

pub async fn profile(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
    Path(handle): Path<String>,
) -> Result<Response> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?;
    let author = user_id(&db, &handle)?;
    let mut user = user_by_id(&db, author)?;
    if viewer.user != Some(author) {
        user.payout_address = None;
        user.withdrawal_minimums = None;
    }
    let (following, subscribed) = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM follows WHERE follower_id = ?1 AND author_id = ?2),
                EXISTS (SELECT 1 FROM subscriptions WHERE user_id = ?1 AND author_id = ?2 AND expires_at > ?3)",
        params![viewer.user, author, now()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let posts = listed_posts(&db, viewer.user, Some(author), false)?;
    let cookie = if visible_get(&method, &headers, &app.origin) {
        record_views(&app, &mut db, viewer, &posts)?
    } else {
        None
    };
    Ok(view_response(
        Profile {
            user,
            following,
            subscribed,
            posts,
        },
        cookie,
    ))
}

fn encode<T: Serialize + ?Sized>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|_| Error::internal())
}

pub async fn settings(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Settings>,
) -> Result<Json<User>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    if !(100..=5000).contains(&input.commission_bps) {
        return Err(Error::bad("commission must be between 100 and 5000 bps"));
    }
    let current = user_by_id(&db, viewer)?;
    if let Some(minimums) = &input.withdrawal_minimums {
        validate_choices(&app.assets, None, minimums)?;
    }
    let minimums = input
        .withdrawal_minimums
        .or(current.withdrawal_minimums)
        .unwrap_or_default();
    if let Some(chains) = input.payment_chains.as_deref() {
        validate_chains(&app.assets, chains)?;
    }
    let pricing_changed = input.payment_chains.is_some() || input.subscription_amounts.is_some();
    let chains = input.payment_chains.unwrap_or(current.payment_chains);
    let amounts = input
        .subscription_amounts
        .unwrap_or(current.subscription_amounts);
    // A paused or removed catalog must not block profile and discussion edits.
    if pricing_changed {
        validate_choices(&app.assets, Some(&chains), &amounts)?;
    }
    if amounts.is_empty() {
        let has_subscriber_posts: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM posts WHERE author_id = ?1 AND subscribers_only)",
            [viewer],
            |row| row.get(0),
        )?;
        if has_subscriber_posts {
            return Err(Error::bad(
                "cannot disable subscriptions while you have subscriber-only posts",
            ));
        }
    }
    let address = input
        .payout_address
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if address.is_some_and(|value| !valid_address(value)) {
        return Err(Error::bad("invalid payout address"));
    }
    if address.is_none() {
        let has_paid_posts: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM posts
                            WHERE author_id = ?1 AND payment_amounts != '[]')",
            [viewer],
            |row| row.get(0),
        )?;
        if !amounts.is_empty() || has_paid_posts {
            return Err(Error::bad("a payout address is required for paid content"));
        }
    }
    let address = address.map(str::to_ascii_lowercase);
    let tx = db.transaction()?;
    if let Some(address) = &address {
        tx.execute(
            "UPDATE earnings SET payout_address = ?1
             WHERE user_id = ?2 AND payout_address IS NULL
               AND EXISTS (SELECT 1 FROM users WHERE id = ?2 AND payout_address IS NULL)",
            params![address, viewer],
        )?;
    }
    tx.execute(
        "UPDATE users SET bio = ?1, commission_bps = ?2, payout_address = ?3,
                          payment_chains = ?4, subscription_amounts = ?5, withdrawal_minimums = ?6, comments_enabled = ?7
         WHERE id = ?8",
        params![
            input.bio,
            input.commission_bps,
            address,
            encode(&chains)?,
            encode(&amounts)?,
            encode(&minimums)?,
            input.comments_enabled.unwrap_or(current.comments_enabled),
            viewer,
        ],
    )?;
    let user = user_by_id(&tx, viewer)?;
    tx.commit()?;
    Ok(Json(user))
}

pub async fn follow(
    State(app): State<App>,
    headers: HeaderMap,
    Path(handle): Path<String>,
) -> Result<Json<Following>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let author = user_id(&db, &handle)?;
    if viewer == author {
        return Err(Error::bad("cannot follow yourself"));
    }
    let removed = db.execute(
        "DELETE FROM follows WHERE follower_id = ?1 AND author_id = ?2",
        params![viewer, author],
    )?;
    let following = removed == 0;
    if following {
        db.execute(
            "INSERT INTO follows (follower_id, author_id) VALUES (?1, ?2)",
            params![viewer, author],
        )?;
    }
    Ok(Json(Following { following }))
}

fn validate_post_pricing(
    assets: &[Asset],
    user: &User,
    subscribers_only: bool,
    amounts: &[PaymentAmount],
) -> Result<()> {
    if subscribers_only && !amounts.is_empty() {
        return Err(Error::bad(
            "subscriber-only posts cannot have a per-post price",
        ));
    }
    if !amounts.is_empty() && !user.payout_address.as_deref().is_some_and(valid_address) {
        return Err(Error::bad("a payout address is required for paid content"));
    }
    validate_choices(assets, Some(&user.payment_chains), amounts)
}

pub async fn create_post(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<NewPost>,
) -> Result<Json<Post>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    if input.body.trim().is_empty() {
        return Err(Error::bad("post body is required"));
    }
    if input.body.encode_utf16().take(4_001).count() > 4_000 {
        return Err(Error::bad("Posts can contain up to 4,000 characters."));
    }
    if input.subscribers_only || !input.payment_amounts.is_empty() {
        let user = user_by_id(&db, viewer)?;
        validate_post_pricing(
            &app.assets,
            &user,
            input.subscribers_only,
            &input.payment_amounts,
        )?;
        if input.subscribers_only && user.subscription_amounts.is_empty() {
            return Err(Error::bad(
                "set a subscription price before creating subscriber-only posts",
            ));
        }
    }
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO posts (author_id, body, comments_enabled, created_at, subscribers_only, payment_amounts)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            viewer,
            input.body,
            input.comments_enabled,
            now(),
            input.subscribers_only,
            encode(&input.payment_amounts)?,
        ],
    )?;
    let slug = link_for(&tx, tx.last_insert_rowid(), viewer)?;
    let result = post_by_slug(&tx, Some(viewer), &slug)?;
    tx.commit()?;
    Ok(Json(result))
}

pub async fn post_pricing(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(input): Json<PostPricing>,
) -> Result<Json<Post>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let post = post_by_slug(&db, Some(viewer), &slug)?;
    if viewer != post.author_id {
        return Err(Error::not_found());
    }
    if !input.payment_amounts.is_empty() {
        let user = user_by_id(&db, viewer)?;
        validate_post_pricing(
            &app.assets,
            &user,
            post.subscribers_only,
            &input.payment_amounts,
        )?;
    }
    let tx = db.transaction()?;
    tx.execute(
        "UPDATE posts SET payment_amounts = ?1 WHERE id = ?2",
        params![encode(&input.payment_amounts)?, post.post_id],
    )?;
    let result = post_by_slug(&tx, Some(viewer), &slug)?;
    tx.commit()?;
    Ok(Json(result))
}

pub async fn post(
    State(app): State<App>,
    method: Method,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Result<Response> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?;
    let post = post_by_slug(&db, viewer.user, &slug)?;
    let cookie = if visible_get(&method, &headers, &app.origin) {
        record_views(&app, &mut db, viewer, std::slice::from_ref(&post))?
    } else {
        None
    };
    Ok(view_response(post, cookie))
}

pub async fn share(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Result<Json<Slug>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let (post_id, _, _) = link_target(&db, &slug)?;
    Ok(Json(Slug {
        slug: link_for(&db, post_id, viewer)?,
    }))
}

pub async fn repost(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Result<Json<Slug>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let (post_id, author, _) = link_target(&db, &slug)?;
    if viewer == author {
        return Err(Error::bad("cannot repost your own post"));
    }
    let tx = db.transaction()?;
    let slug = link_for(&tx, post_id, viewer)?;
    tx.execute(
        "INSERT INTO reposts (user_id, post_id, created_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id, post_id) DO NOTHING",
        params![viewer, post_id, now()],
    )?;
    tx.commit()?;
    Ok(Json(Slug { slug }))
}

pub async fn earnings(State(app): State<App>, headers: HeaderMap) -> Result<Json<Vec<Earning>>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let mut stmt = db.prepare(
        "SELECT asset, amount, payout_address, role, order_id FROM earnings
         WHERE user_id = ?1 ORDER BY rowid DESC",
    )?;
    let rows = stmt.query_map([viewer], |row| {
        Ok(Earning {
            asset: row.get(0)?,
            amount: row.get(1)?,
            payout_address: row.get(2)?,
            role: row.get(3)?,
            order_id: row.get(4)?,
        })
    })?;
    Ok(Json(rows.collect::<rusqlite::Result<_>>()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};
    use sha2::{Digest, Sha256};
    use std::sync::{Arc, Mutex};

    #[test]
    fn post_links_are_short_and_keep_existing_urls_on_collision() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        crate::initialize(&db)?;
        let legacy = "HsgQwhk-hCxKQJ8fAllfOgQOjOTtU52AqlEoD49YoaU";
        let taken = "0123456789ABCDEFGHIJ";
        let next = "0123456789abcdefghij";
        db.execute_batch(
            "INSERT INTO users (id, handle, password_hash) VALUES
             (1, 'author', ''), (2, 'reader', ''), (3, 'sharer', '');
             INSERT INTO posts (id, author_id, body, created_at) VALUES (1, 1, 'first', 0);",
        )?;
        db.execute(
            "INSERT INTO links VALUES (?1, 1, 1), (?2, 1, 2)",
            params![legacy, taken],
        )?;
        assert_eq!(link_target(&db, legacy).unwrap(), (1, 1, 1));
        assert_eq!(
            link_with(&db, 1, 1, || panic!("not needed")).unwrap(),
            legacy
        );
        let mut candidates = [taken, next].into_iter();
        assert_eq!(
            link_with(&db, 1, 3, || Ok(candidates.next().unwrap().to_owned())).unwrap(),
            next
        );
        assert_eq!(link_target(&db, taken).unwrap(), (1, 1, 2));
        assert_eq!(link_target(&db, next).unwrap(), (1, 1, 3));
        for _ in 0..64 {
            let slug = new_slug().unwrap();
            assert_eq!(slug.len(), SLUG_LEN);
            assert!(slug.bytes().all(|byte| byte.is_ascii_alphanumeric()));
        }
        Ok(())
    }

    #[tokio::test]
    async fn author_can_set_direct_prices_and_disable_post_chains_without_unlocking() {
        let db = Connection::open_in_memory().unwrap();
        crate::initialize(&db).unwrap();
        db.execute_batch(
            "INSERT INTO users (id, handle, password_hash) VALUES (1, 'author', ''), (2, 'reader', '');",
        )
        .unwrap();
        let session = |id| {
            let token = token();
            db.execute(
                "INSERT INTO sessions VALUES (?1, ?2, ?3)",
                params![hex::encode(Sha256::digest(&token)), id, now() + 3600],
            )
            .unwrap();
            let mut headers = HeaderMap::new();
            headers.insert(
                header::COOKIE,
                HeaderValue::from_str(&format!("repost_session={token}")).unwrap(),
            );
            headers
        };
        let (author, reader) = (session(1_i64), session(2_i64));
        let app = App {
            db: Arc::new(Mutex::new(db)),
            assets: Arc::new(vec![Asset {
                id: "eip155:1/slip44:60".into(),
                label: "ETH".into(),
                chain: "eip155:1".into(),
                decimals: 18,
            }]),
            withdrawal_policies: Arc::new(vec![]),
            site: Arc::default(),
            moderation: Default::default(),
            origin: "http://localhost:8080".into(),
            secure: false,
            payroof: None,
            auth: Arc::new(crate::auth::Limiter::new().unwrap()),
        };
        let quotes = json!([{"asset": "eip155:1/slip44:60", "amount": "250"}]);
        let update_settings = |changes: serde_json::Value| {
            let mut value = json!({
                "bio": "", "commission_bps": 1000,
                "payout_address": "0x1111111111111111111111111111111111111111"
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone());
            settings(
                State(app.clone()),
                author.clone(),
                Json(from_value(value).unwrap()),
            )
        };
        assert!(
            update_settings(json!({"payment_chains": ["eip155:137"]}))
                .await
                .is_err()
        );
        let _ = update_settings(
            json!({"payment_chains": ["eip155:1"], "subscription_amounts": quotes}),
        )
        .await
        .unwrap();
        let Json(preserved) = update_settings(json!({})).await.unwrap();
        assert_eq!(preserved.payment_chains, ["eip155:1"]);
        assert_eq!(preserved.subscription_amounts[0].amount, "250");
        let app_without_catalog = App {
            assets: Arc::default(),
            ..app.clone()
        };
        let Json(edited) = settings(
            State(app_without_catalog),
            author.clone(),
            Json(
                from_value(json!({
                    "bio": "new bio", "commission_bps": 1000, "comments_enabled": false,
                    "payout_address": "0x1111111111111111111111111111111111111111"
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(edited.bio, "new bio");
        assert!(!edited.comments_enabled);
        assert_eq!(edited.subscription_amounts[0].amount, "250");
        assert!(
            update_settings(
                json!({"subscription_amounts": [{"asset":"eip155:1/slip44:60","amount":"0"}]})
            )
            .await
            .is_err()
        );
        assert!(
            update_settings(json!({"payment_chains": []}))
                .await
                .is_err()
        );

        let create = |input| {
            create_post(
                State(app.clone()),
                author.clone(),
                Json(from_value(input).unwrap()),
            )
        };
        assert!(
            create(json!({"body": "mixed", "subscribers_only": true, "payment_amounts": quotes}))
                .await
                .is_err()
        );
        let Json(paid) = create(json!({"body": "direct paid", "payment_amounts": quotes}))
            .await
            .unwrap();
        assert_eq!(paid.subscription_amounts[0].amount, "250");
        let guest_post = || post_by_slug(&app.db.lock().unwrap(), None, &paid.slug).unwrap();
        assert!(guest_post().body.is_none());

        let reprice = |headers, slug: &str, amounts| {
            post_pricing(
                State(app.clone()),
                headers,
                Path(slug.to_owned()),
                Json(from_value(json!({"payment_amounts": amounts})).unwrap()),
            )
        };
        assert!(reprice(reader, &paid.slug, json!([])).await.is_err());
        let Json(disabled) =
            update_settings(json!({"payment_chains": [], "subscription_amounts": []}))
                .await
                .unwrap();
        assert!(disabled.payment_chains.is_empty());
        assert_eq!(guest_post().payment_amounts[0].amount, "250");
        assert!(guest_post().body.is_none());
        assert!(
            reprice(author.clone(), &paid.slug, quotes.clone())
                .await
                .is_err()
        );
        let _ = reprice(author.clone(), &paid.slug, json!([]))
            .await
            .unwrap();
        assert_eq!(guest_post().body.as_deref(), Some("direct paid"));

        let _ = update_settings(
            json!({"payment_chains": ["eip155:1"], "subscription_amounts": quotes}),
        )
        .await
        .unwrap();
        let Json(members) = create(json!({"body": "members", "subscribers_only": true}))
            .await
            .unwrap();
        assert!(
            reprice(author.clone(), &members.slug, quotes)
                .await
                .is_err()
        );
        assert!(
            update_settings(json!({"subscription_amounts": []}))
                .await
                .is_err()
        );
    }

    #[test]
    fn lists_gate_bodies_and_choose_first_displayed_post_per_author()
    -> std::result::Result<(), &'static str> {
        check_lists_and_touches().map_err(|error| error.1)
    }

    fn check_lists_and_touches() -> Result<()> {
        let db = Connection::open_in_memory()?;
        crate::initialize(&db).expect("initialize social test database");
        db.execute_batch(
            r#"
            INSERT INTO users (id, handle, password_hash)
              VALUES (1, 'author', ''), (2, 'reposter', ''), (3, 'sharer', ''),
                     (4, 'follower', ''), (5, 'buyer', ''), (6, 'subscriber', ''),
                     (7, 'expired', '');
            INSERT INTO posts (id, author_id, body, payment_amounts, created_at)
              VALUES (1, 1, 'paid body', '[{"asset":"eip155:1/slip44:60","amount":"200"}]', 10),
                     (2, 1, 'free body', '[]', 20);
            INSERT INTO links VALUES ('canonical', 1, 1), ('repost', 1, 2), ('share', 1, 3), ('free', 2, 1);
            INSERT INTO reposts VALUES (2, 1, 30);
            INSERT INTO follows VALUES (4, 2);
            INSERT INTO purchases VALUES (5, 1);
            "#,
        )?;
        db.execute(
            "INSERT INTO subscriptions VALUES (6, 1, ?1), (7, 1, ?2)",
            params![now() + 3600, now() - 1],
        )?;

        let guest = listed_posts(&db, None, None, false)?;
        assert_eq!(
            guest
                .iter()
                .map(|post| post.slug.as_str())
                .collect::<Vec<_>>(),
            ["repost", "free", "canonical"]
        );
        assert_eq!(guest[0].reposted_by.as_deref(), Some("reposter"));
        assert_eq!(guest[0].author, "author");
        assert_eq!(guest[0].created_at, 10);
        assert!(guest[0].body.is_none());
        assert_eq!(guest[1].body.as_deref(), Some("free body"));

        let followed = listed_posts(&db, Some(4), None, true)?;
        assert_eq!(followed.len(), 1);
        assert_eq!(followed[0].slug, "repost");
        let profile = listed_posts(&db, None, Some(2), false)?;
        assert_eq!(profile.len(), 1);
        assert_eq!(profile[0].slug, "repost");

        let viewer = Identity {
            user: Some(4),
            visitor: None,
        };
        record_display_order(&db, &viewer, &profile)?;
        record_display_order(&db, &viewer, &guest)?;
        let author_referrer: Option<i64> = db.query_row(
            "SELECT referrer_id FROM touches WHERE actor = 'u:4' AND scope = 'author' AND target = 1",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(author_referrer, Some(2));
        let touched_posts: i64 = db.query_row(
            "SELECT COUNT(*) FROM touches WHERE actor = 'u:4' AND scope = 'post'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(touched_posts, 2);
        let canonical_post_referrer: Option<i64> = db.query_row(
            "SELECT referrer_id FROM touches WHERE actor = 'u:4' AND scope = 'post' AND target = 2",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(canonical_post_referrer, None);
        let direct_viewer = Identity {
            user: Some(5),
            visitor: None,
        };
        record_display_order(
            &db,
            &direct_viewer,
            &listed_posts(&db, Some(5), Some(1), false)?,
        )?;
        record_display_order(&db, &direct_viewer, &profile)?;
        let direct_referrer: Option<i64> = db.query_row(
            "SELECT referrer_id FROM touches WHERE actor = 'u:5' AND scope = 'author' AND target = 1",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(direct_referrer, None);

        for entitled in [1, 5, 6] {
            let post = post_by_slug(&db, Some(entitled), "share")?;
            assert_eq!(post.body.as_deref(), Some("paid body"));
        }
        assert!(post_by_slug(&db, Some(7), "share")?.body.is_none());
        db.execute_batch(
            "
            INSERT INTO posts (id, author_id, body, created_at, subscribers_only)
              VALUES (3, 1, 'subscribers only', 40, 1);
            INSERT INTO links VALUES ('members', 3, 1);
            ",
        )?;
        for viewer in [None, Some(2), Some(5), Some(7)] {
            let post = post_by_slug(&db, viewer, "members")?;
            assert!(post.subscribers_only);
            assert!(post.body.is_none());
        }
        for viewer in [Some(1), Some(6)] {
            let post = post_by_slug(&db, viewer, "members")?;
            assert_eq!(post.body.as_deref(), Some("subscribers only"));
        }
        Ok(())
    }

    #[test]
    fn visibility_rejects_head_prefetch_and_non_same_origin() {
        let origin = "https://example.com";
        let mut headers = HeaderMap::new();
        assert!(!visible_get(&Method::GET, &headers, origin));
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(visible_get(&Method::GET, &headers, origin));
        assert!(!visible_get(&Method::HEAD, &headers, origin));
        headers.insert(
            "sec-purpose",
            HeaderValue::from_static("prefetch;prerender"),
        );
        assert!(!visible_get(&Method::GET, &headers, origin));
        headers.remove("sec-purpose");
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-site"));
        assert!(!visible_get(&Method::GET, &headers, origin));
        headers.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!visible_get(&Method::GET, &headers, origin));
        headers.remove("sec-fetch-site");
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.org"),
        );
        assert!(!visible_get(&Method::GET, &headers, origin));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://example.com"),
        );
        assert!(visible_get(&Method::GET, &headers, origin));
    }
}
