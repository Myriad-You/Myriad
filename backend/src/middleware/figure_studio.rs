//! `figure_studio_auth`: the gate in front of the routes that read and edit
//! the site owner's figures, for the site's own pages and for Figure Studio.
//!
//! It takes a session, as [`auth_middleware`] does, or a Figure Studio key
//! (`Authorization: Bearer mfs_…`, `services::figure_studio_keys`). A key
//! acts as the site owner on these routes only: every other route verifies a
//! JWT signature, which a key does not have. Neither the key nor its hash is
//! logged or answered with.

use axum::{
    Json,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use sea_orm::DatabaseConnection;
use serde_json::json;

use super::auth::{auth_middleware, mint_session_claims};
use crate::services::figure_studio_keys::{self as keys, Key};

/// The key a request came with; absent for one with a session.
#[derive(Clone, Debug)]
pub struct StudioKey(pub Key);

/// The key `headers` carry, of any shape after the prefix.
fn presented(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|token| token.starts_with(keys::TOKEN_PREFIX))
}

fn unchecked(error: sea_orm::DbErr) -> Response {
    tracing::error!(%error, "[figure studio] could not check a key");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": "Could not check the key", "code": "internal_error" })),
    )
        .into_response()
}

pub async fn figure_studio_auth(
    State(db): State<DatabaseConnection>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(token) = presented(req.headers()).map(str::to_owned) else {
        return auth_middleware(State(db), req, next).await;
    };
    let owner = match crate::services::principal::site_owner_id(&db).await {
        Ok(owner) => owner,
        Err(error) => return unchecked(error),
    };
    let key = match keys::authenticate(&db, &token, owner).await {
        Ok(Some(key)) => key,
        Ok(None) => {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "error": "This connection was removed from the site",
                    "code": "figure_studio_key_invalid",
                })),
            )
                .into_response();
        }
        Err(error) => return unchecked(error),
    };
    if let Err(error) = keys::used(&db, &key.id).await {
        tracing::warn!(%error, key = %key.id, "[figure studio] could not record a key as used");
    }
    // Who the handlers check for (`require_owner`): the owner by id, with no
    // role of its own. Never signed, so it is no session anywhere.
    let claims = mint_session_claims(key.user_id, "figure-studio", false, false, 0);
    req.extensions_mut().insert(claims);
    req.extensions_mut().insert(StudioKey(key));
    next.run(req).await
}
