//! Myriad backend binary.
//!
//! Test-only imports are cfg-gated rather than hidden behind a crate-wide
//! unused-imports allowance. Both production and test targets are linted.
#![allow(private_interfaces)]
// Clippy style allows（doc / signature / locals）；不是安全闸。
#![allow(clippy::needless_update)]
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::type_complexity)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::redundant_locals)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::unnecessary_sort_by)]
#![allow(clippy::redundant_guards)]
// rustc 1.99 clippy pedantic-style lints: style nits, not a security gate.
#![allow(clippy::result_large_err)]
#![allow(clippy::needless_borrow)]
#![allow(clippy::needless_borrows_for_generic_args)]
#![allow(clippy::field_reassign_with_default)]
#![allow(clippy::items_after_test_module)]
#![allow(clippy::nonminimal_bool)]
#![allow(clippy::assertions_on_constants)]
#![allow(clippy::manual_is_multiple_of)]
#![allow(clippy::iter_overeager_cloned)]
#![allow(clippy::manual_clamp)]
#![allow(clippy::needless_lifetimes)]
#![allow(clippy::if_same_then_else)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::match_like_matches_macro)]
#![allow(clippy::manual_contains)]
#![allow(clippy::needless_return)]
#![allow(clippy::redundant_closure)]
#![allow(clippy::cloned_ref_to_slice_refs)]
#![allow(clippy::unnecessary_get_then_check)]
#![allow(clippy::manual_repeat_n)]
#![deny(tail_expr_drop_order)]

use axum::{
    Json, Router,
    extract::Request,
    http::StatusCode,
    middleware::{Next, from_fn},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use serde_json::json;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::RwLock;
use tower_http::compression::CompressionLayer;
use tower_http::services::{ServeDir, ServeFile};
use tower_http::set_header::SetResponseHeaderLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod api;
#[cfg(test)]
mod authored_comments;
mod clock;
mod config;
mod db;
mod error;
mod extract;
mod federation;
mod held_stream;
mod i18n;
#[cfg(test)]
mod layering;
mod memory_audit_invariants;
mod memory_cleanup;
mod middleware;
mod models;
mod oauth_url_builder;
mod persona;
mod rig_worker;
mod router;
mod runtime_role;
#[cfg(test)]
mod scan;
mod services;
mod state;

use config::{AppConfig, DynamicConfig};
use services::config_service::ConfigService;
use std::sync::atomic::{AtomicBool, Ordering};

// Global flag to indicate if server is running in configuration mode
pub static CONFIG_MODE: AtomicBool = AtomicBool::new(false);

/// True only after this process has applied migrations and completed the
/// schema contract check. Health must not infer this from router selection or
/// from a merely-open database connection.
pub static SCHEMA_READY: AtomicBool = AtomicBool::new(false);

/// Convert every migration/schema failure into a full-mode startup error.
/// Recovery is an explicit operator workflow; no environment override may
/// expose normal routes against an unproven contract.
fn startup_schema_error(stage: &str, err: &impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!(
        "{stage} failed: {err}. Refusing to start full mode because the required database \
         schema was not proven. Repair the database with the explicit migration/recovery \
         workflow; schema-drift overrides never permit normal traffic."
    )
}

/// Fail-soft: production images run as uid 1000 (`myriad`); root is a hygiene warning only.
fn warn_if_running_as_root() {
    #[cfg(unix)]
    {
        // Avoid a libc crate dep: libc geteuid is ubiquitous on Unix.
        unsafe extern "C" {
            fn geteuid() -> u32;
        }
        // SAFETY: geteuid is a pure syscall with no arguments.
        let uid = unsafe { geteuid() };
        if uid == 0 {
            tracing::warn!(
                "backend is running as root (uid 0); production compose should use non-root USER myriad (de-root)"
            );
        }
    }
}

// Global core configuration (hot-reloadable)
pub static GLOBAL_CONFIG: once_cell::sync::Lazy<Arc<RwLock<AppConfig>>> =
    once_cell::sync::Lazy::new(|| Arc::new(RwLock::new(AppConfig::default())));

// Global dynamic configuration from database (hot-reloadable)
pub static GLOBAL_DYNAMIC_CONFIG: once_cell::sync::Lazy<Arc<RwLock<DynamicConfig>>> =
    once_cell::sync::Lazy::new(|| Arc::new(RwLock::new(DynamicConfig::default())));

#[cfg(all(feature = "mimalloc", not(feature = "hotpath-alloc")))]
#[global_allocator]
static GLOBAL_ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Profile the same allocator used in production, including test workloads.
#[cfg(all(feature = "mimalloc", feature = "hotpath-alloc"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: hotpath::CountingAllocator<mimalloc::MiMalloc> =
    hotpath::CountingAllocator::with(mimalloc::MiMalloc);

#[cfg(all(not(feature = "mimalloc"), feature = "hotpath-alloc"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: hotpath::CountingAllocator = hotpath::CountingAllocator::new();

/// Stack for the runtime's threads. The site runs a debug build, where each
/// async function's poll frame reserves room for the futures it awaits, so a
/// deep chain of model calls takes far more stack than in release; the
/// 2 MiB a thread gets by default leaves too little to spare. Set here,
/// `RUST_MIN_STACK` no longer changes it.
const RUNTIME_THREAD_STACK: usize = 8 * 1024 * 1024;

/// What `#[tokio::main]` builds, with the threads' stack set.
fn main() -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(RUNTIME_THREAD_STACK)
        .build()
        .expect("Failed building the Runtime")
        .block_on(run())
}

async fn run() -> anyhow::Result<()> {
    // A short-lived child that looks at one portrait for its skeleton and exits,
    // so the pose model's memory goes back to the system with it.
    if std::env::args().nth(1).as_deref() == Some(services::pose_estimation::WORKER_ARG) {
        return services::pose_estimation::worker_main();
    }
    // Cwd .env first; crate .env fills keys when `cargo run` is from the workspace root.
    dotenvy::dotenv().ok();
    let _ = dotenvy::from_path(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".env"));
    // Docker: durable site origin (DATA_DIR/site_public.env) outlives compose-injected CORS.
    api::site_domain::load_durable_site_public_env();

    // Keep the guard through graceful shutdown so worker activity is flushed.
    // Pose subprocesses return above: model inference is a separate workload.
    #[cfg(feature = "hotpath")]
    let _profile = hotpath::HotpathGuardBuilder::new("myriad-backend")
        .functions_limit(100)
        .build();

    // sqlx enables rustls `ring`; reqwest enables `aws-lc-rs`. Both land in one
    // binary, so rustls will not auto-pick a CryptoProvider — WSS connect via
    // tokio-tungstenite panics unless we install one before any TLS client.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    // Initialize tracing
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "myriad_backend=debug,tower_http=debug".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    // Stamp package version + uptime before any log/health that reads build_version().
    // (Must run before the startup banner — otherwise fallback is still v0.0.0-dev.)
    api::init_process_identity();

    print_startup_logo();

    tracing::info!(
        version = api::build_version(),
        commit_sha = ?api::build_commit_sha(),
        "Starting Myriad Backend"
    );

    // Production compose de-roots backend (USER myriad). Warn once if still root.
    warn_if_running_as_root();

    // Decide whether this server may federate, from its own public IP. Spawned
    // rather than awaited so a slow third-party lookup cannot delay boot; the
    // gate reads as enabled until the probe lands, and outbound delivery waits
    // for a settled answer. Runs before the database branch because the answer
    // is a property of this host, not of the installation.
    services::federation_gate::spawn_startup_probe();

    let role = runtime_role::RuntimeRole::from_env()?;
    runtime_role::FEDERATION_HTTP_ISOLATED.store(
        role == runtime_role::RuntimeRole::Web,
        std::sync::atomic::Ordering::Release,
    );
    runtime_role::PERSONA_RUNTIME_LOCAL.store(
        matches!(
            role,
            runtime_role::RuntimeRole::PersonaWorker | runtime_role::RuntimeRole::All
        ),
        std::sync::atomic::Ordering::Release,
    );
    runtime_role::PERSONA_HTTP_ISOLATED
        .store(role == runtime_role::RuntimeRole::Web, Ordering::Release);
    runtime_role::PERSONA_WORKER.store(
        role == runtime_role::RuntimeRole::PersonaWorker,
        Ordering::Release,
    );
    // Where this process stands to the rig jobs: by its role and where its
    // deployment declares they run.
    let rig = services::rig_site::RigSite::of_process(
        role.runs_rig_jobs(runtime_role::RigJobs::from_env()?),
    );
    let _memory_cleanup = memory_cleanup::start();
    if role == runtime_role::RuntimeRole::PersonaWorker {
        return persona::worker::run(rig).await;
    }
    if role == runtime_role::RuntimeRole::FederationWorker {
        return federation::worker::run(rig).await;
    }
    if role == runtime_role::RuntimeRole::RigWorker {
        return rig_worker::run(rig).await;
    }
    let _rig_job_resumer = api::merope_rig::start_rig_job_resumer(rig.clone());

    // Initialise the updater proxy client. Unset env 在 production/容器内仍默认
    // `http://updater-gateway:1104`；`None` 时路由仍注册、调用返回 503。
    let updater_client = services::updater_client::UpdaterClient::from_env();
    if let Some(c) = &updater_client {
        tracing::info!(
            base_url = %c.base_url(),
            can_mutate = c.can_mutate(),
            "updater client configured"
        );
        // Best-effort reachability probe. Don't block startup — the updater container may
        // still be coming up, and admin routes return 502 when unreachable.
        let probe = c.clone();
        tokio::spawn(async move {
            match probe.ping().await {
                Ok(_) => tracing::info!("updater /healthz: reachable"),
                Err(e) => {
                    tracing::warn!(err = %e, "updater /healthz: unreachable on startup (will retry on demand)")
                }
            }
        });
    } else {
        tracing::info!(
            "no updater client configured (set MYRIAD_UPDATER_URL + UPDATER_GATEWAY_SECRET to enable)"
        );
    }
    api::updater_admin::init(updater_client);

    run_server(role, rig).await?;

    tracing::info!("👋 Backend shutdown complete");
    Ok(())
}

/// Truecolor half-block logo (`shared/logo-ansi.txt`). Character only — no wordmark.
fn print_startup_logo() {
    const LOGO: &str = include_str!("../../shared/logo-ansi.txt");
    print!("{LOGO}");
    if !LOGO.ends_with('\n') {
        println!();
    }
    println!();
    let _ = std::io::Write::flush(&mut std::io::stdout());
}

/// Cache-Control for statically served frontend assets. `ServeDir` emits only
/// `Last-Modified`, so without this every asset forces a revalidation round-trip
/// per navigation (dozens of unhashed icons ⇒ dozens of conditional GETs). Tiers:
/// - `/assets/*` and hashed `/_astro/*`  content-hashed by Astro → immutable, cache for a year.
/// - media/fonts  unhashed but rarely change → week-long TTL, revalidate in
/// the background while serving the stale copy.
/// - `/sw.js` + HTML  must always revalidate so a new deploy (and its fresh
/// hashed-asset references) lands immediately.
fn hashed_astro_asset(path: &str) -> bool {
    if !path.starts_with("/_astro/") {
        return false;
    }
    let Some((_, ext)) = path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "js" | "mjs"
            | "cjs"
            | "css"
            | "map"
            | "png"
            | "webp"
            | "jpg"
            | "jpeg"
            | "gif"
            | "svg"
            | "ico"
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "json"
            | "txt"
            | "wasm"
            | "webm"
            | "mp3"
            | "mp4"
    )
}

fn static_asset_cache_control(path: &str) -> &'static str {
    if path.starts_with("/assets/") || hashed_astro_asset(path) {
        return "public, max-age=31536000, immutable";
    }
    if path == "/sw.js" {
        return "no-cache";
    }
    let is_longlived_static = path.starts_with("/icons/")
        || path.starts_with("/game-logos/")
        || path.starts_with("/fonts/")
        || path.ends_with(".webp")
        || path.ends_with(".png")
        || path.ends_with(".jpg")
        || path.ends_with(".jpeg")
        || path.ends_with(".gif")
        || path.ends_with(".svg")
        || path.ends_with(".avif")
        || path.ends_with(".ico")
        || path.ends_with(".woff")
        || path.ends_with(".woff2");
    if is_longlived_static {
        return "public, max-age=604800, stale-while-revalidate=86400";
    }
    "no-cache"
}

async fn run_server(
    role: runtime_role::RuntimeRole,
    rig: services::rig_site::RigSite,
) -> anyhow::Result<()> {
    SCHEMA_READY.store(false, Ordering::Release);
    // Load configuration
    let config = AppConfig::from_env()?;

    services::data_paths::verify_runtime_storage_writable().map_err(|error| {
        anyhow::anyhow!(
            "backend storage preflight failed; repair /app/data and /app/cache ownership/permissions for uid 1000: {error}"
        )
    })?;
    crate::db::health::mark_storage_preflight_ok();
    crate::db::health::record_storage_writable(true);
    tracing::info!(
        data_dir = %services::data_paths::paths().root.display(),
        cache_dir = %services::data_paths::paths().cache.display(),
        "backend storage write preflight passed"
    );

    // Initialize global config
    *GLOBAL_CONFIG.write().await = config.clone();
    tracing::info!("✅ Configuration loaded and cached globally");

    // 验证 JWT 密钥强度
    match std::env::var("JWT_SECRET") {
        Ok(secret) => {
            if secret.len() < 32 {
                tracing::error!(
                    "🚨 JWT_SECRET is too weak ({} chars). Minimum 32 characters required for security.",
                    secret.len()
                );
                if std::env::var("ENVIRONMENT").unwrap_or_default() == "production" {
                    anyhow::bail!(
                        "JWT_SECRET must be at least 32 characters in production environment"
                    );
                } else {
                    tracing::warn!(
                        "⚠️  Continuing with weak JWT_SECRET in development mode. DO NOT use in production!"
                    );
                }
            } else {
                tracing::info!("✅ JWT_SECRET strength validated ({} chars)", secret.len());
            }
        }
        Err(_) => {
            tracing::warn!("⚠️  JWT_SECRET not configured. Authentication features will not work.");
        }
    }

    // Memory profile before first DB pool (env can force saver for 1 GiB hosts).
    // Re-applied after dynamic config load with `memory_saver_enabled`.
    services::memory_profile::apply_from_saver_flag(false);

    // Try to initialize database connection if URL is configured.
    // When DATABASE_URL is set (external DB / compose), retry with backoff before
    // falling into CONFIGURATION MODE — a single pool timeout after stack restart
    // must not permanently strand production deploys. Empty URL keeps first-boot setup.
    if !config.database_url.is_empty() {
        let db_target = db::connection::redact_database_url(&config.database_url);
        match db::connection::establish_connection_with_retry(&config.database_url).await {
            Ok(db) => {
                tracing::info!(db_target = %db_target, "✅ Database connection established");

                // Run database migrations automatically on startup (idempotent).
                // A database below the support floor is refused; extra
                // `seaql_migrations` rows without files are deleted first.
                // Remaining migration failure is fatal to full mode.
                tracing::debug!("Checking for pending database migrations...");
                let verified_missing = services::media::prepare_legacy_media_upgrade(
                    &db,
                    services::data_paths::paths(),
                    &services::media::configured_origins().await,
                    std::env::var("MYRIAD_ACCEPT_MISSING_MEDIA")
                        .is_ok_and(|value| value.trim() == "1"),
                )
                .await
                .map_err(|error| startup_schema_error("Media upgrade preflight", &error))?;
                migration::Migrator::up_after_media_preflight(&db, None, verified_missing)
                    .await
                    .map_err(|error| startup_schema_error("Database migration", &error))?;
                tracing::info!("✅ Database migrations up to date");

                // Compatibility upgrades are still idempotent, but the check is
                // a hard gate: full routes are impossible after a partial or
                // skipped repair.
                db::schema_check::ensure_schema(&db)
                    .await
                    .map_err(|error| startup_schema_error("Schema contract check", &error))?;
                db::worker_policy::provision(&db).await?;
                SCHEMA_READY.store(true, Ordering::Release);

                // 站长画像快照兜底：平台画像 SQL 阶梯够不到，存量库补完列后需要算一次，
                // 否则要等到下次登录/抓取，`/api/auth/me` 与首页信息条会短暂显示两张脸。
                match services::site_owner::site_owner_user_id(&db).await {
                    Ok(owner_id) => {
                        services::avatar::refresh_avatar_snapshot(&db, owner_id).await;
                    }
                    Err(error) => {
                        tracing::debug!(%error, "Skipping avatar snapshot warmup (no site owner yet)")
                    }
                }

                // Her zone (the persona's `zone`) before anything reads the hour.
                if let Err(error) = services::agent::merope::get_persona(&db).await {
                    tracing::warn!(%error, "Could not read her persona for her zone; the site's own for now");
                }

                match api::tapp_store::recover_tapp_filesystem_state(&db).await {
                    Ok(0) => {}
                    Ok(count) => {
                        tracing::warn!(count, "Recovered interrupted Tapp filesystem transactions")
                    }
                    Err(error) => tracing::error!(
                        %error,
                        "Failed to inspect Tapp filesystem transaction state"
                    ),
                }

                // Load dynamic configuration from database
                let config_service = ConfigService::new(db.clone());

                // Load the merged configuration
                match config_service.load_config().await {
                    Ok(dynamic_config) => {
                        if dynamic_config.merope_needs_lite() {
                            tracing::warn!(
                                "⚠️  Merope is on without Lite; proactive speech uses a short \
                                 fallback and mood hints stay off (no Standard spend)"
                            );
                        }
                        if dynamic_config.merope_needs_pro() {
                            tracing::warn!(
                                "⚠️  Merope is switched on but the Pro model is not enabled; \
                                 it stays off so onboarding and gated calls do not fall back \
                                 to the standard model"
                            );
                        }
                        services::config_service::install_dynamic_config(
                            &GLOBAL_DYNAMIC_CONFIG,
                            dynamic_config,
                        )
                        .await;
                        tracing::info!("✅ Dynamic configuration loaded from database");
                        // How far this host's clock is off, for the site's
                        // clock (after the outbound proxy is loaded).
                        services::server_clock::start();
                    }
                    Err(e) => {
                        return Err(anyhow::anyhow!("Failed to load dynamic configuration: {e}"));
                    }
                }

                // 日志 base_url 与已启用 oauth_providers 数量；不拦启动
                use oauth_url_builder::OAuthUrlBuilder;
                OAuthUrlBuilder::validate_github_oauth_config().await;

                // Load OAuth provider registry（GitHub + OIDC）
                services::oauth::registry::init().await;
                tracing::info!(
                    "✅ OAuth providers loaded: {}",
                    services::oauth::registry::REGISTRY.list().await.len()
                );

                // 通知中心必须先于任何后台调度器启动；interval 首次 tick 会立即执行，
                // 否则启动阶段的 Tapp/Phantasi/MCP 事件会静默丢失。
                if role == runtime_role::RuntimeRole::All {
                    services::agent::notifications::init_notifications(db.clone()).await;
                } else {
                    services::agent::notifications::init_notification_publisher(db.clone()).await;
                }
                api::updater_admin::resume_pending_job_notifications().await;
                tracing::info!("✅ Agent notification system initialized");

                // Initialize Tapp scheduler engine
                api::tapp_scheduler::init_scheduler(db.clone());
                tracing::info!("✅ Tapp scheduler engine initialized");

                // Reconcile Myriad Core platform refresh jobs after the shared
                // scheduler is ready. Failure does not block startup; the admin
                // settings save path will retry and report the error directly.
                match api::config::reconcile_platform_auto_refresh(&db).await {
                    Ok(summary) => tracing::info!(
                        enabled_tasks = summary.enabled_tasks,
                        disabled_tasks = summary.disabled_tasks,
                        interval_hours = summary.interval_hours,
                        "✅ Core platform auto-refresh tasks reconciled"
                    ),
                    Err(error) => tracing::warn!(
                        "Failed to reconcile Core platform auto-refresh tasks: {}",
                        error
                    ),
                }

                // Initialize Phantasi scheduler engine (RSS/Atom feed updates)
                services::phantasi_scheduler::init_phantasi_scheduler(db.clone());
                tracing::info!("✅ Phantasi scheduler engine initialized");

                // Hugo 缺失时博客状态为不可用，不挡住启动。输出目录空着就排一次构建。
                services::blog::start(db.clone());

                // Her log on the server (multi-device sync): nothing starts
                // unless HER_LOG_ENABLED is on, and not while tables of its
                // old shape still hold rows.
                services::her_log::check(&db).await;
                services::her_log::retention::start(db.clone());
                // Her nodes in the site owner's talk go under the partner
                // id once the account has one.
                services::agent::merope::memory_nodes::partner::start(db.clone()).await;

                // Process-global DB must be wired before persona boot recovery.
                services::process_db::set_process_database(db.clone());

                if role == runtime_role::RuntimeRole::All {
                    persona::start(db.clone()).await?;
                } else {
                    // Where she lives, for what this process says of her
                    // (the public config tells the web she is away, H3e-9).
                    services::persona_sync::lease::reload(&db).await;
                    services::persona_sync::lease::keep(db.clone());
                }

                // Prune private Tapp installs when cleanup mode is "inactivity"
                {
                    let db = db.clone();
                    let dyn_cfg = GLOBAL_DYNAMIC_CONFIG.clone();
                    let every = services::jobs::Every::new(std::time::Duration::from_secs(86400))
                        .after(std::time::Duration::from_secs(900))
                        .jitter(std::time::Duration::from_secs(60));
                    services::jobs::jobs().periodic("private tapp prune", every, move || {
                        let db = db.clone();
                        let dyn_cfg = dyn_cfg.clone();
                        async move {
                            let (mode, days) = {
                                let cfg = dyn_cfg.read().await;
                                let mode =
                                    cfg.tapp_private_install_cleanup.trim().to_ascii_lowercase();
                                let days = i64::from(
                                    cfg.tapp_private_install_inactivity_days.clamp(1, 365),
                                );
                                (mode, days)
                            };
                            if mode != "inactivity" {
                                return;
                            }
                            match api::tapp_store::prune_stale_private_tapps(&db, days).await {
                                Ok(n) if n > 0 => {
                                    tracing::info!(
                                        deleted = n,
                                        days,
                                        "Pruned stale private Tapp installs (inactive users)"
                                    );
                                }
                                Ok(_) => {}
                                Err(e) => {
                                    tracing::warn!(
                                        error = %e,
                                        "Failed to prune stale private Tapp installs"
                                    );
                                }
                            }
                        }
                    });
                    tracing::info!("✅ Private Tapp install cleanup worker started");
                }

                // Initialize Federation delivery worker (MFP Activity delivery queue).
                // Required for createNote/publish fan-out: rows enqueued in
                // fan_out_to_followers are drained here every ~15s.
                // The worker itself waits for the egress-location gate and logs
                // its own outcome, so this only reports that it was scheduled.
                if role == runtime_role::RuntimeRole::All {
                    federation::delivery::spawn_delivery_worker(db.clone());
                    tracing::info!("Federation delivery enabled in combined runtime");
                }

                // 密钥迁移：把存量明文配置与 v0 联邦私钥升级到数据密钥信封。
                //
                // 两者都幂等可重入，中断了下次启动接着做，不需要维护窗口。
                // 联邦私钥必须在这里同步做完 —— 它要随时可用于签名，不能惰性升级。
                services::data_key::log_startup_state();
                match services::data_key::migrate_plaintext_config_values(&db).await {
                    Ok(n) if n > 0 => {
                        tracing::info!("✅ Configuration encryption migration: {n} value(s)")
                    }
                    Ok(_) => {}
                    Err(e) => tracing::error!("Configuration encryption migration failed: {e}"),
                }
                let legacy_jwt_secret = {
                    let cfg = GLOBAL_CONFIG.read().await;
                    cfg.jwt_secret.clone()
                };
                match federation::keys::rewrap_legacy_private_keys(&db, &legacy_jwt_secret).await {
                    Ok(n) if n > 0 => {
                        tracing::info!("✅ Federation key rewrap: {n} key(s)")
                    }
                    Ok(_) => {}
                    Err(e) => tracing::error!("Federation key rewrap failed: {e}"),
                }

                tracing::info!("🌐 Starting in FULL MODE - all features available");
                CONFIG_MODE.store(false, Ordering::Relaxed);
            }
            Err(e) => {
                let error_kind = db::connection::classify_connect_error(&e);
                tracing::warn!(
                    db_target = %db_target,
                    error_kind = error_kind.as_str(),
                    error = %e,
                    "⚠️  Database connection failed after retries"
                );
                tracing::info!("🔧 Starting in CONFIGURATION MODE");
                tracing::info!("📝 Only setup/status/bootstrap auth endpoints are available");
                tracing::info!(
                    "💡 Configure database via POST /api/setup/database-config; the service will restart to load the full route table"
                );
                CONFIG_MODE.store(true, Ordering::Relaxed);
            }
        }
    } else {
        tracing::warn!("⚠️  No database URL configured");
        tracing::info!("🔧 Starting in CONFIGURATION MODE");
        tracing::info!("📝 Only setup/status/bootstrap auth endpoints are available");
        tracing::info!(
            "💡 Configure database via POST /api/setup/database-config; the service will restart to load the full route table"
        );
        CONFIG_MODE.store(true, Ordering::Relaxed);
    }

    // Start the unified server. If this process booted without a DB, setup writes
    // DATABASE_URL and exits so the supervisor can restart with the full route table.
    start_unified_server(config, role, rig).await
}

/// 路由已挂 `admin_middleware`；`AdminClaims` 把同一个检查写进签名。
async fn update_config(
    extract::AdminClaims(_claims): extract::AdminClaims,
    extract::Db(db): extract::Db,
    Json(payload): Json<api::config::ConfigResponse>,
) -> Response {
    match api::config::update_config(
        axum::extract::State(db),
        axum::extract::State(GLOBAL_DYNAMIC_CONFIG.clone()),
        Json(payload),
    )
    .await
    {
        Ok(json) => json.into_response(),
        Err(err) => err.into_response(),
    }
}

/// 路由已挂 `admin_middleware`；`AdminClaims` 把同一个检查写进签名。
async fn change_site_domain(
    extract::AdminClaims(_claims): extract::AdminClaims,
    extract::Db(db): extract::Db,
    axum::extract::State(dynamic_config): axum::extract::State<
        std::sync::Arc<tokio::sync::RwLock<crate::config::DynamicConfig>>,
    >,
    Json(payload): Json<api::site_domain::ChangeSiteDomainRequest>,
) -> Response {
    let (status, json) = api::site_domain::change_site_domain(
        axum::extract::State(db),
        axum::extract::State(dynamic_config),
        Json(payload),
    )
    .await;
    (status, json).into_response()
}

/// 路由已挂 `admin_middleware`；`AdminClaims` 把同一个检查写进签名，
/// 路由被重挂时也带不走（与 ring 端点保持一致的写法）。
async fn export_settings(
    extract::AdminClaims(claims): extract::AdminClaims,
    extract::Db(db): extract::Db,
) -> Response {
    let Some(user_id) = claims.durable_user_id() else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(AppError::public_json("Invalid authenticated user")),
        )
            .into_response();
    };

    let (status, json) = api::config::export_settings(axum::extract::State(db), user_id).await;
    let mut response = (status, json).into_response();
    // 导出内容含明文密钥，禁止任何缓存层留存
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store, private"),
    );
    response.headers_mut().insert(
        axum::http::header::PRAGMA,
        axum::http::HeaderValue::from_static("no-cache"),
    );
    response
}

/// 路由已挂 `admin_middleware`；`AdminClaims` 把同一个检查写进签名。
/// 预演对照当前 `configurations` 活键计算保留数，不写库。
async fn preview_settings_restore(
    extract::AdminClaims(_claims): extract::AdminClaims,
    extract::Db(db): extract::Db,
    Json(payload): Json<api::config::SettingsBackup>,
) -> Response {
    let (status, json) =
        api::config::preview_settings_restore(axum::extract::State(db), Json(payload)).await;
    (status, json).into_response()
}

/// 路由已挂 `admin_middleware`；`AdminClaims` 把同一个检查写进签名。
async fn restore_settings(
    extract::AdminClaims(claims): extract::AdminClaims,
    extract::Db(db): extract::Db,
    axum::extract::State(dynamic_config): axum::extract::State<
        std::sync::Arc<tokio::sync::RwLock<crate::config::DynamicConfig>>,
    >,
    Json(payload): Json<api::config::SettingsBackup>,
) -> Response {
    let Some(user_id) = claims.durable_user_id() else {
        return (
            StatusCode::UNAUTHORIZED,
            Json(AppError::public_json("Invalid authenticated user")),
        )
            .into_response();
    };

    let (status, json) = api::config::restore_settings(
        axum::extract::State(db),
        axum::extract::State(dynamic_config),
        user_id,
        Json(payload),
    )
    .await;
    (status, json).into_response()
}

async fn start_unified_server(
    config: AppConfig,
    role: runtime_role::RuntimeRole,
    rig: services::rig_site::RigSite,
) -> anyhow::Result<()> {
    router::start_unified_server(config, role, rig).await
}

/// Common server startup logic
async fn start_server(config: AppConfig, app: Router) -> anyhow::Result<()> {
    let host = config
        .server_host
        .parse::<std::net::IpAddr>()
        .unwrap_or_else(|_| std::net::IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)));
    let addr = SocketAddr::new(host, config.server_port);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("🚀 Server listening on http://{}", addr);

    // Use graceful shutdown with ConnectInfo support. Long-lived
    // connections (event streams, sockets) never close on their own, so
    // once the signal came they get `CONNECTION_DRAIN` to finish; after
    // that the server stops waiting for them.
    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        let _ = stopping.send(());
    });
    tokio::select! {
        served = server => served?,
        () = async {
            if stopped.await.is_ok() {
                tokio::time::sleep(CONNECTION_DRAIN).await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {
            tracing::warn!(
                "Open connections did not close within {:?}; stopping anyway",
                CONNECTION_DRAIN
            );
        }
    }
    // No request is answered any more: the rig jobs still running here are
    // let go, so that a page polling one starts it again on the next process.
    if let Ok(db) = services::process_db::database() {
        services::rig_jobs::release_at_exit(&db).await;
    }

    Ok(())
}

/// How long open connections get to finish once shutdown begins.
const CONNECTION_DRAIN: std::time::Duration = std::time::Duration::from_secs(10);

async fn shutdown_signal() {
    use tokio::signal;

    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            tracing::info!("Received Ctrl+C signal");
        },
        _ = terminate => {
            tracing::info!("Received terminate signal");
        },
    }

    tracing::info!("Starting graceful shutdown...");

    // 停止全部后台 job（含 Tapp / Phantasi 调度器）：先停发新 tick，
    // 在期限内等在途 tick 收尾，超时中止。
    services::jobs::jobs().stop_admission();
    persona::request_stop().await;
    tokio::join!(
        services::jobs::shutdown(services::jobs::SHUTDOWN_DRAIN),
        persona::shutdown(),
    );
}

#[cfg(test)]
mod schema_startup_policy_tests {
    use super::startup_schema_error;

    #[test]
    fn missing_migration_history_is_fatal() {
        let error = startup_schema_error(
            "Database migration",
            &"Migration file of version 'missing_file_version' is missing",
        );
        let message = error.to_string();
        assert!(message.contains("Refusing to start full mode"));
        assert!(message.contains("missing_file_version"));
    }

    #[test]
    fn drift_override_never_turns_contract_failure_into_success() {
        let error = startup_schema_error(
            "Schema contract check",
            &"permission denied for relation users",
        );
        let message = error.to_string();
        assert!(message.contains("schema-drift overrides never permit normal traffic"));
        assert!(message.contains("permission denied"));
    }
}

#[cfg(test)]
mod cache_control_tests {

    use super::static_asset_cache_control;

    #[test]
    fn hashed_assets_are_immutable() {
        assert_eq!(
            static_asset_cache_control("/assets/AnimatedView-xVp24sZE.js"),
            "public, max-age=31536000, immutable"
        );
        // A hashed image under /assets/ is still immutable (hash wins over ext).
        assert_eq!(
            static_asset_cache_control("/assets/logo-abc123.png"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            static_asset_cache_control("/_astro/SpaDocument.BcAPa8iS.css"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            static_asset_cache_control("/_astro/client.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(static_asset_cache_control("/_astro/README"), "no-cache");
    }

    #[test]
    fn unhashed_media_and_fonts_get_weeklong_ttl() {
        let expected = "public, max-age=604800, stale-while-revalidate=86400";
        assert_eq!(
            static_asset_cache_control("/icons/config/users.png"),
            expected
        );
        assert_eq!(
            static_asset_cache_control("/game-logos/starrail.png"),
            expected
        );
        assert_eq!(static_asset_cache_control("/logo.webp"), expected);
        assert_eq!(static_asset_cache_control("/favicon.webp"), expected);
        assert_eq!(static_asset_cache_control("/fonts/title.woff2"), expected);
    }

    #[test]
    fn sw_and_html_always_revalidate() {
        assert_eq!(static_asset_cache_control("/sw.js"), "no-cache");
        assert_eq!(static_asset_cache_control("/"), "no-cache");
        assert_eq!(static_asset_cache_control("/index.html"), "no-cache");
        // SPA fallback routes resolve to index.html but keep their request path.
        assert_eq!(static_asset_cache_control("/tapp/run/abc"), "no-cache");
    }

    /// 前端产物必须经 CompressionLayer 下发。
    mod static_compression {
        use axum::http::{Request, StatusCode, header};
        use std::io::Write;
        use tower::ServiceExt;
        use tower_http::compression::CompressionLayer;
        use tower_http::services::ServeDir;

        /// 建一个临时 dist 目录，放一个足够大且高度可压缩的 JS
        fn make_dist(tag: &str) -> std::path::PathBuf {
            let dir = std::env::temp_dir().join(format!("myriad-compress-test-{tag}"));
            let assets = dir.join("assets");
            std::fs::create_dir_all(&assets).expect("create temp dist");
            let mut f = std::fs::File::create(assets.join("app-deadbeef.js")).expect("create js");
            for _ in 0..400 {
                writeln!(f, "export const answer = 42; // padding padding padding").expect("write");
            }
            dir
        }

        #[tokio::test]
        async fn assets_are_brotli_encoded_and_vary() {
            let dir = make_dist("br");
            // 仅测 CompressionLayer + ServeDir；SPA fallback 在 router/mod.rs
            let svc = tower::Layer::layer(&CompressionLayer::new(), ServeDir::new(&dir));
            let req = Request::builder()
                .uri("/assets/app-deadbeef.js")
                .header(header::ACCEPT_ENCODING, "br")
                .body(axum::body::Body::empty())
                .unwrap();
            let res = svc.oneshot(req).await.expect("serve");
            assert_eq!(res.status(), StatusCode::OK);
            assert_eq!(
                res.headers()
                    .get(header::CONTENT_ENCODING)
                    .map(|v| v.to_str().unwrap()),
                Some("br"),
                "静态资源必须压缩下发"
            );
            // 与 Cache-Control 分层共存的前提：必须按 Accept-Encoding 分缓存
            let vary = res
                .headers()
                .get_all(header::VARY)
                .iter()
                .map(|v| v.to_str().unwrap().to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(",");
            assert!(
                vary.contains("accept-encoding"),
                "缺少 Vary: accept-encoding"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[tokio::test]
        async fn plain_client_still_gets_identity() {
            let dir = make_dist("identity");
            let svc = tower::Layer::layer(&CompressionLayer::new(), ServeDir::new(&dir));
            let req = Request::builder()
                .uri("/assets/app-deadbeef.js")
                .body(axum::body::Body::empty())
                .unwrap();
            let res = svc.oneshot(req).await.expect("serve");
            assert_eq!(res.status(), StatusCode::OK);
            assert!(
                res.headers().get(header::CONTENT_ENCODING).is_none(),
                "未声明 Accept-Encoding 的客户端不应收到压缩体"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
use myriad_error::AppError;
