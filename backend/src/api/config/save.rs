//! Persist admin config to the database and deploy-key `.env` writes.
use axum::{Json, extract::State};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};

use super::build::reconcile_platform_auto_refresh;
use super::secrets::{
    insert_platform_field, insert_sanitized_clearable_url, is_masked_secret_value,
    normalize_music_playlist_id, url_setting_sanitizer,
};
use super::types::ConfigResponse;

pub async fn update_config(
    State(db): State<DatabaseConnection>,
    State(dynamic_config): State<std::sync::Arc<tokio::sync::RwLock<crate::config::DynamicConfig>>>,
    Json(payload): Json<ConfigResponse>,
) -> Result<Json<Value>, crate::error::HttpError> {
    use crate::error::HttpError;
    use axum::http::StatusCode;

    tracing::info!("Updating configuration");

    // 1. 保存到数据库
    let config_service = crate::services::config_service::ConfigService::new(db.clone());
    match save_to_database(&db, &payload).await {
        Ok(()) => {}
        Err(ConfigPersistError::Invalid(message)) => {
            tracing::warn!(%message, "rejected invalid configuration");
            return Err(HttpError(
                myriad_error::AppError::bad_request("Invalid configuration")
                    .with_code("config_invalid")
                    .with_message(message),
            ));
        }
        Err(ConfigPersistError::Store(error)) => {
            tracing::error!(%error, "Failed to save configuration to database");
            return Err(HttpError::from((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "success": false,
                    "error": "Failed to save configuration",
                    "code": "config_save_failed",
                    "message": "Failed to save configuration"
                })),
            )));
        }
    }
    tracing::info!("✅ Configuration saved to database");
    // 博客页的标题、图标、分享图和收录策略都取自站点设置。输入没变时构建器不跑 Hugo。
    crate::services::blog::request_rebuild();

    // Deploy keys to .env (BASE_URL + site-domain FRONTEND_URL / CORS adapt).
    let body = match save_all_configs(&payload).await {
        Ok(_) => {
            tracing::info!("✅ Deploy env synced; app credentials stay DB-only");
            json!({
                "success": true,
                "message": "ok"
            })
        }
        Err(e) => {
            tracing::error!("Failed to save configuration to .env: {}", e);
            return Err(HttpError::from((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "success": false,
                    "error": "Failed to save configuration",
                    "code": "config_save_failed",
                    "message": format!("Failed to save configuration: {e}")
                })),
            )));
        }
    };

    // 3. 更新全局动态配置缓存
    match config_service.reload_into(&dynamic_config).await {
        Ok(()) => {
            crate::services::ai_config::invalidate_ai_config_cache().await;
            tracing::info!("✅ Dynamic configuration cache updated");

            // 3.1 重载全局 HTTP 客户端（以应用新的代理配置）
            crate::services::http_client::reload_global_client().await;
            tracing::info!("✅ Global HTTP client reloaded with new proxy settings");

            // OAuth redirect URLs follow site origin / provider list; reload after any config save.
            crate::services::oauth::registry::REGISTRY.reload().await;
            tracing::info!("✅ OAuth provider registry reloaded");
        }
        Err(e) => {
            tracing::warn!("⚠️ Failed to reload dynamic config into cache: {}", e);
        }
    }

    // 4. The platform settings are the source of truth for Core scheduler
    // tasks. Reconcile immediately so the saved switch/frequency takes effect
    // without waiting for a backend restart.
    if let Err(error) = reconcile_platform_auto_refresh(&db).await {
        tracing::error!("Failed to reconcile platform auto-refresh tasks: {}", error);
        return Err(HttpError::from((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "success": false,
                "error": "Failed to update platform auto-refresh",
                "code": "platform_refresh_reconcile_failed",
                "message": "Configuration was saved, but platform auto-refresh could not be updated."
            })),
        )));
    }

    Ok(Json(body))
}

enum ConfigPersistError {
    Invalid(String),
    Store(String),
}

const TIER_FIELDS: &[&str] = &[
    "ai_source",
    "ai_model",
    "lite_ai_source",
    "lite_ai_model",
    "pro_enabled",
    "pro_ai_source",
    "pro_ai_model",
    "ai_vendor_sources",
    "provider_openrouter_api_key",
    "provider_openai_api_key",
    "provider_gemini_api_key",
    "provider_volcengine_api_key",
];

// The reset form intentionally restores an unconfigured Standard tier.
// Require the whole text configuration so clearing a key alone is not a reset.
fn factory_tiers(config: &crate::config::DynamicConfig) -> bool {
    let factory = crate::db::schema_check::factory_config();
    config.ai_source == factory.ai_source
        && config.ai_model == factory.ai_model
        && config.lite_ai_source == factory.lite_ai_source
        && config.lite_ai_model == factory.lite_ai_model
        && config.pro_enabled == factory.pro_enabled
        && config.pro_ai_source == factory.pro_ai_source
        && config.pro_ai_model == factory.pro_ai_model
        && config.ai_vendor_sources == factory.ai_vendor_sources
        && config.provider_openrouter_api_key == factory.provider_openrouter_api_key
        && config.provider_openai_api_key == factory.provider_openai_api_key
        && config.provider_gemini_api_key == factory.provider_gemini_api_key
        && config.provider_volcengine_api_key == factory.provider_volcengine_api_key
}

fn supports_chat(source: &crate::config::AiVendorSource) -> bool {
    let slug = source.slug.trim().to_ascii_lowercase();
    let base = slug
        .rsplit_once('-')
        .filter(|(_, suffix)| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(slug.as_str(), |(base, _)| base);
    !source.is_agora()
        && !source.kind.trim().eq_ignore_ascii_case("tencent")
        && !matches!(
            source.preset.trim().to_ascii_lowercase().as_str(),
            "mneme" | "tencent"
        )
        && !matches!(base, "mneme" | "tencent")
}

fn validate_tier_updates(
    mut stored: std::collections::HashMap<String, Value>,
    updates: &std::collections::HashMap<String, Value>,
) -> Result<(), String> {
    use crate::config::{DynamicConfig, ModelTier};
    use crate::services::config_service::ConfigService;

    let before = ConfigService::parse_config(stored.clone());
    for &key in TIER_FIELDS {
        if let Some(value) = updates.get(key) {
            stored.insert(key.to_string(), value.clone());
        }
    }
    let after = ConfigService::parse_config(stored);
    let active = |config: &DynamicConfig, tier| match tier {
        ModelTier::Standard => true,
        ModelTier::Lite => config.lite_on(),
        ModelTier::Pro => config.pro_enabled && !config.pro_ai_model.trim().is_empty(),
    };
    let ready = |config: &DynamicConfig, tier| {
        let source = config.find_vendor_source(&config.tier_source(tier));
        config.resolve_ai_config(tier).text_ready() && source.as_ref().is_none_or(supports_chat)
    };
    for tier in [ModelTier::Standard, ModelTier::Lite, ModelTier::Pro] {
        if !active(&after, tier) || ready(&after, tier) {
            continue;
        }
        // A legacy incomplete tier must not block edits to unrelated settings.
        if !active(&before, tier)
            || ready(&before, tier)
            || before.tier_source(tier) != after.tier_source(tier)
            || before.resolve_ai_config(tier).model != after.resolve_ai_config(tier).model
        {
            if TIER_FIELDS.iter().all(|key| updates.contains_key(*key)) && factory_tiers(&after) {
                return Ok(());
            }
            return Err(format!("Invalid {tier:?} AI provider or model"));
        }
    }
    Ok(())
}

/// 保存配置到数据库
async fn save_to_database(
    db: &DatabaseConnection,
    config: &ConfigResponse,
) -> Result<(), ConfigPersistError> {
    let vendor_snapshot = crate::GLOBAL_DYNAMIC_CONFIG
        .read()
        .await
        .effective_vendor_sources();
    let mut updates = collect_database_updates_with_vendor(config, Ok(vendor_snapshot))
        .map_err(ConfigPersistError::Invalid)?;
    let txn = db
        .begin()
        .await
        .map_err(|error| ConfigPersistError::Store(error.to_string()))?;
    if TIER_FIELDS.iter().any(|key| updates.contains_key(*key)) {
        let stored =
            crate::services::config_service::ConfigService::load_values_on(&txn, TIER_FIELDS)
                .await
                .map_err(|error| ConfigPersistError::Store(error.to_string()))?;
        validate_tier_updates(stored, &updates).map_err(ConfigPersistError::Invalid)?;
    }
    // Same origin set as the media upgrade backfill. URLs under an older site
    // origin are recognized by the binder when they resolve locally.
    let origins = crate::services::media::configured_origins().await;
    for key in ["ui_wallpaper_url", "site_og_image", "site_favicon"] {
        let Some(url) = updates.get(key).and_then(Value::as_str) else {
            continue;
        };
        let published =
            crate::services::media::bind_and_publish_site_image(&txn, key, url, &origins)
                .await
                .map_err(|error| ConfigPersistError::Store(error.to_string()))?;
        updates.insert(key.into(), json!(published));
    }
    crate::services::config_service::ConfigService::update_configs_on(&txn, updates)
        .await
        .map_err(|error| ConfigPersistError::Store(error.to_string()))?;
    txn.commit()
        .await
        .map_err(|error| ConfigPersistError::Store(error.to_string()))?;
    Ok(())
}

fn merge_vendor_source_secrets_with(
    incoming: serde_json::Value,
    existing: Result<Vec<crate::config::AiVendorSource>, String>,
) -> Result<serde_json::Value, String> {
    let mut sources = serde_json::from_value::<Vec<crate::config::AiVendorSource>>(incoming)
        .map_err(|error| format!("invalid ai_vendor_sources: {error}"))?;
    let needs_existing = sources.iter().any(|source| {
        source
            .api_key
            .as_deref()
            .is_some_and(is_masked_secret_value)
            || source
                .secret_id
                .as_deref()
                .is_some_and(is_masked_secret_value)
            || source
                .secret_key
                .as_deref()
                .is_some_and(is_masked_secret_value)
    });
    let existing = if needs_existing {
        existing?
    } else {
        Vec::new()
    };
    for source in &mut sources {
        let previous = existing.iter().find(|item| item.slug == source.slug);
        if source
            .api_key
            .as_deref()
            .is_some_and(is_masked_secret_value)
        {
            source.api_key = Some(previous.and_then(|item| item.api_key.clone()).ok_or_else(
                || {
                    format!(
                        "masked api_key for slug {} has no stored secret to keep",
                        source.slug
                    )
                },
            )?);
        }
        if source
            .secret_id
            .as_deref()
            .is_some_and(is_masked_secret_value)
        {
            source.secret_id = Some(
                previous
                    .and_then(|item| item.secret_id.clone())
                    .ok_or_else(|| {
                        format!(
                            "masked secret_id for slug {} has no stored secret to keep",
                            source.slug
                        )
                    })?,
            );
        }
        if source
            .secret_key
            .as_deref()
            .is_some_and(is_masked_secret_value)
        {
            source.secret_key = Some(
                previous
                    .and_then(|item| item.secret_key.clone())
                    .ok_or_else(|| {
                        format!(
                            "masked secret_key for slug {} has no stored secret to keep",
                            source.slug
                        )
                    })?,
            );
        }
        source.settle_credential_mode();
    }
    serde_json::to_value(sources).map_err(|error| error.to_string())
}

pub(crate) fn collect_database_updates(
    config: &ConfigResponse,
) -> Result<std::collections::HashMap<String, Value>, String> {
    collect_database_updates_with_vendor(config, Ok(Vec::new()))
}

pub(crate) fn collect_database_updates_with_vendor(
    config: &ConfigResponse,
    vendor_existing: Result<Vec<crate::config::AiVendorSource>, String>,
) -> Result<std::collections::HashMap<String, Value>, String> {
    use serde_json::Value as JsonValue;
    use std::collections::HashMap;

    let mut updates: HashMap<String, JsonValue> = HashMap::new();

    if let Some(auto_fetch) = &config.auto_fetch {
        updates.insert(
            "enable_auto_fetch".to_string(),
            JsonValue::Bool(auto_fetch.enabled),
        );
        updates.insert(
            "fetch_interval_hours".to_string(),
            JsonValue::Number(
                crate::services::platform_auto_refresh::clamp_interval_hours(
                    auto_fetch.interval_hours,
                )
                .into(),
            ),
        );
    }

    // Shared with secrets / platform_test — see `is_masked_secret_value`.
    let is_masked = is_masked_secret_value;

    // 保存平台配置（空 = null 清除；掩码 = 保留；明文 = 写入）
    for platform in &config.platforms {
        match platform.name.as_str() {
            "GitHub" => {
                updates.insert(
                    "github_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "username" => "github_username",
                        "token" => "github_token",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "Bilibili" => {
                updates.insert(
                    "bilibili_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    if field.key == "uid" {
                        insert_platform_field(&mut updates, "bilibili_uid", &field.value);
                    }
                }
            }
            "Steam" => {
                updates.insert(
                    "steam_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "api_key" => "steam_api_key",
                        "steam_id" => "steam_id",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "YouTube" => {
                updates.insert(
                    "youtube_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "api_key" => "youtube_api_key",
                        "channel_id" => "youtube_channel_id",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "Netease Music" => {
                updates.insert(
                    "netease_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    if field.key == "user_id" {
                        insert_platform_field(&mut updates, "netease_user_id", &field.value);
                    }
                }
            }
            "Bangumi" => {
                updates.insert(
                    "bangumi_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "username" => "bangumi_username",
                        "access_token" => "bangumi_access_token",
                        "user_agent" => "bangumi_user_agent",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "X" => {
                updates.insert("x_enabled".to_string(), JsonValue::Bool(platform.enabled));
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "username" => "x_username",
                        "bearer_token" => "x_bearer_token",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "Discord" => {
                updates.insert(
                    "discord_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "access_token" => "discord_access_token",
                        "refresh_token" => "discord_refresh_token",
                        "user_id" => "discord_user_id",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "MyAnimeList" => {
                updates.insert("mal_enabled".to_string(), JsonValue::Bool(platform.enabled));
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "username" => "mal_username",
                        "client_id" => "mal_client_id",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "Xbox" => {
                updates.insert(
                    "xbox_enabled".to_string(),
                    JsonValue::Bool(platform.enabled),
                );
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "gamertag" => "xbox_gamertag",
                        "openxbl_api_key" => "openxbl_api_key",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            "PlayStation" => {
                updates.insert("psn_enabled".to_string(), JsonValue::Bool(platform.enabled));
                for field in &platform.config_fields {
                    let key = match field.key.as_str() {
                        "online_id" => "psn_online_id",
                        "npsso" => "psn_npsso",
                        _ => continue,
                    };
                    insert_platform_field(&mut updates, key, &field.value);
                }
            }
            _ => {}
        }
    }

    // 保存平台展示顺序（按前端提交的平台数组顺序）
    if !config.platforms.is_empty() {
        let platform_order: Vec<String> = config.platforms.iter().map(|p| p.name.clone()).collect();
        if let Ok(order_value) = serde_json::to_value(&platform_order) {
            updates.insert("platform_order".to_string(), order_value);
        }
    }

    // 保存 AI 配置
    for field in &config.ai_config.config_fields {
        let (key, json_value) = match field.key.as_str() {
            // 文本模型：每档一个服务商源加一个模型名
            "ai_model" => ("ai_model", JsonValue::String(field.value.clone())),
            "lite_ai_model" => ("lite_ai_model", JsonValue::String(field.value.clone())),
            "pro_enabled" => ("pro_enabled", JsonValue::Bool(field.value == "true")),
            "pro_ai_model" => ("pro_ai_model", JsonValue::String(field.value.clone())),
            "aux_judge_model" => ("aux_judge_model", JsonValue::String(field.value.clone())),
            "aux_embedding_model" => (
                "aux_embedding_model",
                JsonValue::String(field.value.clone()),
            ),
            "aux_ai_source" => ("aux_ai_source", JsonValue::String(field.value.clone())),
            "aux_embedding_source" => (
                "aux_embedding_source",
                JsonValue::String(field.value.clone()),
            ),
            // AI 图片生成配置
            "ai_image_model" => ("ai_image_model", JsonValue::String(field.value.clone())),
            "provider_openai_api_key" => (
                "provider_openai_api_key",
                JsonValue::String(field.value.clone()),
            ),
            "provider_openrouter_api_key" => (
                "provider_openrouter_api_key",
                JsonValue::String(field.value.clone()),
            ),
            "provider_gemini_api_key" => (
                "provider_gemini_api_key",
                JsonValue::String(field.value.clone()),
            ),
            "provider_tinyfish_api_key" => (
                "provider_tinyfish_api_key",
                JsonValue::String(field.value.clone()),
            ),
            "provider_volcengine_api_key" => (
                "provider_volcengine_api_key",
                JsonValue::String(field.value.clone()),
            ),
            "speech_stt_model" => ("speech_stt_model", JsonValue::String(field.value.clone())),
            "speech_tts_model" => ("speech_tts_model", JsonValue::String(field.value.clone())),
            "speech_tts_voice" => ("speech_tts_voice", JsonValue::String(field.value.clone())),
            "ai_source" => ("ai_source", JsonValue::String(field.value.clone())),
            "lite_ai_source" => ("lite_ai_source", JsonValue::String(field.value.clone())),
            "pro_ai_source" => ("pro_ai_source", JsonValue::String(field.value.clone())),
            "ai_image_source" => ("ai_image_source", JsonValue::String(field.value.clone())),
            "speech_source" => ("speech_source", JsonValue::String(field.value.clone())),
            "qq_bot_enabled" => (
                "qq_bot_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "qq_bot_app_id" => ("qq_bot_app_id", JsonValue::String(field.value.clone())),
            "qq_bot_app_secret" => ("qq_bot_app_secret", JsonValue::String(field.value.clone())),
            "qq_bot_groups_enabled" => (
                "qq_bot_groups_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "qq_bot_group_ids" => (
                "qq_bot_group_ids",
                JsonValue::String(
                    crate::services::qq_bot::normalize_group_ids(&field.value)
                        .map_err(|error| format!("invalid qq_bot_group_ids: {error}"))?,
                ),
            ),
            "telegram_bot_enabled" => (
                "telegram_bot_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "telegram_bot_token" => ("telegram_bot_token", JsonValue::String(field.value.clone())),
            "discord_bot_enabled" => (
                "discord_bot_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "discord_bot_token" => ("discord_bot_token", JsonValue::String(field.value.clone())),
            "discord_bot_hear_other_bots" => (
                "discord_bot_hear_other_bots",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "feishu_bot_enabled" => (
                "feishu_bot_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "feishu_bot_app_id" => ("feishu_bot_app_id", JsonValue::String(field.value.clone())),
            "feishu_bot_app_secret" => (
                "feishu_bot_app_secret",
                JsonValue::String(field.value.clone()),
            ),
            "onebot_bot_enabled" => (
                "onebot_bot_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "onebot_bot_ws_url" => ("onebot_bot_ws_url", JsonValue::String(field.value.clone())),
            "onebot_bot_groups_enabled" => (
                "onebot_bot_groups_enabled",
                JsonValue::Bool(field.value == "true" || field.value == "1"),
            ),
            "onebot_bot_group_ids" => (
                "onebot_bot_group_ids",
                JsonValue::String(
                    myriad_agent_rules::onebot::rules::normalize_onebot_group_allowlist(
                        &field.value,
                    )
                    .map_err(|error| format!("invalid onebot_bot_group_ids: {error}"))?,
                ),
            ),
            "onebot_bot_access_token" => (
                "onebot_bot_access_token",
                JsonValue::String(field.value.clone()),
            ),
            "ai_vendor_sources" => {
                let parsed = serde_json::from_str::<JsonValue>(&field.value)
                    .map_err(|error| format!("invalid ai_vendor_sources JSON: {error}"))?;
                if !parsed.is_array() {
                    return Err("ai_vendor_sources must be a JSON array".to_string());
                }
                let parsed = merge_vendor_source_secrets_with(parsed, vendor_existing.clone())?;
                ("ai_vendor_sources", parsed)
            }
            _ => continue,
        };
        // 掩码：保持库里原值。空密钥：写成 null 清除（与平台凭证同一套）。
        let allow_empty = matches!(
            field.key.as_str(),
            "ai_model"
                | "speech_stt_model"
                | "speech_tts_model"
                | "speech_tts_voice"
                | "ai_source"
                | "lite_ai_source"
                // Cleared: Lite is not used (there is no switch).
                | "lite_ai_model"
                // Cleared: judgments go back to Lite's own model.
                | "aux_judge_model"
                // Cleared: recall goes back to words alone.
                | "aux_embedding_model"
                // Cleared: judgments and embeddings go back to Lite's source.
                | "aux_ai_source"
                // Cleared: embeddings go back to the judgment source.
                | "aux_embedding_source"
                // Cleared: with Pro on, its work goes to Standard.
                | "pro_ai_model"
                | "pro_ai_source"
                | "ai_image_source"
                | "speech_source"
                | "ai_vendor_sources"
                | "qq_bot_enabled"
                | "qq_bot_app_id"
                | "qq_bot_groups_enabled"
                | "qq_bot_group_ids"
                | "telegram_bot_enabled"
                | "discord_bot_enabled"
                | "discord_bot_hear_other_bots"
                | "feishu_bot_enabled"
                | "feishu_bot_app_id"
                | "onebot_bot_enabled"
                | "onebot_bot_groups_enabled"
                | "onebot_bot_group_ids"
                | "onebot_bot_ws_url"
        );
        if is_masked(&field.value) {
            continue;
        }
        if field.value.trim().is_empty() {
            if is_secret_config_field_key(&field.key) {
                updates.insert(key.to_string(), JsonValue::Null);
            } else if allow_empty {
                updates.insert(key.to_string(), json_value);
            }
            continue;
        }
        updates.insert(key.to_string(), json_value);
    }
    // 保存独立 Tripo 3D 配置。密钥掩码必须保留库中原值。
    for field in &config.tripo_config.config_fields {
        let value = field.value.trim();
        match field.key.as_str() {
            "tripo_enabled" => {
                updates.insert(
                    "tripo_enabled".to_string(),
                    JsonValue::Bool(value == "true" || value == "1"),
                );
            }
            "tripo_api_key" => {
                if is_masked(value) {
                    // keep existing
                } else if value.is_empty() {
                    updates.insert("tripo_api_key".to_string(), JsonValue::Null);
                } else {
                    updates.insert(
                        "tripo_api_key".to_string(),
                        JsonValue::String(value.to_string()),
                    );
                }
            }
            "tripo_base_url" | "tripo_model" if !value.is_empty() => {
                updates.insert(field.key.clone(), JsonValue::String(value.to_string()));
            }
            "tripo_face_limit" => {
                if let Ok(parsed) = value.parse::<i64>() {
                    updates.insert(
                        field.key.clone(),
                        JsonValue::Number(parsed.clamp(50, 20_000).into()),
                    );
                }
            }
            "tripo_poll_interval_seconds" => {
                if let Ok(parsed) = value.parse::<i64>() {
                    updates.insert(
                        field.key.clone(),
                        JsonValue::Number(parsed.clamp(2, 60).into()),
                    );
                }
            }
            "tripo_task_timeout_seconds" => {
                if let Ok(parsed) = value.parse::<i64>() {
                    updates.insert(
                        field.key.clone(),
                        JsonValue::Number(parsed.clamp(60, 3_600).into()),
                    );
                }
            }
            "tripo_max_download_mb" => {
                if let Ok(parsed) = value.parse::<i64>() {
                    updates.insert(
                        field.key.clone(),
                        JsonValue::Number(parsed.clamp(1, 150).into()),
                    );
                }
            }
            _ => {}
        }
    }

    // 保存 UI 配置
    for field in &config.ui_config.config_fields {
        let (key, json_value) = match field.key.as_str() {
            // 可清空非敏感串：空串也写库，否则「重置本页」会被下方 is_empty 守卫吞掉
            // 仅持久化策略允许的 URL；非法值跳过以免写入危险 scheme/内网。
            // The policy per key lives in `url_setting_sanitizer`, shared with
            // settings restore (wallpaper: http(s)/same-site path, no private
            // hosts; the rest: scheme/format only, private hosts allowed).
            "wallpaper_url"
            | "site_favicon"
            | "site_og_image"
            | "google_site_verification"
            | "umami_script_url"
            | "proxy_url"
            | "gemini_base_url"
            | "github_api_base_url" => {
                let db_key = if field.key == "wallpaper_url" {
                    "ui_wallpaper_url"
                } else {
                    field.key.as_str()
                };
                if let Some(sanitize) = url_setting_sanitizer(db_key) {
                    insert_sanitized_clearable_url(&mut updates, db_key, &field.value, sanitize);
                }
                continue;
            }
            "site_ai_intro" => {
                // Cap to match SEO AI generate path (~500 chars) so public
                // /llms.txt cannot be bloated via the config bag.
                let capped: String = field.value.chars().take(500).collect();
                updates.insert("site_ai_intro".to_string(), JsonValue::String(capped));
                continue;
            }
            "site_seo_review_cadence" => {
                let cadence = crate::api::seo_policy::normalize_seo_review_cadence(&field.value);
                updates.insert(
                    "site_seo_review_cadence".to_string(),
                    JsonValue::String(cadence.to_string()),
                );
                continue;
            }
            "site_description" => {
                // SERP / OG snippets; generate-copy truncates to 160, save allows a
                // little more so owner-written copy is not chopped at the SERP budget.
                let capped: String = field.value.chars().take(200).collect();
                updates.insert("site_description".to_string(), JsonValue::String(capped));
                continue;
            }
            "site_keywords" => {
                let capped: String = field.value.chars().take(300).collect();
                updates.insert("site_keywords".to_string(), JsonValue::String(capped));
                continue;
            }
            "site_title" | "ga_measurement_id" | "umami_website_id" | "music_source"
            | "site_icp" | "site_gongan" | "cloud_sponsors" | "site_footer_custom"
            | "proxy_bypass" | "merope_voice_voice" => {
                updates.insert(field.key.clone(), JsonValue::String(field.value.clone()));
                continue;
            }
            "merope_voice_mode" => {
                let mode = crate::config::DynamicConfig::voice_mode_choice(&field.value);
                updates.insert(field.key.clone(), JsonValue::String(mode.to_string()));
                continue;
            }
            "site_visibility_policy" => {
                let pol = crate::api::seo_policy::normalize_visibility_policy(&field.value, false);
                updates.insert(
                    "site_visibility_policy".to_string(),
                    JsonValue::String(pol.to_string()),
                );
                // Keep `site_noindex` in lockstep with policy (`private` → true).
                updates.insert(
                    "site_noindex".to_string(),
                    JsonValue::Bool(pol == "private"),
                );
                continue;
            }
            "site_noindex" => {
                // When `site_visibility_policy` is also in this payload, policy is
                // authoritative (and already wrote `site_noindex`). Ignore raw bit.
                let has_policy = config
                    .ui_config
                    .config_fields
                    .iter()
                    .any(|f| f.key == "site_visibility_policy");
                if has_policy {
                    continue;
                }
                let enabled = field.value == "true";
                updates.insert(field.key.clone(), JsonValue::Bool(enabled));
                // Keep `site_visibility_policy` in lockstep (`true` → private, else ai_full).
                updates.insert(
                    "site_visibility_policy".to_string(),
                    JsonValue::String(if enabled {
                        "private".to_string()
                    } else {
                        "ai_full".to_string()
                    }),
                );
                continue;
            }
            "music_playlist_id" => {
                // Accept full NetEase/QQ playlist URLs from the config UI and store numeric id.
                updates.insert(
                    field.key.clone(),
                    JsonValue::String(normalize_music_playlist_id(&field.value)),
                );
                continue;
            }
            "wallpaper_blur" => {
                if let Ok(n) = field.value.parse::<i64>() {
                    ("ui_wallpaper_blur", JsonValue::Number(n.into()))
                } else {
                    continue;
                }
            }
            // Evocative 壁纸动效
            "evocative_parallax" => {
                let enabled = field.value == "true";
                ("ui_evocative_parallax", JsonValue::Bool(enabled))
            }
            "evocative_dynamic_blur" => {
                let enabled = field.value == "true";
                ("ui_evocative_dynamic_blur", JsonValue::Bool(enabled))
            }
            "evocative_ripple" => {
                let enabled = field.value == "true";
                ("ui_evocative_ripple", JsonValue::Bool(enabled))
            }
            "evocative_fps" => {
                if let Ok(n) = field.value.parse::<i64>() {
                    ("ui_evocative_fps", JsonValue::Number(n.into()))
                } else {
                    continue;
                }
            }
            "evocative_ripple_quality" => {
                if let Ok(n) = field.value.parse::<f64>() {
                    ("ui_evocative_ripple_quality", JsonValue::from(n))
                } else {
                    continue;
                }
            }
            "analytics_enabled" => {
                let enabled = field.value != "false" && field.value != "0";
                ("analytics_enabled", JsonValue::Bool(enabled))
            }
            "pwa_enabled" => {
                let enabled = field.value != "false" && field.value != "0";
                ("pwa_enabled", JsonValue::Bool(enabled))
            }
            // base_url 经独立域名 API 改写；bag 若带空串勿覆盖已生效域名
            "base_url" => {
                if field.value.trim().is_empty() {
                    continue;
                }
                ("base_url", JsonValue::String(field.value.clone()))
            }
            "music_enabled" => {
                let enabled = field.value == "true";
                ("music_enabled", JsonValue::Bool(enabled))
            }
            "music_proxy_enabled" => {
                let enabled = field.value != "false" && field.value != "0";
                ("music_proxy_enabled", JsonValue::Bool(enabled))
            }
            "music_preload_enabled" => {
                let enabled = field.value != "false" && field.value != "0";
                ("music_preload_enabled", JsonValue::Bool(enabled))
            }
            "island_show_greeting" => {
                let enabled = field.value != "false" && field.value != "0";
                ("island_show_greeting", JsonValue::Bool(enabled))
            }
            "island_show_weather" => {
                let enabled = field.value != "false" && field.value != "0";
                ("island_show_weather", JsonValue::Bool(enabled))
            }
            "island_show_quote" => {
                let enabled = field.value != "false" && field.value != "0";
                ("island_show_quote", JsonValue::Bool(enabled))
            }
            "island_show_music" => {
                let enabled = field.value != "false" && field.value != "0";
                ("island_show_music", JsonValue::Bool(enabled))
            }
            "island_show_tapp" => {
                let enabled = field.value != "false" && field.value != "0";
                ("island_show_tapp", JsonValue::Bool(enabled))
            }
            "proxy_enabled" => {
                let enabled = field.value == "true";
                ("proxy_enabled", JsonValue::Bool(enabled))
            }
            "memory_saver_enabled" => {
                let enabled = field.value == "true";
                ("memory_saver_enabled", JsonValue::Bool(enabled))
            }
            "precise_location_enabled" => {
                let enabled = field.value == "true";
                ("precise_location_enabled", JsonValue::Bool(enabled))
            }
            "outbound_fake_ip_ranges" => {
                let ranges = crate::services::outbound_security::parse_configured_fake_ip_ranges(
                    &JsonValue::String(field.value.clone()),
                )?;
                // Empty is meaningful: clear the exceptions rather than keep
                // the previous list (or revive the legacy enabled switch).
                updates.insert("outbound_fake_ip_ranges".to_string(), json!(ranges));
                continue;
            }
            "merope_enabled" => {
                let enabled = field.value == "true";
                ("merope_enabled", JsonValue::Bool(enabled))
            }
            "merope_speech_enabled" => {
                let enabled = field.value == "true";
                ("merope_speech_enabled", JsonValue::Bool(enabled))
            }
            _ => continue,
        };
        // 忽略屏蔽值（前端返回的掩码）与空敏感字段，避免覆盖已保存的密钥
        // 非敏感字符串若需允许清空，应在上方 match 中 early-insert（见 proxy_* / site_*）
        if !field.value.is_empty() && !is_masked(&field.value) {
            updates.insert(key.to_string(), json_value);
        }
    }

    Ok(updates)
}

/// Whether a config form field key holds a secret (must not write mask/empty to .env).
///
/// The storage rule (`data_key::is_sensitive_config_key`, which decides what is
/// sealed) is authoritative, so certificates count and quota fields such as
/// `*_tokens` do not. Form fields additionally use bare `key` / `*_key` names.
fn is_secret_config_field_key(field_key: &str) -> bool {
    let k = field_key.to_ascii_lowercase();
    crate::services::data_key::is_sensitive_config_key(&k) || k.ends_with("_key") || k == "key"
}

/// Skip empty or masked secrets so save does not clobber real .env/DB values with ••••.
pub(crate) fn should_write_env_field(field_key: &str, value: &str) -> bool {
    if is_secret_config_field_key(field_key) {
        !value.trim().is_empty() && !is_masked_secret_value(value)
    } else {
        true
    }
}

/// Env keys still dual-written on admin save.
///
/// Outbound proxy and API mirrors (`proxy_*`, `gemini_base_url`,
/// `github_api_base_url`) stay DB-only; runtime reads `DynamicConfig`.
pub(crate) fn deploy_env_key(field_key: &str) -> Option<&'static str> {
    match field_key {
        "base_url" => Some("BASE_URL"),
        _ => None,
    }
}

/// Save deploy keys to `.env`. App credentials stay DB-only.
///
/// Never dual-write UI / platform credentials / AI / Tripo / music / site bag
/// / outbound proxy / API mirrors to `.env` or process env. This path writes
/// only `BASE_URL` (plus site-domain `FRONTEND_URL` / `CORS_ORIGINS` adapt).
///
/// Kept in env:
/// - infra: DATABASE_URL, SERVER_*, JWT_SECRET, CORS_ORIGINS, FRONTEND_*, RUST_LOG
/// - site origin: BASE_URL (+ site-domain FRONTEND_URL / CORS adapt)
async fn save_all_configs(config: &ConfigResponse) -> Result<(), Box<dyn std::error::Error>> {
    use std::fs;
    use std::path::Path;

    // 读取现有的 .env 文件（如果存在）
    let env_path = Path::new(".env");
    let mut env_content = if env_path.exists() {
        // 尝试读取文件，如果失败则从字节读取并替换非 UTF-8 字符
        match fs::read_to_string(env_path) {
            Ok(content) => content,
            Err(e) => {
                tracing::warn!("Failed to read .env as UTF-8: {}, attempting to recover", e);
                // 读取字节并尝试转换，替换无效字符
                let bytes = fs::read(env_path)?;
                String::from_utf8_lossy(&bytes).into_owned()
            }
        }
    } else {
        String::new()
    };

    // Keys emptied on this save (commented `# KEY=`) — must remove_var after dotenv.
    let mut env_keys_to_clear: Vec<&'static str> = Vec::new();

    // Capture previous public origin before rewriting BASE_URL so CORS replace
    // can swap the old entry instead of treating the new value as previous.
    let previous_base_url = crate::api::site_domain::read_env_key(&env_content, "BASE_URL")
        .or_else(|| std::env::var("BASE_URL").ok().filter(|s| !s.is_empty()));

    // Only site origin still dual-writes to .env.
    let mut saved_base_url: Option<String> = None;
    for field in &config.ui_config.config_fields {
        let Some(key) = deploy_env_key(&field.key) else {
            continue;
        };
        if field.key == "base_url" {
            saved_base_url = Some(field.value.clone());
        }
        if !should_write_env_field(&field.key, &field.value) {
            continue;
        }
        env_content = update_env_var(&env_content, key, &field.value)?;
        // Commented `# KEY=` lines do not unset process env after dotenv reload.
        if field.value.trim().is_empty() {
            env_keys_to_clear.push(key);
        }
    }

    // When site base_url changes to a valid origin, also adapt FRONTEND_URL +
    // CORS_ORIGINS for the same origin (site access only — not federation Move).
    // Empty base_url must not wipe CORS_ORIGINS (production panics without it).
    if let Some(ref base) = saved_base_url {
        let base_trim = base.trim();
        if !base_trim.is_empty() {
            match crate::api::site_domain::apply_site_domain_to_env_content(
                &env_content,
                base_trim,
                previous_base_url.as_deref(),
            ) {
                Ok((adapted, _)) => env_content = adapted,
                Err(e) => {
                    // Invalid base_url: leave generic BASE_URL write as-is.
                    tracing::warn!(
                        "Skipping FRONTEND_URL/CORS_ORIGINS adapt for base_url={:?}: {}",
                        base_trim,
                        e
                    );
                }
            }
        }
    }

    // 写回 .env 文件，确保使用 UTF-8 编码
    // 在 Windows 上，确保换行符为 LF，避免编码问题
    let env_content_normalized = env_content.replace("\r\n", "\n");

    // 验证内容是否为有效的 UTF-8
    if !env_content_normalized.is_ascii() {
        tracing::debug!("Config contains non-ASCII characters, ensuring UTF-8 validity");
    }

    fs::write(env_path, env_content_normalized.as_bytes())?;
    tracing::info!("✅ Configuration saved to .env file (deploy keys only)");

    // 重新加载环境变量
    if let Err(e) = dotenvy::from_path_override(env_path) {
        tracing::warn!("⚠️ Failed to reload .env file after saving config: {}", e);
    } else {
        tracing::info!("♻️ Environment variables reloaded after config save");
    }

    // Drop emptied deploy keys from process env (dotenv never unsets missing keys).
    for key in env_keys_to_clear {
        unsafe { std::env::remove_var(key) };
    }

    if let Err(error) = crate::api::system::publish_env_app_config().await {
        tracing::warn!(%error, "failed to publish AppConfig after deploy env save");
    }

    Ok(())
}

/// 更新或添加环境变量
///
/// `pub(crate)` so site-domain migration can rewrite BASE_URL / FRONTEND_URL /
/// CORS_ORIGINS with the same quoting rules as the general config save path.
///
/// Rejects CR/LF/NUL so a value cannot inject extra `.env` entries. Callers
/// must treat `Err` as fail-closed — do not quote or space-replace the break.
pub fn update_env_var(content: &str, key: &str, value: &str) -> Result<String, String> {
    crate::api::setup_bootstrap::validate_env_value(key, value)?;

    let mut lines: Vec<String> = content.lines().map(|s| s.to_string()).collect();
    let key_prefix = format!("{}=", key);

    // 处理值：如果包含空格、特殊字符或中文，用引号包裹
    let sanitized_value = if value.is_empty() {
        String::new()
    } else if value.contains(' ') || value.contains('#') || value.chars().any(|c| c > '\u{007F}') {
        // 转义内部的引号和反斜杠
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{}\"", escaped)
    } else {
        value.to_string()
    };

    let new_line = if value.is_empty() {
        format!("# {}=", key) // 空值时注释掉
    } else {
        format!("{}={}", key, sanitized_value)
    };

    // 查找是否已存在该键
    let mut found = false;
    for line in &mut lines {
        if line.starts_with(&key_prefix) || line.starts_with(&format!("# {}", key_prefix)) {
            *line = new_line.clone();
            found = true;
            break;
        }
    }

    // 如果不存在，添加到末尾
    if !found {
        lines.push(new_line);
    }

    Ok(lines.join("\n") + "\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::config::types::{AiConfig, ConfigField, ConfigResponse};
    use serde_json::json;

    fn vendor_field(value: &str) -> ConfigResponse {
        ConfigResponse {
            ai_config: AiConfig {
                config_fields: vec![ConfigField {
                    key: "ai_vendor_sources".to_string(),
                    value: value.to_string(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn invalid_config_save_is_bad_request_not_storage_failure() {
        let src = include_str!("save.rs");
        let update = src
            .split("pub async fn update_config")
            .nth(1)
            .and_then(|rest| rest.split("enum ConfigPersistError").next())
            .expect("update_config");
        assert!(update.contains("config_invalid"));
        assert!(update.contains("bad_request"));
        assert!(update.contains("config_save_failed"));
        let persist = src
            .split("async fn save_to_database")
            .nth(1)
            .and_then(|rest| rest.split("fn merge_vendor_source_secrets_with").next())
            .expect("save_to_database");
        assert!(persist.contains("ConfigPersistError::Invalid"));
        assert!(!persist.contains("ErrorKind::InvalidInput"));
    }

    fn ai_fields(fields: &[(&str, &str)]) -> ConfigResponse {
        ConfigResponse {
            ai_config: AiConfig {
                config_fields: fields
                    .iter()
                    .map(|(key, value)| ConfigField {
                        key: key.to_string(),
                        value: value.to_string(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn tier_validation_accepts_the_factory_form_but_not_partial_credential_removal() {
        let defaults = crate::api::config::defaults::config_defaults();
        let fields: Vec<_> = defaults
            .ai_config
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let reset = collect_database_updates(&ai_fields(&fields)).unwrap();
        let mut configured = reset.clone();
        configured.insert("provider_openrouter_api_key".into(), json!("test"));
        let clear =
            collect_database_updates(&ai_fields(&[("provider_openrouter_api_key", "")])).unwrap();
        assert!(validate_tier_updates(configured.clone(), &clear).is_err());
        configured.insert("ai_source".into(), json!("openai"));
        configured.insert("ai_model".into(), json!("custom"));
        configured.insert("provider_openai_api_key".into(), json!("test"));
        configured.remove("provider_openrouter_api_key");
        let switch = collect_database_updates(&ai_fields(&[("ai_source", "openrouter")])).unwrap();
        assert!(validate_tier_updates(configured.clone(), &switch).is_err());
        assert!(validate_tier_updates(configured, &reset).is_ok());
    }

    #[test]
    fn tier_validation_distinguishes_chat_from_voice_and_embeddings() {
        for (slug, kind, preset, allowed) in [
            ("mneme", "openai_compatible", "", false),
            ("mneme-2", "openai_compatible", "", false),
            ("other", "custom", " Mneme ", false),
            ("other", " Tencent ", "", false),
            ("other", "agora", "", false),
            ("hunyuan", "openai_compatible", "tencentHunyuan", true),
            ("legacy-gw", "custom", "", true),
            ("legacy-gw", "anthropic", "", true),
        ] {
            let vendors = json!([{"slug":slug,"kind":kind,"preset":preset,"display_name":"Test",
                "base_url":"https://example.test/v1","enabled":true,"credential_mode":"none"}]);
            let changes = collect_database_updates(&ai_fields(&[
                ("ai_vendor_sources", &vendors.to_string()),
                ("ai_source", slug),
                ("ai_model", "custom"),
            ]))
            .unwrap();
            assert_eq!(
                validate_tier_updates(Default::default(), &changes).is_ok(),
                allowed,
                "{slug}/{kind}/{preset}"
            );
        }
    }

    #[test]
    fn tier_validation_uses_merged_settings_and_respects_inheritance() {
        let stored = collect_database_updates(&ai_fields(&[
            ("ai_source", "openai"),
            ("ai_model", "custom"),
            ("provider_openai_api_key", "test"),
            ("lite_ai_model", "small"),
        ]))
        .unwrap();
        let check = |fields: &[(&str, &str)]| {
            validate_tier_updates(
                stored.clone(),
                &collect_database_updates(&ai_fields(fields)).unwrap(),
            )
        };
        assert!(check(&[("lite_ai_source", "missing")]).is_err());
        assert!(check(&[("ai_model", " ")]).is_err());
        assert!(check(&[("provider_openai_api_key", "")]).is_err());
        assert!(check(&[("lite_ai_source", "missing"), ("lite_ai_model", "")]).is_ok());
        assert!(check(&[("pro_ai_source", "missing"), ("pro_enabled", "false")]).is_ok());
        assert!(
            check(&[
                ("pro_ai_source", "missing"),
                ("pro_enabled", "true"),
                ("pro_ai_model", "")
            ])
            .is_ok()
        );
        assert!(
            check(&[
                ("pro_ai_source", "missing"),
                ("pro_enabled", "true"),
                ("pro_ai_model", "large")
            ])
            .is_err()
        );
        assert!(check(&[("ai_model", "another-custom-name")]).is_ok());
    }

    #[test]
    fn adding_a_standby_vendor_leaves_existing_tiers_untouched() {
        let vendors = json!([{"slug":"standby","kind":"custom","display_name":"Standby",
            "enabled":true,"base_url":"https://example.test/v1","credential_mode":"none"}]);
        let changes = collect_database_updates(&vendor_field(&vendors.to_string())).unwrap();
        assert!(validate_tier_updates(Default::default(), &changes).is_ok());
    }

    #[test]
    fn legacy_missing_credentials_only_block_new_invalid_bindings() {
        let updates =
            collect_database_updates(&ai_fields(&[("ai_model", "deepseek-flash")])).unwrap();
        assert!(validate_tier_updates(Default::default(), &updates).is_err());
        assert!(validate_tier_updates(updates.clone(), &updates).is_ok());
    }

    #[test]
    fn each_tier_saves_one_model_and_lite_can_be_cleared() {
        let saved = collect_database_updates(&ai_fields(&[
            ("ai_model", "minimax/minimax-m3"),
            ("lite_ai_model", ""),
            ("pro_ai_model", "anthropic/claude-opus-5.5"),
            ("aux_judge_model", ""),
            ("aux_embedding_model", "perplexity/pplx-embed-v1-0.6b"),
        ]))
        .unwrap();
        assert_eq!(saved.get("ai_model"), Some(&json!("minimax/minimax-m3")));
        // Cleared: Lite is not used.
        assert_eq!(saved.get("lite_ai_model"), Some(&json!("")));
        assert_eq!(saved.get("aux_judge_model"), Some(&json!("")));
        assert_eq!(
            saved.get("aux_embedding_model"),
            Some(&json!("perplexity/pplx-embed-v1-0.6b"))
        );
        // Old field names from a stale page are not saved.
        let stale = collect_database_updates(&ai_fields(&[
            ("lite_enabled", "true"),
            ("lite_openai_model", "lite/model"),
            ("provider", "openai"),
        ]))
        .unwrap();
        assert!(
            stale.is_empty(),
            "stale AI fields must not produce database updates"
        );
    }

    #[test]
    fn collect_database_updates_does_not_take_the_config_lock() {
        let src = include_str!("save.rs");
        let collect = src
            .split("pub(crate) fn collect_database_updates(")
            .nth(1)
            .and_then(|rest| {
                rest.split("pub(crate) fn collect_database_updates_with_vendor")
                    .next()
            })
            .expect("collect_database_updates");
        assert!(!collect.contains("try_read"));
        assert!(!collect.contains("GLOBAL_DYNAMIC_CONFIG"));
        assert!(collect.contains("Ok(Vec::new())"));
    }

    #[test]
    fn invalid_vendor_source_json_is_rejected_not_saved_as_empty_array() {
        let err =
            collect_database_updates(&vendor_field("not-json")).expect_err("must fail closed");
        assert!(err.to_string().contains("ai_vendor_sources"));
        let err = collect_database_updates(&vendor_field(r#"{"api_key":"sk"}"#))
            .expect_err("object must not become []");
        assert!(err.to_string().contains("array"));
    }

    #[test]
    fn valid_vendor_source_array_is_collected() {
        let updates = collect_database_updates(&vendor_field(
            r#"[{"slug":"openai","kind":"openai","display_name":"OpenAI","enabled":true,"api_key":"sk-live"}]"#,
        ))
        .expect("valid array");
        let sources = updates
            .get("ai_vendor_sources")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0]["api_key"], json!("sk-live"));
    }

    #[test]
    fn masked_vendor_secrets_are_not_cleared_when_existing_lookup_fails() {
        let incoming = json!([{
            "slug": "openai",
            "kind": "openai",
            "display_name": "OpenAI",
            "enabled": true,
            "api_key": "••••••••"
        }]);
        let err = merge_vendor_source_secrets_with(incoming, Err("locked".to_string()))
            .expect_err("lock failure must not mean no secrets");
        assert!(err.to_string().contains("locked"));
    }

    #[test]
    fn masked_vendor_secrets_keep_existing_values_when_lookup_succeeds() {
        let incoming = json!([{
            "slug": "openai",
            "kind": "openai",
            "display_name": "OpenAI",
            "enabled": true,
            "api_key": "••••••••",
            "secret_id": "••••••••",
            "secret_key": "••••••••"
        }]);
        let existing = vec![crate::config::AiVendorSource {
            slug: "openai".to_string(),
            kind: "openai".to_string(),
            display_name: "OpenAI".to_string(),
            enabled: true,
            api_key: Some("sk-keep".to_string()),
            secret_id: Some("sid-keep".to_string()),
            secret_key: Some("skey-keep".to_string()),
            ..Default::default()
        }];
        let merged = merge_vendor_source_secrets_with(incoming, Ok(existing)).unwrap();
        assert_eq!(merged[0]["api_key"], json!("sk-keep"));
        assert_eq!(merged[0]["secret_id"], json!("sid-keep"));
        assert_eq!(merged[0]["secret_key"], json!("skey-keep"));
    }

    #[test]
    fn masked_vendor_secrets_without_stored_value_are_input_errors() {
        let incoming = json!([{
            "slug": "openai",
            "kind": "openai",
            "display_name": "OpenAI",
            "enabled": true,
            "api_key": "••••••••"
        }]);
        let err = merge_vendor_source_secrets_with(incoming, Ok(Vec::new()))
            .expect_err("mask with no stored secret must not become empty");
        assert!(err.contains("no stored secret"), "{err}");
    }
}
