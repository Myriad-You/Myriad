//! Site-wide Anime2.5D face for Agent 人设.
//!
//! Portraits, the figures already made and what the owner changes about them.
//! A figure is not made here from a portrait: its finished package is brought
//! in (`chara`), kept, worn and edited. Guests read the same public atlas and manifest.

use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::StatusCode,
    middleware::from_fn_with_state,
    routing::{delete, get, patch, post},
};
use myriad_error::AppError;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};

use crate::{
    middleware::auth::Claims,
    services::{image_generation, site_owner::site_owner_user_id},
    state::AppState,
};

mod avatar;
mod chara;
#[cfg(test)]
mod chara_tests;
mod edit_images;
#[cfg(test)]
mod edit_images_tests;
mod edits;
mod full_body;
#[cfg(test)]
mod lineage_tests;
mod master;
mod package;
mod portrait;
mod portrait_upload;
mod pose;
mod studio;
mod studio_keys;
#[cfg(test)]
mod studio_keys_tests;
mod style_source;
#[cfg(test)]
mod style_source_tests;
mod upright;
mod versions;

pub(crate) use edit_images::sweep_partials as prune_edit_image_partials;
pub(crate) use package::{cleanup_verified_packages, wardrobe_outfit_face};

/// The turn at the process's settings, where the tests here have taken it.
#[cfg(test)]
pub(crate) use crate::config::settings_turn::DYNAMIC_CONFIG_TURN;

/// The generation fingerprint the worn bust's rigs are checked against, as
/// the rig endpoints read it; for the entry-level tests of what may write
/// `portrait_generation`.
#[cfg(test)]
pub(crate) fn worn_bust_generation_fingerprint(
    persona: &crate::models::entities::agent_persona::Model,
) -> Option<String> {
    master::master_from_persona(persona).and_then(|master| master.generation_fingerprint)
}

type ApiError = (StatusCode, Json<Value>);
type ApiResult<T> = Result<T, ApiError>;

pub fn create_routes(app_state: AppState) -> Router<AppState> {
    // A route added here is added to `OWNERS_ONLY` (studio_keys_tests.rs) as well, where a Figure
    // Studio key is checked to open none of them.
    let owner = Router::new()
        .route("/", get(package::get_site_rig))
        .route("/portrait", post(portrait::generate_portrait))
        .route("/full-body/{outfit_id}", get(full_body::get_full_body))
        .route(
            "/full-body/{outfit_id}/portrait",
            post(full_body::generate_full_body_portrait).get(full_body::full_body_portrait_drawing),
        )
        .route(
            "/full-body/{outfit_id}/portrait/upload",
            post(full_body::upload_full_body_portrait)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route("/avatar", post(avatar::generate_sticker_avatar))
        .route(
            "/outfits/{outfit_id}/portrait/upload",
            post(portrait_upload::upload_outfit_portrait)
                .layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route(
            "/outfits/{outfit_id}/chara",
            post(chara::upload_chara).layer(DefaultBodyLimit::max(chara::MAX_BODY_BYTES)),
        )
        .route(
            "/portrait/upload",
            post(portrait_upload::upload_portrait).layer(DefaultBodyLimit::max(12 * 1024 * 1024)),
        )
        .route("/portrait/upright", post(upright::draw_upright_portrait))
        .route(
            "/persona-style",
            get(style_source::get_persona_style).patch(style_source::update_persona_style),
        )
        .route(
            "/persona-style/probe",
            post(style_source::probe_persona_style),
        )
        .route(
            "/full-body/{outfit_id}/stance",
            patch(pose::save_full_body_stance),
        )
        .route(
            "/full-body/{outfit_id}/pose-corrections",
            patch(pose::save_full_body_pose_corrections).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/pose-corrections",
            patch(pose::save_pose_corrections).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/studio/keys",
            get(studio_keys::list_keys).post(studio_keys::add_key),
        )
        .route("/studio/keys/{key_id}", delete(studio_keys::remove_key))
        .route_layer(from_fn_with_state(
            app_state.clone(),
            crate::middleware::auth::auth_middleware,
        ));

    // What Figure Studio needs to edit her figures, and nothing that spends or imports: these
    // take its key as well as a session (`middleware::figure_studio`).
    let editing = Router::new()
        .route(
            "/edits",
            patch(edits::save_edits).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route(
            "/full-body/{outfit_id}/edits",
            patch(edits::save_full_body_edits).layer(DefaultBodyLimit::max(64 * 1024)),
        )
        .route("/edit-images/{hash}", edit_images::routes())
        .route("/versions", get(versions::list_versions))
        .route("/versions/use", post(versions::use_version))
        .route(
            "/full-body/{outfit_id}/versions",
            get(versions::list_full_body_versions),
        )
        .route(
            "/full-body/{outfit_id}/versions/use",
            post(versions::use_full_body_version),
        )
        .route("/studio/figures", get(studio::studio_figures))
        .route(
            "/studio/packages/{asset_id}/manifest",
            get(studio::studio_manifest),
        )
        .route("/studio/connection", delete(studio_keys::leave))
        .route_layer(from_fn_with_state(
            app_state.clone(),
            crate::middleware::figure_studio::figure_studio_auth,
        ));

    Router::new()
        .route("/active", get(package::get_active_rig))
        .route("/assets/{asset_id}", get(package::get_atlas))
        .merge(owner)
        .merge(editing)
}

fn bad_request(message: &str) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(AppError::public_json(message)),
    )
}

fn portrait_generation_config_error(error: image_generation::ImageGenerationError) -> ApiError {
    let code = image_generation::image_generation_failure_code(&error);
    tracing::error!(%error, code, "site portrait generation rejected before provider call");
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": error.to_string(), "code": code })),
    )
}

fn portrait_generation_provider_error(error: image_generation::ImageGenerationError) -> ApiError {
    let code = image_generation::image_generation_failure_code(&error);
    tracing::error!(%error, code, "site portrait generation failed");
    (
        if code == "image_provider_rejected" {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::BAD_GATEWAY
        },
        Json(json!({ "error": error.to_string(), "code": code })),
    )
}

/// A recipe that did not come. Never says where the service is, what token
/// it was sent, or what it answered.
fn persona_style_error(error: crate::services::persona_style::PersonaStyleError) -> ApiError {
    use crate::services::persona_style::PersonaStyleError;
    let status = match error {
        PersonaStyleError::NotConfigured | PersonaStyleError::InvalidUrl => {
            StatusCode::PRECONDITION_REQUIRED
        }
        PersonaStyleError::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        PersonaStyleError::Unauthorized | PersonaStyleError::InvalidResponse(_) => {
            StatusCode::BAD_GATEWAY
        }
    };
    tracing::error!(code = error.code(), %error, "portrait style recipe failed");
    (
        status,
        Json(json!({ "error": error.to_string(), "code": error.code() })),
    )
}

fn not_found(message: &str) -> ApiError {
    (StatusCode::NOT_FOUND, Json(AppError::public_json(message)))
}

fn internal_error(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "merope rig failed");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({
            "error": "Internal server error",
            "code": "merope_rig_failed"
        })),
    )
}

async fn require_merope_enabled() -> ApiResult<()> {
    // Her looks are hers: read only while she is not on the site (D5), and
    // nothing changes while she is moving.
    if !crate::services::persona_sync::lease::place().here() {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "She does not live on this site now",
                "code": "host_moved"
            })),
        ));
    }
    let enabled = crate::GLOBAL_DYNAMIC_CONFIG
        .read()
        .await
        .merope_enabled_resolved();
    if enabled {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "Agent persona is disabled",
                "code": "merope_disabled"
            })),
        ))
    }
}

async fn require_owner(claims: &Claims, db: &DatabaseConnection) -> ApiResult<i32> {
    let owner = site_owner_user_id(db).await.map_err(internal_error)?;
    let user_id = claims.durable_user_id().ok_or_else(|| {
        (
            StatusCode::UNAUTHORIZED,
            Json(AppError::public_json("Invalid user")),
        )
    })?;
    if user_id != owner {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "Only the site owner can change the face",
                "code": "site_owner_required"
            })),
        ));
    }
    Ok(user_id)
}
