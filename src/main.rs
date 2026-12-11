mod auth;
mod checkout;
mod payroof;
mod social;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, bail, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use clap::{Parser, Subcommand};
use rusqlite::Connection;
use serde::Serialize;

use auth::{identity, visitor_cookie};
use payroof::{Asset, Payroof};

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    /// TCP address to bind.
    #[arg(long, env = "REPOST_LISTEN", default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// SQLite file on persistent local storage.
    #[arg(long, env = "REPOST_DATABASE", default_value = "repost.db")]
    database: PathBuf,
    /// Public browser origin, including scheme and port if nonstandard.
    #[arg(long, env = "REPOST_ORIGIN", default_value = "http://localhost:8080")]
    origin: String,
    /// Payroof API base URL.
    #[arg(long, env = "PAYROOF_URL", default_value = "https://api.payroof.top")]
    payroof_url: String,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Export outstanding payout obligations and transfers needing review as JSON.
    Payouts,
    /// Record a payout sent from the operator's wallet, after verification on chain.
    RecordPayout {
        order: String,
        #[arg(value_parser = ["author", "referrer"])]
        role: String,
        transaction: String,
    },
}

#[derive(Clone)]
struct App {
    db: Arc<Mutex<Connection>>,
    payroof: Option<Payroof>,
    assets: Arc<Vec<Asset>>,
    origin: Arc<str>,
    secure: bool,
    auth: Arc<auth::Limiter>,
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
struct Error(StatusCode, &'static str);

impl Error {
    fn bad(s: &'static str) -> Self {
        Self(StatusCode::BAD_REQUEST, s)
    }
    fn not_found() -> Self {
        Self(StatusCode::NOT_FOUND, "Not found.")
    }
    fn unauthorized() -> Self {
        Self(StatusCode::UNAUTHORIZED, "Sign in to continue.")
    }
    fn conflict(s: &'static str) -> Self {
        Self(StatusCode::CONFLICT, s)
    }
    fn internal() -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong.")
    }
    fn unavailable(s: &'static str) -> Self {
        Self(StatusCode::SERVICE_UNAVAILABLE, s)
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({"error": self.1}))).into_response()
    }
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        tracing::error!(%error, "database operation failed");
        Self::internal()
    }
}

#[derive(Serialize)]
struct User {
    handle: String,
    bio: String,
    subscription_price: u64,
    commission_bps: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    payout_address: Option<String>,
}

fn user_by_id(db: &Connection, id: i64) -> Result<User> {
    db.query_row(
        "SELECT handle, bio, subscription_price, commission_bps, payout_address FROM users WHERE id=?",
        [id],
        |r| Ok(User { handle: r.get(0)?, bio: r.get(1)?, subscription_price: r.get(2)?,
            commission_bps: r.get(3)?, payout_address: r.get(4)? }),
    ).map_err(Into::into)
}

fn valid_address(address: &str) -> bool {
    address.len() == 42
        && address.starts_with("0x")
        && address[2..].bytes().all(|b| b.is_ascii_hexdigit())
        && address[2..].bytes().any(|b| b != b'0')
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn token() -> String {
    let mut data = [0_u8; 32];
    getrandom::fill(&mut data).expect("OS randomness unavailable");
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(data)
}

fn touch(
    db: &Connection,
    id: &auth::Identity,
    author: i64,
    post: i64,
    referrer: Option<i64>,
) -> Result<()> {
    for actor in id.keys().into_iter().take(1) {
        let referrer = referrer.filter(|r| *r != author && Some(*r) != id.user);
        for (scope, target) in [("author", author), ("post", post)] {
            db.execute(
                "INSERT OR IGNORE INTO touches(actor,scope,target,referrer_id,created_at) VALUES(?,?,?,?,?)",
                rusqlite::params![actor, scope, target, referrer, now()],
            )?;
        }
    }
    Ok(())
}

fn initialize(conn: &Connection) -> anyhow::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match version {
        0 => {
            let tx = conn.unchecked_transaction()?;
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.execute_batch("PRAGMA user_version=1")?;
            tx.commit()?;
        }
        1 => {}
        _ => bail!("Unsupported SQLite schema version {version}"),
    }
    Ok(())
}

fn open_database(path: &std::path::Path) -> anyhow::Result<Connection> {
    if path != std::path::Path::new(":memory:") {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(path)
            .with_context(|| format!("open {}", path.display()))?;
    }
    let conn = Connection::open(path)?;
    initialize(&conn)?;
    Ok(conn)
}

async fn security(origin: Arc<str>, mut request: Request, next: Next) -> Response {
    if origin.starts_with("https://") {
        auth::ignore_local_cookies(request.headers_mut());
    }
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let actual_origin = request
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    let webhook = request.uri().path() == "/api/payroof";
    let mut res = if !safe && !webhook && actual_origin != Some(origin.as_ref()) {
        Error(StatusCode::FORBIDDEN, "The request origin is not allowed.").into_response()
    } else {
        next.run(request).await
    };
    let headers = res.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("referrer-policy", "no-referrer"),
        (
            "permissions-policy",
            "camera=(), microphone=(), geolocation=()",
        ),
        (
            "content-security-policy",
            concat!(
                "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; ",
                "img-src 'self' https://i.imgur.com https://images.unsplash.com; ",
                "media-src https://i.imgur.com; ",
                "frame-src https://www.youtube-nocookie.com https://player.vimeo.com; ",
                "base-uri 'none'; form-action 'self'; frame-ancestors 'none'; object-src 'none'"
            ),
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if origin.starts_with("https://") {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    res
}

fn router(app: App) -> Router {
    let origin = app.origin.clone();
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/api/me", get(auth::me))
        .route("/api/register", post(auth::register))
        .route("/api/login", post(auth::login))
        .route("/api/logout", post(auth::logout))
        .route("/api/feed", get(social::feed))
        .route("/api/users/{handle}", get(social::profile))
        .route("/api/users/{handle}/follow", post(social::follow))
        .route("/api/settings", put(social::settings))
        .route("/api/posts", post(social::create_post))
        .route("/api/posts/{slug}", get(social::post))
        .route("/api/posts/{slug}/share", post(social::share))
        .route("/api/posts/{slug}/repost", post(social::repost))
        .route("/api/assets", get(checkout::assets))
        .route("/api/checkout", post(checkout::checkout))
        .route("/api/orders/{id}", get(checkout::order))
        .route("/api/earnings", get(social::earnings))
        .route("/api/payroof", post(checkout::webhook))
        .route(
            "/static/app.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    include_str!("../static/app.js"),
                )
            }),
        )
        .route(
            "/static/app.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../static/app.css"),
                )
            }),
        )
        .route(
            "/static/mark.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../static/mark.svg"),
                )
            }),
        )
        .fallback(|method: Method, uri: axum::http::Uri| async move {
            if matches!(method, Method::GET | Method::HEAD)
                && uri.path() != "/api"
                && !uri.path().starts_with("/api/")
                && !uri.path().starts_with("/static/")
            {
                Html(include_str!("../static/index.html")).into_response()
            } else {
                Error::not_found().into_response()
            }
        })
        .with_state(app)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(move |request, next| {
            security(origin.clone(), request, next)
        }))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let db = open_database(&cli.database)?;
    if let Some(command) = cli.command {
        return checkout::settlement(&db, command);
    }
    let url = url::Url::parse(&cli.origin).context("invalid REPOST_ORIGIN")?;
    let origin = url.origin().ascii_serialization();
    ensure!(
        matches!(url.scheme(), "https" | "http")
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "REPOST_ORIGIN must be an HTTP(S) origin, not a full URL"
    );
    let secure = url.scheme() == "https";
    ensure!(
        secure || matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "public origins require HTTPS; terminate TLS at your reverse proxy"
    );
    let configured =
        payroof::assets(&std::env::var("REPOST_ASSETS").unwrap_or_else(|_| "[]".to_owned()))?;
    let credentials = ["PAYROOF_PROJECT", "PAYROOF_TOKEN", "PAYROOF_WEBHOOK_SECRET"]
        .map(|key| std::env::var(key).ok());
    let payroof = match credentials {
        [Some(project), Some(bearer), Some(secret)] => {
            Some(Payroof::new(&cli.payroof_url, project, bearer, &secret)?)
        }
        [None, None, None] if configured.is_empty() => None,
        _ => bail!("Configure PAYROOF_PROJECT, PAYROOF_TOKEN and PAYROOF_WEBHOOK_SECRET together"),
    };
    let app = App {
        db: Arc::new(Mutex::new(db)),
        payroof,
        assets: Arc::new(configured),
        origin: origin.into(),
        secure,
        auth: Arc::new(auth::Limiter::new()?),
    };
    let listener = tokio::net::TcpListener::bind(cli.listen).await?;
    tracing::info!(address = %listener.local_addr()?, "repost listening");
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        if let Ok(mut term) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request};
    use tower::ServiceExt;

    #[tokio::test]
    async fn browser_routes_are_embedded_and_writes_require_same_origin() {
        let db = open_database(std::path::Path::new(":memory:")).unwrap();
        let app = router(App {
            db: Arc::new(Mutex::new(db)),
            payroof: None,
            assets: Arc::new(vec![]),
            origin: Arc::from("https://repost.example"),
            secure: true,
            auth: Arc::new(auth::Limiter::new().unwrap()),
        });
        let get = |uri| Request::get(uri).body(Body::empty()).unwrap();
        let post = |origin| {
            Request::post("/api/logout")
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap()
        };
        for (uri, mime) in [
            ("/opaque-slug", "text/html; charset=utf-8"),
            ("/static/app.js", "application/javascript; charset=utf-8"),
            ("/static/app.css", "text/css; charset=utf-8"),
        ] {
            let response = app.clone().oneshot(get(uri)).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
            assert!(response.headers().contains_key("content-security-policy"));
            assert!(
                response
                    .headers()
                    .contains_key(header::STRICT_TRANSPORT_SECURITY)
            );
        }
        assert_eq!(
            app.clone()
                .oneshot(get("/api/unknown"))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app.clone()
                .oneshot(post("https://other.example"))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            app.oneshot(post("https://repost.example"))
                .await
                .unwrap()
                .status(),
            StatusCode::NO_CONTENT
        );
    }
}
