//! HTTP routing, public assets, and the same-origin security boundary.
use std::{collections::HashMap, sync::Arc};

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post, put},
};
use sha2::{Digest, Sha256};

use crate::{App, Error, auth, checkout, comments, social, valid_write_origin, withdrawals};

pub(crate) fn router(app: App) -> Router {
    let origin = app.origin.clone();
    let files = Arc::new(static_assets(&app));
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .route("/api/instance", get(branding))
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
        .route("/api/posts/{slug}/pricing", put(social::post_pricing))
        .route("/api/posts/{slug}/share", post(social::share))
        .route("/api/posts/{slug}/repost", post(social::repost))
        .route(
            "/api/posts/{slug}/comments",
            get(comments::list).post(comments::create),
        )
        .route(
            "/api/posts/{slug}/comments/settings",
            put(comments::settings),
        )
        .route("/api/posts/{slug}/comments/{id}", delete(comments::remove))
        .route("/api/assets", get(checkout::assets))
        .route("/api/checkout/options", get(checkout::options))
        .route("/api/checkout", post(checkout::checkout))
        .route("/api/orders/{id}", get(checkout::order))
        .route("/api/earnings", get(social::earnings))
        .route(
            "/api/withdrawals",
            get(withdrawals::list).post(withdrawals::request),
        )
        .route("/api/withdrawal-policies", get(withdrawal_policies))
        .route("/api/payroof", post(checkout::webhook))
        .route("/static/{file}", get(serve_asset).layer(Extension(files)))
        .fallback(fallback)
        .with_state(app)
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(move |request, next| {
            security(origin.clone(), request, next)
        }))
}

async fn branding(State(app): State<App>) -> Json<crate::config::Branding> {
    Json(app.site.branding.clone())
}

async fn withdrawal_policies(State(app): State<App>) -> Json<Vec<withdrawals::Policy>> {
    Json(app.withdrawal_policies.as_ref().clone())
}

async fn fallback(method: Method, uri: Uri) -> Response {
    if matches!(method, Method::GET | Method::HEAD)
        && !matches!(uri.path(), "/api" | "/static")
        && !uri.path().starts_with("/api/")
        && !uri.path().starts_with("/static/")
    {
        Html(include_str!("../static/index.html")).into_response()
    } else {
        Error::not_found().into_response()
    }
}

struct Asset {
    mime: &'static str,
    body: Bytes,
    etag: HeaderValue,
}

impl Asset {
    fn new(mime: &'static str, body: Bytes) -> Self {
        let digest = hex::encode(Sha256::digest(&body));
        let etag = format!("\"{digest}\"")
            .parse()
            .expect("hex digest is a valid header");
        Self { mime, body, etag }
    }

    fn unchanged(&self, headers: &HeaderMap) -> bool {
        headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .any(|tag| {
                tag == "*"
                    || tag.strip_prefix("W/").unwrap_or(tag).as_bytes() == self.etag.as_bytes()
            })
    }
}

type StaticAssets = HashMap<&'static str, Asset>;

fn static_assets(app: &App) -> StaticAssets {
    const JS: &str = "application/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    macro_rules! files {
        ($($path:literal => $mime:expr),* $(,)?) => {
            HashMap::from([$(
                ($path, Asset::new($mime, Bytes::from_static(include_bytes!(concat!("../static/", $path))))),
            )*])
        };
    }
    let mut files = files! {
        "app.js" => JS, "app.css" => CSS, "mark.svg" => "image/svg+xml", "media.js" => JS,
        "appearance.js" => JS, "appearance.css" => CSS,
        "editor.js" => JS, "editor.css" => CSS,
        "pricing.js" => JS, "pricing.css" => CSS,
        "withdrawals.js" => JS, "withdrawals.css" => CSS,
        "comments.js" => JS, "comments.css" => CSS,
        "layout.css" => CSS,
    };
    files.insert(
        "instance.css",
        Asset::new(CSS, Bytes::copy_from_slice(app.site.css.as_bytes())),
    );
    if let Some(logo) = &app.site.logo {
        files.insert(
            "instance-logo",
            Asset::new(logo.mime, Bytes::copy_from_slice(&logo.bytes)),
        );
    }
    files
}

async fn serve_asset(
    Extension(files): Extension<Arc<StaticAssets>>,
    Path(file): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(asset) = files.get(file.as_str()) else {
        return Error::not_found().into_response();
    };
    let mut response = if asset.unchanged(&headers) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, asset.mime)], asset.body.clone()).into_response()
    };
    response
        .headers_mut()
        .insert(header::ETAG, asset.etag.clone());
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, no-cache"),
    );
    response
}

async fn security(origin: Arc<str>, mut request: Request, next: Next) -> Response {
    let secure = origin.starts_with("https://");
    if secure {
        auth::ignore_local_cookies(request.headers_mut());
    }
    let safe = matches!(
        *request.method(),
        Method::GET | Method::HEAD | Method::OPTIONS
    );
    let webhook = request.uri().path() == "/api/payroof";
    let mut response = if !safe && !webhook && !valid_write_origin(&origin, &request) {
        Error(StatusCode::FORBIDDEN, "The request origin is not allowed. Open Repost at the URL configured by REPOST_ORIGIN.").into_response()
    } else {
        next.run(request).await
    };
    let headers = response.headers_mut();
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    for (name, value) in [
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
                "img-src 'self' https://i.imgur.com https://images.unsplash.com https://filedn.com https://filedn.eu; ",
                "media-src https://i.imgur.com https://filedn.com https://filedn.eu; ",
                "frame-src https://www.youtube-nocookie.com https://player.vimeo.com https://mega.nz https://drive.google.com https://onedrive.live.com; ",
                "base-uri 'none'; form-action 'self'; frame-ancestors 'none'; object-src 'none'"
            ),
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if secure {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}
