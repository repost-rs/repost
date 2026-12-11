mod auth;
mod checkout;
mod comments;
mod config;
mod payroof;
mod pricing;
mod social;
mod web;
mod withdrawals;

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, bail, ensure};
use axum::{
    Json,
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use clap::{Parser, Subcommand};
use rusqlite::Connection;
use serde::Serialize;

use auth::{identity, visitor_cookie};
use payroof::{Asset, Payroof};
use web::router;

#[derive(Parser)]
#[command(version, about, long_about = None)]
struct Cli {
    /// Startup TOML file. Defaults to ./repost.toml if present.
    #[arg(long, env = "REPOST_CONFIG", global = true)]
    config: Option<PathBuf>,
    /// TCP address to bind.
    #[arg(long, env = "REPOST_LISTEN")]
    listen: Option<SocketAddr>,
    /// SQLite file on persistent local storage.
    #[arg(long, env = "REPOST_DATABASE")]
    database: Option<PathBuf>,
    /// Public browser origin; defaults to localhost on the listen port.
    #[arg(long, env = "REPOST_ORIGIN")]
    origin: Option<String>,
    /// Payroof API base URL.
    #[arg(long, env = "PAYROOF_URL")]
    payroof_url: Option<String>,
    /// Tracing filter, such as "info" or "repost=debug".
    #[arg(long, env = "RUST_LOG")]
    log: Option<String>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Probe the configured local listener without opening the database.
    Healthcheck,
    /// Export outstanding payout obligations and transfers needing review as JSON.
    Payouts,
    /// Record a requested withdrawal after verifying its transfer on chain.
    RecordWithdrawal {
        #[arg(allow_hyphen_values = true)]
        id: String,
        transaction: String,
    },
    /// Release a pending reservation only when no transfer has been broadcast.
    CancelWithdrawal {
        #[arg(allow_hyphen_values = true)]
        id: String,
        #[arg(long, required = true, action = clap::ArgAction::SetTrue)]
        confirm_not_broadcast: bool,
    },
}

#[derive(Clone)]
struct App {
    db: Arc<Mutex<Connection>>,
    payroof: Option<Payroof>,
    assets: Arc<Vec<Asset>>,
    withdrawal_policies: Arc<Vec<withdrawals::Policy>>,
    site: Arc<InstanceStyle>,
    moderation: config::Moderation,
    origin: Arc<str>,
    secure: bool,
    auth: Arc<auth::Limiter>,
}

#[derive(Default)]
struct InstanceStyle {
    branding: config::Branding,
    css: String,
    logo: Option<config::Logo>,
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
    commission_bps: u16,
    comments_enabled: bool,
    payment_chains: Vec<String>,
    subscription_amounts: Vec<pricing::PaymentAmount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    withdrawal_minimums: Option<Vec<pricing::PaymentAmount>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    payout_address: Option<String>,
}

fn user_by_id(db: &Connection, id: i64) -> Result<User> {
    let (mut user, chains, amounts, withdrawal_minimums) = db.query_row(
        "SELECT handle,bio,comments_enabled,commission_bps,payout_address,payment_chains,subscription_amounts,withdrawal_minimums
         FROM users WHERE id=?",
        [id],
        |r| Ok((User { handle: r.get(0)?, bio: r.get(1)?, comments_enabled: r.get(2)?,
            commission_bps: r.get(3)?, payout_address: r.get(4)?,
            payment_chains: Vec::new(), subscription_amounts: Vec::new(), withdrawal_minimums: None },
            r.get::<_, String>(5)?, r.get::<_, String>(6)?, r.get::<_, String>(7)?)),
    )?;
    user.payment_chains = pricing::decode_chains(&chains)?;
    user.subscription_amounts = pricing::decode_amounts(&amounts)?;
    user.withdrawal_minimums = Some(pricing::decode_amounts(&withdrawal_minimums)?);
    Ok(user)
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
    const SCHEMA_VERSION: i64 = 5;
    let tx = rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
    match version {
        0 => {
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        SCHEMA_VERSION => {}
        _ => bail!(
            "Unsupported SQLite schema version {version}; use a fresh database (back up your old data first)"
        ),
    }
    tx.commit()?;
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

fn loopback(url: &url::Url) -> bool {
    matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

fn valid_write_origin(configured: &str, request: &Request) -> bool {
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let Some(origin) = origins.next().and_then(|value| value.to_str().ok()) else {
        return false;
    };
    if origins.next().is_some() {
        return false;
    }
    if origin == configured {
        return true;
    }
    // A local browser can use a different spelling of loopback, but must still
    // send a same-origin request to that exact host and port.
    if !configured.starts_with("http://") || !origin.starts_with("http://") {
        return false;
    }
    let (Ok(configured), Ok(actual)) = (url::Url::parse(configured), url::Url::parse(origin))
    else {
        return false;
    };
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .or_else(|| request.uri().authority().map(|value| value.as_str()));
    loopback(&configured)
        && loopback(&actual)
        && configured.port_or_known_default() == actual.port_or_known_default()
        && actual.origin().ascii_serialization() == origin
        && host.is_some_and(|host| origin.strip_prefix("http://") == Some(host))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let file = config::load(cli.config.as_deref())?;
    let listen = cli
        .listen
        .or(file.server.listen)
        .or_else(|| {
            std::env::var("REPOST_DEFAULT_LISTEN")
                .ok()
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 8080)));
    if matches!(cli.command, Some(Command::Healthcheck)) {
        return healthcheck(listen).await;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_new(
                cli.log.or(file.server.log).as_deref().unwrap_or("info"),
            )
            .context("invalid log filter")?,
        )
        .init();
    let database = cli
        .database
        .or(file.server.database)
        .or_else(|| std::env::var_os("REPOST_DEFAULT_DATABASE").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("repost.db"));
    let configured = payroof::assets(
        &std::env::var("REPOST_ASSETS")
            .ok()
            .unwrap_or(serde_json::to_string(&file.assets)?),
    )?;
    let withdrawal_policies = withdrawals::policies(
        &std::env::var("REPOST_WITHDRAWALS")
            .ok()
            .unwrap_or(serde_json::to_string(&file.withdrawals)?),
        &configured,
    )?;
    if let Some(command) = cli.command {
        return checkout::settlement(&open_database(&database)?, command);
    }
    let public_origin = cli
        .origin
        .or(file.server.origin)
        .unwrap_or_else(|| format!("http://localhost:{}", listen.port()));
    let url = url::Url::parse(&public_origin).context("invalid REPOST_ORIGIN")?;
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
        secure || loopback(&url),
        "public origins require HTTPS; terminate TLS at your reverse proxy"
    );
    let credentials = [
        std::env::var("PAYROOF_PROJECT")
            .ok()
            .or(file.payroof.project),
        std::env::var("PAYROOF_TOKEN").ok().or(file.payroof.token),
        std::env::var("PAYROOF_WEBHOOK_SECRET")
            .ok()
            .or(file.payroof.webhook_secret),
    ];
    let payroof = match credentials {
        [Some(project), Some(bearer), Some(secret)] => {
            let base = cli.payroof_url.or(file.payroof.url);
            Some(Payroof::new(
                base.as_deref().unwrap_or("https://api.payroof.top"),
                project,
                bearer,
                &secret,
            )?)
        }
        [None, None, None] if configured.is_empty() => None,
        _ => bail!("Configure PAYROOF_PROJECT, PAYROOF_TOKEN and PAYROOF_WEBHOOK_SECRET together"),
    };
    let (branding, css, logo) = file.site.load_branding()?;
    let app = App {
        db: Arc::new(Mutex::new(open_database(&database)?)),
        payroof,
        assets: Arc::new(configured),
        withdrawal_policies: Arc::new(withdrawal_policies),
        site: Arc::new(InstanceStyle {
            branding,
            css,
            logo,
        }),
        moderation: file.moderation,
        origin: origin.into(),
        secure,
        auth: Arc::new(auth::Limiter::new()?),
    };
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(address = %listener.local_addr()?, "repost listening");
    axum::serve(
        listener,
        router(app).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

async fn healthcheck(mut address: SocketAddr) -> anyhow::Result<()> {
    if address.ip().is_unspecified() {
        address.set_ip(if address.is_ipv4() {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            std::net::Ipv6Addr::LOCALHOST.into()
        });
    }
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()?
        .get(format!("http://{address}/healthz"))
        .send()
        .await?;
    ensure!(
        response.status() == StatusCode::OK,
        "local health probe failed"
    );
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

    #[test]
    fn payout_cli_accepts_opaque_ids_with_leading_hyphens() {
        assert!(
            Cli::try_parse_from(["repost", "record-withdrawal", "-0fixture", "0xfake"]).is_ok()
        );
        assert!(Cli::try_parse_from(["repost", "cancel-withdrawal", "-0fixture"]).is_err());
        assert!(
            Cli::try_parse_from([
                "repost",
                "cancel-withdrawal",
                "-0fixture",
                "--confirm-not-broadcast"
            ])
            .is_ok()
        );
    }

    #[test]
    fn local_origin_aliases_require_same_host_and_port() {
        let check = |actual, host| {
            let request = Request::post("/api/logout")
                .header(header::ORIGIN, actual)
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap();
            valid_write_origin("http://localhost:8080", &request)
        };
        assert!(check("http://127.0.0.1:8080", "127.0.0.1:8080"));
        assert!(check("http://[::1]:8080", "[::1]:8080"));
        assert!(!check("http://localhost:3000", "localhost:3000"));
        assert!(!check("http://127.0.0.1:8080", "localhost:8080"));
        assert!(!check("http://evil.example:8080", "evil.example:8080"));
    }

    #[test]
    fn schema_bootstrap_is_idempotent_and_rejects_old_databases() {
        let conn = Connection::open_in_memory().unwrap();
        let old = Connection::open_in_memory().unwrap();
        old.pragma_update(None, "user_version", 1).unwrap();
        assert!(
            initialize(&old)
                .unwrap_err()
                .to_string()
                .contains("use a fresh database")
        );
        initialize(&conn).unwrap();
        conn.execute(
            "INSERT INTO users(id,handle,password_hash) VALUES(1,'new','x')",
            [],
        )
        .unwrap();
        initialize(&conn).unwrap();
        let author = user_by_id(&conn, 1).unwrap();
        assert!(author.payment_chains.is_empty());
        assert!(author.subscription_amounts.is_empty());
        assert!(author.comments_enabled);
    }

    #[tokio::test]
    async fn browser_routes_are_embedded_and_writes_require_same_origin() {
        let db = open_database(std::path::Path::new(":memory:")).unwrap();
        let app = router(App {
            db: Arc::new(Mutex::new(db)),
            payroof: None,
            assets: Arc::new(vec![]),
            withdrawal_policies: Arc::new(vec![]),
            site: Arc::default(),
            moderation: Default::default(),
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
        let script = app.clone().oneshot(get("/static/media.js")).await.unwrap();
        let etag = script.headers()[header::ETAG].to_str().unwrap();
        assert_eq!(script.headers()[header::CACHE_CONTROL], "public, no-cache");
        let conditional = app
            .clone()
            .oneshot(
                Request::get("/static/media.js")
                    .header(header::IF_NONE_MATCH, format!("\"old\", W/{etag}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(conditional.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(conditional.headers()[header::ETAG], etag);
        assert_eq!(
            app.clone().oneshot(get("/api/me")).await.unwrap().headers()[header::CACHE_CONTROL],
            "no-store"
        );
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
