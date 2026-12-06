//! Admin config response bag types.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfigResponse {
    /// Only in `GET /api/config`: what each field holds on a site nobody has
    /// configured yet, which a reset restores. Never read from a request or
    /// a settings backup.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Box<ConfigDefaults>>,
    pub platforms: Vec<PlatformConfig>,
    pub auto_fetch: Option<PlatformAutoFetchConfig>,
    pub ai_config: AiConfig,
    pub tripo_config: TripoConfig,
    pub ui_config: UiConfig,
}

/// Each section's fields as `key → value`, platforms by name.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ConfigDefaults {
    pub platforms: BTreeMap<String, PlatformDefaults>,
    pub auto_fetch: PlatformAutoFetchConfig,
    pub ai_config: BTreeMap<String, String>,
    pub tripo_config: BTreeMap<String, String>,
    pub ui_config: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlatformDefaults {
    pub enabled: bool,
    pub has_token: bool,
    pub config_fields: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PlatformAutoFetchConfig {
    pub enabled: bool,
    pub interval_hours: i32,
}

impl Default for PlatformAutoFetchConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            interval_hours: 24,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct PlatformConfig {
    pub name: String,
    pub enabled: bool,
    pub has_token: bool,
    pub config_fields: Vec<ConfigField>,
    pub description: String,
    pub icon: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct ConfigField {
    pub key: String,
    pub label: String,
    pub field_type: String,
    pub value: String,
    pub placeholder: String,
    pub required: bool,
}

/// 管理端 `ai_config`：只暴露 bag（`config_fields`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AiConfig {
    pub config_fields: Vec<ConfigField>,
}

/// 独立的 3D 生成配置。它不属于图片生成 provider；图片只作为 3D 管线输入。
/// 管理端只暴露 bag（`config_fields`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TripoConfig {
    pub config_fields: Vec<ConfigField>,
}

/// 管理端 `ui_config`：**只暴露 bag**（`config_fields`）。
/// 保存只读 bag，公开运行时配置走 `GET /api/config/ui`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    pub config_fields: Vec<ConfigField>,
    /// 只读：库里没存网站地址时，部署环境里站点实际在用的地址；保存时忽略。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_base_url: Option<String>,
}
