//! The rig worker process: takes the site's rig jobs up from their records
//! and runs them (`api::merope_rig`), and answers `GET /health`. Nothing
//! else is started here: no other route, no scheduler, no persona or
//! federation domain, no schema change.
//!
//! It takes up what the other processes claim waiting (web for the rig
//! API's tenants, the persona worker for the site's pages, where their
//! deployment declares a worker: `runtime_role::RigJobs`) and what any
//! process put back. A light look at the waiting jobs every `LOOK_EVERY`,
//! and whenever a run of its own ends, keeps a claimed job from waiting for
//! the whole tick; every `SWEEP_EVERY` the tick also lets go the jobs whose
//! process went away. Both go through its one look (`RigSite`), so no two
//! passes run at once. How many jobs it runs at once is not its own to
//! bound: the site's share and the tenants' pool, kept in the database, are
//! all that hold it, however many workers run. Several workers are safe
//! side by side: a job is taken under the claim lock with its row locked,
//! by one of them.
//!
//! Told to stop, it claims and takes up nothing more, drains `/health` for
//! up to five seconds, then lets its running jobs go
//! (`rig_jobs::release_at_exit`): put back, they are run again by another
//! worker or by this one restarted.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use serde_json::json;
use tokio::sync::watch;

use crate::{
    config::AppConfig,
    services::{config_service::ConfigService, rig_site::RigSite},
};

/// How often the worker looks at the jobs waiting, between its ticks.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// How often the worker's tick runs: the sweep of jobs whose process went
/// away, and a look at those waiting.
const SWEEP_EVERY: Duration = Duration::from_secs(15);

/// How often the worker reads the site's settings again.
const REFRESH_EVERY: Duration = Duration::from_secs(15);

#[derive(Clone)]
struct HealthState {
    db: DatabaseConnection,
    /// The site's settings were read at the last refresh.
    configured: Arc<AtomicBool>,
    /// The loop that takes jobs up is running.
    taking_up: Arc<AtomicBool>,
}

/// A pool of eight, as the persona worker has, with its deadlines: a
/// running job holds no connection; its keeper writes once a second and its
/// paid calls and end are short statements, so the site's share and a
/// tenants' pool of several jobs fit beside the looks and the sweep.
fn connection_options(url: &str) -> ConnectOptions {
    let mut options = ConnectOptions::new(url.to_owned());
    options
        .min_connections(1)
        .max_connections(8)
        .connect_timeout(Duration::from_secs(10))
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(60))
        .sqlx_logging(false)
        .map_sqlx_postgres_opts(|opts| {
            opts.application_name("myriad-rig-worker").options([
                ("statement_timeout", "30000"),
                ("lock_timeout", "3000"),
                ("idle_in_transaction_session_timeout", "10000"),
                ("transaction_timeout", "35000"),
                ("work_mem", "4MB"),
                ("max_parallel_workers_per_gather", "0"),
            ])
        });
    options
}

/// `rig`: this process's standing to the rig jobs, which run here.
pub async fn run(rig: RigSite) -> anyhow::Result<()> {
    crate::services::data_key::init_existing()?;
    let config = AppConfig::from_env()?;
    anyhow::ensure!(
        !config.database_url.is_empty(),
        "rig-worker requires DATABASE_URL"
    );
    // Its jobs keep what they make in the site's storage, where the
    // processes answering for them read it.
    crate::services::data_paths::verify_runtime_storage_writable().map_err(|error| {
        anyhow::anyhow!("rig-worker requires writable data and cache directories: {error}")
    })?;
    *crate::GLOBAL_CONFIG.write().await = config.clone();
    let db = Database::connect(connection_options(&config.database_url)).await?;
    // The web process owns migrations. Starting a worker against an incomplete
    // deployment fails before the first job is taken up; the supervisor can
    // retry later.
    let drift = crate::db::schema_check::report_schema_drift(&db).await?;
    anyhow::ensure!(
        drift.is_empty(),
        "rig-worker requires the current schema: {}",
        drift.summary()
    );
    crate::SCHEMA_READY.store(true, Ordering::Release);
    crate::services::process_db::set_process_database(db.clone());
    let dynamic_config = ConfigService::new(db.clone()).load_config().await?;
    crate::services::config_service::install_dynamic_config(
        &crate::GLOBAL_DYNAMIC_CONFIG,
        dynamic_config,
    )
    .await;
    // This process's own clock check: its jobs' records read the site's
    // clock (after the outbound proxy is loaded).
    crate::services::server_clock::start();

    let state = HealthState {
        db: db.clone(),
        configured: Arc::new(AtomicBool::new(true)),
        taking_up: Arc::new(AtomicBool::new(false)),
    };
    let address = format!("{}:{}", config.server_host, config.server_port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    let (shutdown, mut stopped) = watch::channel(false);
    let app = health_router(state.clone());
    let mut http = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = stopped.changed().await;
            })
            .await
    });
    let mut refresh = tokio::spawn(keep_settings_fresh(db.clone(), state.configured.clone()));
    let mut taking_up = tokio::spawn(take_jobs_up(rig, state.taking_up.clone()));
    tracing::info!(%address, "Rig worker ready");
    let result = tokio::select! {
        signal = termination_signal() => signal,
        result = &mut http => Err(anyhow::anyhow!("rig worker health server stopped: {result:?}")),
        result = &mut refresh => Err(anyhow::anyhow!("rig worker settings refresh stopped: {result:?}")),
        result = &mut taking_up => Err(anyhow::anyhow!("rig worker stopped taking jobs up: {result:?}")),
    };
    // Nothing more is claimed or taken up from here on.
    crate::services::rig_jobs::begin_stopping();
    taking_up.abort();
    refresh.abort();
    let _ = shutdown.send(true);
    if !http.is_finished()
        && tokio::time::timeout(Duration::from_secs(5), &mut http)
            .await
            .is_err()
    {
        http.abort();
    }
    // The jobs still running here are let go, to be run again by another
    // worker or by this one restarted.
    crate::services::rig_jobs::release_at_exit(&db).await;
    crate::services::jobs::shutdown(crate::services::jobs::SHUTDOWN_DRAIN).await;
    result
}

/// The worker's only route.
fn health_router(state: HealthState) -> Router {
    Router::new()
        .route("/health", get(health))
        .with_state(state)
}

/// The worker's role, whether it is ready (its database answers, its
/// settings were read at the last refresh, and it is taking jobs up), and
/// its version and commit.
async fn health(State(state): State<HealthState>) -> (StatusCode, Json<serde_json::Value>) {
    let database = matches!(
        tokio::time::timeout(Duration::from_secs(2), state.db.ping()).await,
        Ok(Ok(()))
    );
    let taking_up = state.taking_up.load(Ordering::Acquire);
    let ready = database && taking_up && state.configured.load(Ordering::Acquire);
    (
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        Json(json!({
            "role": "rig-worker", "ready": ready, "database": database,
            "taking_up": taking_up,
            "version": myriad_process_info::build_version(), "commit_sha": myriad_process_info::build_commit_sha(),
        })),
    )
}

/// The loop taking jobs up, for as long as the worker runs: a look at the
/// jobs waiting asked of `site` every `LOOK_EVERY`
/// (`look_at_waiting_rig_jobs`), and the tick every `SWEEP_EVERY`
/// (`sweep_rig_jobs`). `running` is set while it runs.
async fn take_jobs_up(site: RigSite, running: Arc<AtomicBool>) {
    struct Running(Arc<AtomicBool>);
    impl Drop for Running {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    running.store(true, Ordering::Release);
    let _running = Running(running);
    let mut look = tokio::time::interval(LOOK_EVERY);
    let mut sweep = tokio::time::interval(SWEEP_EVERY);
    look.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = sweep.tick() => {
                crate::api::merope_rig::sweep_rig_jobs(&site).await;
            }
            _ = look.tick() => crate::api::merope_rig::look_at_waiting_rig_jobs(&site),
        }
    }
}

/// Reads the site's settings again every `REFRESH_EVERY`. A failed read
/// ends it, and the worker with it, for its supervisor to restart, rather
/// than taking jobs up with stale settings for good.
async fn keep_settings_fresh(
    db: DatabaseConnection,
    configured: Arc<AtomicBool>,
) -> anyhow::Result<()> {
    let mut interval = tokio::time::interval(REFRESH_EVERY);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        match ConfigService::new(db.clone()).load_config().await {
            Ok(config) => {
                crate::services::config_service::install_dynamic_config(
                    &crate::GLOBAL_DYNAMIC_CONFIG,
                    config,
                )
                .await;
                configured.store(true, Ordering::Release);
            }
            Err(error) => {
                configured.store(false, Ordering::Release);
                return Err(error);
            }
        }
    }
}

async fn termination_signal() -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! { result = tokio::signal::ctrl_c() => result?, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tower::ServiceExt;

    use super::*;

    async fn asked(state: &HealthState, path: &str) -> (StatusCode, serde_json::Value) {
        let response = health_router(state.clone())
            .oneshot(
                axum::extract::Request::builder()
                    .uri(path)
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null),
        )
    }

    #[tokio::test]
    async fn health_tells_the_role_and_is_ready_only_while_jobs_are_taken_up() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "rig_worker_health").await;
        let state = HealthState {
            db: schema.db.clone(),
            configured: Arc::new(AtomicBool::new(true)),
            taking_up: Arc::new(AtomicBool::new(false)),
        };
        // Up, its loop not running yet: not ready, and it says why.
        let (status, body) = asked(&state, "/health").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(
            (
                &body["role"],
                &body["ready"],
                &body["database"],
                &body["taking_up"]
            ),
            (
                &json!("rig-worker"),
                &json!(false),
                &json!(true),
                &json!(false)
            ),
            "{body}"
        );
        // Taking jobs up: ready, with its version and commit beside.
        state.taking_up.store(true, Ordering::Release);
        let (status, body) = asked(&state, "/health").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["ready"], json!(true), "{body}");
        assert!(body["version"].is_string(), "{body}");
        assert!(body.get("commit_sha").is_some(), "{body}");
        // Nothing but its role, readiness and build is told.
        let mut told: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        told.sort_unstable();
        assert_eq!(
            told,
            [
                "commit_sha",
                "database",
                "ready",
                "role",
                "taking_up",
                "version"
            ]
        );
        // Its settings unread at the last refresh: not ready.
        state.configured.store(false, Ordering::Release);
        assert_eq!(
            asked(&state, "/health").await.0,
            StatusCode::SERVICE_UNAVAILABLE
        );
        // No other path is answered.
        for path in ["/", "/api/merope/rig", "/rig-api/v1/me", "/health/x"] {
            assert_eq!(asked(&state, path).await.0, StatusCode::NOT_FOUND, "{path}");
        }
        schema.drop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn the_loop_says_it_runs_and_says_it_stopped_however_it_ends() {
        let running = Arc::new(AtomicBool::new(false));
        // A site with no database: its looks and ticks find nothing to do.
        let site = RigSite::new(Arc::default(), Arc::default(), true);
        let taking_up = tokio::spawn(take_jobs_up(site, running.clone()));
        tokio::time::sleep(LOOK_EVERY * 3).await;
        assert!(running.load(Ordering::Acquire));
        taking_up.abort();
        let _ = taking_up.await;
        assert!(!running.load(Ordering::Acquire));
    }
}
