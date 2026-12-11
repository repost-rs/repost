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
    App, Error, Result, User, auth::Identity, identity, now, token, touch, user_by_id,
    valid_address, visitor_cookie,
};

const MAX_PRICE: i64 = 100_000_000;
const FEED_TOUCH_LIMIT: usize = 20;

#[derive(Serialize)]
pub struct Post {
    slug: String,
    author: String,
    body: Option<String>,
    price: i64,
    subscribers_only: bool,
    subscription_price: i64,
    created_at: i64,
    reposted_by: Option<String>,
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
    subscription_price: i64,
    commission_bps: i64,
    payout_address: Option<String>,
}

#[derive(Serialize)]
pub struct Following {
    following: bool,
}

#[derive(Deserialize)]
pub struct NewPost {
    body: String,
    price: i64,
    #[serde(default)]
    subscribers_only: bool,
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

// Use the same entitlement rules for lists and single-post views. The
// source of the displayed link determines repost attribution, not access.
const POST_FIELDS: &str = "
    SELECT l.slug, a.handle,
           CASE WHEN (p.price = 0 AND NOT p.subscribers_only) OR p.author_id = ?1
                  OR EXISTS (SELECT 1 FROM subscriptions s
                             WHERE s.user_id = ?1 AND s.author_id = p.author_id AND s.expires_at > ?2)
                  OR (NOT p.subscribers_only AND EXISTS (SELECT 1 FROM purchases b
                             WHERE b.user_id = ?1 AND b.post_id = p.id))
                THEN p.body END,
           p.price, a.subscription_price, p.created_at,
           CASE WHEN l.owner_id != p.author_id THEN owner.handle END,
           p.id, p.author_id, l.owner_id, p.subscribers_only
    FROM posts p
    JOIN users a ON a.id = p.author_id
    JOIN links l ON l.post_id = p.id
    JOIN users owner ON owner.id = l.owner_id
";

fn post_row(row: &Row<'_>) -> rusqlite::Result<Post> {
    Ok(Post {
        slug: row.get(0)?,
        author: row.get(1)?,
        body: row.get(2)?,
        price: row.get(3)?,
        subscription_price: row.get(4)?,
        created_at: row.get(5)?,
        reposted_by: row.get(6)?,
        post_id: row.get(7)?,
        author_id: row.get(8)?,
        link_owner_id: row.get(9)?,
        subscribers_only: row.get(10)?,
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
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![viewer, now(), profile, following], post_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn post_by_slug(db: &Connection, viewer: Option<i64>, slug: &str) -> Result<Post> {
    let sql = format!("{POST_FIELDS} WHERE l.slug = ?3");
    db.query_row(&sql, params![viewer, now(), slug], post_row)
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
    db.execute(
        "INSERT INTO links (slug, post_id, owner_id) VALUES (?1, ?2, ?3)
         ON CONFLICT(post_id, owner_id) DO NOTHING",
        params![token(), post_id, owner_id],
    )?;
    Ok(db.query_row(
        "SELECT slug FROM links WHERE post_id = ?1 AND owner_id = ?2",
        params![post_id, owner_id],
        |row| row.get(0),
    )?)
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

fn validate_price(price: i64) -> Result<()> {
    if !(0..=MAX_PRICE).contains(&price) {
        return Err(Error::bad("price must be between 0 and 100000000 cents"));
    }
    Ok(())
}

pub async fn settings(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Settings>,
) -> Result<Json<User>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    validate_price(input.subscription_price)?;
    if !(100..=5000).contains(&input.commission_bps) {
        return Err(Error::bad("commission must be between 100 and 5000 bps"));
    }
    if input.subscription_price == 0 {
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
            "SELECT EXISTS (SELECT 1 FROM posts WHERE author_id = ?1 AND price > 0)",
            [viewer],
            |row| row.get(0),
        )?;
        if input.subscription_price > 0 || has_paid_posts {
            return Err(Error::bad("a payout address is required for paid content"));
        }
    }
    let tx = db.transaction()?;
    if let Some(address) = address {
        tx.execute(
            "UPDATE earnings SET payout_address = ?1
             WHERE user_id = ?2 AND payout_address IS NULL
               AND EXISTS (SELECT 1 FROM users WHERE id = ?2 AND payout_address IS NULL)",
            params![address, viewer],
        )?;
    }
    tx.execute(
        "UPDATE users SET bio = ?1, subscription_price = ?2, commission_bps = ?3, payout_address = ?4
         WHERE id = ?5",
        params![input.bio, input.subscription_price, input.commission_bps, address, viewer],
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

pub async fn create_post(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<NewPost>,
) -> Result<Json<Post>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    validate_price(input.price)?;
    if input.body.trim().is_empty() {
        return Err(Error::bad("post body is required"));
    }
    if input.subscribers_only {
        if input.price != 0 {
            return Err(Error::bad(
                "subscriber-only posts cannot have a per-post price",
            ));
        }
        if user_by_id(&db, viewer)?.subscription_price == 0 {
            return Err(Error::bad(
                "set a subscription price before creating subscriber-only posts",
            ));
        }
    } else if input.price > 0 {
        let user = user_by_id(&db, viewer)?;
        if !user.payout_address.as_deref().is_some_and(valid_address) {
            return Err(Error::bad("a payout address is required for paid content"));
        }
    }
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO posts (author_id, body, price, created_at, subscribers_only)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            viewer,
            input.body,
            input.price,
            now(),
            input.subscribers_only
        ],
    )?;
    let slug = link_for(&tx, tx.last_insert_rowid(), viewer)?;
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

    #[test]
    fn lists_gate_bodies_and_choose_first_displayed_post_per_author()
    -> std::result::Result<(), &'static str> {
        check_lists_and_touches().map_err(|error| error.1)
    }

    fn check_lists_and_touches() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "
            INSERT INTO users (id, handle, password_hash, subscription_price)
              VALUES (1, 'author', '', 100), (2, 'reposter', '', 0), (3, 'sharer', '', 0),
                     (4, 'follower', '', 0), (5, 'buyer', '', 0), (6, 'subscriber', '', 0),
                     (7, 'expired', '', 0);
            INSERT INTO posts (id, author_id, body, price, created_at)
              VALUES (1, 1, 'paid body', 200, 10), (2, 1, 'free body', 0, 20);
            INSERT INTO links VALUES ('canonical', 1, 1), ('repost', 1, 2), ('share', 1, 3), ('free', 2, 1);
            INSERT INTO reposts VALUES (2, 1, 30);
            INSERT INTO follows VALUES (4, 2);
            INSERT INTO purchases VALUES (5, 1);
            ",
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
            INSERT INTO posts (id, author_id, body, price, created_at, subscribers_only)
              VALUES (3, 1, 'subscribers only', 0, 40, 1);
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
