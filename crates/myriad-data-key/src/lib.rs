//! Data encryption key for Myriad configuration secrets and federation private-key envelopes.
//!
//! Workspace crate so `federation` and `services` share one AES-GCM keying path without
//! layering through the HTTP `api` tree. Ciphertext format: `myriad-enc:v1:<nonce>:<ct>`.
//!
//! DB migration of legacy plaintext rows stays in the backend (SeaORM); pure crypto lives here.

//! 数据加密密钥（配置密钥 / 联邦私钥的信封密钥）
//!
//! # 背景
//!
//! 修复前有两个问题：
//!
//! 1. `configurations.is_encrypted` 只是一个布尔列。它按 key 名把 `*_api_key` /
//!    `*_token` / `*_secret` 标成"已加密"，但全仓没有任何加解密代码，值就是明文
//!    落库。任何拿到数据库副本的路径（`pg_dump`、面板的数据库管理、只读副本、
//!    updater 的 pgdata 快照）都能直接读到全部平台密钥与 OAuth secret。
//! 2. 联邦私钥确实加密了，但 AES 密钥派生自 `JWT_SECRET`。于是轮换 `JWT_SECRET`
//!    （即 session 密钥泄露后的标准处置）会让历史私钥永久无法解密 —— 实例丢掉
//!    ActivityPub 身份，全部既有关注关系作废。结果就是没人敢轮换。
//!
//! # 密钥来源
//!
//! 按顺序解析，先命中者生效：
//!
//! 1. `MYRIAD_DATA_KEY` 环境变量（base64 的 32 字节）—— 给希望用外部机制托管
//!    密钥的部署。无效值是硬错误，不会悄悄忽略。
//! 2. `{DATA_DIR}/.secret-key` 文件 —— **默认路径**。不存在时自动生成，权限 0600。
//! 3. 显式迁移：`MYRIAD_MIGRATE_DATA_KEY_FROM_JWT=1` 时把历史上 JWT_SECRET
//!    派生的 32 字节写入密钥文件。这不是运行时兜底。
//!
//! 选文件而不是环境变量，对已有部署有三个具体好处：
//!
//! - `DATA_DIR` 已经是挂载好的卷（compose 里的 `backend_data`），升级**不需要**
//!   改 compose、改 `.env` 或任何手工步骤，也不会被 updater 的自动升级绕过。
//! - 它和数据库不在同一个备份域：PostgreSQL 走 `./pgdata` bind mount，
//!   `backend_data` 是具名卷。所有泄露数据库的路径都拿不到这个密钥文件 ——
//!   这正是加密方案成立的前提。
//! - 它不必常驻程序环境变量表。MCP 仅继承白名单环境变量，白名单不含数据密钥
//!   （见 `crates/myriad-mcp/src/transport.rs`）。文件存储本身不构成 MCP 隔离：
//!   运行第三方代码的沙箱仍必须禁止访问后端数据卷。
//!
//! 读/写密钥文件失败时拒绝启动。运行时从 JWT_SECRET 派生会让不同进程在
//! 文件不可用时各自落下一把互不兼容的钥匙。
//!
//! # 密文格式
//!
//! `myriad-enc:v1:<base64(nonce)>:<base64(ciphertext)>`
//!
//! 前缀带版本号，所以将来轮换密钥时可以新旧并存、惰性重加密，不会重演
//! 「JWT_SECRET 一换全盘解不开」的死局。前缀足够长，不会和真实配置值撞上。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aes_gcm::{Aes256Gcm, Key, KeyInit, Nonce, aead::Aead};
use anyhow::{Context, Result, anyhow};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

const AES_NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

/// 密文前缀。改动它等于换格式，必须同时保留旧前缀的解密路径。
pub const CIPHERTEXT_PREFIX: &str = "myriad-enc:v1:";

/// What every subkey's derivation begins with ([`DataKey::derive_subkey`]).
const SUBKEY_LABEL: &[u8] = b"myriad-data-key-subkey-v1\0";

/// 密钥文件名（位于 `DATA_DIR` 下）
const KEY_FILE_NAME: &str = ".secret-key";

/// 密钥来源，仅用于日志与诊断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    /// `MYRIAD_DATA_KEY` 环境变量
    Env,
    /// `{DATA_DIR}/.secret-key`（已存在）
    File,
    /// `{DATA_DIR}/.secret-key`（本次启动新建）
    Generated,
}

impl KeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            KeySource::Env => "env:MYRIAD_DATA_KEY",
            KeySource::File => "file",
            KeySource::Generated => "file(generated)",
        }
    }
}

pub struct DataKey {
    key: [u8; KEY_LEN],
    source: KeySource,
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataKey")
            .field("source", &self.source)
            .field("fingerprint", &self.fingerprint())
            .finish()
    }
}

static DATA_KEY: OnceLock<DataKey> = OnceLock::new();

impl DataKey {
    pub fn source(&self) -> KeySource {
        self.source
    }

    /// 密钥指纹（SHA-256 前 8 个 hex 字符）。
    ///
    /// 用于在日志里确认"换机后用的还是同一把钥匙"，本身不泄露密钥。
    pub fn fingerprint(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(b"myriad-data-key-fingerprint:");
        hasher.update(self.key);
        hex::encode(&hasher.finalize()[..4])
    }

    /// A 32-byte key for one purpose, derived from the data key.
    ///
    /// HMAC-SHA256 under the data key over a fixed label, the length of
    /// `purpose` (4 bytes, big-endian) and `purpose`, so no two purposes and
    /// no other use of the data key give the same bytes. `purpose` is a
    /// constant naming one use (`"rig-api-key-hash-v1"`), never input from a
    /// request. The result is as secret as the data key: it is used inside
    /// this process and never stored, logged or sent anywhere.
    pub fn derive_subkey(&self, purpose: &'static str) -> [u8; KEY_LEN] {
        let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&self.key)
            .expect("HMAC takes a key of any length");
        mac.update(SUBKEY_LABEL);
        let len = u32::try_from(purpose.len()).expect("a purpose is a short constant");
        mac.update(&len.to_be_bytes());
        mac.update(purpose.as_bytes());
        mac.finalize().into_bytes().into()
    }

    /// A data key of the given bytes, for tests: this crate's, and those of
    /// crates that turn on its `test-key` feature as a dev-dependency. Not
    /// in a build that ships.
    #[cfg(any(test, feature = "test-key"))]
    pub fn from_key_bytes(key: [u8; KEY_LEN]) -> Self {
        Self {
            key,
            source: KeySource::Env,
        }
    }

    /// Build AES-256-GCM from the fixed 32-byte data key.
    ///
    /// Explicit `Key::<Aes256Gcm>::from_slice` keeps fixed-size keying clear and
    /// avoids fallible `new_from_slice` plus `anyhow::Context` (needs
    /// crypto-common 0.1 `std`, no longer pulled in via sha2 0.11).
    /// `from_slice` is deprecated on generic-array 0.14; still the aes-gcm 0.10 path.
    #[allow(deprecated)]
    fn aes_cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&self.key))
    }

    /// 加密为 `myriad-enc:v1:<nonce>:<ct>`
    pub fn encrypt(&self, plaintext: &str) -> Result<String> {
        let cipher = self.aes_cipher();
        let nonce_bytes = rand::random::<[u8; AES_NONCE_LEN]>();
        let ciphertext = cipher
            .encrypt(&Nonce::from(nonce_bytes), plaintext.as_bytes())
            .map_err(|e| anyhow!("AES-GCM encryption failed: {e}"))?;
        Ok(format!(
            "{}{}:{}",
            CIPHERTEXT_PREFIX,
            BASE64.encode(nonce_bytes),
            BASE64.encode(&ciphertext)
        ))
    }

    /// 解密 `myriad-enc:v1:` 密文。
    ///
    /// 传入的不是本格式密文时返回 `Err` —— 调用方据此判断"这是遗留明文"。
    pub fn decrypt(&self, stored: &str) -> Result<String> {
        let rest = stored
            .strip_prefix(CIPHERTEXT_PREFIX)
            .ok_or_else(|| anyhow!("not a {CIPHERTEXT_PREFIX} ciphertext"))?;
        let (nonce_b64, ct_b64) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("malformed ciphertext: missing nonce separator"))?;

        let nonce_bytes: [u8; AES_NONCE_LEN] = BASE64
            .decode(nonce_b64)
            .context("Failed to decode nonce")?
            .try_into()
            .map_err(|_| anyhow!("Invalid nonce length"))?;
        let ciphertext = BASE64
            .decode(ct_b64)
            .context("Failed to decode ciphertext")?;

        let cipher = self.aes_cipher();
        let plaintext = cipher
            .decrypt(&Nonce::from(nonce_bytes), ciphertext.as_ref())
            .map_err(|e| anyhow!("AES-GCM decryption failed: {e}"))?;
        String::from_utf8(plaintext).context("Decrypted value is not valid UTF-8")
    }
}

/// 某个存储值是否是本模块产出的密文。
pub fn is_ciphertext(stored: &str) -> bool {
    stored.starts_with(CIPHERTEXT_PREFIX)
}

/// 密钥文件路径：`{DATA_DIR}/.secret-key`
fn key_file_path() -> PathBuf {
    let root = std::env::var("DATA_DIR").unwrap_or_else(|_| "data".to_string());
    Path::new(&root).join(KEY_FILE_NAME)
}

fn parse_key_material(raw: &str) -> Option<[u8; KEY_LEN]> {
    let bytes = BASE64.decode(raw.trim()).ok()?;
    bytes.try_into().ok()
}

fn write_key_file(path: &Path, encoded: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Write privately, then publish with a no-replace link so concurrent
    // starters never observe a truncated destination.
    let temp = path.with_file_name(format!(
        ".{}.tmp-{:x}",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("secret-key"),
        rand::random::<u64>()
    ));

    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options.open(&temp)?;
        writeln!(file, "{encoded}")?;
        file.sync_all()?;
    }

    let published = std::fs::hard_link(&temp, path);
    let _ = std::fs::remove_file(&temp);
    published?;
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        let dir = std::fs::File::open(parent).map_err(|error| {
            std::io::Error::new(
                error.kind(),
                format!("failed to sync parent directory {}: {error}", parent.display()),
            )
        })?;
        dir.sync_all()?;
    }
    Ok(())
}

fn env_flag_enabled(name: &str) -> bool {
    matches!(
        std::env::var(name),
        Ok(value) if value == "1" || value.eq_ignore_ascii_case("true")
    )
}

fn load_or_create() -> Result<DataKey> {
    load_or_create_from(
        std::env::var("MYRIAD_DATA_KEY").ok().as_deref(),
        &key_file_path(),
        std::env::var("JWT_SECRET").ok().as_deref(),
        env_flag_enabled("MYRIAD_MIGRATE_DATA_KEY_FROM_JWT"),
    )
}

/// Resolve the process data key without a JWT runtime fallback.
///
/// `migrate_from_jwt` is the only path that materializes historically
/// JWT-derived bytes, and it writes them to `path` before returning.
fn load_or_create_from(
    env: Option<&str>,
    path: &Path,
    jwt_secret: Option<&str>,
    migrate_from_jwt: bool,
) -> Result<DataKey> {
    if let Some(raw) = env.filter(|value| !value.trim().is_empty()) {
        let key = parse_key_material(raw)
            .ok_or_else(|| anyhow!("MYRIAD_DATA_KEY is set but is not base64-encoded 32 bytes"))?;
        return Ok(DataKey {
            key,
            source: KeySource::Env,
        });
    }

    match std::fs::read_to_string(path) {
        Ok(contents) => {
            if let Some(key) = parse_key_material(&contents) {
                return Ok(DataKey {
                    key,
                    source: KeySource::File,
                });
            }
            anyhow::bail!(
                "data key file {} exists but is not base64-encoded 32 bytes; refusing to overwrite or fall back",
                path.display()
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            anyhow::bail!("failed to read data key file {}: {error}", path.display());
        }
    }

    if migrate_from_jwt {
        let secret = jwt_secret
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                anyhow!("MYRIAD_MIGRATE_DATA_KEY_FROM_JWT is set but JWT_SECRET is empty")
            })?;
        let key = derive_legacy_key(secret);
        match write_key_file(path, &BASE64.encode(key)) {
            Ok(()) => {
                tracing::warn!(
                    path = %path.display(),
                    "Wrote the historical JWT_SECRET-derived data key to the key file (explicit migration)"
                );
                return Ok(DataKey {
                    key,
                    source: KeySource::File,
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                let contents = std::fs::read_to_string(path).with_context(|| {
                    format!(
                        "failed to read data key file {} after migrate race",
                        path.display()
                    )
                })?;
                let existing = parse_key_material(&contents).ok_or_else(|| {
                    anyhow!(
                        "data key file {} exists but is invalid after migrate race",
                        path.display()
                    )
                })?;
                return Ok(DataKey {
                    key: existing,
                    source: KeySource::File,
                });
            }
            Err(error) => {
                return Err(anyhow!(
                    "failed to write migrated data key file {}: {error}",
                    path.display()
                ));
            }
        }
    }

    let key = rand::random::<[u8; KEY_LEN]>();
    match write_key_file(path, &BASE64.encode(key)) {
        Ok(()) => {
            tracing::info!(path = %path.display(), "🔑 Generated a new data encryption key");
            Ok(DataKey {
                key,
                source: KeySource::Generated,
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            let contents = std::fs::read_to_string(path).with_context(|| {
                format!(
                    "failed to read data key file {} after create race",
                    path.display()
                )
            })?;
            let key = parse_key_material(&contents).ok_or_else(|| {
                anyhow!(
                    "data key file {} exists but is invalid after create race",
                    path.display()
                )
            })?;
            Ok(DataKey {
                key,
                source: KeySource::File,
            })
        }
        Err(error) => Err(anyhow!(
            "failed to write data key file {}: {error}",
            path.display()
        )),
    }
}

/// 遗留派生：`SHA-256("myriad-federation-key-encryption:" || jwt_secret)`
///
/// 必须与 `federation::keys` 的历史实现逐字节一致，否则升级后既有联邦私钥
/// 解不开。它同时是 v0 密文的解密密钥。
pub fn derive_legacy_key(jwt_secret: &str) -> [u8; KEY_LEN] {
    let mut hasher = Sha256::new();
    hasher.update(b"myriad-federation-key-encryption:");
    hasher.update(jwt_secret.as_bytes());
    hasher.finalize().into()
}

/// 进程级数据密钥（首次调用时解析）。
/// Initialize a trusted worker with the installation's existing key. Unlike the
/// web bootstrap, workers must neither generate a second key nor fall back to JWT.
pub fn init_existing() -> Result<&'static DataKey> {
    if DATA_KEY.get().is_none() {
        let key = load_existing(
            std::env::var("MYRIAD_DATA_KEY").ok().as_deref(),
            &key_file_path(),
        )?;
        let _ = DATA_KEY.set(key);
    }
    let key = DATA_KEY.get().expect("data key initialized");
    anyhow::ensure!(
        matches!(key.source, KeySource::Env | KeySource::File),
        "worker requires an existing installation data key"
    );
    Ok(key)
}

fn load_existing(env: Option<&str>, path: &Path) -> Result<DataKey> {
    let (raw, source) = match env.filter(|value| !value.trim().is_empty()) {
        Some(value) => (value.to_owned(), KeySource::Env),
        None => (
            std::fs::read_to_string(path)
                .context("worker cannot read the installation data key")?,
            KeySource::File,
        ),
    };
    let key = parse_key_material(&raw)
        .ok_or_else(|| anyhow!("worker installation data key is invalid"))?;
    Ok(DataKey { key, source })
}

pub fn data_key() -> &'static DataKey {
    DATA_KEY.get_or_init(|| {
        load_or_create().unwrap_or_else(|error| {
            panic!("data encryption key unavailable: {error:#}");
        })
    })
}

// ==================== configurations 表的封装 ====================

/// 某个配置 key 的值是否属于敏感数据。
///
/// 这条规则同时决定 `configurations.is_encrypted` 列的取值 —— 在加密落地之前，
/// 那个列只是个标签，值照样明文入库。现在它和实际加密行为绑定了。
///
/// # 匹配策略
///
/// 用子串会误伤配额 / 元数据字段（`user_ai_daily_tokens`、`openai_max_tokens`、
/// `discord_token_expires_at`）。对这些**明确非密钥**的形状先排除，再匹配
/// `api_key` / `token` / `secret` / `password` / `npsso`。
pub fn is_sensitive_config_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();

    // 配额、上限、过期时间戳 —— 名字里带 token 但不是密钥。
    if key.ends_with("_tokens")
        || key.contains("max_tokens")
        || key.ends_with("_expires_at")
        || key.contains("token_expires")
    {
        return false;
    }

    key.contains("api_key")
        || key.contains("token")
        || key.contains("secret")
        || key.contains("password")
        || key.contains("npsso")
        || key.contains("certificate")
}

const NESTED_SECRET_CONFIG_KEYS: &[&str] = &["ai_vendor_sources"];
const NESTED_SECRET_FIELDS: &[&str] = &["api_key", "secret_id", "secret_key"];

/// True when the config value is a JSON array whose objects carry provider secrets.
pub fn is_nested_secret_config_key(key: &str) -> bool {
    NESTED_SECRET_CONFIG_KEYS.contains(&key)
}

fn seal_string_field(data_key: &DataKey, plain: &str) -> Result<String> {
    if plain.is_empty() || is_ciphertext(plain) {
        return Ok(plain.to_string());
    }
    data_key
        .encrypt(plain)
        .context("Failed to encrypt configuration value")
}

fn open_string_field(data_key: &DataKey, stored: &str) -> Result<String> {
    if !is_ciphertext(stored) {
        return Ok(stored.to_string());
    }
    data_key
        .decrypt(stored)
        .context("Failed to decrypt configuration value")
}

fn map_nested_secret_fields(
    mut value: serde_json::Value,
    mut transform: impl FnMut(&str) -> Result<String>,
) -> Result<serde_json::Value> {
    let Some(items) = value.as_array_mut() else {
        anyhow::bail!("nested secret configuration must be a JSON array");
    };
    for item in items {
        let Some(object) = item.as_object_mut() else {
            continue;
        };
        for field in NESTED_SECRET_FIELDS {
            let Some(serde_json::Value::String(current)) = object.get(*field) else {
                continue;
            };
            let next = transform(current)?;
            object.insert((*field).to_string(), serde_json::Value::String(next));
        }
    }
    Ok(value)
}

/// Seal with an explicit key. Tests use this so they never depend on process globals
/// or hardcoded ciphertext.
pub fn seal_config_value_with(
    data_key: &DataKey,
    key: &str,
    value: serde_json::Value,
) -> Result<serde_json::Value> {
    if is_nested_secret_config_key(key) {
        return map_nested_secret_fields(value, |plain| seal_string_field(data_key, plain));
    }
    if !is_sensitive_config_key(key) {
        return Ok(value);
    }
    let serde_json::Value::String(plain) = value else {
        return Ok(value);
    };
    seal_string_field(data_key, &plain).map(serde_json::Value::String)
}

/// Open with an explicit key. Ciphertext that cannot be decrypted is an error,
/// never an empty string.
pub fn open_config_value_with(
    data_key: &DataKey,
    key: &str,
    value: serde_json::Value,
) -> Result<serde_json::Value> {
    if is_nested_secret_config_key(key) {
        let Some(items) = value.as_array() else {
            return Ok(value);
        };
        if items.is_empty() {
            return Ok(value);
        }
        return map_nested_secret_fields(value, |stored| open_string_field(data_key, stored));
    }
    let serde_json::Value::String(stored) = value else {
        return Ok(value);
    };
    open_string_field(data_key, &stored).map(serde_json::Value::String)
}

/// 写库前封装：敏感 key 的字符串值加密；`ai_vendor_sources` 加密嵌套凭据。
///
/// 加密失败返回 `Err`，调用方不得把明文落库。
pub fn seal_config_value(key: &str, value: serde_json::Value) -> Result<serde_json::Value> {
    if is_nested_secret_config_key(key) && !value.is_array() {
        anyhow::bail!("nested secret configuration must be a JSON array");
    }
    if !is_sensitive_config_key(key) && !is_nested_secret_config_key(key) {
        return Ok(value);
    }
    seal_config_value_with(data_key(), key, value)
}

/// 读库后解封：识别到密文就解密，否则原样返回（遗留明文）。
///
/// 解密失败返回 `Err`，不得把损坏密文伪装成未配置。
pub fn open_config_value(key: &str, value: serde_json::Value) -> Result<serde_json::Value> {
    open_config_value_with(data_key(), key, value)
}

/// 启动时调用一次，把密钥来源写进日志。
pub fn log_startup_state() {
    let key = data_key();
    tracing::info!(
        source = key.source().as_str(),
        fingerprint = %key.fingerprint(),
        "🔐 Data key active"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(byte: u8) -> DataKey {
        DataKey {
            key: [byte; KEY_LEN],
            source: KeySource::File,
        }
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        // aes-gcm 0.11: Aes256Gcm::new_from_slice + Nonce::from([u8;12]) AEAD path
        // used for config secrets and federation private-key envelopes.
        let k = test_key(7);
        for value in ["", "sk-abc123", "带中文的值", "with:colons:and=equals"] {
            let ct = k.encrypt(value).unwrap();
            assert!(is_ciphertext(&ct), "{ct}");
            assert_eq!(k.decrypt(&ct).unwrap(), value);
            assert!(ct.starts_with(CIPHERTEXT_PREFIX));
            // Wire format: myriad-enc:v1:<b64-nonce>:<b64-ct>
            let rest = ct.strip_prefix(CIPHERTEXT_PREFIX).unwrap();
            let (nonce_b64, _) = rest.split_once(':').unwrap();
            let nonce = BASE64.decode(nonce_b64).unwrap();
            assert_eq!(nonce.len(), AES_NONCE_LEN);
        }
    }

    #[test]
    fn ciphertext_never_contains_plaintext() {
        let k = test_key(9);
        let ct = k.encrypt("super-secret-api-key").unwrap();
        assert!(!ct.contains("super-secret"));
    }

    #[test]
    fn nonce_is_random_so_same_input_differs() {
        let k = test_key(3);
        assert_ne!(k.encrypt("same").unwrap(), k.encrypt("same").unwrap());
    }

    #[test]
    fn wrong_key_fails_to_decrypt() {
        let ct = test_key(1).encrypt("secret").unwrap();
        assert!(test_key(2).decrypt(&ct).is_err());
    }

    #[test]
    fn plaintext_is_not_mistaken_for_ciphertext() {
        let k = test_key(4);
        // 遗留明文值必须被识别成"不是密文"，调用方才能触发迁移
        for legacy in ["sk-plaintext", "", "v1:not-ours", "myriad-enc:v0:x:y"] {
            assert!(!is_ciphertext(legacy), "{legacy}");
            assert!(k.decrypt(legacy).is_err());
        }
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let k = test_key(5);
        let ct = k.encrypt("secret").unwrap();
        // 翻转密文最后一个 base64 字符 → GCM 认证失败
        let mut bytes: Vec<char> = ct.chars().collect();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == 'A' { 'B' } else { 'A' };
        let tampered: String = bytes.into_iter().collect();
        assert!(k.decrypt(&tampered).is_err());
    }

    #[test]
    fn malformed_ciphertext_does_not_panic() {
        let k = test_key(6);
        for bad in [
            "myriad-enc:v1:",
            "myriad-enc:v1:notbase64",
            "myriad-enc:v1:AAAA:",
            "myriad-enc:v1:AAAA:BBBB",
        ] {
            assert!(k.decrypt(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn subkeys_are_stable_and_separated_by_purpose_and_key() {
        let a = test_key(1).derive_subkey("purpose-a");
        assert_eq!(a, test_key(1).derive_subkey("purpose-a"));
        assert_ne!(a, test_key(1).derive_subkey("purpose-b"));
        assert_ne!(a, test_key(2).derive_subkey("purpose-a"));
        assert_ne!(a, test_key(1).key);
        // The label and length prefix keep it from being a plain HMAC of the purpose.
        let mut plain = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(&test_key(1).key).unwrap();
        plain.update(b"purpose-a");
        let plain: [u8; KEY_LEN] = plain.finalize().into_bytes().into();
        assert_ne!(a, plain);
        assert_eq!(
            DataKey::from_key_bytes([1; KEY_LEN]).derive_subkey("purpose-a"),
            a
        );
    }

    #[test]
    fn fingerprint_is_stable_and_key_specific() {
        assert_eq!(test_key(1).fingerprint(), test_key(1).fingerprint());
        assert_ne!(test_key(1).fingerprint(), test_key(2).fingerprint());
        assert_eq!(test_key(1).fingerprint().len(), 8);
    }

    #[test]
    fn legacy_derivation_matches_historical_federation_scheme() {
        // 这个断言锁住向后兼容：改了它，既有联邦私钥就解不开了
        let mut hasher = Sha256::new();
        hasher.update(b"myriad-federation-key-encryption:");
        hasher.update(b"test-secret");
        let expected: [u8; 32] = hasher.finalize().into();
        assert_eq!(derive_legacy_key("test-secret"), expected);
    }

    #[test]
    fn key_material_parsing_requires_exactly_32_bytes() {
        assert!(parse_key_material(&BASE64.encode([0u8; 32])).is_some());
        assert!(parse_key_material(&BASE64.encode([0u8; 31])).is_none());
        assert!(parse_key_material(&BASE64.encode([0u8; 33])).is_none());
        assert!(parse_key_material("not-base64!!").is_none());
        // 尾部换行是密钥文件的正常形态
        assert!(parse_key_material(&format!("{}\n", BASE64.encode([0u8; 32]))).is_some());
    }

    #[test]
    fn sensitive_key_heuristic_covers_secrets_not_quotas() {
        for secret in [
            "github_token",
            "token",
            "access_token",
            "refresh_token",
            "x_bearer_token",
            "bangumi_access_token",
            "steam_api_key",
            "gemini_api_key",
            "github_client_secret",
            "tencent_secret_key",
            "tencent_secret_id",
            "admin_password",
            "psn_npsso",
            "agora_app_certificate",
            "agora_customer_secret",
            "qq_bot_app_secret",
            "telegram_bot_token",
        ] {
            assert!(
                is_sensitive_config_key(secret),
                "{secret} must be treated as sensitive"
            );
        }
        for non_secret in [
            "user_ai_daily_tokens",
            "guest_ai_daily_tokens",
            "openai_max_tokens",
            "discord_token_expires_at",
            "github_username",
            "enabled",
            "base_url",
            "qq_bot_enabled",
            "qq_bot_app_id",
            "telegram_bot_enabled",
        ] {
            assert!(
                !is_sensitive_config_key(non_secret),
                "{non_secret} must not be encrypted"
            );
        }
    }

    #[test]
    fn write_key_file_refuses_to_clobber() {
        let dir = std::env::temp_dir().join(format!("myriad-key-{}", uuid::Uuid::new_v4()));
        let path = dir.join(".secret-key");
        assert!(write_key_file(&path, "first").is_ok());
        // 第二次必须失败：覆盖密钥 = 把已有密文全部变成不可恢复的垃圾
        let err = write_key_file(&path, "second").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("first"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "key file must be owner-only");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn seal_encrypts_sensitive_string_and_open_roundtrips() {
        let key = test_key(11);
        let sealed = seal_config_value_with(&key, "openai_api_key", serde_json::json!("sk-live"))
            .expect("seal");
        let stored = sealed.as_str().expect("sealed string");
        assert!(is_ciphertext(stored));
        assert!(!stored.contains("sk-live"));
        let opened = open_config_value_with(&key, "openai_api_key", sealed).expect("open");
        assert_eq!(opened, serde_json::json!("sk-live"));
    }

    #[test]
    fn seal_does_not_write_plaintext_on_sensitive_keys() {
        let key = test_key(12);
        let sealed =
            seal_config_value_with(&key, "github_token", serde_json::json!("ghs_secret")).unwrap();
        assert_ne!(sealed, serde_json::json!("ghs_secret"));
    }

    #[test]
    fn open_decrypt_failure_is_error_not_empty_string() {
        let sealed =
            seal_config_value_with(&test_key(1), "openai_api_key", serde_json::json!("sk"))
                .unwrap();
        let err = open_config_value_with(&test_key(2), "openai_api_key", sealed.clone())
            .expect_err("wrong key must fail closed");
        let _ = err;
        // Tampered ciphertext is also an error, never "".
        let stored = sealed.as_str().unwrap();
        let mut bytes: Vec<char> = stored.chars().collect();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == 'A' { 'B' } else { 'A' };
        let tampered = serde_json::Value::String(bytes.into_iter().collect());
        assert!(open_config_value_with(&test_key(1), "openai_api_key", tampered).is_err());
    }

    #[test]
    fn seal_and_open_nested_vendor_source_credentials() {
        let key = test_key(13);
        let incoming = serde_json::json!([{
            "slug": "openai-work",
            "kind": "openai",
            "api_key": "sk-nested",
            "secret_id": "sid",
            "secret_key": "skey",
            "base_url": "https://api.openai.com/v1"
        }]);
        let sealed =
            seal_config_value_with(&key, "ai_vendor_sources", incoming.clone()).expect("seal");
        let first = sealed.as_array().unwrap()[0].as_object().unwrap();
        for field in ["api_key", "secret_id", "secret_key"] {
            let stored = first.get(field).unwrap().as_str().unwrap();
            assert!(is_ciphertext(stored), "{field}");
            assert!(!stored.contains("sk-nested"));
            assert!(!stored.contains("sid"));
            assert!(!stored.contains("skey"));
        }
        assert_eq!(
            first.get("base_url").and_then(|v| v.as_str()),
            Some("https://api.openai.com/v1")
        );
        let opened = open_config_value_with(&key, "ai_vendor_sources", sealed).expect("open");
        assert_eq!(opened, incoming);
    }

    #[test]
    fn nested_vendor_decrypt_failure_is_error_not_empty_secret() {
        let sealed = seal_config_value_with(
            &test_key(1),
            "ai_vendor_sources",
            serde_json::json!([{"slug":"x","api_key":"sk-nested"}]),
        )
        .unwrap();
        assert!(open_config_value_with(&test_key(2), "ai_vendor_sources", sealed).is_err());
    }

    #[test]
    fn seal_rejects_non_array_vendor_sources() {
        let err = seal_config_value_with(
            &test_key(4),
            "ai_vendor_sources",
            serde_json::json!({"api_key": "sk"}),
        )
        .expect_err("object must not be sealed as if it were a vendor list");
        let _ = err;
    }

    #[test]
    fn load_or_create_never_falls_back_to_jwt_when_file_is_unreadable() {
        let dir = std::env::temp_dir().join(format!("myriad-key-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(".secret-key");
        std::fs::write(&path, "not-a-key").unwrap();
        let err = match load_or_create_from(None, &path, Some("jwt-secret"), false) {
            Ok(_) => panic!("invalid file must not mint a JWT-derived key"),
            Err(error) => error,
        };
        assert!(!err.to_string().is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "not-a-key");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_or_create_never_falls_back_to_jwt_when_create_fails() {
        let path = std::env::temp_dir().join(format!(
            "myriad-key-missing-parent-{}/.secret-key",
            uuid::Uuid::new_v4()
        ));
        // Parent is a file, so create_dir_all / create_new cannot succeed.
        let parent = path.parent().unwrap();
        std::fs::write(parent, "not-a-dir").unwrap();
        assert!(
            load_or_create_from(None, &path, Some("jwt-secret"), false).is_err(),
            "create failure must not mint a JWT-derived key"
        );
        std::fs::remove_file(parent).ok();
    }

    #[test]
    fn explicit_jwt_migration_writes_the_historical_key_to_the_file() {
        let dir = std::env::temp_dir().join(format!("myriad-key-{}", uuid::Uuid::new_v4()));
        let path = dir.join(".secret-key");
        let loaded = load_or_create_from(None, &path, Some("jwt-secret"), true).expect("migrate");
        assert_eq!(loaded.source(), KeySource::File);
        assert_eq!(loaded.fingerprint(), {
            let expected = DataKey {
                key: derive_legacy_key("jwt-secret"),
                source: KeySource::File,
            };
            expected.fingerprint()
        });
        let again = load_or_create_from(None, &path, Some("other"), false).expect("reload");
        assert_eq!(again.fingerprint(), loaded.fingerprint());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_env_key_is_a_hard_error() {
        let dir = std::env::temp_dir().join(format!("myriad-key-{}", uuid::Uuid::new_v4()));
        let path = dir.join(".secret-key");
        assert!(load_or_create_from(Some("not-base64"), &path, Some("jwt"), false).is_err());
        assert!(!path.exists());
    }
}

#[cfg(test)]
mod worker_key_tests {
    use super::*;

    #[test]
    fn worker_requires_existing_key_and_never_creates_one() {
        let path =
            std::env::temp_dir().join(format!("myriad-worker-key-{}", rand::random::<u64>()));
        assert!(load_existing(None, &path).is_err());
        assert!(!path.exists());
        let material = BASE64.encode([42u8; 32]);
        let env_key = load_existing(Some(&material), &path).unwrap();
        assert_eq!(env_key.source(), KeySource::Env);
        std::fs::write(&path, &material).unwrap();
        let file_key = load_existing(None, &path).unwrap();
        assert_eq!(file_key.source(), KeySource::File);
        assert_eq!(env_key.fingerprint(), file_key.fingerprint());
        assert!(load_existing(Some("invalid"), &path).is_err());
        std::fs::write(&path, "invalid").unwrap();
        assert!(load_existing(None, &path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid");
        std::fs::remove_file(path).unwrap();
    }
}
