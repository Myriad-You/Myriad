//! The site owner's list of how she reads names aloud
//! (`merope::readings`): what she learned and where, and one let go of.
//! Site owner only. Who told her shows only for what she learned in a
//! group; what another account said in private is never shown here (there
//! she only learns their own name).
//!
//! - `GET    /api/agent/name-readings`: every reading, newest first.
//! - `DELETE /api/agent/name-readings/{id}`: one let go of; refused while
//!   she is not on the site.
//!
//! Errors say what was refused by a code, never with what.

use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get},
};
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};

use crate::error::HttpError;
use crate::middleware::auth::Claims;
use crate::services::agent::merope::readings;

fn refused(status: StatusCode, code: &str) -> HttpError {
    HttpError::from((status, Json(json!({ "error": code, "code": code }))))
}

fn failed(error: impl std::fmt::Display) -> HttpError {
    tracing::error!(%error, "[name-readings] the list could not be read or changed");
    refused(StatusCode::INTERNAL_SERVER_ERROR, "name_readings_failed")
}

/// GET /api/agent/name-readings
pub(crate) async fn list(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, HttpError> {
    super::persona::require_site_owner(&claims, &db).await?;
    let listed = readings::listed(&db).await.map_err(failed)?;
    Ok(Json(json!({ "readings": listed })))
}

/// DELETE /api/agent/name-readings/{id}
pub(crate) async fn forget(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<i32>,
) -> Result<Json<Value>, HttpError> {
    super::persona::require_site_owner(&claims, &db).await?;
    crate::services::persona_sync::lease::refuse_edit_while_away()?;
    if !readings::delete(&db, id).await.map_err(failed)? {
        return Err(refused(StatusCode::NOT_FOUND, "name_reading_not_found"));
    }
    Ok(Json(json!({ "ok": true })))
}

pub(super) fn routes(app_state: crate::state::AppState) -> Router<crate::state::AppState> {
    use axum::middleware::from_fn_with_state;
    let auth = || from_fn_with_state(app_state.clone(), crate::middleware::auth::auth_middleware);
    Router::<crate::state::AppState>::new()
        .route("/name-readings", get(list).route_layer(auth()))
        .route("/name-readings/{id}", delete(forget).route_layer(auth()))
}
