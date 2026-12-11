//! HTTP 客户端工厂：全局/长任务/媒体/Tapp 静态客户端，以及带动态代理的出站构建。
//! 不是每条出站路径都走这里（declared-API 有独立客户端；部分音乐服务自建 Client）。

use once_cell::sync::Lazy;
use reqwest::{Client, Proxy};
use std::sync::RwLock;
use std::time::Duration;
use url::Url;

/// Scheme + host + port only. Userinfo (proxy password) never belongs in logs.
fn proxy_log_target(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(url) => match (url.host_str(), url.port()) {
            (Some(host), Some(port)) => format!("{}://{host}:{port}", url.scheme()),
            (Some(host), None) => format!("{}://{host}", url.scheme()),
            _ => "invalid-proxy-url".to_string(),
        },
        Err(_) => "invalid-proxy-url".to_string(),
    }
}

/// Shared Tapp outbound HTTP client (pooled, fixed timeouts, no dynamic proxy).
///
/// Used by declared-API geo helpers and store stats beacon. Lives in services
/// so `tapp_api_service` does not import `crate::api::tapp_runtime`.
pub static TAPP_HTTP_CLIENT: Lazy<Client> = Lazy::new(|| {
    Client::builder()
        .pool_max_idle_per_host(10)
        .pool_idle_timeout(Duration::from_secs(90))
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .user_agent("Myriad-Tapp/1.0")
        .build()
        .expect("Failed to create Tapp HTTP client")
});

/// Shared client for music CDN / audio streaming (NetEase, QQ). KuGou builds its own Client.
///
/// Browser-like UA for CDN referer policies. Prefer this over per-request
/// `Client::builder()` to reuse connection pools (memory + latency).
pub static MEDIA_FETCH_CLIENT: Lazy<Client> = Lazy::new(|| {
    Client::builder()
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(90))
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        )
        .build()
        .expect("Failed to create media fetch HTTP client")
});

/// 全局 HTTP 客户端（带代理支持）
static GLOBAL_HTTP_CLIENT: Lazy<RwLock<Option<Client>>> = Lazy::new(|| RwLock::new(None));
static TINYFISH_HTTP_CLIENT: Lazy<RwLock<Option<Client>>> = Lazy::new(|| RwLock::new(None));
static GEMINI_GROUNDING_CLIENT: Lazy<RwLock<Option<Client>>> = Lazy::new(|| RwLock::new(None));

const TINYFISH_CLIENT_TIMEOUT: Duration = Duration::from_secs(120);
const GEMINI_GROUNDING_CLIENT_TIMEOUT: Duration = Duration::from_secs(5 * 60);

fn cached_http_client(slot: &'static Lazy<RwLock<Option<Client>>>) -> Option<Client> {
    slot.read().unwrap().clone()
}

fn store_http_client(slot: &'static Lazy<RwLock<Option<Client>>>, client: Client) -> Client {
    let mut guard = slot.write().unwrap();
    if let Some(existing) = guard.as_ref() {
        return existing.clone();
    }
    *guard = Some(client.clone());
    client
}

fn replace_http_client(slot: &'static Lazy<RwLock<Option<Client>>>, client: Client) {
    *slot.write().unwrap() = Some(client);
}

/// 代理配置
#[derive(Debug, Clone, Default)]
pub struct ProxyConfig {
    /// 是否启用代理
    pub enabled: bool,
    /// 代理 URL（如 http://127.0.0.1:7890 或 socks5://127.0.0.1:1080）
    pub proxy_url: Option<String>,
    /// 不使用代理的域名列表
    pub bypass_list: Vec<String>,
}

impl ProxyConfig {
    /// 从动态配置加载代理设置
    pub async fn from_dynamic_config() -> Self {
        use crate::GLOBAL_DYNAMIC_CONFIG;

        let config = GLOBAL_DYNAMIC_CONFIG.read().await;
        Self {
            enabled: config.proxy_enabled,
            proxy_url: config.proxy_url.clone().filter(|s| !s.is_empty()),
            bypass_list: config
                .proxy_bypass
                .clone()
                .map(|s| s.split(',').map(|s| s.trim().to_string()).collect())
                .unwrap_or_default(),
        }
    }

    /// 判断指定 URL 是否应该绕过代理
    pub fn should_bypass(&self, url: &str) -> bool {
        for domain in &self.bypass_list {
            if url.contains(domain) {
                return true;
            }
        }
        false
    }

    /// 判断是否应该使用代理
    pub fn should_use_proxy(&self) -> bool {
        self.enabled && self.proxy_url.is_some()
    }
}

/// Apply dynamic proxy config (URL + NO_PROXY-style bypass) onto a client builder.
///
/// Shared by the global client factory, long-running clients, AiAnalyzer,
/// Gemini Grounding, TinyFish Search/Fetch, and Tencent speech so bypass list
/// behavior stays consistent.
///
/// **fail-closed:** when `should_use_proxy()` is true and the proxy URL
/// cannot be built, returns `Err` — callers must not fall back to a silent
/// direct-connect client. When proxy is not configured/enabled, direct is OK.
pub fn apply_proxy(
    mut builder: reqwest::ClientBuilder,
    proxy_config: &ProxyConfig,
) -> Result<reqwest::ClientBuilder, reqwest::Error> {
    if proxy_config.should_use_proxy() {
        if let Some(proxy_url) = &proxy_config.proxy_url {
            let proxy_target = proxy_log_target(proxy_url);
            tracing::info!(
                proxy_enabled = true,
                proxy = %proxy_target,
                "Configuring HTTP proxy"
            );

            let mut proxy = Proxy::all(proxy_url).map_err(|error| {
                tracing::error!(
                    %error,
                    proxy_enabled = true,
                    proxy = %proxy_target,
                    "Configured outbound proxy URL is invalid (PROXY_URL / proxy_url); \
                     refusing silent direct-connect (MYR-019 fail-closed)"
                );
                error
            })?;

            // Wire NO_PROXY-style bypass into reqwest (`proxy.no_proxy`).
            if !proxy_config.bypass_list.is_empty() {
                let bypass_str = proxy_config
                    .bypass_list
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(",");
                tracing::debug!("🚫 Proxy bypass list: {}", bypass_str);
                if let Some(no_proxy) = reqwest::NoProxy::from_string(&bypass_str) {
                    proxy = proxy.no_proxy(Some(no_proxy));
                }
            }

            builder = builder.proxy(proxy);
        }
    } else {
        tracing::debug!("🔒 Proxy disabled, using direct connection");
    }
    Ok(builder)
}

/// True when outbound proxy is required (enabled + non-empty URL).
///
/// Used by fail-closed paths: if this is true and client build fails, never
/// silently direct-connect.
pub fn proxy_is_required(proxy_config: &ProxyConfig) -> bool {
    proxy_config.should_use_proxy()
}

/// 创建带代理支持的 HTTP 客户端
pub fn create_client_with_proxy(proxy_config: &ProxyConfig) -> Result<Client, reqwest::Error> {
    let builder = Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .user_agent("Myriad/1.0");

    apply_proxy(builder, proxy_config)?.build()
}

/// 创建不使用代理的 HTTP 客户端
pub fn create_client_no_proxy() -> Result<Client, reqwest::Error> {
    Client::builder()
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .user_agent("Myriad/1.0")
        .no_proxy()
        .build()
}

/// Resolve a client after a build attempt: direct only when proxy was not required.
///
/// When proxy **was** required, logs and panics rather than returning a direct
/// client. Misconfiguration must not look like a working egress path.
pub fn resolve_client_or_fail_closed(
    result: Result<Client, reqwest::Error>,
    proxy_config: &ProxyConfig,
    context: &str,
) -> Client {
    match result {
        Ok(client) => client,
        Err(error) if proxy_is_required(proxy_config) => {
            tracing::error!(
                %error,
                context,
                proxy_enabled = true,
                proxy = %proxy_config
                    .proxy_url
                    .as_deref()
                    .map(proxy_log_target)
                    .unwrap_or_else(|| "none".to_string()),
                "Configured outbound proxy failed to build; refusing silent \
                 direct-connect (MYR-019 fail-closed). Fix PROXY_URL / admin \
                 proxy settings (or disable proxy)."
            );
            panic!(
                "{context}: configured outbound proxy failed to build (fail-closed, \
                 no direct bypass): {error}"
            );
        }
        Err(error) => {
            tracing::error!(
                %error,
                context,
                "HTTP client build failed with proxy disabled; using direct client"
            );
            create_client_no_proxy().unwrap_or_else(|fallback_error| {
                panic!("{context}: failed to create direct HTTP client: {fallback_error}")
            })
        }
    }
}

/// 获取或创建全局 HTTP 客户端
///
/// 注意：这个客户端会在配置重载时更新
pub async fn get_global_client() -> Client {
    // 先尝试读取现有客户端
    {
        let guard = GLOBAL_HTTP_CLIENT.read().unwrap();
        if let Some(client) = guard.as_ref() {
            return client.clone();
        }
    }

    // 需要创建新客户端
    let proxy_config = ProxyConfig::from_dynamic_config().await;
    let client = resolve_client_or_fail_closed(
        create_client_with_proxy(&proxy_config),
        &proxy_config,
        "get_global_client",
    );

    // 存储并返回
    {
        let mut guard = GLOBAL_HTTP_CLIENT.write().unwrap();
        *guard = Some(client.clone());
    }

    client
}

/// 创建适合图片生成等长耗时上游请求的客户端。
///
/// 主立绘 1152×1536 一次请求经常超过数分钟，因此不能复用普通 API 的 30 秒超时；
/// 代理来源仍与全局动态配置一致。
///
/// Used by [`crate::services::image_generation`] for provider round-trips.
/// Keep in sync with `MEROPE_PROXY_TIMEOUT_MS` and the portrait client timeout.
///
/// If a proxy is configured and cannot be applied, this panics
/// instead of silently building a direct client.
pub async fn get_long_running_client() -> Client {
    // gpt-image / Gemini image at portrait resolution can exceed 6 minutes.
    let request_timeout = Duration::from_secs(15 * 60);
    let proxy_config = ProxyConfig::from_dynamic_config().await;
    let builder = Client::builder()
        .timeout(request_timeout)
        .connect_timeout(Duration::from_secs(15))
        .user_agent("Myriad-ImageGeneration/1.0");
    let result = apply_proxy(builder, &proxy_config).and_then(|b| b.build());
    match result {
        Ok(client) => client,
        Err(error) if proxy_is_required(&proxy_config) => {
            tracing::error!(
                %error,
                proxy_enabled = true,
                proxy = %proxy_config
                    .proxy_url
                    .as_deref()
                    .map(proxy_log_target)
                    .unwrap_or_else(|| "none".to_string()),
                "Long-running client: configured outbound proxy failed to build; \
                 refusing silent direct-connect (MYR-019 fail-closed)"
            );
            panic!(
                "get_long_running_client: configured outbound proxy failed to build \
                 (fail-closed, no direct bypass): {error}"
            );
        }
        Err(error) => {
            tracing::error!(
                %error,
                "Long-running client build failed with proxy disabled; using direct client"
            );
            Client::builder()
                .timeout(request_timeout)
                .connect_timeout(Duration::from_secs(15))
                .user_agent("Myriad-ImageGeneration/1.0")
                .build()
                .expect("Failed to create direct long-running HTTP client")
        }
    }
}

fn build_pooled_egress_client(
    proxy_config: &ProxyConfig,
    request_timeout: Duration,
    context: &str,
) -> Client {
    let builder = Client::builder()
        .pool_max_idle_per_host(4)
        .pool_idle_timeout(Duration::from_secs(90))
        .timeout(request_timeout)
        .connect_timeout(Duration::from_secs(30))
        .user_agent("Myriad/1.0")
        .redirect(reqwest::redirect::Policy::none());
    match apply_proxy(builder, proxy_config).and_then(|b| b.build()) {
        Ok(client) => client,
        Err(error) if proxy_is_required(proxy_config) => {
            tracing::error!(
                %error,
                context,
                proxy_enabled = true,
                proxy = %proxy_config
                    .proxy_url
                    .as_deref()
                    .map(proxy_log_target)
                    .unwrap_or_else(|| "none".to_string()),
                "Configured outbound proxy failed to build; \
                 refusing silent direct-connect (MYR-019 fail-closed)"
            );
            panic!(
                "{context}: configured outbound proxy failed to build \
                 (fail-closed, no direct bypass): {error}"
            );
        }
        Err(error) => {
            tracing::error!(
                %error,
                context,
                "HTTP client build failed with proxy disabled; using direct client"
            );
            Client::builder()
                .pool_max_idle_per_host(4)
                .pool_idle_timeout(Duration::from_secs(90))
                .timeout(request_timeout)
                .connect_timeout(Duration::from_secs(30))
                .user_agent("Myriad/1.0")
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap_or_else(|fallback| {
                    panic!("{context}: failed to create direct HTTP client: {fallback}")
                })
        }
    }
}

/// TinyFish Search/Fetch outbound client. Pooled; rebuilt when proxy config reloads.
/// Fetch pages can take over a minute; Search is much faster on the same pool.
pub async fn get_tinyfish_client() -> Client {
    if let Some(client) = cached_http_client(&TINYFISH_HTTP_CLIENT) {
        return client;
    }
    let proxy_config = ProxyConfig::from_dynamic_config().await;
    let client = build_pooled_egress_client(
        &proxy_config,
        TINYFISH_CLIENT_TIMEOUT,
        "TinyFish HTTP client",
    );
    store_http_client(&TINYFISH_HTTP_CLIENT, client)
}

/// Gemini Grounding outbound client: same proxy / fail-closed policy as
/// [`crate::services::analyzer::AiAnalyzer`], 5 min request timeout, no redirects.
pub async fn get_gemini_grounding_client() -> Client {
    if let Some(client) = cached_http_client(&GEMINI_GROUNDING_CLIENT) {
        return client;
    }
    let proxy_config = ProxyConfig::from_dynamic_config().await;
    let client = build_pooled_egress_client(
        &proxy_config,
        GEMINI_GROUNDING_CLIENT_TIMEOUT,
        "Gemini Grounding HTTP client",
    );
    store_http_client(&GEMINI_GROUNDING_CLIENT, client)
}

/// 重新加载全局 HTTP 客户端（配置更新时调用）
///
/// On failure with a **required** proxy, keeps the previous client (if any) and
/// does **not** install a silent direct-connect replacement.
pub async fn reload_global_client() {
    let proxy_config = ProxyConfig::from_dynamic_config().await;

    match create_client_with_proxy(&proxy_config) {
        Ok(client) => {
            replace_http_client(&GLOBAL_HTTP_CLIENT, client);
            replace_http_client(
                &TINYFISH_HTTP_CLIENT,
                build_pooled_egress_client(
                    &proxy_config,
                    TINYFISH_CLIENT_TIMEOUT,
                    "TinyFish HTTP client",
                ),
            );
            replace_http_client(
                &GEMINI_GROUNDING_CLIENT,
                build_pooled_egress_client(
                    &proxy_config,
                    GEMINI_GROUNDING_CLIENT_TIMEOUT,
                    "Gemini Grounding HTTP client",
                ),
            );
            tracing::info!("✅ Global HTTP client reloaded with new proxy config");
        }
        Err(e) if proxy_is_required(&proxy_config) => {
            tracing::error!(
                %e,
                proxy_enabled = true,
                proxy = %proxy_config
                    .proxy_url
                    .as_deref()
                    .map(proxy_log_target)
                    .unwrap_or_else(|| "none".to_string()),
                "❌ Failed to reload HTTP client with required proxy; keeping previous \
                 client (fail-closed, no silent direct bypass)"
            );
        }
        Err(e) => {
            tracing::error!("❌ Failed to reload HTTP client: {}", e);
        }
    }
}

/// GitHub API 相关的 URL 构建器
pub struct GitHubApiUrl;

impl GitHubApiUrl {
    /// 获取 GitHub API 基础 URL
    pub async fn get_api_base() -> String {
        use crate::GLOBAL_DYNAMIC_CONFIG;

        let config = GLOBAL_DYNAMIC_CONFIG.read().await;
        config
            .github_api_base_url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://api.github.com".to_string())
    }

    /// 构建用户 API URL
    pub async fn user_url(username: &str) -> String {
        format!("{}/users/{}", Self::get_api_base().await, username)
    }

    /// 构建用户仓库 API URL
    pub async fn user_repos_url(username: &str, page: u32) -> String {
        format!(
            "{}/users/{}/repos?per_page=100&page={}&sort=updated",
            Self::get_api_base().await,
            username,
            page
        )
    }

    /// `/repos/{owner}/{repo}` 路径（已编码）。
    pub fn repo_api_path(owner: &str, repo: &str) -> String {
        format!(
            "/repos/{}/{}",
            urlencoding::encode(owner),
            urlencoding::encode(repo)
        )
    }

    /// 构建单个仓库 API URL（star 数等）。
    pub async fn repo_url(owner: &str, repo: &str) -> String {
        format!(
            "{}{}",
            Self::get_api_base().await,
            Self::repo_api_path(owner, repo)
        )
    }
}

/// Gemini API 相关的 URL 构建器
pub struct GeminiApiUrl;

impl GeminiApiUrl {
    /// 获取 Gemini API 基础 URL
    pub async fn get_base() -> String {
        use crate::GLOBAL_DYNAMIC_CONFIG;

        let config = GLOBAL_DYNAMIC_CONFIG.read().await;
        config
            .gemini_base_url
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "https://generativelanguage.googleapis.com".to_string())
    }

    /// 构建内容生成 API URL
    pub async fn generate_content_url(model: &str) -> String {
        format!(
            "{}/v1beta/models/{}:generateContent",
            Self::get_base().await,
            model
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GLOBAL_DYNAMIC_CONFIG;

    /// What `read` gives with the process's `github_api_base_url` set to `base`. Taken in turn
    /// with every test that changes the process's settings (`DYNAMIC_CONFIG_TURN`), and only
    /// that field put back, awaited, before the turn is let go: a switch another test set for
    /// itself is never written over.
    async fn with_github_api_base<T>(base: &str, read: impl std::future::Future<Output = T>) -> T {
        let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
        let before = GLOBAL_DYNAMIC_CONFIG
            .write()
            .await
            .github_api_base_url
            .replace(base.to_string());
        let read = read.await;
        GLOBAL_DYNAMIC_CONFIG.write().await.github_api_base_url = before;
        read
    }

    #[test]
    fn test_proxy_bypass() {
        let config = ProxyConfig {
            enabled: true,
            proxy_url: Some("http://127.0.0.1:7890".to_string()),
            bypass_list: vec![
                "localhost".to_string(),
                "bilibili.com".to_string(),
                "127.0.0.1".to_string(),
            ],
        };

        assert!(config.should_bypass("http://localhost:1103"));
        assert!(config.should_bypass("https://api.bilibili.com/x/web"));
        assert!(config.should_bypass("http://127.0.0.1:8080"));
        assert!(!config.should_bypass("https://api.github.com"));
        assert!(!config.should_bypass("https://api.openai.com"));
    }

    #[test]
    fn github_repo_api_path_encodes_owner_and_repo() {
        assert_eq!(
            GitHubApiUrl::repo_api_path("852wa", "Anime2.5DRig"),
            "/repos/852wa/Anime2.5DRig"
        );
        assert_eq!(
            GitHubApiUrl::repo_api_path("ollama", "ollama"),
            "/repos/ollama/ollama"
        );
    }

    #[test]
    fn create_client_with_proxy_accepts_bypass_list() {
        let config = ProxyConfig {
            enabled: true,
            proxy_url: Some("http://127.0.0.1:9".to_string()),
            bypass_list: vec![
                "localhost".into(),
                "127.0.0.1".into(),
                "bilibili.com".into(),
            ],
        };
        // Must not ignore bypass: building with NoProxy must succeed.
        create_client_with_proxy(&config).expect("client with proxy + bypass");
    }

    #[test]
    fn apply_proxy_disabled_and_missing_url_stay_direct() {
        let disabled = ProxyConfig {
            enabled: false,
            proxy_url: Some("http://127.0.0.1:9".to_string()),
            bypass_list: vec![],
        };
        assert!(!disabled.should_use_proxy());
        apply_proxy(reqwest::Client::builder(), &disabled)
            .expect("disabled")
            .build()
            .expect("build");
        let no_url = ProxyConfig {
            enabled: true,
            proxy_url: None,
            bypass_list: vec!["localhost".into()],
        };
        assert!(!no_url.should_use_proxy());
        apply_proxy(reqwest::Client::builder(), &no_url)
            .expect("no url")
            .build()
            .expect("build");
    }

    #[test]
    fn apply_proxy_rejects_invalid_proxy_url() {
        let bad = ProxyConfig {
            enabled: true,
            proxy_url: Some("not a valid proxy url".to_string()),
            bypass_list: vec![],
        };
        assert!(bad.should_use_proxy());
        assert!(proxy_is_required(&bad));
        assert!(apply_proxy(reqwest::Client::builder(), &bad).is_err());
        assert!(create_client_with_proxy(&bad).is_err());
    }

    #[test]
    fn invalid_required_proxy_does_not_yield_direct_client() {
        // when proxy is required, create paths must error — never
        // silently hand back a working direct client.
        let bad = ProxyConfig {
            enabled: true,
            proxy_url: Some("not a valid proxy url".to_string()),
            bypass_list: vec![],
        };
        assert!(create_client_with_proxy(&bad).is_err());

        let ok_direct = ProxyConfig {
            enabled: false,
            proxy_url: None,
            bypass_list: vec![],
        };
        assert!(!proxy_is_required(&ok_direct));
        create_client_with_proxy(&ok_direct).expect("direct when proxy disabled");

        let enabled_no_url = ProxyConfig {
            enabled: true,
            proxy_url: None,
            bypass_list: vec![],
        };
        // enabled without URL is not "required" — direct remains OK
        assert!(!proxy_is_required(&enabled_no_url));
        create_client_with_proxy(&enabled_no_url).expect("direct when url missing");
    }

    #[test]
    #[should_panic(expected = "fail-closed")]
    fn resolve_client_or_fail_closed_panics_when_proxy_required() {
        let bad = ProxyConfig {
            enabled: true,
            proxy_url: Some("not a valid proxy url".to_string()),
            bypass_list: vec![],
        };
        let err = create_client_with_proxy(&bad).unwrap_err();
        let _ = resolve_client_or_fail_closed(Err(err), &bad, "test_context");
    }

    #[test]
    fn resolve_client_or_fail_closed_allows_direct_when_proxy_off() {
        let off = ProxyConfig::default();
        assert!(!proxy_is_required(&off));
        // Simulate a non-proxy build error path by feeding Ok from a real build.
        let client = create_client_with_proxy(&off).expect("direct");
        let resolved = resolve_client_or_fail_closed(Ok(client), &off, "test_direct");
        // Smoke: client is usable (builder succeeded).
        let _ = resolved;
    }

    #[tokio::test]
    async fn github_api_base_url_should_follow_dynamic_config_runtime() {
        let base =
            with_github_api_base("https://mirror.example.com", GitHubApiUrl::get_api_base()).await;
        assert_eq!(base, "https://mirror.example.com");
    }

    #[tokio::test]
    async fn github_api_user_url_should_use_dynamic_base() {
        let url =
            with_github_api_base("https://mirror.local", GitHubApiUrl::user_url("octocat")).await;
        assert_eq!(url, "https://mirror.local/users/octocat");
    }

    /// While another test holds the turn, `with_github_api_base` changes nothing; in its own
    /// turn it puts back its field alone, so another field changed meanwhile stays as it was
    /// changed.
    #[tokio::test]
    async fn the_github_base_waits_its_turn_and_puts_back_only_its_own_field() {
        let turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
        let (base_before, bypass_before) = {
            let config = GLOBAL_DYNAMIC_CONFIG.read().await;
            (
                config.github_api_base_url.clone(),
                config.proxy_bypass.clone(),
            )
        };
        let waiting = tokio::spawn(with_github_api_base("https://waiting.example", async {
            GLOBAL_DYNAMIC_CONFIG.write().await.proxy_bypass = Some("meanwhile.invalid".into());
            GitHubApiUrl::get_api_base().await
        }));
        // A test's runtime has one thread: what was spawned runs only while this test waits.
        for _ in 0..32 {
            tokio::task::yield_now().await;
        }
        let in_another_turn = (
            waiting.is_finished(),
            GLOBAL_DYNAMIC_CONFIG
                .read()
                .await
                .github_api_base_url
                .clone(),
        );
        drop(turn);
        let base = waiting.await;
        // `proxy_bypass` is left changed from the spawned turn to this one; a test in a turn
        // between reads it with the proxy off, as every test has it. Both fields are put back
        // here, before anything is checked: also where the spawned task panicked.
        let after = {
            let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
            let mut config = GLOBAL_DYNAMIC_CONFIG.write().await;
            let after = (
                config.github_api_base_url.clone(),
                config.proxy_bypass.clone(),
            );
            config.github_api_base_url = base_before.clone();
            config.proxy_bypass = bypass_before;
            after
        };
        assert_eq!(in_another_turn, (false, base_before.clone()));
        assert_eq!(base.unwrap(), "https://waiting.example");
        assert_eq!(after, (base_before, Some("meanwhile.invalid".to_string())));
    }

    #[test]
    fn proxy_log_target_strips_userinfo() {
        assert_eq!(
            proxy_log_target("http://user:super-secret-proxy-pass@127.0.0.1:8080"),
            "http://127.0.0.1:8080"
        );
        assert_eq!(
            proxy_log_target("not a valid proxy url"),
            "invalid-proxy-url"
        );
    }

    /// What `apply_proxy` logs is its message, `proxy_log_target` of the URL and,
    /// when the URL is refused, the error. Checked on those values rather than by
    /// capturing log output: a captured subscriber saw nothing when other tests
    /// ran at the same time, and then the check passed on an empty log.
    #[test]
    fn apply_proxy_logs_never_include_proxy_password() {
        const SECRET: &str = "super-secret-proxy-pass";
        let ok = format!("http://user:{SECRET}@127.0.0.1:8080");
        assert_eq!(proxy_log_target(&ok), "http://127.0.0.1:8080");
        let ok = ProxyConfig {
            enabled: true,
            proxy_url: Some(ok),
            bypass_list: vec![],
        };
        let _ok_builder = apply_proxy(reqwest::Client::builder(), &ok).expect("valid proxy");

        let bad = format!("http://user:{SECRET}@%");
        assert_eq!(proxy_log_target(&bad), "invalid-proxy-url");
        let bad = ProxyConfig {
            enabled: true,
            proxy_url: Some(bad),
            bypass_list: vec![],
        };
        let error = apply_proxy(reqwest::Client::builder(), &bad).expect_err("invalid proxy");
        for logged in [error.to_string(), format!("{error:?}")] {
            assert!(
                !logged.contains(SECRET),
                "proxy password leaked into the logged error: {logged}"
            );
        }
    }
}
