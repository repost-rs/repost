use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use rusqlite::{Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{App, Error, Result, identity, now, social::comment_target};

const PAGE_SIZE: usize = 20;
const MAX_BODY: usize = 1_000;
const WRITE_WINDOW: i64 = 60;

#[derive(Debug, Serialize)]
pub struct Comment {
    id: i64,
    author: String,
    body: String,
    created_at: i64,
    can_delete: bool,
}

#[derive(Debug, Serialize)]
pub struct Comments {
    comments: Vec<Comment>,
    next_before: Option<i64>,
    accepting_comments: bool,
}

#[derive(Deserialize)]
pub struct Page {
    before: Option<i64>,
}

#[derive(Deserialize)]
pub struct NewComment {
    body: String,
}

#[derive(Deserialize)]
pub struct CommentSetting {
    enabled: bool,
}

#[derive(Serialize)]
pub struct CommentSettings {
    enabled: bool,
    accepting_comments: bool,
}

fn comment_row(row: &Row<'_>) -> rusqlite::Result<Comment> {
    Ok(Comment {
        id: row.get(0)?,
        author: row.get(1)?,
        body: row.get(2)?,
        created_at: row.get(3)?,
        can_delete: row.get(4)?,
    })
}

pub async fn list(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Query(page): Query<Page>,
) -> Result<Json<Comments>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let tx = db.transaction()?;
    let viewer = identity(&tx, &headers)?.user;
    let (post, owner, readable, accepting_comments) = comment_target(&tx, viewer, &slug)?;
    if !readable {
        return Err(Error::not_found());
    }

    // The upper bound makes even later pages an indexed range scan.
    let upper = page.before.map_or(i64::MAX, |id| id.saturating_sub(1));
    let mut comments = {
        let mut stmt = tx.prepare_cached(
            "SELECT c.id, u.handle, c.body, c.created_at, COALESCE(?3 IN (c.user_id, ?4), 0)
             FROM post_comments c JOIN users u ON u.id = c.user_id
             WHERE c.post_id = ?1 AND c.id <= ?2 ORDER BY c.id DESC LIMIT ?5",
        )?;
        stmt.query_map(
            params![post, upper, viewer, owner, (PAGE_SIZE + 1) as i64],
            comment_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.commit()?;

    let next_before = if comments.len() > PAGE_SIZE {
        comments.pop();
        comments.last().map(|comment| comment.id)
    } else {
        None
    };
    Ok(Json(Comments {
        comments,
        next_before,
        accepting_comments,
    }))
}

pub async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(input): Json<NewComment>,
) -> Result<Json<Comment>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (post, _, readable, accepting_comments) = comment_target(&tx, Some(viewer), &slug)?;
    if !readable {
        return Err(Error::not_found());
    }
    if !accepting_comments {
        return Err(Error(StatusCode::FORBIDDEN, "Comments are closed."));
    }
    if input.body.trim().is_empty() {
        return Err(Error::bad("Comment body is required."));
    }
    if input.body.encode_utf16().take(MAX_BODY + 1).count() > MAX_BODY {
        return Err(Error::bad("Comments can contain up to 1,000 characters."));
    }
    if input.body.contains('\0') {
        return Err(Error::bad("Comments cannot contain null characters."));
    }

    let created_at = now();
    let cutoff = created_at - WRITE_WINDOW;
    let recent: i64 = tx.query_row(
        "SELECT COUNT(*) FROM post_comment_writes WHERE user_id = ?1 AND created_at > ?2",
        params![viewer, cutoff],
        |row| row.get(0),
    )?;
    if recent >= i64::from(app.moderation.comments_per_minute) {
        return Err(Error(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many comments. Try again shortly.",
        ));
    }
    let normalized = input
        .body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let digest = Sha256::digest(normalized);
    let duplicate_cutoff = created_at - i64::from(app.moderation.duplicate_comments_seconds);
    if app.moderation.duplicate_comments_seconds > 0 {
        let duplicate: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM post_comment_writes
                           WHERE user_id = ?1 AND created_at > ?2 AND post_id = ?3 AND body_digest = ?4)",
            params![viewer, duplicate_cutoff, post, &digest[..]],
            |row| row.get(0),
        )?;
        if duplicate {
            return Err(Error::conflict("You already posted this comment recently."));
        }
    }
    // Keep recent write history independently so hard deletes cannot reset the limit.
    tx.execute(
        "DELETE FROM post_comment_writes WHERE created_at <= ?1",
        [cutoff.min(duplicate_cutoff)],
    )?;
    tx.execute(
        "INSERT INTO post_comment_writes (user_id, post_id, body_digest, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![viewer, post, &digest[..], created_at],
    )?;
    let comment = tx.query_row(
        "INSERT INTO post_comments (post_id, user_id, body, created_at) VALUES (?1, ?2, ?3, ?4)
         RETURNING id, (SELECT handle FROM users WHERE id = ?2), body, created_at, 1",
        params![post, viewer, input.body, created_at],
        comment_row,
    )?;
    tx.commit()?;
    Ok(Json(comment))
}

pub async fn settings(
    State(app): State<App>,
    headers: HeaderMap,
    Path(slug): Path<String>,
    Json(input): Json<CommentSetting>,
) -> Result<Json<CommentSettings>> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (post, owner, _, _) = comment_target(&tx, Some(viewer), &slug)?;
    if viewer != owner {
        return Err(Error::not_found());
    }
    tx.execute(
        "UPDATE posts SET comments_enabled = ?1 WHERE id = ?2",
        params![input.enabled, post],
    )?;
    let (_, _, _, accepting_comments) = comment_target(&tx, Some(viewer), &slug)?;
    tx.commit()?;
    Ok(Json(CommentSettings {
        enabled: input.enabled,
        accepting_comments,
    }))
}

pub async fn remove(
    State(app): State<App>,
    headers: HeaderMap,
    Path((slug, id)): Path<(String, i64)>,
) -> Result<StatusCode> {
    let mut db = app.db.lock().map_err(|_| Error::internal())?;
    let viewer = identity(&db, &headers)?.require()?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match comment_target(&tx, Some(viewer), &slug) {
        Ok((post, owner, _, _)) => {
            // Both roles can delete directly, even without a current read entitlement.
            tx.execute(
                "DELETE FROM post_comments WHERE post_id = ?1 AND id = ?2 AND (?3 = user_id OR ?3 = ?4)",
                params![post, id, viewer, owner],
            )?;
        }
        Err(Error(StatusCode::NOT_FOUND, _)) => {}
        Err(error) => return Err(error),
    }
    tx.commit()?;
    // Do not reveal whether the slug or comment exists to an unentitled requester.
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, to_bytes},
        extract::Request,
        http::{Method, header},
    };
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use tower::ServiceExt;

    const ORIGIN: &str = "http://localhost:8080";

    struct TestApp {
        router: Router,
        db: Arc<Mutex<Connection>>,
        sessions: [String; 3],
    }

    impl TestApp {
        fn new() -> Self {
            let db = Connection::open_in_memory().unwrap();
            crate::initialize(&db).unwrap();
            db.execute_batch(
                r#"INSERT INTO users (id, handle, password_hash)
                 VALUES (1, 'owner', ''), (2, 'reader', ''), (3, 'resharer', '');
                 INSERT INTO posts (id, author_id, body, payment_amounts, created_at, subscribers_only)
                 VALUES (1, 1, 'paid', '[{"asset":"eip155:1/slip44:60","amount":"100"}]', 0, 0),
                        (2, 1, 'free', '[]', 0, 0), (3, 1, 'member', '[]', 0, 1);
                 INSERT INTO links (slug, post_id, owner_id)
                 VALUES ('paid', 1, 1), ('share', 1, 3), ('free', 2, 1), ('member', 3, 1);
                 INSERT INTO reposts (user_id, post_id, created_at) VALUES (3, 1, 0);"#,
            )
            .unwrap();
            let sessions = std::array::from_fn(|index| {
                let token = crate::token();
                db.execute(
                    "INSERT INTO sessions (digest, user_id, expires_at) VALUES (?1, ?2, ?3)",
                    params![
                        hex::encode(Sha256::digest(&token)),
                        (index + 1) as i64,
                        now() + 3600
                    ],
                )
                .unwrap();
                format!("repost_session={token}")
            });
            let db = Arc::new(Mutex::new(db));
            let router = crate::router(App {
                db: db.clone(),
                payroof: None,
                assets: Arc::default(),
                withdrawal_policies: Arc::default(),
                site: Arc::default(),
                moderation: Default::default(),
                origin: ORIGIN.into(),
                secure: false,
                auth: Arc::new(crate::auth::Limiter::new().unwrap()),
            });
            Self {
                router,
                db,
                sessions,
            }
        }

        async fn request(
            &self,
            method: Method,
            path: &str,
            viewer: Option<usize>,
            body: Option<&str>,
        ) -> (StatusCode, Value) {
            self.request_json(
                method,
                path,
                viewer,
                body.map(|body| json!({ "body": body })),
            )
            .await
        }

        async fn request_json(
            &self,
            method: Method,
            path: &str,
            viewer: Option<usize>,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let mut req = Request::builder()
                .method(method)
                .uri(format!("/api/posts/{path}"))
                .header(header::ORIGIN, ORIGIN);
            if let Some(viewer) = viewer {
                req = req.header(header::COOKIE, &self.sessions[viewer - 1]);
            }
            let body = if let Some(body) = body {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            } else {
                Body::empty()
            };
            let response = self
                .router
                .clone()
                .oneshot(req.body(body).unwrap())
                .await
                .unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
            let body = if status == StatusCode::NO_CONTENT {
                assert!(bytes.is_empty());
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            };
            (status, body)
        }
    }

    #[tokio::test]
    async fn aliases_share_entitlement_and_comment_moderation() {
        let app = TestApp::new();
        let get = |slug, viewer| app.request(Method::GET, slug, viewer, None);
        let post = |slug, viewer| app.request(Method::POST, slug, viewer, Some("<b>plain</b>"));
        let delete = |slug, viewer| app.request(Method::DELETE, slug, Some(viewer), None);

        assert_eq!(get("share/comments", None).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            post("share/comments", Some(2)).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            post("free/comments", None).await.0,
            StatusCode::UNAUTHORIZED
        );
        app.db
            .lock()
            .unwrap()
            .execute_batch("INSERT INTO purchases (user_id, post_id) VALUES (2, 1), (2, 3);")
            .unwrap();
        assert_eq!(
            get("member/comments", Some(2)).await.0,
            StatusCode::NOT_FOUND
        );
        app.db
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO subscriptions (user_id, author_id, expires_at) VALUES (2, 1, ?1)",
                [now() + 60],
            )
            .unwrap();
        assert_eq!(post("member/comments", Some(2)).await.0, StatusCode::OK);
        app.db
            .lock()
            .unwrap()
            .execute("UPDATE subscriptions SET expires_at = 0", [])
            .unwrap();
        assert_eq!(
            get("member/comments", Some(2)).await.0,
            StatusCode::NOT_FOUND
        );
        let (status, first) = post("share/comments", Some(2)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first["author"], "reader");
        assert_eq!(first["body"], "<b>plain</b>");
        assert_eq!(first["can_delete"], true);
        let (status, owner_page) = get("paid/comments", Some(1)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            owner_page,
            json!({ "comments": [first.clone()], "next_before": null, "accepting_comments": true })
        );

        let shared_id = format!("share/comments/{}", first["id"]);
        let wrong_post = format!("free/comments/{}", first["id"]);
        assert_eq!(delete(&shared_id, 3).await.0, StatusCode::NO_CONTENT);
        assert_eq!(delete(&wrong_post, 1).await.0, StatusCode::NO_CONTENT);
        assert_eq!(
            delete("missing/comments/1", 3).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(get("paid/comments", Some(1)).await.1, owner_page);

        let (status, second) = app
            .request(Method::POST, "paid/comments", Some(2), Some("different"))
            .await;
        assert_eq!(status, StatusCode::OK);
        app.db
            .lock()
            .unwrap()
            .execute("DELETE FROM purchases WHERE user_id = 2", [])
            .unwrap();
        assert_eq!(get("paid/comments", Some(2)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(delete(&shared_id, 2).await.0, StatusCode::NO_CONTENT);
        assert_eq!(
            get("paid/comments", Some(1)).await.1,
            json!({ "comments": [second.clone()], "next_before": null, "accepting_comments": true })
        );
        let second_id = format!("share/comments/{}", second["id"]);
        assert_eq!(delete(&second_id, 1).await.0, StatusCode::NO_CONTENT);
        assert_eq!(
            get("paid/comments", Some(1)).await.1,
            json!({ "comments": [], "next_before": null, "accepting_comments": true })
        );
    }

    #[tokio::test]
    async fn closing_comments_keeps_existing_comments_readable_and_moderatable() {
        let app = TestApp::new();
        let setting = |viewer, enabled| {
            app.request_json(
                Method::PUT,
                "free/comments/settings",
                Some(viewer),
                Some(json!({ "enabled": enabled })),
            )
        };
        let get = || app.request(Method::GET, "free/comments", None, None);
        let post = |body| app.request(Method::POST, "free/comments", Some(2), Some(body));
        let (status, original) = post("existing").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(setting(2, false).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            setting(1, false).await,
            (
                StatusCode::OK,
                json!({ "enabled": false, "accepting_comments": false })
            )
        );
        let (status, page) = get().await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(page["comments"][0]["id"], original["id"]);
        assert_eq!(page["accepting_comments"], false);
        assert_eq!(post("too late").await.0, StatusCode::FORBIDDEN);

        app.db
            .lock()
            .unwrap()
            .execute("UPDATE users SET comments_enabled = 0 WHERE id = 1", [])
            .unwrap();
        assert_eq!(
            setting(1, true).await,
            (
                StatusCode::OK,
                json!({ "enabled": true, "accepting_comments": false })
            )
        );
        assert_eq!(post("still closed").await.0, StatusCode::FORBIDDEN);
        let (status, paid) = app
            .request(Method::GET, "share/comments", Some(1), None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(paid["accepting_comments"], false);

        let path = format!("free/comments/{}", original["id"]);
        assert_eq!(
            app.request(Method::DELETE, &path, Some(1), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(get().await.1["comments"], json!([]));
        app.db
            .lock()
            .unwrap()
            .execute("UPDATE users SET comments_enabled = 1 WHERE id = 1", [])
            .unwrap();
        assert_eq!(get().await.1["accepting_comments"], true);
        assert_eq!(post("reopened").await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn pagination_is_bounded_and_ignores_newer_comments() {
        let app = TestApp::new();
        app.db
            .lock()
            .unwrap()
            .execute_batch(
                "WITH RECURSIVE ids(id) AS (VALUES(1) UNION ALL SELECT id + 1 FROM ids WHERE id < 23)
                 INSERT INTO post_comments (id, post_id, user_id, body, created_at)
                 SELECT id, 2, 2, 'body', 0 FROM ids;",
            )
            .unwrap();
        let (status, first) = app.request(Method::GET, "free/comments", None, None).await;
        assert_eq!(status, StatusCode::OK);
        let comments = first["comments"].as_array().unwrap();
        assert_eq!(comments.len(), PAGE_SIZE);
        assert_eq!(comments[0]["id"], 23);
        assert_eq!(comments[0]["can_delete"], false);
        assert_eq!(comments[PAGE_SIZE - 1]["id"], first["next_before"]);
        let response = app
            .request(Method::POST, "free/comments", Some(1), Some("newer"))
            .await;
        assert_eq!(response.0, StatusCode::OK);
        let cursor = format!("free/comments?before={}", first["next_before"]);
        let (status, older) = app.request(Method::GET, &cursor, Some(3), None).await;
        assert_eq!(status, StatusCode::OK);
        let comments = older["comments"].as_array().unwrap();
        assert_eq!(comments.len(), 3);
        for (comment, id) in comments.iter().zip([3, 2, 1]) {
            assert_eq!(comment["id"], id);
            assert_eq!(comment["can_delete"], false);
        }
        assert!(older["next_before"].is_null());
    }

    #[tokio::test]
    async fn rate_limit_survives_deletion_and_spans_posts() {
        let app = TestApp::new();
        let post = |slug, viewer, body| app.request(Method::POST, slug, Some(viewer), Some(body));
        assert_eq!(
            post("free/comments", 1, " \n").await.0,
            StatusCode::BAD_REQUEST
        );
        let max = "😀".repeat(MAX_BODY / 2);
        let overflow = format!("{max}a");
        assert_eq!(
            post("free/comments", 1, &overflow).await.0,
            StatusCode::BAD_REQUEST
        );
        let (status, duplicate) = post("free/comments", 1, "duplicate message").await;
        assert_eq!(status, StatusCode::OK);
        let uri = format!("free/comments/{}", duplicate["id"]);
        assert_eq!(
            app.request(Method::DELETE, &uri, Some(1), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            post("free/comments", 1, " duplicate \n message ").await.0,
            StatusCode::CONFLICT
        );
        for index in 1..crate::config::Moderation::default().comments_per_minute {
            let body = if index == 1 {
                max.clone()
            } else {
                format!("distinct {index}")
            };
            let (status, comment) = app
                .request(Method::POST, "free/comments", Some(1), Some(&body))
                .await;
            assert_eq!(status, StatusCode::OK);
            let uri = format!("free/comments/{}", comment["id"]);
            assert_eq!(
                app.request(Method::DELETE, &uri, Some(1), None).await.0,
                StatusCode::NO_CONTENT
            );
        }
        assert_eq!(
            post("paid/comments", 1, "on another post").await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(
            post("free/comments", 2, "another reader").await.0,
            StatusCode::OK
        );
        app.db
            .lock()
            .unwrap()
            .execute("UPDATE post_comment_writes SET created_at = 0", [])
            .unwrap();
        assert_eq!(post("paid/comments", 1, "later").await.0, StatusCode::OK);
    }
}
