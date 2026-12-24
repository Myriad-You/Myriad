//! What a reset in /config restores: the factory configuration, as the form
//! shows it.
//!
//! The factory configuration is the one a new site is seeded with
//! ([`crate::db::schema_check::factory_config`]). It is drawn by the same
//! [`config_response`] that draws the form, so every field the form shows has
//! a default and the editor keeps no table of its own.
use std::collections::BTreeMap;

use super::build::{FieldValues, config_response};
use super::types::{ConfigDefaults, ConfigField, PlatformDefaults};
use crate::config::DynamicConfig;

/// The site URL is changed through its own endpoint; a blank one in the form
/// is ignored on save (`save.rs`), so a reset cannot restore it.
const NOT_RESET: [&str; 1] = ["base_url"];

pub(super) fn config_defaults() -> ConfigDefaults {
    settings_of(&crate::db::schema_check::factory_config())
}

/// Every setting of `stored` as the form writes it. Blank choices stay blank:
/// a reset Lite source follows Standard again rather than naming its source.
fn settings_of(stored: &DynamicConfig) -> ConfigDefaults {
    let form = config_response(stored, false, FieldValues::AsStored);
    ConfigDefaults {
        platforms: form
            .platforms
            .iter()
            .map(|platform| {
                (
                    platform.name.clone(),
                    PlatformDefaults {
                        enabled: platform.enabled,
                        has_token: platform.has_token,
                        config_fields: values(&platform.config_fields),
                    },
                )
            })
            .collect(),
        auto_fetch: form.auto_fetch.unwrap_or_default(),
        ai_config: values(&form.ai_config.config_fields),
        tripo_config: values(&form.tripo_config.config_fields),
        ui_config: values(&form.ui_config.config_fields),
    }
}

/// Settable fields only: a read-only field reports state, it is not a setting.
fn values(fields: &[ConfigField]) -> BTreeMap<String, String> {
    fields
        .iter()
        .filter(|field| field.field_type != "readonly" && !NOT_RESET.contains(&field.key.as_str()))
        .map(|field| (field.key.clone(), field.value.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{Value, json};

    use super::*;
    use crate::api::config::types::{ConfigResponse, PlatformAutoFetchConfig};
    use crate::db::schema_check::factory_config;
    use crate::services::config_service::ConfigService;

    /// The `configurations` rows holding `config`.
    fn rows_of(config: &DynamicConfig) -> HashMap<String, Value> {
        let Value::Object(rows) = serde_json::to_value(config).expect("config serializes") else {
            panic!("config serializes as an object");
        };
        rows.into_iter().collect()
    }

    /// Saves `form` over `rows` as `POST /api/config` does, and reads it back.
    fn save(rows: &mut HashMap<String, Value>, form: &ConfigResponse) -> DynamicConfig {
        rows.extend(super::super::save::collect_database_updates(form).expect("form saves"));
        ConfigService::parse_config(rows.clone())
    }

    /// A value unlike the field's default that the save path accepts.
    fn configured_value(field: &ConfigField, default: &str) -> String {
        let value = match field.key.as_str() {
            "wallpaper_url" => "https://example.com/wallpaper.webp",
            "site_favicon" => "https://example.com/favicon.png",
            "site_og_image" => "https://example.com/og.png",
            "google_site_verification" => "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG",
            "umami_script_url" => "https://example.com/script.js",
            "proxy_url" => "http://127.0.0.1:7890",
            "gemini_base_url" | "github_api_base_url" => "https://example.com",
            "site_visibility_policy" => "private",
            "site_seo_review_cadence" => "weekly",
            "merope_voice_mode" => "omni",
            "music_enabled" => "true",
            "music_playlist_id" => "123456",
            "qq_bot_group_ids" | "onebot_bot_group_ids" => "123456",
            "outbound_fake_ip_ranges" => "198.18.0.0/15",
            "ai_vendor_sources" => {
                return json!([{
                    "slug": "configured",
                    "kind": "openai_compatible",
                    "display_name": "Configured",
                    "enabled": true,
                    "credential_mode": "own",
                    "api_key": "sk-configured",
                    "base_url": "https://example.com/v1",
                }])
                .to_string();
            }
            _ => match default {
                "true" => "false",
                "false" => "true",
                _ => {
                    if let Ok(number) = default.parse::<i64>() {
                        return (number + 1).to_string();
                    }
                    if let Ok(number) = default.parse::<f64>() {
                        return (number / 2.0).to_string();
                    }
                    return format!("configured-{}", field.key);
                }
            },
        };
        value.to_string()
    }

    /// `form` with every setting replaced by `value(field, default)`.
    fn fill(
        form: &mut ConfigResponse,
        defaults: &ConfigDefaults,
        value: impl Fn(&ConfigField, &str) -> String,
    ) {
        for (fields, section) in [
            (&mut form.ai_config.config_fields, &defaults.ai_config),
            (&mut form.tripo_config.config_fields, &defaults.tripo_config),
            (&mut form.ui_config.config_fields, &defaults.ui_config),
        ] {
            for field in fields.iter_mut() {
                if let Some(default) = section.get(&field.key) {
                    field.value = value(field, default);
                }
            }
        }
        for platform in &mut form.platforms {
            let section = &defaults.platforms[&platform.name];
            for field in &mut platform.config_fields {
                field.value = value(field, &section.config_fields[&field.key]);
            }
        }
    }

    /// Every pair that differs, as `section.key: seen != expected`.
    fn differences(seen: &ConfigDefaults, expected: &ConfigDefaults) -> Vec<String> {
        let mut out = Vec::new();
        for (section, seen, expected) in [
            ("ai_config", &seen.ai_config, &expected.ai_config),
            ("tripo_config", &seen.tripo_config, &expected.tripo_config),
            ("ui_config", &seen.ui_config, &expected.ui_config),
        ] {
            for (key, value) in expected {
                if seen.get(key) != Some(value) {
                    out.push(format!("{section}.{key}: {:?} != {value:?}", seen.get(key)));
                }
            }
        }
        for (name, expected) in &expected.platforms {
            let seen = &seen.platforms[name];
            if (seen.enabled, seen.has_token) != (expected.enabled, expected.has_token) {
                out.push(format!("{name}: enabled/has_token differ"));
            }
            for (key, value) in &expected.config_fields {
                if seen.config_fields.get(key) != Some(value) {
                    out.push(format!(
                        "{name}.{key}: {:?} != {value:?}",
                        seen.config_fields.get(key)
                    ));
                }
            }
        }
        out
    }

    #[test]
    fn a_reset_restores_every_setting_of_a_configured_site() {
        let factory = factory_config();
        let defaults = config_defaults();
        let mut rows = rows_of(&factory);

        // An owner who has changed every setting the form shows.
        let mut form = config_response(&factory, true, FieldValues::AsStored);
        fill(&mut form, &defaults, configured_value);
        for platform in &mut form.platforms {
            platform.enabled = true;
        }
        form.auto_fetch = Some(PlatformAutoFetchConfig {
            enabled: true,
            interval_hours: 6,
        });
        let configured_site = save(&mut rows, &form);
        let configured = settings_of(&configured_site);
        let mut unchanged = Vec::new();
        for (section, seen, expected) in [
            ("ai_config", &configured.ai_config, &defaults.ai_config),
            (
                "tripo_config",
                &configured.tripo_config,
                &defaults.tripo_config,
            ),
            ("ui_config", &configured.ui_config, &defaults.ui_config),
        ] {
            for (key, value) in expected {
                if seen.get(key) == Some(value) {
                    unchanged.push(format!("{section}.{key}"));
                }
            }
        }
        assert!(
            unchanged.is_empty(),
            "give these a configured value in `configured_value`: {unchanged:?}"
        );

        // The editor's reset: the page it loaded, every setting at its default.
        let mut reset = config_response(&configured_site, false, FieldValues::Effective);
        fill(&mut reset, &defaults, |_, default| default.to_string());
        for platform in &mut reset.platforms {
            platform.enabled = defaults.platforms[&platform.name].enabled;
        }
        reset.auto_fetch = Some(defaults.auto_fetch.clone());
        let after = save(&mut rows, &reset);

        let differ = differences(&settings_of(&after), &defaults);
        assert!(differ.is_empty(), "a reset left these: {differ:#?}");
        assert_eq!(after.enable_auto_fetch, factory.enable_auto_fetch);
        assert_eq!(after.fetch_interval_hours, factory.fetch_interval_hours);
        // And the page shows what it shows on a new site.
        let shown = |config: &DynamicConfig| {
            serde_json::to_value(config_response(config, false, FieldValues::Effective))
                .expect("form serializes")
        };
        assert_eq!(shown(&after), shown(&factory));
    }

    #[test]
    fn every_setting_the_form_shows_has_a_default() {
        let defaults = config_defaults();
        let form = config_response(&factory_config(), false, FieldValues::Effective);
        for (fields, section) in [
            (&form.ai_config.config_fields, &defaults.ai_config),
            (&form.tripo_config.config_fields, &defaults.tripo_config),
            (&form.ui_config.config_fields, &defaults.ui_config),
        ] {
            let settable: Vec<&str> = fields
                .iter()
                .filter(|field| field.field_type != "readonly" && field.key != "base_url")
                .map(|field| field.key.as_str())
                .collect();
            let defaulted: Vec<&str> = section.keys().map(String::as_str).collect();
            let mut settable_sorted = settable.clone();
            settable_sorted.sort_unstable();
            assert_eq!(settable_sorted, defaulted);
            for field in fields.iter().filter(|field| field.field_type == "password") {
                assert_eq!(section[&field.key], "", "{} resets to no secret", field.key);
            }
        }
        for platform in &form.platforms {
            let section = &defaults.platforms[&platform.name];
            assert_eq!(
                platform.config_fields.len(),
                section.config_fields.len(),
                "{}",
                platform.name
            );
            for field in platform
                .config_fields
                .iter()
                .filter(|field| field.field_type == "password")
            {
                assert_eq!(
                    section.config_fields[&field.key], "",
                    "{}.{} resets to no secret",
                    platform.name, field.key
                );
            }
        }
        assert_eq!(defaults.platforms.len(), form.platforms.len());
    }

    #[test]
    fn defaults_are_the_factory_not_the_environment_or_the_site() {
        let defaults = config_defaults();
        // A blank choice stays blank: Lite and Pro follow Standard again.
        assert_eq!(defaults.ai_config["lite_ai_source"], "");
        assert_eq!(defaults.ai_config["pro_ai_source"], "");
        assert_eq!(defaults.ai_config["aux_ai_source"], "");
        assert_eq!(defaults.ai_config["aux_embedding_source"], "");
        assert_eq!(defaults.ui_config["merope_voice_mode"], "");
        let factory = factory_config();
        assert_eq!(defaults.ai_config["ai_model"], factory.ai_model);
        assert_eq!(defaults.tripo_config["tripo_model"], factory.tripo_model);
        assert_eq!(defaults.ui_config["site_visibility_policy"], "ai_full");
        assert_eq!(defaults.ui_config["site_seo_review_cadence"], "off");
        assert!(!defaults.ui_config.contains_key("base_url"));
        assert!(
            !defaults
                .ui_config
                .contains_key("merope_voice_mode_effective")
        );
        assert_eq!(
            defaults.platforms["Bangumi"].config_fields["user_agent"],
            "myriad/Myriad"
        );
    }

    /// `shared/config_reset_keys.json` is what the editor checks its own reset
    /// pages against (`configResetContract.test.ts`).
    #[test]
    fn the_shared_contract_lists_every_setting_with_a_default() {
        let defaults = config_defaults();
        let keys = |section: &BTreeMap<String, String>| section.keys().cloned().collect::<Vec<_>>();
        let ours = json!({
            "ai_config": keys(&defaults.ai_config),
            "tripo_config": keys(&defaults.tripo_config),
            "ui_config": keys(&defaults.ui_config),
            "platforms": defaults
                .platforms
                .iter()
                .map(|(name, platform)| (name.clone(), json!(keys(&platform.config_fields))))
                .collect::<serde_json::Map<_, _>>(),
        });
        let shared: Value =
            serde_json::from_str(include_str!("../../../../shared/config_reset_keys.json"))
                .expect("shared/config_reset_keys.json");
        assert_eq!(
            shared,
            ours,
            "write this to shared/config_reset_keys.json:\n{}",
            serde_json::to_string_pretty(&ours).expect("serializes")
        );
    }

    #[test]
    fn defaults_are_never_read_from_a_request_or_a_backup() {
        let request: ConfigResponse = serde_json::from_value(json!({
            "defaults": { "ai_config": { "ai_model": "injected" } }
        }))
        .expect("request parses");
        assert!(request.defaults.is_none());
        let saved = serde_json::to_value(ConfigResponse::default()).expect("serializes");
        assert!(saved.get("defaults").is_none());
    }
}
