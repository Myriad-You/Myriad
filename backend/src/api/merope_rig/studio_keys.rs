//! Connecting Figure Studio: the site owner adds a key on the site and pastes it into the app
//! (`/studio/keys`, a session only), and the app gives its own back (`/studio/connection`).

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiResult, internal_error, not_found, require_owner};
use crate::{
    middleware::{auth::Claims, figure_studio::StudioKey},
    services::figure_studio_keys::{self as keys, AddError, Key},
};

fn key_json(key: &Key) -> Value {
    json!({
        "id": key.id,
        "name": key.name,
        "tokenHint": key.token_hint,
        "createdAt": key.created_at,
        "lastUsedAt": key.last_used_at,
    })
}

async fn listed(db: &DatabaseConnection, owner: i32) -> ApiResult<Json<Value>> {
    let found = keys::list(db, owner).await.map_err(internal_error)?;
    Ok(Json(json!({
        "keys": found.iter().map(key_json).collect::<Vec<_>>(),
        "limit": keys::MAX_KEYS,
        "siteUrl": crate::services::public_site::resolve_public_base_url(),
    })))
}

/// GET `/studio/keys`.
pub async fn list_keys(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    let owner = require_owner(&claims, &db).await?;
    listed(&db, owner).await
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddKeyRequest {
    name: String,
}

/// POST `/studio/keys`: the only answer the key itself is in.
pub async fn add_key(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Json(request): Json<AddKeyRequest>,
) -> ApiResult<Response> {
    let owner = require_owner(&claims, &db).await?;
    let name = request.name.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(
                json!({ "error": "A connection needs a name", "code": "figure_studio_name_required" }),
            ),
        ));
    }
    let (key, token) = keys::add(&db, owner, name).await.map_err(|error| match error {
        AddError::Limit => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("A site can have up to {} Figure Studio connections", keys::MAX_KEYS),
                "code": "figure_studio_key_limit",
                "limit": keys::MAX_KEYS,
            })),
        ),
        AddError::Db(error) => internal_error(error),
    })?;
    tracing::info!(key = %key.id, "[figure studio] connection added");
    Ok((
        StatusCode::CREATED,
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "key": key_json(&key),
            "token": token,
            "siteUrl": crate::services::public_site::resolve_public_base_url(),
        })),
    )
        .into_response())
}

/// DELETE `/studio/keys/{key_id}`: gives the list that is left.
pub async fn remove_key(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(key_id): Path<String>,
) -> ApiResult<Json<Value>> {
    let owner = require_owner(&claims, &db).await?;
    if !keys::remove(&db, owner, &key_id)
        .await
        .map_err(internal_error)?
    {
        return Err(not_found("No such Figure Studio connection"));
    }
    tracing::info!(key = %key_id, "[figure studio] connection removed by the owner");
    listed(&db, owner).await
}

/// DELETE `/studio/connection`: the app gives back the key it calls with.
pub async fn leave(
    State(db): State<DatabaseConnection>,
    key: Option<Extension<StudioKey>>,
) -> ApiResult<Json<Value>> {
    let Some(Extension(StudioKey(key))) = key else {
        return Err(not_found("This request came with no Figure Studio key"));
    };
    keys::remove(&db, key.user_id, &key.id)
        .await
        .map_err(internal_error)?;
    tracing::info!(key = %key.id, "[figure studio] connection given back");
    Ok(Json(json!({ "left": true })))
}
