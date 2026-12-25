//! Whether she is living now (`services::agent::alive`), for the site
//! owner's settings page: times, counts, names and versions only. And how her
//! settling a talk goes, which only they set (`merope::keeping`): it is on no
//! settings page.

use super::*;
use crate::error::HttpError;
use crate::services::config_service::{
    ConfigService, MEMORY_SETTLING_BESIDE, MEMORY_SETTLING_BY_CORE, store_and_update_installed,
};

/// GET /api/agent/alive
pub async fn get_alive(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
) -> Result<Json<Value>, HttpError> {
    let owner = super::persona::require_site_owner(&claims, &db).await?;
    Ok(Json(
        crate::services::agent::alive::report(&db, owner).await,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SettlingRequest {
    /// The shared core's steps held to it beside it.
    beside: Option<bool>,
    /// Gone over by them.
    by_core: Option<bool>,
}

/// PUT /api/agent/alive/settling `{beside?, byCore?}`: from the next job on;
/// one gone over now goes on as it began. What is left out stays.
pub async fn put_settling(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Json(request): Json<SettlingRequest>,
) -> Result<Json<Value>, HttpError> {
    super::persona::require_site_owner(&claims, &db).await?;
    let set = [
        (MEMORY_SETTLING_BESIDE, request.beside),
        (MEMORY_SETTLING_BY_CORE, request.by_core),
    ];
    let rows = set
        .into_iter()
        .filter_map(|(key, on)| Some((key.to_string(), json!(on?))));
    let rows: std::collections::HashMap<_, _> = rows.collect();
    let stored = |_: &crate::config::DynamicConfig| {
        let service = ConfigService::new(db.clone());
        async move { service.update_configs(rows).await }
    };
    let (beside, by_core) =
        store_and_update_installed(&crate::GLOBAL_DYNAMIC_CONFIG, stored, |config, ()| {
            config.memory_settling_beside = request.beside.unwrap_or(config.memory_settling_beside);
            config.memory_settling_by_core =
                request.by_core.unwrap_or(config.memory_settling_by_core);
            (
                config.memory_settling_beside,
                config.memory_settling_by_core,
            )
        })
        .await
        .map_err(|error: anyhow::Error| {
            tracing::error!(%error, "[settling-beside] how her settling goes could not be set");
            HttpError(myriad_error::AppError::internal(
                "Failed to change settling",
            ))
        })?;
    tracing::info!(
        beside,
        by_core,
        "[settling-beside] the owner set how her settling goes"
    );
    Ok(Json(json!({ "beside": beside, "byCore": by_core })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::settings_turn::SettingsTurn;
    use sea_orm::ConnectionTrait;

    fn claims(user_id: i32) -> Claims {
        Claims {
            sub: user_id.to_string(),
            username: format!("user-{user_id}"),
            is_admin: user_id == 41,
            is_owner: user_id == 41,
            exp: i64::MAX,
            iat: 0,
            tv: 0,
            subject: crate::middleware::auth::AuthSubject::from_test_sub(&user_id.to_string()),
        }
    }

    async fn set(db: &DatabaseConnection, user: i32, body: Value) -> Option<Value> {
        let request = serde_json::from_value(body).unwrap();
        let answer = put_settling(State(db.clone()), Extension(claims(user)), Json(request)).await;
        answer.ok().map(|Json(value)| value)
    }

    /// Only the owner sets how her settling goes; what they set is installed,
    /// stored, and read back the same.
    #[tokio::test]
    async fn the_owner_alone_sets_how_her_settling_goes() {
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = fixture.db.clone();
        db.execute_unprepared(
            "INSERT INTO users (id, username, is_admin, is_owner) VALUES \
             (41, 'owner41', true, true), (42, 'guest42', false, false)",
        )
        .await
        .unwrap();
        crate::services::principal::invalidate_site_owner_cache();
        let mut settings = SettingsTurn::take().await;
        settings
            .set(|config| &mut config.memory_settling_beside, false)
            .await;
        settings
            .set(|config| &mut config.memory_settling_by_core, false)
            .await;
        let stored = async || {
            let read = ConfigService::load_config_on(&db).await.unwrap();
            let config = crate::GLOBAL_DYNAMIC_CONFIG.read().await;
            let installed = (
                config.memory_settling_beside,
                config.memory_settling_by_core,
            );
            assert_eq!(
                (read.memory_settling_beside, read.memory_settling_by_core),
                installed
            );
            installed
        };
        assert_eq!(set(&db, 42, json!({ "beside": true })).await, None);
        assert_eq!(stored().await, (false, false));
        for (body, now) in [
            (json!({ "beside": true }), (true, false)),
            (json!({ "byCore": true }), (true, true)),
            (json!({}), (true, true)),
            (json!({ "beside": false, "byCore": false }), (false, false)),
        ] {
            let shown = set(&db, 41, body).await.expect("the owner's");
            assert_eq!(shown, json!({ "beside": now.0, "byCore": now.1 }));
            assert_eq!(stored().await, now);
        }
        assert!(serde_json::from_value::<SettlingRequest>(json!({ "on": true })).is_err());
        settings.put_back().await;
        fixture.close().await;
        crate::services::principal::invalidate_site_owner_cache();
    }
}
