//! Object interactions: Like, Bookmark, Announce (repost), and helpers for
//! timeline enrichment / inbound AP handling.
//!
//! Storage: `federation_object_interactions` (local user actions).
//! Counts combine local interactions with remote Like/Announce activities.

use axum::{Json, http::StatusCode};
use myriad_error::AppError;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::federation::content;
use crate::federation::types::*;

// Request / response

#[derive(Debug, Deserialize)]
pub struct ObjectIdRequest {
    /// Canonical AP object id / URL (e.g. Note id).
    pub object_id: String,
}

/// Quote-repost (announce) body. Commentary is required (non-empty after trim).
#[derive(Debug, Deserialize)]
pub struct AnnounceRequest {
    /// Canonical AP object id / URL being quote-reposted.
    pub object_id: String,
    /// Required user commentary for the quote-repost.
    #[serde(default)]
    pub content: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct InteractionResponse {
    pub success: bool,
    pub object_id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_id: Option<String>,
    #[serde(default)]
    pub liked_by_me: Option<bool>,
    #[serde(default)]
    pub bookmarked_by_me: Option<bool>,
    #[serde(default)]
    pub announced_by_me: Option<bool>,
    #[serde(default)]
    pub like_count: Option<i64>,
    #[serde(default)]
    pub bookmark_count: Option<i64>,
    #[serde(default)]
    pub announce_count: Option<i64>,
    #[serde(default)]
    pub reply_count: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct BookmarkListResponse {
    pub items: Vec<serde_json::Value>,
    pub total: usize,
}

// Helpers

fn db_err(e: impl std::fmt::Display) -> (StatusCode, Json<serde_json::Value>) {
    tracing::error!("[interactions] DB error: {}", e);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": "Database error", "code": "database_error"})),
    )
}

fn bad_request(msg: &str) -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::BAD_REQUEST, Json(AppError::public_json(msg)))
}

/// Extract a canonical object URL/id from an AP object, Create envelope, or string.
pub fn extract_object_id(value: &serde_json::Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(id) = value.get("id").and_then(|v| v.as_str()) {
        let t = id.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    // Create / Update envelope
    if let Some(obj) = value.get("object") {
        return extract_object_id(obj);
    }
    None
}

/// Normalize object_id from request body.
fn require_object_id(raw: &str) -> Result<String, (StatusCode, Json<serde_json::Value>)> {
    let id = raw.trim();
    if id.is_empty() {
        return Err(bad_request("object_id required"));
    }
    if id.len() > 2048 {
        return Err(bad_request("object_id too long"));
    }
    Ok(id.to_string())
}

/// Resolve an AP object from local DB for quote-repost embeds and public object detail (no follow graph).
pub async fn resolve_local_object(
    db: &DatabaseConnection,
    object_id: &str,
) -> Option<serde_json::Value> {
    // Prefer Create activity object
    if let Ok(Some(row)) = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT object_json FROM federation_activities
               WHERE activity_type = 'Create'
                 AND (
                   object_json #>> '{object,id}' = $1
                   OR object_json ->> 'id' = $1
                 )
               ORDER BY published_at DESC NULLS LAST
               LIMIT 1"#,
            [object_id.into()],
        ))
        .await
    {
        if let Ok(Some(v)) = row.try_get::<Option<serde_json::Value>>("", "object_json") {
            if let Some(obj) = v.get("object").cloned() {
                if obj.is_object() {
                    return Some(obj);
                }
            }
            if v.get("type").and_then(|t| t.as_str()).is_some() && v.get("id").is_some() {
                return Some(v);
            }
        }
    }

    // Fallback: any timeline row
    if let Ok(Some(row)) = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT content_json FROM federation_timeline
               WHERE content_json->>'id' = $1
                  OR content_json #>> '{object,id}' = $1
               ORDER BY received_at DESC
               LIMIT 1"#,
            [object_id.into()],
        ))
        .await
    {
        if let Ok(Some(v)) = row.try_get::<Option<serde_json::Value>>("", "content_json") {
            if let Some(obj) = v.get("object").cloned() {
                if obj.is_object()
                    && (obj.get("content").is_some()
                        || obj.get("source").is_some()
                        || obj.get("summary").is_some())
                {
                    return Some(obj);
                }
            }
            if v.is_object() {
                return Some(v);
            }
        }
    }

    None
}

/// attributedTo / actor URL for an object (local resolution).
async fn resolve_object_author(db: &DatabaseConnection, object_id: &str) -> Option<String> {
    if let Some(obj) = resolve_local_object(db, object_id).await {
        if let Some(a) = obj
            .get("attributedTo")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| {
                obj.get("attributedTo")
                    .and_then(|v| v.get("id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
        {
            return Some(a);
        }
    }
    None
}

// Counts / state

/// One statement for all interaction counts of a batch of objects.
///
/// Each CTE aggregates in the database and yields small `(object_id, kind,
/// cnt, me)` rows: local interactions (COUNT / BOOL_OR for the caller), remote
/// Like + Announce in one grouped scan, and replies (quote-reposts excluded).
/// Remote targets come from the stored `object_json`, which is the activity's
/// `object` (a string IRI, or an object / Create envelope carrying the id) —
/// never the activity's own id.
const INTERACTION_STATS_SQL: &str = r#"
WITH local_interactions AS (
    SELECT object_id, kind, COUNT(*)::BIGINT AS cnt, BOOL_OR(user_id = $2) AS me
    FROM federation_object_interactions
    WHERE object_id = ANY($1) AND kind IN ('like', 'bookmark', 'announce')
    GROUP BY object_id, kind
),
remote_reactions AS (
    SELECT target.object_id,
           CASE a.activity_type WHEN 'Like' THEN 'like' ELSE 'announce' END AS kind,
           COUNT(*)::BIGINT AS cnt,
           false AS me
    FROM federation_activities a
    CROSS JOIN LATERAL (
        SELECT CASE
                 WHEN jsonb_typeof(a.object_json::jsonb) = 'string'
                   THEN a.object_json::jsonb #>> '{}'
                 ELSE COALESCE(
                   a.object_json::jsonb ->> 'id',
                   a.object_json::jsonb #>> '{object,id}'
                 )
               END AS object_id
    ) target
    WHERE a.activity_type IN ('Like', 'Announce')
      AND a.is_local = false
      AND target.object_id = ANY($1)
    GROUP BY target.object_id, a.activity_type
),
replies AS (
    SELECT parent.object_id, 'reply' AS kind, COUNT(*)::BIGINT AS cnt, false AS me
    FROM federation_activities a
    CROSS JOIN LATERAL (
        SELECT COALESCE(
                 a.object_json::jsonb #>> '{object,inReplyTo}',
                 a.object_json::jsonb ->> 'inReplyTo'
               ) AS object_id
    ) parent
    WHERE a.activity_type = 'Create'
      AND COALESCE(a.object_json::jsonb #>> '{object,mfp:kind}', '') <> 'repost'
      AND COALESCE(a.object_json::jsonb ->> 'mfp:kind', '') <> 'repost'
      AND parent.object_id = ANY($1)
    GROUP BY parent.object_id
)
SELECT object_id, kind, cnt, me FROM local_interactions
UNION ALL
SELECT object_id, kind, cnt, me FROM remote_reactions
UNION ALL
SELECT object_id, kind, cnt, me FROM replies
"#;

/// Batch interaction stats for a list of object ids (for timeline enrichment).
///
/// Objects without any interaction keep all-zero stats; an execution or
/// required-column decode failure is an error, never a zero.
pub async fn interaction_stats_for_objects(
    db: &impl ConnectionTrait,
    user_id: i32,
    object_ids: &[String],
) -> Result<std::collections::HashMap<String, InteractionStats>, String> {
    use std::collections::HashMap;
    let mut map: HashMap<String, InteractionStats> = object_ids
        .iter()
        .map(|oid| (oid.clone(), InteractionStats::default()))
        .collect();
    if object_ids.is_empty() {
        return Ok(map);
    }

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            INTERACTION_STATS_SQL,
            [object_ids.to_vec().into(), user_id.into()],
        ))
        .await
        .map_err(|e| {
            tracing::error!("DB error: {}", e);
            "Database error".to_string()
        })?;

    let decode = |e: sea_orm::DbErr| {
        tracing::error!("interaction stats decode error: {}", e);
        "Database error".to_string()
    };
    for r in rows {
        let oid: String = r.try_get("", "object_id").map_err(decode)?;
        let kind: String = r.try_get("", "kind").map_err(decode)?;
        let cnt: i64 = r.try_get("", "cnt").map_err(decode)?;
        let me: bool = r.try_get("", "me").map_err(decode)?;
        let Some(stats) = map.get_mut(&oid) else {
            continue;
        };
        match kind.as_str() {
            "like" => {
                stats.like_count += cnt;
                stats.liked_by_me |= me;
            }
            "bookmark" => {
                stats.bookmark_count += cnt;
                stats.bookmarked_by_me |= me;
            }
            "announce" => {
                stats.announce_count += cnt;
                stats.announced_by_me |= me;
            }
            "reply" => stats.reply_count += cnt,
            _ => {}
        }
    }

    Ok(map)
}

#[derive(Debug, Default, Clone)]
pub struct InteractionStats {
    pub liked_by_me: bool,
    pub bookmarked_by_me: bool,
    pub announced_by_me: bool,
    pub like_count: i64,
    pub bookmark_count: i64,
    pub announce_count: i64,
    pub reply_count: i64,
}

async fn stats_for_one(
    db: &DatabaseConnection,
    user_id: i32,
    object_id: &str,
) -> Result<InteractionStats, (StatusCode, Json<serde_json::Value>)> {
    let map = interaction_stats_for_objects(db, user_id, &[object_id.to_string()])
        .await
        .map_err(|_| db_err("Database error"))?;
    Ok(map.get(object_id).cloned().unwrap_or_default())
}

// Like

/// POST /api/federation/like
pub async fn like_object(
    user_id: i32,
    username: &str,
    db: &DatabaseConnection,
    object_id_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;
    let base_url = get_base_url().await;
    let local_actor = actor_url(&base_url, username);
    let activity_id = generate_activity_id(&base_url);

    // Idempotent insert
    // 点赞行与 Like 活动同一事务：活动写失败时点赞也不落库，重试不会被
    // 「已点赞」短路成永远没有活动。
    let txn = db.begin().await.map_err(db_err)?;
    let inserted = txn
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"INSERT INTO federation_object_interactions
                   (user_id, object_id, kind, activity_id, created_at)
               VALUES ($1, $2, 'like', $3, $4::timestamptz)
               ON CONFLICT (user_id, object_id, kind) DO NOTHING"#,
            [
                user_id.into(),
                object_id.clone().into(),
                activity_id.clone().into(),
                crate::clock::now().into(),
            ],
        ))
        .await
        .map_err(db_err)?;

    if inserted.rows_affected() == 0 {
        // Already liked — return current state without new activity
        txn.rollback().await.map_err(db_err)?;
        let st = stats_for_one(db, user_id, &object_id).await?;
        return Ok(InteractionResponse {
            success: true,
            object_id,
            kind: "like".into(),
            activity_id: None,
            liked_by_me: Some(true),
            bookmarked_by_me: Some(st.bookmarked_by_me),
            announced_by_me: Some(st.announced_by_me),
            like_count: Some(st.like_count),
            bookmark_count: Some(st.bookmark_count),
            announce_count: Some(st.announce_count),
            reply_count: Some(st.reply_count),
        });
    }

    let like_json = json!({
        "@context": build_ap_context(),
        "type": "Like",
        "id": &activity_id,
        "actor": &local_actor,
        "object": &object_id,
        "published": now_iso8601(),
        "to": [AP_PUBLIC],
    });

    let act_db_id = crate::federation::types::insert_local_activity(
        &txn,
        user_id,
        &activity_id,
        "Like",
        Some("Note"),
        like_json.clone(),
    )
    .await
    .map_err(db_err)?;
    txn.commit().await.map_err(db_err)?;
    // Like 只投原作者，不进粉丝的首页。
    deliver_to_object_author(db, act_db_id, &object_id).await;

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "like".into(),
        activity_id: Some(activity_id),
        liked_by_me: Some(true),
        bookmarked_by_me: Some(st.bookmarked_by_me),
        announced_by_me: Some(st.announced_by_me),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

/// POST /api/federation/unlike
pub async fn unlike_object(
    user_id: i32,
    username: &str,
    db: &DatabaseConnection,
    object_id_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;
    let base_url = get_base_url().await;
    let local_actor = actor_url(&base_url, username);

    // 删点赞与写 Undo 同一事务；DELETE … RETURNING 让并发的两次取消只有
    // 一次拿到原 Like id，不会发两条 Undo。
    let txn = db.begin().await.map_err(db_err)?;
    let row = txn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"DELETE FROM federation_object_interactions
               WHERE user_id = $1 AND object_id = $2 AND kind = 'like'
               RETURNING activity_id"#,
            [user_id.into(), object_id.clone().into()],
        ))
        .await
        .map_err(db_err)?;

    let original_like_id: Option<String> = row.and_then(|r| {
        r.try_get::<Option<String>>("", "activity_id")
            .ok()
            .flatten()
    });

    let mut undo = None;
    if let Some(like_id) = original_like_id.filter(|s| !s.is_empty()) {
        let undo_id = generate_activity_id(&base_url);
        let undo_json = json!({
            "@context": build_ap_context(),
            "type": "Undo",
            "id": &undo_id,
            "actor": &local_actor,
            "object": {
                "type": "Like",
                "id": &like_id,
                "actor": &local_actor,
                "object": &object_id,
            },
            "published": now_iso8601(),
        });

        let act_db_id = crate::federation::types::insert_local_activity(
            &txn,
            user_id,
            &undo_id,
            "Undo",
            None,
            undo_json,
        )
        .await
        .map_err(db_err)?;
        undo = Some(act_db_id);
    }
    txn.commit().await.map_err(db_err)?;

    // 与 Like 对称：只投原作者。粉丝从没收到过这个 Like，给他们发
    // Undo(Like) 只是空转（远端按 remote_actor_id 删不到任何行）。
    if let Some(act_db_id) = undo {
        deliver_to_object_author(db, act_db_id, &object_id).await;
    }

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "like".into(),
        activity_id: None,
        liked_by_me: Some(false),
        bookmarked_by_me: Some(st.bookmarked_by_me),
        announced_by_me: Some(st.announced_by_me),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

// Bookmark (local-first)

/// POST /api/federation/bookmark
pub async fn bookmark_object(
    user_id: i32,
    db: &DatabaseConnection,
    object_id_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;

    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"INSERT INTO federation_object_interactions
               (user_id, object_id, kind, created_at)
           VALUES ($1, $2, 'bookmark', $3::timestamptz)
           ON CONFLICT (user_id, object_id, kind) DO NOTHING"#,
        [
            user_id.into(),
            object_id.clone().into(),
            crate::clock::now().into(),
        ],
    ))
    .await
    .map_err(db_err)?;

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "bookmark".into(),
        activity_id: None,
        liked_by_me: Some(st.liked_by_me),
        bookmarked_by_me: Some(true),
        announced_by_me: Some(st.announced_by_me),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

/// POST /api/federation/unbookmark
pub async fn unbookmark_object(
    user_id: i32,
    db: &DatabaseConnection,
    object_id_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;

    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"DELETE FROM federation_object_interactions
           WHERE user_id = $1 AND object_id = $2 AND kind = 'bookmark'"#,
        [user_id.into(), object_id.clone().into()],
    ))
    .await
    .map_err(db_err)?;

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "bookmark".into(),
        activity_id: None,
        liked_by_me: Some(st.liked_by_me),
        bookmarked_by_me: Some(false),
        announced_by_me: Some(st.announced_by_me),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

/// GET /api/federation/bookmarks
pub async fn list_bookmarks(
    user_id: i32,
    db: &DatabaseConnection,
) -> Result<BookmarkListResponse, (StatusCode, Json<serde_json::Value>)> {
    let base_url = get_base_url().await;
    let base = base_url.trim_end_matches('/');
    let local_domain = extract_domain(&base_url).unwrap_or_default();

    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            // content_json columns are `json`; activity object_json extracts are `jsonb`.
            // COALESCE requires matching types — cast the timeline branch to jsonb.
            // One LATERAL read of the caller's latest timeline row per bookmark
            // (received_at DESC, id DESC: every column from the same row). The
            // Create fallback runs only when that row has no content; json
            // timeline content is cast to jsonb to match it.
            r#"WITH bookmarks AS (
                   SELECT object_id, created_at, user_id
                   FROM federation_object_interactions
                   WHERE user_id = $1 AND kind = 'bookmark'
                   ORDER BY created_at DESC
                   LIMIT 100
               )
               SELECT b.object_id, b.created_at,
                      COALESCE(
                        t.content_json::jsonb,
                        (
                          SELECT CASE
                                   WHEN a.object_json::jsonb ? 'object'
                                        AND jsonb_typeof(a.object_json::jsonb->'object') = 'object'
                                     THEN a.object_json::jsonb->'object'
                                   ELSE a.object_json::jsonb
                                 END
                          FROM federation_activities a
                          WHERE a.activity_type = 'Create'
                            AND (
                              a.object_json #>> '{object,id}' = b.object_id
                              OR a.object_json ->> 'id' = b.object_id
                            )
                          ORDER BY a.published_at DESC NULLS LAST LIMIT 1
                        )
                      ) AS content_json,
                      t.activity_id, t.activity_type, t.object_type, t.content_preview
               FROM bookmarks b
               LEFT JOIN LATERAL (
                   SELECT tl.content_json, tl.activity_id, tl.activity_type,
                          tl.object_type, tl.content_preview
                   FROM federation_timeline tl
                   WHERE tl.user_id = b.user_id
                     AND (
                       tl.content_json->>'id' = b.object_id
                       OR tl.content_json #>> '{object,id}' = b.object_id
                     )
                   ORDER BY tl.received_at DESC, tl.id DESC
                   LIMIT 1
               ) t ON true
               ORDER BY b.created_at DESC"#,
            [user_id.into()],
        ))
        .await
        .map_err(db_err)?;

    let mut items = Vec::new();
    let mut object_ids = Vec::new();
    for r in &rows {
        let object_id: String = r.try_get("", "object_id").map_err(db_err)?;
        object_ids.push(object_id.clone());
        let created_at = r
            .try_get::<chrono::DateTime<chrono::FixedOffset>>("", "created_at")
            .ok()
            .map(|t| t.to_rfc3339());
        let content_json = r
            .try_get::<Option<serde_json::Value>>("", "content_json")
            .ok()
            .flatten();
        let preview = r
            .try_get::<Option<String>>("", "content_preview")
            .ok()
            .flatten()
            .or_else(|| {
                content_json.as_ref().and_then(|cj| {
                    cj.pointer("/source/content")
                        .and_then(|v| v.as_str())
                        .or_else(|| cj.get("content").and_then(|v| v.as_str()))
                        .or_else(|| cj.get("summary").and_then(|v| v.as_str()))
                        .map(|s| s.chars().take(200).collect())
                })
            });

        // Best-effort actor from attributedTo
        let attributed = content_json
            .as_ref()
            .and_then(|cj| {
                cj.get("attributedTo")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();
        let actor = if !attributed.is_empty() {
            let uname = attributed
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let domain = extract_domain(&attributed).unwrap_or_else(|| local_domain.clone());
            json!({
                "actor_url": attributed,
                "username": uname,
                "domain": domain,
                "display_name": uname,
            })
        } else {
            json!({
                "actor_url": "",
                "username": "",
                "domain": local_domain,
            })
        };

        items.push(json!({
            "object_id": object_id,
            "activity_id": r.try_get::<Option<String>>("", "activity_id").ok().flatten()
                .unwrap_or_else(|| format!("bookmark:{}", object_ids.last().unwrap_or(&String::new()))),
            "activity_type": r.try_get::<Option<String>>("", "activity_type").ok().flatten()
                .or(Some("Create".into())),
            "object_type": r.try_get::<Option<String>>("", "object_type").ok().flatten()
                .or(Some("Note".into())),
            "content_preview": preview,
            "content_json": content_json,
            "is_read": true,
            "is_bookmarked": true,
            "bookmarked_by_me": true,
            "created_at": created_at.clone(),
            "received_at": created_at,
            "actor": actor,
            "base_hint": base,
        }));
    }

    // Enrich counts
    let stats_map = interaction_stats_for_objects(db, user_id, &object_ids)
        .await
        .map_err(db_err)?;
    for item in &mut items {
        if let Some(oid) = item.get("object_id").and_then(|v| v.as_str()) {
            if let Some(st) = stats_map.get(oid) {
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("liked_by_me".into(), json!(st.liked_by_me));
                    obj.insert("bookmarked_by_me".into(), json!(true));
                    obj.insert("announced_by_me".into(), json!(st.announced_by_me));
                    obj.insert("like_count".into(), json!(st.like_count));
                    obj.insert("bookmark_count".into(), json!(st.bookmark_count));
                    obj.insert("announce_count".into(), json!(st.announce_count));
                    obj.insert("reply_count".into(), json!(st.reply_count));
                }
            }
        }
    }

    let total = items.len();
    Ok(BookmarkListResponse { items, total })
}

// Announce (quote-repost)

fn escape_html_lite(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Max nested quote depth embedded into a repost card (root + chain).
const MAX_QUOTE_NEST_DEPTH: usize = 3;

/// Plain text from an AP object for quote cards.
/// Quote-card body cap (`chars().take`, Unicode scalars).
const QUOTE_BODY_CHAR_LIMIT: usize = 8000;

fn plain_preview_from_object(obj: &serde_json::Value) -> String {
    obj.pointer("/source/content")
        .and_then(|v| v.as_str())
        .or_else(|| obj.get("content_preview").and_then(|v| v.as_str()))
        .or_else(|| obj.get("content").and_then(|v| v.as_str()))
        .or_else(|| obj.get("summary").and_then(|v| v.as_str()))
        .or_else(|| obj.get("name").and_then(|v| v.as_str()))
        .map(|s| {
            let plain = s
                .replace("<br>", "\n")
                .replace("<br/>", "\n")
                .replace("<br />", "\n");
            let mut out = String::new();
            let mut in_tag = false;
            for c in plain.chars() {
                match c {
                    '<' => in_tag = true,
                    '>' => in_tag = false,
                    _ if !in_tag => out.push(c),
                    _ => {}
                }
            }
            out.chars().take(QUOTE_BODY_CHAR_LIMIT).collect::<String>()
        })
        .unwrap_or_default()
}

fn is_repost_object(obj: &serde_json::Value) -> bool {
    obj.get("mfp:kind")
        .and_then(|v| v.as_str())
        .map(|s| s == "repost")
        .unwrap_or(false)
        || obj
            .get("mfp:contentType")
            .and_then(|v| v.as_str())
            .map(|s| s == "repost")
            .unwrap_or(false)
}

/// Slim preview of the quoted object for local timeline / UI cards.
///
/// Nested quote-reposts are preserved up to [`MAX_QUOTE_NEST_DEPTH`] levels so
/// re-quoting a repost embeds the chain (each level's commentary + author),
/// not only a bare id pointer to the intermediate post.
fn slim_quoted_object(obj: &serde_json::Value) -> serde_json::Value {
    slim_quoted_object_depth(obj, 0)
}

fn slim_quoted_object_depth(obj: &serde_json::Value, depth: usize) -> serde_json::Value {
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let attributed = obj.get("attributedTo").cloned().unwrap_or(json!(null));
    let preview = plain_preview_from_object(obj);
    let kind_repost = is_repost_object(obj);

    // Embed full-ish body so quote cards can render completely and open a detail
    // view without requiring the viewer to follow the original author.
    let mut slim = json!({
        "id": id,
        "type": obj.get("type").cloned().unwrap_or(json!("Note")),
        "attributedTo": attributed,
        "content_preview": preview,
        "content": preview,
        "name": obj.get("name").cloned().unwrap_or(json!(null)),
        "summary": obj.get("summary").cloned().unwrap_or(json!(null)),
        "published": obj.get("published").cloned().unwrap_or(json!(null)),
        "url": obj.get("url").cloned().unwrap_or(json!(null)),
    });
    if let Some(src) = obj.get("source").cloned() {
        slim["source"] = src;
    } else if !preview.is_empty() {
        slim["source"] = json!({
            "content": preview,
            "mediaType": "text/plain",
        });
    }
    // Preserve media so quote blocks are not text-only stubs.
    if let Some(att) = obj
        .get("attachment")
        .or_else(|| obj.get("attachments"))
        .cloned()
    {
        slim["attachment"] = att;
    }

    if kind_repost {
        slim["mfp:kind"] = json!("repost");
        slim["mfp:contentType"] = json!("repost");
    }

    // Preserve existing nested quote chain (depth-limited).
    if depth < MAX_QUOTE_NEST_DEPTH {
        if let Some(inner) = obj
            .get("mfp:quotedObject")
            .filter(|v| v.is_object())
            .cloned()
            .or_else(|| {
                obj.get("mfp:quotedObject")
                    .and_then(|v| v.as_object())
                    .map(|o| json!(o))
            })
        {
            slim["mfp:quotedObject"] = slim_quoted_object_depth(&inner, depth + 1);
        } else if let Some(inner_id) = obj
            .get("mfp:quotedObjectId")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("quoteUrl").and_then(|v| v.as_str()))
            .or_else(|| obj.get("inReplyTo").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
        {
            // Intermediate repost without embedded body — keep id so UI can label it.
            slim["mfp:quotedObjectId"] = json!(inner_id);
        }
        if let Some(qid) = obj.get("mfp:quotedObjectId").and_then(|v| v.as_str()) {
            slim["mfp:quotedObjectId"] = json!(qid);
        }
        if let Some(root) = obj.get("mfp:rootQuotedObjectId").and_then(|v| v.as_str()) {
            slim["mfp:rootQuotedObjectId"] = json!(root);
        }
    } else {
        // Cap: point at deepest known root id without further expansion.
        if let Some(root) = obj
            .get("mfp:rootQuotedObjectId")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("mfp:quotedObjectId").and_then(|v| v.as_str()))
            .or_else(|| obj.get("quoteUrl").and_then(|v| v.as_str()))
        {
            slim["mfp:rootQuotedObjectId"] = json!(root);
            slim["mfp:quoteTruncated"] = json!(true);
        }
    }

    slim
}

/// Resolve root original id when quoting a (possibly nested) repost.
fn root_quoted_object_id(obj: Option<&serde_json::Value>, fallback_id: &str) -> String {
    let Some(obj) = obj else {
        return fallback_id.to_string();
    };
    if let Some(root) = obj.get("mfp:rootQuotedObjectId").and_then(|v| v.as_str()) {
        if !root.is_empty() {
            return root.to_string();
        }
    }
    // Walk embedded chain to the innermost id.
    let mut cur = obj;
    let mut guard = 0;
    while guard < MAX_QUOTE_NEST_DEPTH + 2 {
        if let Some(inner) = cur.get("mfp:quotedObject").filter(|v| v.is_object()) {
            cur = inner;
            guard += 1;
            continue;
        }
        break;
    }
    if is_repost_object(obj) {
        if let Some(qid) = cur
            .get("mfp:quotedObjectId")
            .and_then(|v| v.as_str())
            .or_else(|| cur.get("id").and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
        {
            // If we only have the intermediate, prefer explicit quotedObjectId on outer.
            if let Some(outer_q) = obj.get("mfp:quotedObjectId").and_then(|v| v.as_str()) {
                if cur.get("mfp:quotedObject").is_none() {
                    return outer_q.to_string();
                }
            }
            return qid.to_string();
        }
    }
    obj.get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(fallback_id)
        .to_string()
}

/// POST /api/federation/announce
///
/// Quote-repost: requires non-empty `content` commentary. Stores a Create Note
/// with `inReplyTo` / `quoteUrl` pointing at the original object, fans out as
/// Create, records `kind=announce` for local counts, and inserts into
/// `federation_published_content` so reposts appear under 已发布.
pub async fn announce_object(
    user_id: i32,
    username: &str,
    db: &DatabaseConnection,
    object_id_raw: &str,
    content_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;
    let content = content_raw.trim();
    if content.is_empty() {
        return Err(bad_request("content required for repost"));
    }
    if content.chars().count() > 10_000 {
        return Err(bad_request("content too long (max 10000 chars)"));
    }

    let base_url = get_base_url().await;
    let local_actor = actor_url(&base_url, username);
    let activity_id = generate_activity_id(&base_url);
    let note_content_id = format!("repost_{}", uuid::Uuid::new_v4());
    let note_id = format!(
        "{}/notes/{}",
        base_url.trim_end_matches('/'),
        note_content_id
    );

    // 转发标记、Create 活动、已发布行、作者时间线与远端投递行同一事务：
    // 任何一步失败都整体回滚，重试不会被「已转发」短路成一条没人收到的转发。
    let txn = db.begin().await.map_err(db_err)?;
    let inserted = txn
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"INSERT INTO federation_object_interactions
                   (user_id, object_id, kind, activity_id, created_at)
               VALUES ($1, $2, 'announce', $3, $4::timestamptz)
               ON CONFLICT (user_id, object_id, kind) DO NOTHING"#,
            [
                user_id.into(),
                object_id.clone().into(),
                activity_id.clone().into(),
                crate::clock::now().into(),
            ],
        ))
        .await
        .map_err(db_err)?;

    if inserted.rows_affected() == 0 {
        txn.rollback().await.map_err(db_err)?;
        let st = stats_for_one(db, user_id, &object_id).await?;
        return Ok(InteractionResponse {
            success: true,
            object_id,
            kind: "announce".into(),
            activity_id: None,
            liked_by_me: Some(st.liked_by_me),
            bookmarked_by_me: Some(st.bookmarked_by_me),
            announced_by_me: Some(true),
            like_count: Some(st.like_count),
            bookmark_count: Some(st.bookmark_count),
            announce_count: Some(st.announce_count),
            reply_count: Some(st.reply_count),
        });
    }

    // Embed a *copy* of the quoted post (slim + nested chain), not a live pointer-only ref.
    // Re-quoting a repost nests the intermediate commentary under mfp:quotedObject.
    let object_value = resolve_local_object(db, &object_id).await;
    let quoted_slim = object_value
        .as_ref()
        .map(slim_quoted_object)
        .unwrap_or_else(|| json!({ "id": object_id.clone(), "type": "Note" }));
    let root_id = root_quoted_object_id(object_value.as_ref(), &object_id);
    let quote_depth = object_value
        .as_ref()
        .and_then(|o| o.get("mfp:quoteDepth").and_then(|v| v.as_u64()))
        .map(|d| d.saturating_add(1))
        .unwrap_or_else(|| {
            if object_value.as_ref().map(is_repost_object).unwrap_or(false) {
                1
            } else {
                0
            }
        })
        .min(MAX_QUOTE_NEST_DEPTH as u64);

    let content_html = format!("<p>{}</p>", escape_html_lite(content));
    let published = now_iso8601();

    let mut note = json!({
        "type": "Note",
        "id": &note_id,
        "attributedTo": &local_actor,
        "content": content_html,
        "source": {
            "content": content,
            "mediaType": "text/plain",
        },
        "mediaType": "text/html",
        "published": &published,
        "to": [AP_PUBLIC],
        // Quote the immediate parent (may itself be a repost); root is tracked separately.
        "inReplyTo": &object_id,
        "quoteUrl": &object_id,
        "mfp:kind": "repost",
        "mfp:contentType": "repost",
        "mfp:contentId": &note_content_id,
        "mfp:quotedObjectId": &object_id,
        "mfp:rootQuotedObjectId": &root_id,
        "mfp:quoteDepth": quote_depth,
        "mfp:quotedObject": quoted_slim,
        "attachment": [],
    });
    // Keep a plain content_preview for timeline list UIs (commentary only — not the quote body).
    // 与时间线行的 content_preview 同一个构建器：`source.content` 就是评论本身。
    note["content_preview"] = json!(content::preview_from_ap_object(&note));

    let create_json = json!({
        "@context": build_context(),
        "type": "Create",
        "id": &activity_id,
        "actor": &local_actor,
        "published": &published,
        "to": [AP_PUBLIC],
        "object": note,
    });

    let act_db_id = crate::federation::types::insert_local_activity(
        &txn,
        user_id,
        &activity_id,
        "Create",
        Some("repost"),
        create_json.clone(),
    )
    .await
    .map_err(db_err)?;

    // Surface under 已发布 (content_type=repost; list_published includes it).
    // 事务里不能吞错：一条语句失败整个事务就作废，后面的写入只会跟着失败。
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"INSERT INTO federation_published_content
               (user_id, content_type, content_id, activity_id, visibility, published_at)
           VALUES ($1, 'repost', $2, $3, 'public', $4::timestamptz)
           ON CONFLICT (content_type, content_id) DO NOTHING"#,
        [
            user_id.into(),
            note_content_id.clone().into(),
            activity_id.clone().into(),
            crate::clock::now().into(),
        ],
    ))
    .await
    .map_err(db_err)?;

    // Author timeline: show the quote-repost as a Create Note (user's commentary).
    // 与普通发布同一个插行函数，预览走共用构建器。
    content::insert_author_timeline(
        &txn,
        user_id,
        &activity_id,
        "Create",
        "repost",
        &create_json,
    )
    .await?;

    // 远端粉丝的投递行随转发一起提交；坏粉丝只跳过自己。
    let staged = content::stage_follower_fan_out(&txn, &base_url, user_id, act_db_id)
        .await
        .map_err(db_err)?;
    txn.commit().await.map_err(db_err)?;

    // 提交后：同实例粉丝进程内投递、通知原作者，都逐个尽力而为。
    content::deliver_to_local_followers(db, &staged.local_followers, &create_json).await;
    deliver_to_object_author(db, act_db_id, &object_id).await;

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "announce".into(),
        activity_id: Some(activity_id),
        liked_by_me: Some(st.liked_by_me),
        bookmarked_by_me: Some(st.bookmarked_by_me),
        announced_by_me: Some(true),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

/// POST /api/federation/unannounce — undo quote-repost
///
/// 与从「已发布」撤回转发是同一件事，都交给 [`withdraw_repost`]。
pub async fn unannounce_object(
    user_id: i32,
    username: &str,
    db: &DatabaseConnection,
    object_id_raw: &str,
) -> Result<InteractionResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id_raw)?;
    let base_url = get_base_url().await;

    // 这里只按对象查出转发的活动 id，不加锁：删除由 withdraw_repost 按固定顺序
    // 加锁完成，与撤回发布并发时不会互相等成死锁。
    let txn = db.begin().await.map_err(db_err)?;
    let marker = txn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT activity_id FROM federation_object_interactions
               WHERE user_id = $1 AND object_id = $2 AND kind = 'announce'"#,
            [user_id.into(), object_id.clone().into()],
        ))
        .await
        .map_err(db_err)?;
    let repost_activity_id: Option<String> = marker
        .and_then(|r| {
            r.try_get::<Option<String>>("", "activity_id")
                .ok()
                .flatten()
        })
        .filter(|s| !s.is_empty());

    let withdrawn = match repost_activity_id {
        Some(activity_id) => withdraw_repost(&txn, &base_url, user_id, username, &activity_id)
            .await
            .map_err(db_err)?,
        None => {
            // 没记活动 id 的历史标记：没有可撤回的活动，只删标记。
            txn.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                r#"DELETE FROM federation_object_interactions
                   WHERE user_id = $1 AND object_id = $2 AND kind = 'announce'
                     AND COALESCE(activity_id, '') = ''"#,
                [user_id.into(), object_id.clone().into()],
            ))
            .await
            .map_err(db_err)?;
            None
        }
    };
    txn.commit().await.map_err(db_err)?;

    if let Some(withdrawn) = withdrawn {
        deliver_withdrawn_repost(db, withdrawn).await;
    }

    let st = stats_for_one(db, user_id, &object_id).await?;
    Ok(InteractionResponse {
        success: true,
        object_id,
        kind: "announce".into(),
        activity_id: None,
        liked_by_me: Some(st.liked_by_me),
        bookmarked_by_me: Some(st.bookmarked_by_me),
        announced_by_me: Some(false),
        like_count: Some(st.like_count),
        bookmark_count: Some(st.bookmark_count),
        announce_count: Some(st.announce_count),
        reply_count: Some(st.reply_count),
    })
}

/// 一次撤回转发在事务提交之后还要做的投递。
pub(crate) struct WithdrawnRepost {
    /// 撤回活动的 id：Delete，历史上的纯 Announce 为 Undo。
    pub activity_id: String,
    activity_db_id: i32,
    activity_json: serde_json::Value,
    local_followers: Vec<String>,
    /// 被转发的对象，撤回要同样通知它的作者。
    quoted_object_id: Option<String>,
}

/// 撤回一条转发。「已转发」只有一个事实，取消转发与从「已发布」撤回都走这里。
///
/// 一条转发落在三处：转发标记（「已转发」状态与计数）、已发布行（「已发布」
/// 列表）、作者与同实例粉丝的时间线行。在调用方事务里一起删掉，只写一条撤回
/// 活动并排队远端粉丝投递；其中某处已经不在（修复之前留下的半撤回状态）照样
/// 清掉其余的。标记与已发布行都已不在：别人先撤回了，返回 `None`，不再写活动。
///
/// 加锁顺序固定为先已发布行、后标记，与撤回发布先锁已发布行一致。
pub(crate) async fn withdraw_repost(
    txn: &impl ConnectionTrait,
    base_url: &str,
    user_id: i32,
    username: &str,
    activity_id: &str,
) -> Result<Option<WithdrawnRepost>, sea_orm::DbErr> {
    let published = txn
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"DELETE FROM federation_published_content
               WHERE user_id = $1 AND activity_id = $2 AND content_type = $3
               RETURNING id"#,
            [
                user_id.into(),
                activity_id.into(),
                content::REPOST_CONTENT_TYPE.into(),
            ],
        ))
        .await?;
    let marker = txn
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"DELETE FROM federation_object_interactions
               WHERE user_id = $1 AND kind = 'announce' AND activity_id = $2
               RETURNING object_id"#,
            [user_id.into(), activity_id.into()],
        ))
        .await?;
    if published.is_empty() && marker.is_empty() {
        return Ok(None);
    }

    // 作者与同实例粉丝的时间线行
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "DELETE FROM federation_timeline WHERE activity_id = $1",
        [activity_id.into()],
    ))
    .await?;

    // 原活动决定撤回的形态：转发（Create Note）发 Delete，历史纯 Announce 发 Undo。
    let orig_act = txn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT activity_type, object_json FROM federation_activities
               WHERE activity_id = $1 AND user_id = $2 LIMIT 1"#,
            [activity_id.into(), user_id.into()],
        ))
        .await?;
    let (act_type, object_json): (String, Option<serde_json::Value>) = match orig_act {
        Some(r) => (
            r.try_get::<String>("", "activity_type")
                .unwrap_or_else(|_| "Announce".into()),
            r.try_get::<Option<serde_json::Value>>("", "object_json")
                .ok()
                .flatten(),
        ),
        None => ("Announce".into(), None),
    };

    let quoted_object_id = marker
        .first()
        .and_then(|r| r.try_get::<String>("", "object_id").ok())
        .or_else(|| {
            let obj = object_json.as_ref()?.get("object")?;
            obj.as_str()
                .or_else(|| obj.get("mfp:quotedObjectId").and_then(|v| v.as_str()))
                .or_else(|| obj.get("quoteUrl").and_then(|v| v.as_str()))
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty());

    let local_actor = actor_url(base_url, username);
    let undo_id = generate_activity_id(base_url);
    let undo_json = if act_type == "Create" {
        // 转发的 Note：Delete 它，寻址与原 Create 一致（只有 Public）。
        let note_id = object_json
            .as_ref()
            .and_then(|v| v.pointer("/object/id"))
            .and_then(|v| v.as_str())
            .unwrap_or(activity_id)
            .to_string();
        json!({
            "@context": build_ap_context(),
            "type": "Delete",
            "id": &undo_id,
            "actor": &local_actor,
            "object": &note_id,
            "published": now_iso8601(),
            "to": [AP_PUBLIC],
        })
    } else {
        // Announce：Undo 包一层 Announce
        json!({
            "@context": build_ap_context(),
            "type": "Undo",
            "id": &undo_id,
            "actor": &local_actor,
            "object": {
                "type": "Announce",
                "id": activity_id,
                "actor": &local_actor,
                "object": quoted_object_id.as_deref(),
            },
            "published": now_iso8601(),
        })
    };
    let undo_type = undo_json
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("Undo");

    let activity_db_id = crate::federation::types::insert_local_activity(
        txn,
        user_id,
        &undo_id,
        undo_type,
        Some(content::REPOST_CONTENT_TYPE),
        undo_json.clone(),
    )
    .await?;
    let staged = content::stage_follower_fan_out(txn, base_url, user_id, activity_db_id).await?;
    Ok(Some(WithdrawnRepost {
        activity_id: undo_id,
        activity_db_id,
        activity_json: undo_json,
        local_followers: staged.local_followers,
        quoted_object_id,
    }))
}

/// 提交之后：同实例粉丝进程内投递、通知被转发对象的作者，都逐个尽力而为。
pub(crate) async fn deliver_withdrawn_repost(db: &DatabaseConnection, withdrawn: WithdrawnRepost) {
    content::deliver_to_local_followers(db, &withdrawn.local_followers, &withdrawn.activity_json)
        .await;
    if let Some(object_id) = withdrawn.quoted_object_id.as_deref() {
        deliver_to_object_author(db, withdrawn.activity_db_id, object_id).await;
    }
}

// Delivery helpers

/// Best-effort: deliver activity to the object's attributedTo inbox.
async fn deliver_to_object_author(
    db: &DatabaseConnection,
    activity_db_id: i32,
    object_id: &str,
) {
    let Some(author) = resolve_object_author(db, object_id).await else {
        return;
    };

    let base_url = get_base_url().await;
    // Same-instance author: nothing extra needed for counts (local interactions already set).
    // Still skip HTTP delivery queue for local.
    if local_username_from_actor_url(&base_url, &author).is_some() {
        return;
    }

    // Remote author: look up inbox
    let inbox_row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT inbox_url, domain FROM federation_remote_actors WHERE actor_url = $1",
            [author.clone().into()],
        ))
        .await
        .ok()
        .flatten();

    let (inbox, domain) = if let Some(row) = inbox_row {
        let inbox: String = row.try_get("", "inbox_url").unwrap_or_default();
        let domain: String = row.try_get("", "domain").unwrap_or_default();
        (inbox, domain)
    } else {
        // No inbox row: `{author}/inbox`.
        let domain = extract_domain(&author).unwrap_or_default();
        let inbox = format!("{}/inbox", author.trim_end_matches('/'));
        (inbox, domain)
    };

    if inbox.is_empty() {
        return;
    }

    // Avoid double-queue if author is already a follower (fan_out already queued)
    let _ = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            // 去重交给 (activity_id, target_inbox) 唯一索引。
            r#"INSERT INTO federation_delivery_queue
                   (activity_id, target_inbox, target_domain, status, created_at)
               VALUES ($1, $2, $3, 'pending', $4::timestamptz)
               ON CONFLICT (activity_id, target_inbox) DO NOTHING"#,
            [
                activity_db_id.into(),
                inbox.into(),
                domain.into(),
                crate::clock::now().into(),
            ],
        ))
        .await;
}

// Inbound handling

/// Inbound Like: activity already stored; do not insert timeline.
/// Call after federation_activities insert.
pub async fn handle_inbound_like(
    _db: &impl ConnectionTrait,
    _local_user_id: i32,
    actor_url_str: &str,
    activity: &serde_json::Value,
) {
    let object_id = extract_object_id(&activity["object"]).unwrap_or_default();
    tracing::debug!("👍 Inbound Like from {} on {}", actor_url_str, object_id);
    // Counts derived from federation_activities (is_local=false).
}

/// Undo Like / Announce from remote.
///
/// `undo_actor_url` 是本次请求 HTTP Signature 验证过的 Actor。所有删除都必须
/// 通过 `remote_actor_id` 绑定到它 —— 否则任何远端都能凭一个 activity id
/// 撤销别人的互动（记录被删掉，计数随之改变）。
pub async fn handle_inbound_undo_interaction(
    db: &impl ConnectionTrait,
    local_user_id: i32,
    undo_actor_url: &str,
    activity: &serde_json::Value,
) -> Result<(), String> {
    let inner = &activity["object"];
    let inner_type = inner["type"].as_str().unwrap_or("");
    let inner_id = inner["id"].as_str().unwrap_or("");

    if inner_id.is_empty() || undo_actor_url.is_empty() {
        return Ok(());
    }

    // 子查询取 Actor 内部 id；Actor 未知时子查询为 NULL，等值比较不成立 →
    // 一行都删不掉，正是我们要的 fail-closed。
    const OWNED_ACTIVITY: &str = "DELETE FROM federation_activities \
         WHERE activity_id = $1 AND is_local = false \
           AND remote_actor_id = (SELECT id FROM federation_remote_actors WHERE actor_url = $2)";

    match inner_type {
        "Like" => {
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                OWNED_ACTIVITY,
                [inner_id.into(), undo_actor_url.into()],
            ))
            .await
            .map_err(|e| e.to_string())?;
        }
        "Announce" => {
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM federation_timeline \
                 WHERE user_id = $1 AND activity_id = $2 \
                   AND remote_actor_id = (SELECT id FROM federation_remote_actors WHERE actor_url = $3)",
                [
                    local_user_id.into(),
                    inner_id.into(),
                    undo_actor_url.into(),
                ],
            ))
            .await
            .map_err(|e| e.to_string())?;
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                OWNED_ACTIVITY,
                [inner_id.into(), undo_actor_url.into()],
            ))
            .await
            .map_err(|e| e.to_string())?;
        }
        _ => {}
    }
    Ok(())
}

// Object detail (quote click-through)

/// Query for GET /api/federation/objects?id=
#[derive(Debug, Deserialize)]
pub struct GetObjectQuery {
    /// Canonical AP object id / URL.
    pub id: String,
}

/// Response for public object lookup (no follow required).
#[derive(Debug, Serialize)]
pub struct GetObjectResponse {
    pub success: bool,
    pub object_id: String,
    /// Resolved AP object (Note / Article / repost).
    pub object: serde_json::Value,
    /// Where the object was resolved from.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<serde_json::Value>,
}

fn object_is_public_addressed(obj: &serde_json::Value) -> bool {
    let public = AP_PUBLIC;
    let as_public = "as:Public";
    let check_arr = |v: Option<&serde_json::Value>| -> bool {
        match v {
            Some(serde_json::Value::Array(a)) => a.iter().any(|x| {
                x.as_str()
                    .map(|s| s == public || s == as_public || s.ends_with("#Public"))
                    .unwrap_or(false)
            }),
            Some(serde_json::Value::String(s)) => {
                s == public || s == as_public || s.ends_with("#Public")
            }
            _ => false,
        }
    };
    check_arr(obj.get("to")) || check_arr(obj.get("cc")) || check_arr(obj.get("audience"))
}

async fn fetch_remote_public_object(object_id: &str) -> Option<serde_json::Value> {
    if !object_id.starts_with("https://") && !object_id.starts_with("http://") {
        return None;
    }
    if crate::federation::types::is_internal_url(object_id) {
        return None;
    }
    let user_agent = format!(
        "Myriad/{} (+{})",
        env!("CARGO_PKG_VERSION"),
        get_base_url().await
    );
    let (url, client) = crate::services::outbound_security::build_public_http_client(
        object_id,
        std::time::Duration::from_secs(10),
        Some(&user_agent),
    )
    .await
    .ok()?;
    let resp = client
        .get(url)
        .header("Accept", AP_CONTENT_TYPE)
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = crate::services::outbound_security::read_limited_body(resp, 1024 * 1024)
        .await
        .ok()?;
    let json: serde_json::Value = serde_json::from_slice(&body).ok()?;
    // Unwrap Create envelope if present.
    let obj = if json
        .get("type")
        .and_then(|t| t.as_str())
        .map(|t| t == "Create" || t == "Update")
        .unwrap_or(false)
    {
        json.get("object").cloned().unwrap_or(json)
    } else {
        json
    };
    if !obj.is_object() {
        return None;
    }
    // Only return publicly addressed remote objects (no follow check).
    if !object_is_public_addressed(&obj) {
        // Some remotes omit to/cc; allow Note/Article/Page whose id matches the requested URL.
        let ty = obj.get("type").and_then(|t| t.as_str()).unwrap_or("");
        let id_ok = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim_end_matches('/') == object_id.trim_end_matches('/'))
            .unwrap_or(false);
        if !(id_ok && (ty == "Note" || ty == "Article" || ty == "Page")) {
            return None;
        }
    }
    Some(obj)
}

async fn actor_summary_for_object(
    db: &DatabaseConnection,
    obj: &serde_json::Value,
) -> Option<serde_json::Value> {
    let actor_url = obj
        .get("attributedTo")
        .and_then(|v| {
            if let Some(s) = v.as_str() {
                Some(s.to_string())
            } else {
                v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string())
            }
        })
        .filter(|s| !s.is_empty())?;
    if let Ok(Some(row)) = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT actor_url, username, domain, display_name, avatar_url, false AS is_local
               FROM federation_remote_actors WHERE actor_url = $1
               LIMIT 1"#,
            [actor_url.clone().into()],
        ))
        .await
    {
        return Some(json!({
            "actor_url": row.try_get::<String>("", "actor_url").ok().unwrap_or_else(|| actor_url.clone()),
            "username": row.try_get::<Option<String>>("", "username").ok().flatten(),
            "domain": row.try_get::<Option<String>>("", "domain").ok().flatten(),
            "display_name": row.try_get::<Option<String>>("", "display_name").ok().flatten(),
            "avatar_url": crate::services::signed_image::same_origin_image(
                row.try_get::<Option<String>>("", "avatar_url").ok().flatten(),
                &get_base_url().await,
            ),
            "is_local": false,
        }));
    }
    Some(json!({ "actor_url": actor_url }))
}

/// GET /api/federation/objects?id=
///
/// Resolve a public federated object for detail view (quote click-through).
/// Does **not** require following the author — local DB first, then remote
/// public fetch for http(s) object ids.
pub async fn get_object(
    _user_id: i32,
    db: &DatabaseConnection,
    object_id: &str,
) -> Result<GetObjectResponse, (StatusCode, Json<serde_json::Value>)> {
    let object_id = require_object_id(object_id)?;

    if let Some(obj) = resolve_local_object(db, &object_id).await {
        let actor = actor_summary_for_object(db, &obj).await;
        return Ok(GetObjectResponse {
            success: true,
            object_id: object_id.clone(),
            object: obj,
            source: "local".into(),
            actor,
        });
    }

    if let Some(obj) = fetch_remote_public_object(&object_id).await {
        let actor = actor_summary_for_object(db, &obj).await;
        return Ok(GetObjectResponse {
            success: true,
            object_id: object_id.clone(),
            object: obj,
            source: "remote".into(),
            actor,
        });
    }

    Err((
        StatusCode::NOT_FOUND,
        Json(json!({
            "error": "Object not found",
            "object_id": object_id,
        })),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Single-statement stats and the LATERAL bookmark list against a real
    /// schema: aggregated local rows, remote Like/Announce by stored target,
    /// replies without quote-reposts, real zeros, and a bookmark row whose
    /// fields all come from the same (latest, tie-broken) timeline row.
    #[tokio::test]
    async fn batch_stats_and_bookmark_list_against_real_schema() {
        let Some(fixture) = crate::federation::test_db::SchemaDb::new().await else {
            return;
        };
        let db = &fixture.db;
        let target = "https://remote.example/notes/1";
        let quiet = "https://remote.example/notes/quiet";
        db.execute_unprepared(&format!(
            r#"
            INSERT INTO users (id, username) VALUES (1, 'alice'), (2, 'bob'), (3, 'carol');
            INSERT INTO federation_object_interactions (user_id, object_id, kind, created_at) VALUES
                (1, '{target}', 'like', NOW()), (2, '{target}', 'like', NOW()),
                (3, '{target}', 'like', NOW()), (2, '{target}', 'bookmark', NOW()),
                (1, '{target}', 'bookmark', NOW() - INTERVAL '1 hour');
            INSERT INTO federation_activities (activity_id, activity_type, object_json, is_local, published_at) VALUES
                ('https://r/likes/1', 'Like', '"{target}"', false, NOW()),
                ('https://r/likes/2', 'Like', '{{"id": "{target}"}}', false, NOW()),
                ('{target}', 'Like', '"https://elsewhere/x"', false, NOW()),
                ('https://r/likes/local', 'Like', '"{target}"', true, NOW()),
                ('https://r/ann/1', 'Announce', '{{"id": "{target}", "type": "Note"}}', false, NOW()),
                ('https://r/c/1', 'Create', '{{"id": "https://r/n/2", "inReplyTo": "{target}"}}', false, NOW()),
                ('https://r/c/2', 'Create', '{{"id": "https://r/n/3", "inReplyTo": "{target}", "mfp:kind": "repost"}}', false, NOW());
            INSERT INTO federation_timeline
                (user_id, activity_id, activity_type, object_type, content_preview, content_json, received_at) VALUES
                (1, 'https://r/tl/old', 'Create', 'Note', 'old', '{{"id": "{target}", "content": "old"}}', '2026-01-01T00:00:00Z'),
                (1, 'https://r/tl/a', 'Create', 'Note', 'tie-a', '{{"id": "{target}", "content": "a"}}', '2026-02-01T00:00:00Z'),
                (1, 'https://r/tl/b', 'Announce', 'Article', 'tie-b', '{{"object": {{"id": "{target}", "content": "b"}}}}', '2026-02-01T00:00:00Z'),
                (2, 'https://r/tl/bob', 'Update', 'Page', 'bob', '{{"id": "{target}", "content": "bob"}}', '2026-03-01T00:00:00Z');
            "#
        ))
        .await
        .unwrap();

        let ids = vec![target.to_string(), quiet.to_string()];
        let stats = interaction_stats_for_objects(db, 1, &ids).await.unwrap();
        let st = &stats[target];
        assert_eq!(st.like_count, 3 + 2, "3 local + 2 remote Likes of the target");
        assert!(st.liked_by_me);
        assert_eq!(st.bookmark_count, 2);
        assert!(st.bookmarked_by_me);
        assert_eq!(st.announce_count, 1);
        assert!(!st.announced_by_me);
        assert_eq!(st.reply_count, 1, "quote-repost excluded");
        let zero = &stats[quiet];
        assert_eq!(
            (zero.like_count, zero.bookmark_count, zero.reply_count),
            (0, 0, 0)
        );
        assert!(!stats_for_one(db, 3, target).await.unwrap().bookmarked_by_me);

        let list = list_bookmarks(1, db).await.unwrap();
        assert_eq!(list.total, 1);
        let item = &list.items[0];
        // Tie on received_at → higher id (the later insert, 'b') wins for every field.
        assert_eq!(item["activity_id"], "https://r/tl/b");
        assert_eq!(item["activity_type"], "Announce");
        assert_eq!(item["object_type"], "Article");
        assert_eq!(item["content_preview"], "tie-b");
        assert_eq!(item["content_json"]["object"]["content"], "b");
        assert_eq!(item["like_count"], 5);

        // No timeline row for this user: falls back to the Create object.
        db.execute_unprepared(
            "INSERT INTO federation_object_interactions (user_id, object_id, kind, created_at) \
             VALUES (3, 'https://r/n/2', 'bookmark', NOW())",
        )
        .await
        .unwrap();
        let list = list_bookmarks(3, db).await.unwrap();
        assert_eq!(list.items[0]["content_json"]["inReplyTo"], target);
        assert_eq!(list.items[0]["activity_type"], "Create");

        fixture.close().await;
    }

    /// 互动的写入与远端投递行同一事务，扇出逐个粉丝尽力：事务里不吞错，
    /// 同实例粉丝与原作者在提交之后投递。
    #[test]
    fn interaction_writes_and_fan_out_share_one_transaction() {
        let src = include_str!("interactions.rs");
        let body = |start: &str, end: &str| {
            src.split(start)
                .nth(1)
                .and_then(|rest| rest.split(end).next())
                .unwrap_or_else(|| panic!("{start}"))
                .to_string()
        };
        for (start, end) in [
            ("pub async fn like_object(", "pub async fn unlike_object("),
            ("pub async fn unlike_object(", "// Bookmark (local-first)"),
            (
                "pub async fn announce_object(",
                "pub async fn unannounce_object(",
            ),
        ] {
            let f = body(start, end);
            let pos = |needle: &str| f.find(needle).unwrap_or_else(|| panic!("{start} {needle}"));
            assert!(pos("db.begin()") < pos("insert_local_activity("), "{start}");
            assert!(
                pos("insert_local_activity(") < pos("txn.commit()"),
                "{start}"
            );
            assert!(
                pos("txn.commit()") < pos("deliver_to_object_author("),
                "{start}"
            );
            assert!(!f.contains("let _ = db"), "{start}");
            assert!(!f.contains("fan_out_to_followers"), "{start}");
        }
        let f = body(
            "pub async fn announce_object(",
            "pub async fn unannounce_object(",
        );
        let stage = f.find("stage_follower_fan_out(&txn").unwrap();
        let commit = f.find("txn.commit()").unwrap();
        let local = f.find("deliver_to_local_followers(db").unwrap();
        assert!(stage < commit && commit < local);

        // 取消转发：撤回在调用方事务里写活动、排队扇出，提交之后才投递。
        let f = body(
            "pub async fn unannounce_object(",
            "pub(crate) struct WithdrawnRepost",
        );
        let pos = |needle: &str| f.find(needle).unwrap_or_else(|| panic!("{needle}"));
        assert!(pos("db.begin()") < pos("withdraw_repost(&txn"));
        assert!(pos("withdraw_repost(&txn") < pos("txn.commit()"));
        assert!(pos("txn.commit()") < pos("deliver_withdrawn_repost(db"));
        let f = body(
            "pub(crate) async fn withdraw_repost(",
            "pub(crate) async fn deliver_withdrawn_repost(",
        );
        assert!(f.contains("insert_local_activity("));
        assert!(f.contains("stage_follower_fan_out(txn"));
        assert!(!f.contains("begin()") && !f.contains("commit()"));
        assert!(!f.contains("let _ =") && !f.contains(".ok();"));
        let f = body(
            "pub(crate) async fn deliver_withdrawn_repost(",
            "// Delivery helpers",
        );
        assert!(f.contains("deliver_to_local_followers(db"));
        assert!(f.contains("deliver_to_object_author("));
    }

    /// 转发的作者时间线行与普通发布同一个插行函数，预览不再自己截断。
    #[test]
    fn repost_timeline_preview_uses_the_shared_builder() {
        let src = include_str!("interactions.rs");
        let f = src
            .split("pub async fn announce_object(")
            .nth(1)
            .and_then(|rest| rest.split("pub async fn unannounce_object(").next())
            .expect("announce_object");
        assert!(f.contains("content::insert_author_timeline("));
        assert!(f.contains("content::preview_from_ap_object(&note)"));
        assert!(!f.contains("take(200)"));
        assert!(!f.contains("INSERT INTO federation_timeline"));
    }

    async fn count(db: &DatabaseConnection, sql: &str) -> i64 {
        db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index::<i64>(0)
            .unwrap()
    }

    /// alice(1) 的四个粉丝里有一个空 inbox 的坏远端、一个已不存在的本地用户：
    /// 转发与取消转发都照常成功，正常远端排上队，本地 bob 的时间线先有后无。
    #[tokio::test]
    async fn repost_fan_out_skips_bad_followers() {
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        let base = get_base_url().await;
        db.execute_unprepared(&format!(
            r#"
            INSERT INTO users (id, username) VALUES (1, 'alice'), (2, 'bob');
            INSERT INTO federation_remote_actors (id, actor_url, domain, inbox_url) VALUES
                (11, 'https://good.example/users/g', 'good.example', 'https://good.example/users/g/inbox'),
                (12, 'https://bad.example/users/b', 'bad.example', ''),
                (13, '{base}/users/bob', 'local', '{base}/users/bob/inbox'),
                (14, '{base}/users/ghost', 'local', '{base}/users/ghost/inbox');
            INSERT INTO federation_follows (user_id, remote_actor_id, direction, status) VALUES
                (1, 11, 'incoming', 'accepted'), (1, 12, 'incoming', 'accepted'),
                (1, 13, 'incoming', 'accepted'), (1, 14, 'incoming', 'accepted');
            "#
        ))
        .await
        .unwrap();
        let target = "https://remote.example/notes/1";
        let good_inbox = "https://good.example/users/g/inbox";

        let reposted = announce_object(1, "alice", db, target, "look")
            .await
            .expect("bad followers must not fail the repost");
        let create_id = reposted.activity_id.expect("repost activity");
        let queued_for = |activity_id: &str| {
            format!(
                "SELECT COUNT(*) FROM federation_delivery_queue q \
                 JOIN federation_activities a ON a.id = q.activity_id \
                 WHERE a.activity_id = '{activity_id}' AND q.target_inbox = '{good_inbox}'"
            )
        };
        assert_eq!(count(db, &queued_for(&create_id)).await, 1);
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM federation_delivery_queue WHERE target_inbox = ''"
            )
            .await,
            0
        );
        let bob_rows = format!(
            "SELECT COUNT(*) FROM federation_timeline WHERE user_id = 2 AND activity_id = '{create_id}'"
        );
        assert_eq!(count(db, &bob_rows).await, 1, "bob got the repost locally");

        // 再转发一次：已转发，不产生新活动。
        let again = announce_object(1, "alice", db, target, "look")
            .await
            .unwrap();
        assert!(again.activity_id.is_none());

        unannounce_object(1, "alice", db, target)
            .await
            .expect("bad followers must not fail the withdrawal");
        let delete_id: String = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT activity_id FROM federation_activities WHERE activity_type = 'Delete'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "activity_id")
            .unwrap();
        assert_eq!(count(db, &queued_for(&delete_id)).await, 1);
        assert_eq!(
            count(db, &bob_rows).await,
            0,
            "bob's copy withdrawn locally"
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM federation_object_interactions WHERE kind = 'announce'"
            )
            .await,
            0
        );

        fixture.close().await;
    }

    /// 「已转发」只有一个事实：取消转发与从「已发布」撤回都把标记、已发布行、
    /// 时间线一起清掉，各只写一条 Delete；修复前留下的半撤回状态也能收尾。
    #[tokio::test]
    async fn repost_state_is_one_fact_across_unannounce_and_unpublish() {
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        let base = get_base_url().await;
        db.execute_unprepared(&format!(
            r#"
            INSERT INTO users (id, username) VALUES (1, 'alice'), (2, 'bob');
            INSERT INTO federation_remote_actors (id, actor_url, domain, inbox_url) VALUES
                (11, 'https://good.example/users/g', 'good.example', 'https://good.example/users/g/inbox'),
                (13, '{base}/users/bob', 'local', '{base}/users/bob/inbox');
            INSERT INTO federation_follows (user_id, remote_actor_id, direction, status) VALUES
                (1, 11, 'incoming', 'accepted'), (1, 13, 'incoming', 'accepted');
            "#
        ))
        .await
        .unwrap();
        let target = "https://remote.example/notes/1";
        let markers = "SELECT COUNT(*) FROM federation_object_interactions \
                       WHERE user_id = 1 AND kind = 'announce'";
        let published = "SELECT COUNT(*) FROM federation_published_content \
                         WHERE user_id = 1 AND content_type = 'repost'";
        let timeline = "SELECT COUNT(*) FROM federation_timeline";
        let deletes = "SELECT COUNT(*) FROM federation_activities WHERE activity_type = 'Delete'";

        // 取消转发：「已发布」里的那一行也随之消失。
        let first = announce_object(1, "alice", db, target, "  <b>look</b>  ")
            .await
            .unwrap();
        let first_id = first.activity_id.expect("reposted");
        let preview: Option<String> = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!(
                    "SELECT content_preview FROM federation_timeline \
                     WHERE user_id = 1 AND activity_id = '{first_id}'"
                ),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "content_preview")
            .unwrap();
        assert_eq!(preview.as_deref(), Some("look"), "shared preview builder");
        assert_eq!(count(db, published).await, 1);
        assert_eq!(count(db, timeline).await, 2, "alice and bob");
        let undone = unannounce_object(1, "alice", db, target).await.unwrap();
        assert_eq!(undone.announced_by_me, Some(false));
        assert_eq!(count(db, markers).await, 0);
        assert_eq!(count(db, published).await, 0, "gone from 已发布");
        assert_eq!(count(db, timeline).await, 0);
        assert_eq!(count(db, deletes).await, 1);
        let delete_object: String = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT object_json->>'object' AS o FROM federation_activities \
                 WHERE activity_type = 'Delete'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "o")
            .unwrap();
        assert!(delete_object.contains("/notes/repost_"), "{delete_object}");

        // 从「已发布」撤回：转发标记一并清掉，之后可以再转发。
        let second = announce_object(1, "alice", db, target, "again")
            .await
            .unwrap();
        let second_id = second.activity_id.expect("repost again after undo");
        let content_id: String = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                format!(
                    "SELECT content_id FROM federation_published_content \
                     WHERE activity_id = '{second_id}'"
                ),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "content_id")
            .unwrap();
        let out = crate::federation::content::unpublish_content(
            1,
            "alice",
            db,
            Some("repost"),
            Some(&content_id),
            None,
        )
        .await
        .unwrap();
        assert_eq!(out["activity_id"], json!(second_id));
        assert_eq!(count(db, markers).await, 0, "no longer 已转发");
        assert_eq!(count(db, published).await, 0);
        assert_eq!(count(db, timeline).await, 0);
        assert_eq!(count(db, deletes).await, 2);
        let st = stats_for_one(db, 1, target).await.unwrap();
        assert!(!st.announced_by_me);
        assert_eq!(st.announce_count, 0);
        // 已经撤回过：取消转发什么也不写。
        unannounce_object(1, "alice", db, target).await.unwrap();
        assert_eq!(count(db, deletes).await, 2);
        // 远端粉丝每次撤回各排一次队。
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM federation_delivery_queue q \
                 JOIN federation_activities a ON a.id = q.activity_id \
                 WHERE a.activity_type = 'Delete' \
                   AND q.target_inbox = 'https://good.example/users/g/inbox'"
            )
            .await,
            2
        );

        // 修复前留下的半撤回状态：只剩已发布行，或只剩标记，都能撤干净。
        let third = announce_object(1, "alice", db, target, "third")
            .await
            .unwrap()
            .activity_id
            .expect("repost again after unpublish");
        db.execute_unprepared("DELETE FROM federation_object_interactions WHERE kind = 'announce'")
            .await
            .unwrap();
        crate::federation::content::unpublish_content(1, "alice", db, None, None, Some(&third))
            .await
            .unwrap();
        assert_eq!(count(db, published).await, 0);
        assert_eq!(count(db, deletes).await, 3);
        let fourth = announce_object(1, "alice", db, target, "fourth")
            .await
            .unwrap()
            .activity_id
            .expect("marker was already gone");
        db.execute_unprepared(&format!(
            "DELETE FROM federation_published_content WHERE activity_id = '{fourth}'"
        ))
        .await
        .unwrap();
        unannounce_object(1, "alice", db, target).await.unwrap();
        assert_eq!(count(db, markers).await, 0);
        assert_eq!(count(db, timeline).await, 0);
        assert_eq!(count(db, deletes).await, 4);

        fixture.close().await;
    }

    #[test]
    fn stats_for_one_no_longer_swallows_db_errors() {
        let src = include_str!("interactions.rs");
        let fn_src = src
            .split("async fn stats_for_one(")
            .nth(1)
            .expect("stats_for_one");
        assert!(fn_src.contains("map_err"));
        assert!(!fn_src.split("fn like_object").next().unwrap().contains(".ok()"));
    }

    #[test]
    fn extract_object_id_from_string() {
        assert_eq!(
            extract_object_id(&json!("https://ex.com/notes/1")).as_deref(),
            Some("https://ex.com/notes/1")
        );
    }

    #[test]
    fn extract_object_id_from_note() {
        assert_eq!(
            extract_object_id(&json!({"type": "Note", "id": "https://ex.com/notes/2"})).as_deref(),
            Some("https://ex.com/notes/2")
        );
    }

    #[test]
    fn extract_object_id_from_create_envelope() {
        assert_eq!(
            extract_object_id(&json!({
                "type": "Create",
                "object": {"type": "Note", "id": "https://ex.com/notes/3"}
            }))
            .as_deref(),
            Some("https://ex.com/notes/3")
        );
    }

    #[test]
    fn slim_quoted_preserves_nested_repost_chain() {
        let root = json!({
            "id": "https://ex.com/notes/root",
            "type": "Note",
            "attributedTo": "https://ex.com/users/alice",
            "content": "original post"
        });
        let mid = json!({
            "id": "https://ex.com/notes/mid",
            "type": "Note",
            "attributedTo": "https://ex.com/users/bob",
            "source": { "content": "bob's commentary" },
            "mfp:kind": "repost",
            "mfp:quotedObjectId": "https://ex.com/notes/root",
            "mfp:rootQuotedObjectId": "https://ex.com/notes/root",
            "mfp:quotedObject": root,
        });
        let slim = slim_quoted_object(&mid);
        assert_eq!(slim["id"], "https://ex.com/notes/mid");
        assert_eq!(slim["mfp:kind"], "repost");
        assert!(
            slim["content_preview"]
                .as_str()
                .unwrap_or("")
                .contains("bob")
        );
        let nested = &slim["mfp:quotedObject"];
        assert_eq!(nested["id"], "https://ex.com/notes/root");
        assert!(
            nested["content_preview"]
                .as_str()
                .unwrap_or("")
                .contains("original")
        );
        assert_eq!(
            root_quoted_object_id(Some(&mid), "fallback"),
            "https://ex.com/notes/root"
        );
    }

    #[test]
    fn slim_quoted_caps_deep_nesting() {
        // Build a chain deeper than MAX_QUOTE_NEST_DEPTH.
        let mut cur = json!({
            "id": "https://ex.com/notes/0",
            "type": "Note",
            "content": "level 0",
            "attributedTo": "https://ex.com/users/u0",
        });
        for i in 1..=5 {
            cur = json!({
                "id": format!("https://ex.com/notes/{i}"),
                "type": "Note",
                "source": { "content": format!("level {i}") },
                "attributedTo": format!("https://ex.com/users/u{i}"),
                "mfp:kind": "repost",
                "mfp:quotedObject": cur,
                "mfp:rootQuotedObjectId": "https://ex.com/notes/0",
            });
        }
        let slim = slim_quoted_object(&cur);
        // Walk embedded chain; must stop at MAX_QUOTE_NEST_DEPTH without panicking.
        let mut node = &slim;
        let mut depth = 0;
        while let Some(inner) = node.get("mfp:quotedObject").filter(|v| v.is_object()) {
            node = inner;
            depth += 1;
            assert!(depth <= MAX_QUOTE_NEST_DEPTH + 1);
        }
        assert!(depth <= MAX_QUOTE_NEST_DEPTH);
    }

    #[test]
    fn extract_object_id_rejects_blank_and_accepts_nested() {
        assert!(extract_object_id(&serde_json::json!("")).is_none());
        assert!(extract_object_id(&serde_json::json!("   ")).is_none());
        assert_eq!(
            extract_object_id(&serde_json::json!({
                "type": "Create",
                "object": {"type": "Note", "id": "https://a.example/notes/1"}
            }))
            .as_deref(),
            Some("https://a.example/notes/1")
        );
    }

    #[test]
    fn extract_object_id_from_update_envelope() {
        assert_eq!(
            extract_object_id(&serde_json::json!({
                "type": "Update",
                "object": {"id": "https://a.example/notes/9", "type": "Note"}
            }))
            .as_deref(),
            Some("https://a.example/notes/9")
        );
    }

    #[test]
    fn extract_object_id_trims_string_id() {
        assert_eq!(
            extract_object_id(&serde_json::json!("  https://a.example/notes/1  ")).as_deref(),
            Some("https://a.example/notes/1")
        );
    }

    #[test]
    fn w175_extract_object_id_update() {
        assert_eq!(
            extract_object_id(&serde_json::json!({
                "type": "Update",
                "object": {"id": "https://a.example/notes/9", "type": "Note"}
            }))
            .as_deref(),
            Some("https://a.example/notes/9")
        );
    }

    #[test]
    fn w175_extract_object_id_trims() {
        assert_eq!(
            extract_object_id(&serde_json::json!("  https://a.example/notes/1  ")).as_deref(),
            Some("https://a.example/notes/1")
        );
        assert!(extract_object_id(&serde_json::json!("")).is_none());
    }
}
