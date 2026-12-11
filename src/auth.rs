use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use axum::{
    Extension, Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{App, Error, Result, User, now, token, user_by_id};

const LIFETIME: i64 = 30 * 24 * 60 * 60;
const SESSION: [&str; 2] = ["repost_session", "__Host-repost_session"];
const VISITOR: [&str; 2] = ["repost_visitor", "__Host-repost_visitor"];
const WINDOW: Duration = Duration::from_secs(60);
const PER_PEER: u32 = 15;
const TOTAL: u32 = 120;

pub(crate) struct Limiter {
    attempts: Mutex<Attempts>,
    workers: Arc<Semaphore>,
    dummy: Arc<str>,
}

struct Attempts {
    since: Instant,
    total: u32,
    peers: HashMap<Option<IpAddr>, u32>,
}

impl Attempts {
    fn new(since: Instant) -> Self {
        Self {
            since,
            total: 0,
            peers: HashMap::new(),
        }
    }

    fn admit(&mut self, time: Instant, peer: Option<IpAddr>) -> bool {
        if time.duration_since(self.since) >= WINDOW {
            *self = Self::new(time);
        }
        // At most TOTAL distinct peers fit in the window; rejected peers cannot grow the map.
        if self.total >= TOTAL {
            return false;
        }
        let count = self.peers.entry(peer).or_default();
        if *count >= PER_PEER {
            return false;
        }
        *count += 1;
        self.total += 1;
        true
    }
}

impl Limiter {
    pub(crate) fn new() -> anyhow::Result<Self> {
        let dummy = Argon2::default().hash_password(b"unused authentication sentinel")?;
        Ok(Self {
            attempts: Mutex::new(Attempts::new(Instant::now())),
            workers: Arc::new(Semaphore::new(2)),
            dummy: dummy.to_string().into(),
        })
    }

    fn admit(&self, peer: Option<Extension<ConnectInfo<SocketAddr>>>) -> Result<()> {
        // Derive the key only from socket metadata, never from client-supplied headers.
        let peer = peer.map(|Extension(ConnectInfo(addr))| addr.ip().to_canonical());
        let mut attempts = self.attempts.lock().map_err(|_| Error::internal())?;
        if attempts.admit(Instant::now(), peer) {
            Ok(())
        } else {
            Err(Error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many sign-in attempts. Try again shortly.",
            ))
        }
    }

    async fn work<T: Send + 'static>(
        &self,
        f: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self.workers.clone().try_acquire_owned().map_err(|_| {
            Error(
                StatusCode::TOO_MANY_REQUESTS,
                "Sign-in is busy. Try again shortly.",
            )
        })?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            f()
        })
        .await
        .map_err(|error| {
            tracing::error!(%error, "password task failed");
            Error::internal()
        })?
    }
}

pub(crate) struct Identity {
    pub user: Option<i64>,
    pub visitor: Option<String>,
}

impl Identity {
    pub(crate) fn require(&self) -> Result<i64> {
        self.user.ok_or_else(Error::unauthorized)
    }

    pub(crate) fn keys(&self) -> Vec<String> {
        self.user
            .map(|id| format!("u:{id}"))
            .into_iter()
            .chain(self.visitor.as_ref().map(|id| format!("v:{id}")))
            .collect()
    }
}

fn cookie_token<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut candidate = None;
    for field in headers.get_all(header::COOKIE) {
        for part in field.to_str().ok().into_iter().flat_map(|s| s.split(';')) {
            if let Some((key, value)) = part.trim().split_once('=')
                && key == name
                && candidate.replace(value).is_some()
            {
                // Do not guess which value is the host cookie if a name is ambiguous.
                return None;
            }
        }
    }
    candidate.filter(|value| {
        value.len() == 43 && URL_SAFE_NO_PAD.decode_slice(value, &mut [0; 32]) == Ok(32)
    })
}

/// Called by the HTTPS request middleware before handlers resolve an identity.
pub(crate) fn ignore_local_cookies(headers: &mut HeaderMap) {
    let remaining = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|field| field.to_str().ok())
        .flat_map(|field| field.split(';'))
        .map(str::trim)
        .filter(|part| {
            !part
                .split_once('=')
                .is_some_and(|(name, _)| name == SESSION[0] || name == VISITOR[0])
        })
        .collect::<Vec<_>>()
        .join("; ");
    headers.remove(header::COOKIE);
    if !remaining.is_empty()
        && let Ok(mut value) = HeaderValue::from_str(&remaining)
    {
        value.set_sensitive(true);
        headers.insert(header::COOKIE, value);
    }
}

fn cookie(name: &str, value: &str, age: i64, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{secure}")
}

pub(crate) fn visitor_cookie(app: &App, visitor: &str) -> String {
    cookie(
        VISITOR[usize::from(app.secure)],
        visitor,
        LIFETIME,
        app.secure,
    )
}

fn digest(value: &str) -> String {
    hex::encode(Sha256::digest(value))
}

fn session_user(db: &Connection, session: Option<&str>) -> Result<Option<i64>> {
    let Some(value) = session else {
        return Ok(None);
    };
    Ok(db
        .query_row(
            "SELECT user_id FROM sessions WHERE digest = ?1 AND expires_at > ?2",
            params![digest(value), now()],
            |row| row.get(0),
        )
        .optional()?)
}

pub(crate) fn identity(db: &Connection, headers: &HeaderMap) -> Result<Identity> {
    let session = cookie_token(headers, SESSION[1]).or_else(|| cookie_token(headers, SESSION[0]));
    let user = session_user(db, session)?;
    // Once there is a valid account session only its exposures are eligible.
    let visitor = if user.is_none() {
        VISITOR
            .into_iter()
            .rev()
            .find_map(|name| cookie_token(headers, name).map(String::from))
    } else {
        None
    };
    Ok(Identity { user, visitor })
}

fn set_cookie(response: &mut Response, value: &str) -> Result<()> {
    let mut value = HeaderValue::from_str(value).map_err(|_| Error::internal())?;
    value.set_sensitive(true);
    response.headers_mut().append(header::SET_COOKIE, value);
    Ok(())
}

fn revoke(db: &Connection, session: Option<&str>) -> Result<()> {
    if let Some(value) = session {
        db.execute("DELETE FROM sessions WHERE digest = ?1", [digest(value)])?;
    }
    Ok(())
}

fn merge_touches(db: &Connection, visitor: &str, user: i64, since: i64) -> rusqlite::Result<()> {
    let guest = format!("v:{visitor}");
    let account = format!("u:{user}");
    // Explicit direct touches (NULL referrer) compete by sequence just like referrals.
    db.execute(
        "DELETE FROM touches AS a WHERE a.actor = ?1 AND EXISTS (
             SELECT 1 FROM touches AS v
             WHERE v.actor = ?2 AND v.scope = a.scope AND v.target = a.target
                 AND v.id < a.id AND v.created_at > ?3
         )",
        params![account, guest, since],
    )?;
    db.execute(
        "UPDATE OR IGNORE touches
         SET actor = ?1, referrer_id = NULLIF(referrer_id, ?4)
         WHERE actor = ?2 AND created_at > ?3",
        params![account, guest, since, user],
    )?;
    db.execute("DELETE FROM touches WHERE actor = ?1", [guest])?;
    Ok(())
}

fn sign_in(db: &Connection, app: &App, headers: &HeaderMap, user: i64) -> Result<Response> {
    let issued = now();
    let session = token();
    let scheme = usize::from(app.secure);
    let previous = cookie_token(headers, SESSION[scheme]);
    // Only anonymous exposures transfer, never the previous signed-in account's.
    if session_user(db, previous)?.is_none()
        && let Some(visitor) = cookie_token(headers, VISITOR[scheme])
    {
        merge_touches(db, visitor, user, issued - LIFETIME)?;
    }
    db.execute(
        "DELETE FROM touches WHERE id IN (
             SELECT id FROM touches WHERE actor LIKE 'v:%' AND created_at <= ?1
             ORDER BY created_at LIMIT 128
         )",
        [issued - LIFETIME],
    )?;
    revoke(db, previous)?;
    db.execute("DELETE FROM sessions WHERE expires_at <= ?1", [issued])?;
    db.execute(
        "INSERT INTO sessions (digest, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![digest(&session), user, issued + LIFETIME],
    )?;
    let mut response = Json(user_by_id(db, user)?).into_response();
    set_cookie(
        &mut response,
        &cookie(SESSION[scheme], &session, LIFETIME, app.secure),
    )?;
    set_cookie(&mut response, &cookie(VISITOR[scheme], "", 0, app.secure))?;
    Ok(response)
}

#[derive(Deserialize)]
pub(crate) struct Credentials {
    handle: String,
    password: String,
}

fn valid_handle(handle: &str) -> bool {
    (3..=24).contains(&handle.len())
        && handle
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn valid_password(password: &str) -> bool {
    password.len() <= 1024 && password.chars().take(12).count() == 12
}

pub(crate) async fn me(State(app): State<App>, headers: HeaderMap) -> Result<Json<Option<User>>> {
    let db = app.db.lock().map_err(|_| Error::internal())?;
    Ok(Json(
        session_user(
            &db,
            cookie_token(&headers, SESSION[usize::from(app.secure)]),
        )?
        .map(|user| user_by_id(&db, user))
        .transpose()?,
    ))
}

pub(crate) async fn register(
    State(app): State<App>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(Credentials { handle, password }): Json<Credentials>,
) -> Result<Response> {
    app.auth.admit(peer)?;
    let handle = handle.to_ascii_lowercase();
    if !valid_handle(&handle) {
        return Err(Error::bad(
            "Use 3–24 letters, digits, or underscores for the handle.",
        ));
    }
    if !valid_password(&password) {
        return Err(Error::bad(
            "Use a password of at least 12 characters and at most 1024 bytes.",
        ));
    }
    let hash = app
        .auth
        .work(move || {
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
                .map_err(|error| {
                    tracing::error!(%error, "password hashing failed");
                    Error::internal()
                })
        })
        .await?;
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.transaction()?;
    let inserted = tx.execute(
        "INSERT INTO users (handle, password_hash) VALUES (?1, ?2)
         ON CONFLICT(handle) DO NOTHING",
        params![handle, hash],
    )?;
    if inserted == 0 {
        return Err(Error::conflict("That handle is already taken."));
    }
    let response = sign_in(&tx, &app, &headers, tx.last_insert_rowid())?;
    tx.commit()?;
    Ok(response)
}

pub(crate) async fn login(
    State(app): State<App>,
    peer: Option<Extension<ConnectInfo<SocketAddr>>>,
    headers: HeaderMap,
    Json(Credentials { handle, password }): Json<Credentials>,
) -> Result<Response> {
    let invalid = || Error(StatusCode::UNAUTHORIZED, "Invalid handle or password.");
    app.auth.admit(peer)?;
    let handle = handle.to_ascii_lowercase();
    if !valid_handle(&handle) || !valid_password(&password) {
        return Err(invalid());
    }
    let account: Option<(i64, String)> = {
        let db = app.db.lock().map_err(|_| Error::internal())?;
        db.query_row(
            "SELECT id, password_hash FROM users WHERE handle = ?1",
            [handle],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
    };
    let (user, hash) = match account {
        Some((id, hash)) => (Some(id), Arc::from(hash)),
        None => (None, app.auth.dummy.clone()),
    };
    let verified = app
        .auth
        .work(move || {
            Ok(Argon2::default()
                .verify_password(password.as_bytes(), hash.as_ref())
                .is_ok())
        })
        .await?;
    let user = user.filter(|_| verified).ok_or_else(invalid)?;
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.transaction()?;
    let response = sign_in(&tx, &app, &headers, user)?;
    tx.commit()?;
    Ok(response)
}

pub(crate) async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<Response> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.transaction()?;
    let name = SESSION[usize::from(app.secure)];
    revoke(&tx, cookie_token(&headers, name))?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&mut response, &cookie(name, "", 0, app.secure))?;
    tx.commit()?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Method, Request},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    async fn request(
        router: &Router,
        method: Method,
        path: &str,
        cookie: &str,
        data: Option<Value>,
    ) -> Response {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, "https://example.com")
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "application/json")
            .body(data.map_or_else(Body::empty, |data| Body::from(data.to_string())))
            .unwrap();
        router.clone().oneshot(request).await.unwrap()
    }

    async fn response_json(response: Response) -> anyhow::Result<Value> {
        let body = to_bytes(response.into_body(), 8192).await?;
        Ok(serde_json::from_slice(&body)?)
    }

    #[tokio::test]
    async fn handlers_create_rotate_and_revoke_https_sessions() -> anyhow::Result<()> {
        let db = Connection::open_in_memory()?;
        crate::initialize(&db)?;
        let app = App {
            db: Arc::new(Mutex::new(db)),
            payroof: None,
            assets: Arc::new(Vec::new()),
            withdrawal_policies: Arc::new(Vec::new()),
            site: Arc::default(),
            moderation: Default::default(),
            origin: "https://example.com".into(),
            secure: true,
            auth: Arc::new(Limiter::new()?),
        };
        let router = crate::router(app.clone());
        assert_eq!(
            response_json(request(&router, Method::GET, "/api/me", "", None).await).await?,
            Value::Null
        );

        let creds = json!({"handle": "Example_User", "password": "not a real password"});
        let response = request(
            &router,
            Method::POST,
            "/api/register",
            "",
            Some(creds.clone()),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE].to_str()?.to_string();
        assert!(cookie.starts_with("__Host-repost_session="));
        for attribute in ["Path=/", "HttpOnly", "SameSite=Lax", "Secure"] {
            assert!(cookie.split("; ").any(|part| part == attribute));
        }
        assert!(
            response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .any(|cookie| {
                    let cookie = cookie.to_str().unwrap();
                    cookie.starts_with("__Host-repost_visitor=;") && cookie.contains("Max-Age=0")
                })
        );
        let (old, _) = cookie.split_once(';').unwrap();
        assert_eq!(response_json(response).await?["handle"], "example_user");
        {
            let db = app.db.lock().unwrap();
            let (stored, hash): (String, String) = db.query_row(
                "SELECT digest, password_hash FROM sessions JOIN users ON users.id = user_id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(stored, digest(old.split_once('=').unwrap().1));
            assert!(hash.starts_with("$argon2id$v=19$"));
        }

        let wrong = request(
            &router,
            Method::POST,
            "/api/login",
            "",
            Some(json!({"handle": "example_user", "password": "a wrong credential"})),
        )
        .await;
        let missing = request(
            &router,
            Method::POST,
            "/api/login",
            "",
            Some(json!({"handle": "missing_user", "password": "a wrong credential"})),
        )
        .await;
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(missing.status(), wrong.status());
        assert_eq!(response_json(wrong).await?, response_json(missing).await?);

        let response = request(&router, Method::POST, "/api/login", old, Some(creds)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let (new, _) = response.headers()[header::SET_COOKIE]
            .to_str()?
            .split_once(';')
            .unwrap();
        assert_ne!(new, old);
        let local = new.replacen(SESSION[1], SESSION[0], 1);
        assert_eq!(
            response_json(request(&router, Method::GET, "/api/me", &local, None).await).await?,
            Value::Null,
        );
        assert_eq!(
            request(&router, Method::GET, "/api/earnings", &local, None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED,
        );
        assert_eq!(
            response_json(request(&router, Method::GET, "/api/me", old, None).await).await?,
            Value::Null,
        );
        assert_eq!(
            response_json(request(&router, Method::GET, "/api/me", new, None).await).await?["handle"],
            "example_user",
        );

        let response = request(&router, Method::POST, "/api/logout", new, None).await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(
            response.headers()[header::SET_COOKIE]
                .to_str()?
                .contains("Max-Age=0")
        );
        assert_eq!(
            response_json(request(&router, Method::GET, "/api/me", new, None).await).await?,
            Value::Null,
        );
        Ok(())
    }

    #[test]
    fn attempt_caps_reset_and_bound_peer_tracking() {
        let time = Instant::now();
        let mut attempts = Attempts::new(time);
        for _ in 0..PER_PEER {
            assert!(attempts.admit(time, None));
        }
        assert!(!attempts.admit(time, None));
        for peer in 1..=(TOTAL - PER_PEER) {
            assert!(attempts.admit(time, Some(IpAddr::from(peer.to_be_bytes()))));
        }
        assert!(!attempts.admit(time, Some(IpAddr::from([127, 0, 0, 1]))));
        assert_eq!(attempts.peers.len(), (TOTAL - PER_PEER + 1) as usize);
        assert!(attempts.admit(time + WINDOW, None));
        assert_eq!(attempts.peers.len(), 1);
    }

    #[test]
    fn cookie_reader_requires_one_canonical_token() {
        let token = token();
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            format!("quux=3; {}={token}", VISITOR[1]).parse().unwrap(),
        );
        assert_eq!(cookie_token(&headers, VISITOR[1]), Some(token.as_str()));
        headers.append(
            header::COOKIE,
            format!("{}=not-a-token", VISITOR[1]).parse().unwrap(),
        );
        assert_eq!(cookie_token(&headers, VISITOR[1]), None);
    }

    #[test]
    fn https_cookie_filter_preserves_host_cookies_and_removes_local_cookies() {
        let token = token();
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            format!("{}={token}; {}={token}", SESSION[0], VISITOR[1])
                .parse()
                .unwrap(),
        );
        headers.append(
            header::COOKIE,
            format!(
                "{}={token}; {}={token}; other=value",
                VISITOR[0], SESSION[1]
            )
            .parse()
            .unwrap(),
        );
        ignore_local_cookies(&mut headers);
        assert_eq!(cookie_token(&headers, SESSION[0]), None);
        assert_eq!(cookie_token(&headers, VISITOR[0]), None);
        assert_eq!(cookie_token(&headers, SESSION[1]), Some(token.as_str()));
        assert_eq!(cookie_token(&headers, VISITOR[1]), Some(token.as_str()));
        assert!(
            headers[header::COOKIE]
                .to_str()
                .unwrap()
                .contains("other=value")
        );
    }

    #[test]
    fn guest_merge_preserves_first_touch_and_leaves_other_accounts_alone() -> rusqlite::Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        db.execute_batch(
            "INSERT INTO users (id, handle, password_hash)
             VALUES (1, 'buyer', ''), (2, 'referrer', '');
             INSERT INTO touches (id, actor, scope, target, referrer_id, created_at) VALUES
                 (1, 'v:guest', 'author', 8, NULL, 30),
                 (2, 'u:1', 'author', 8, 2, 31),
                 (3, 'u:1', 'post', 8, NULL, 32),
                 (4, 'v:guest', 'post', 8, 2, 33),
                 (5, 'v:guest', 'post', 9, 1, 34),
                 (6, 'v:guest', 'post', 10, 2, 5),
                 (7, 'u:2', 'post', 9, 1, 34);",
        )?;
        merge_touches(&db, "guest", 1, 10)?;
        let mut stmt = db.prepare("SELECT id, actor, referrer_id FROM touches ORDER BY id")?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(
            rows,
            [
                (1, "u:1".into(), None),
                (3, "u:1".into(), None),
                (5, "u:1".into(), None),
                (7, "u:2".into(), Some(1)),
            ],
        );
        Ok(())
    }
}
