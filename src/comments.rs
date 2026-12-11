use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
};
use rusqlite::{OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{App, Error, Result, identity, now, social::comment_target};

const PAGE_SIZE: usize = 20;
const MAX_BODY: usize = 1_000;
const REPLY_EXCERPT: usize = 120;
const WRITE_WINDOW: i64 = 60;

#[derive(Debug, Serialize)]
pub struct Comment {
    id: i64,
    author: String,
    body: String,
    created_at: i64,
    can_delete: bool,
    reply_to: Option<ReplyContext>,
}

#[derive(Debug, Serialize)]
struct ReplyContext {
    id: i64,
    author: Option<String>,
    excerpt: Option<String>,
}

impl ReplyContext {
    fn new(id: i64, author: Option<String>, body: Option<String>) -> Self {
        let excerpt = body.map(|body| {
            let mut chars = body.trim().chars();
            let mut excerpt = chars.by_ref().take(REPLY_EXCERPT).collect::<String>();
            if chars.next().is_some() {
                excerpt.push('…');
            }
            excerpt
        });
        Self {
            id,
            author,
            excerpt,
        }
    }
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
    reply_to_id: Option<i64>,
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
    let reply_to = match row.get(5)? {
        Some(id) => Some(ReplyContext::new(id, row.get(6)?, row.get(7)?)),
        None => None,
    };
    Ok(Comment {
        id: row.get(0)?,
        author: row.get(1)?,
        body: row.get(2)?,
        created_at: row.get(3)?,
        can_delete: row.get(4)?,
        reply_to,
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

    // Replies share the same bounded, newest-first stream. Join each parent
    // by ID so the context is present even when the parent is on an older page.
    let upper = page.before.map_or(i64::MAX, |id| id.saturating_sub(1));
    let mut comments = {
        let mut stmt = tx.prepare_cached(
            "SELECT c.id, u.handle, c.body, c.created_at, COALESCE(?3 IN (c.user_id, ?4), 0),
                    c.reply_to_id, parent_author.handle, parent.body
             FROM post_comments c JOIN users u ON u.id = c.user_id
             LEFT JOIN post_comments parent ON parent.id = c.reply_to_id AND parent.post_id = c.post_id
             LEFT JOIN users parent_author ON parent_author.id = parent.user_id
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

    let reply_to = if let Some(id) = input.reply_to_id {
        // Check the target inside the write transaction. The post must match
        // even when the reply is posted through a different share link.
        let (author, body) = tx
            .query_row(
                "SELECT u.handle, c.body FROM post_comments c JOIN users u ON u.id = c.user_id
                 WHERE c.post_id = ?1 AND c.id = ?2",
                params![post, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error(
                StatusCode::NOT_FOUND,
                "The comment you’re replying to is no longer available.",
            ))?;
        Some(ReplyContext::new(id, Some(author), Some(body)))
    } else {
        None
    };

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
    let (id, author) = tx.query_row(
        "INSERT INTO post_comments (post_id, user_id, body, created_at, reply_to_id)
         VALUES (?1, ?2, ?3, ?4, ?5)
         RETURNING id, (SELECT handle FROM users WHERE id = ?2)",
        params![post, viewer, input.body, created_at, input.reply_to_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    tx.commit()?;
    Ok(Json(Comment {
        id,
        author,
        body: input.body,
        created_at,
        can_delete: true,
        reply_to,
    }))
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

    #[test]
    fn schema_v5_preserves_comments_and_write_history() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(
            "ALTER TABLE post_comments DROP COLUMN reply_to_id;
             PRAGMA user_version = 5;
             INSERT INTO users (id, handle, password_hash) VALUES (1, 'owner', '');
             INSERT INTO posts (id, author_id, body, created_at) VALUES (1, 1, 'post', 0);
             INSERT INTO post_comments (id, post_id, user_id, body, created_at)
             VALUES (5, 1, 1, 'original', 0), (6, 1, 1, 'deleted', 0);
             DELETE FROM post_comments WHERE id = 6;
             INSERT INTO post_comment_writes (user_id, post_id, body_digest, created_at)
             VALUES (1, 1, X'00', 0);",
        )
        .unwrap();

        crate::initialize(&db).unwrap();
        crate::initialize(&db).unwrap();
        let version: i64 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, 6);
        let original: (String, Option<i64>) = db
            .query_row(
                "SELECT body, reply_to_id FROM post_comments WHERE id = 5",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(original, ("original".into(), None));
        let writes: i64 = db
            .query_row("SELECT COUNT(*) FROM post_comment_writes", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(writes, 1);
        let reply_id: i64 = db
            .query_row(
                "INSERT INTO post_comments (post_id, user_id, body, created_at, reply_to_id)
                 VALUES (1, 1, 'reply', 1, 5) RETURNING id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(reply_id, 7);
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
        assert_eq!(
            app.request_json(
                Method::POST,
                "free/comments",
                Some(2),
                Some(json!({ "body": "reply", "reply_to_id": original["id"] })),
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );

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
    async fn replies_require_entitlement_and_keep_only_a_marker_for_a_deleted_parent() {
        let app = TestApp::new();
        let (status, parent) = app
            .request(
                Method::POST,
                "paid/comments",
                Some(1),
                Some("private parent"),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(parent["reply_to"].is_null());
        let reply = |slug, viewer, body, id: Value| {
            app.request_json(
                Method::POST,
                slug,
                viewer,
                Some(json!({ "body": body, "reply_to_id": id })),
            )
        };
        let id = parent["id"].clone();
        assert_eq!(
            reply("share/comments", None, "reply", id.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            reply("share/comments", Some(2), "reply", id.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let wrong_post = reply("free/comments", Some(2), "reply", id.clone()).await;
        assert_eq!(wrong_post.0, StatusCode::NOT_FOUND);
        assert_eq!(
            wrong_post,
            reply("free/comments", Some(2), "reply", json!(999)).await
        );
        app.db
            .lock()
            .unwrap()
            .execute("INSERT INTO purchases (user_id, post_id) VALUES (2, 1)", [])
            .unwrap();
        let (status, child) = reply("share/comments", Some(2), "reply", id.clone()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            child["reply_to"],
            json!({"id": id, "author": "owner", "excerpt": "private parent"})
        );
        let (status, grandchild) =
            reply("paid/comments", Some(1), "nested", child["id"].clone()).await;
        assert_eq!(status, StatusCode::OK);
        let parent_path = format!("paid/comments/{id}");
        assert_eq!(
            app.request(Method::DELETE, &parent_path, Some(1), None)
                .await
                .0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            reply("share/comments", Some(2), "reply to deleted", id.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let page = app
            .request(Method::GET, "paid/comments", Some(2), None)
            .await
            .1;
        let comments = page["comments"].as_array().unwrap();
        assert_eq!(comments.len(), 2);
        assert_eq!(comments[0]["id"], grandchild["id"]);
        assert_eq!(comments[0]["reply_to"], grandchild["reply_to"]);
        assert_eq!(comments[1]["id"], child["id"]);
        assert_eq!(
            comments[1]["reply_to"],
            json!({"id": id, "author": null, "excerpt": null})
        );
        assert!(!page.to_string().contains("private parent"));
        assert_eq!(
            app.request(Method::GET, "share/comments", Some(3), None)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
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
            .request_json(
                Method::POST,
                "free/comments",
                Some(1),
                Some(json!({ "body": "newer reply", "reply_to_id": 1 })),
            )
            .await;
        assert_eq!(response.0, StatusCode::OK);
        let fresh = app
            .request(Method::GET, "free/comments", None, None)
            .await
            .1;
        let comments = fresh["comments"].as_array().unwrap();
        assert_eq!(comments.len(), PAGE_SIZE);
        assert_eq!(
            comments[0]["reply_to"],
            json!({ "id": 1, "author": "reader", "excerpt": "body" })
        );
        assert!(comments.iter().all(|comment| comment["id"] != 1));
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
        let (status, parent) = post("free/comments", 2, "target").await;
        assert_eq!(status, StatusCode::OK);
        let reply = |body| {
            app.request_json(
                Method::POST,
                "free/comments",
                Some(1),
                Some(json!({ "body": body, "reply_to_id": parent["id"] })),
            )
        };
        let uri = format!("free/comments/{}", duplicate["id"]);
        assert_eq!(
            app.request(Method::DELETE, &uri, Some(1), None).await.0,
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            reply(" duplicate \n message ").await.0,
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
            reply("an actual reply").await.0,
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
