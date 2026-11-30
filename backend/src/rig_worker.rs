//! The rig worker process: takes the site's rig jobs up from their records
//! and runs them (`api::merope_rig`), and answers `GET /health`. No other
//! route is served here, no web scheduler runs, no persona or federation
//! domain is started and the schema is not changed. What every role runs,
//! runs here too: the process's memory cleanup and its clock check.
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
//! The site's settings are read again every `REFRESH_EVERY`. A read that
//! fails does not stop the worker, whose running jobs would be put back and
//! their calls under way lost: it is tried again soon (`refresh_wait`), and
//! until one goes through the worker reports not ready and takes no job up
//! (`RigSite::takes_up`), so that none starts on settings that may be stale.
//! The jobs it runs go on, and its tick still lets go the jobs whose process
//! went away, which reads no setting.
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
    db::worker_policy::{self, WorkerKind},
    services::{config_service::ConfigService, rig_site::RigSite},
};

/// How often the worker looks at the jobs waiting, between its ticks.
const LOOK_EVERY: Duration = Duration::from_secs(2);

/// How often the worker's tick runs: the sweep of jobs whose process went
/// away, and a look at those waiting.
const SWEEP_EVERY: Duration = Duration::from_secs(15);

/// How often the worker reads the site's settings again.
const REFRESH_EVERY: Duration = Duration::from_secs(15);

/// How soon the worker reads the site's settings again after a first failed
/// read (`refresh_wait`).
const REFRESH_RETRY: Duration = Duration::from_secs(1);

#[derive(Clone)]
struct HealthState {
    db: DatabaseConnection,
    /// The worker's standing to the rig jobs: whether the site's settings
    /// were read at the last refresh (`RigSite::settings_fresh`).
    site: RigSite,
    /// The loop that takes jobs up is running.
    taking_up: Arc<AtomicBool>,
}

/// A pool as large as its login's connection limit (`WorkerKind::Rig`:
/// eight, as the persona worker has), with that login's statement and
/// transaction deadlines: a running job holds no connection; its keeper
/// writes once a second and its paid calls and end are short statements, so
/// the site's share and a tenants' pool of several jobs fit beside the looks
/// and the sweep.
fn connection_options(url: &str) -> ConnectOptions {
    let login = WorkerKind::Rig;
    let mut options = ConnectOptions::new(url.to_owned());
    options
        .min_connections(1)
        .max_connections(login.connection_limit().unsigned_abs())
        .connect_timeout(Duration::from_secs(10))
        .acquire_timeout(Duration::from_secs(5))
        .idle_timeout(Duration::from_secs(60))
        .sqlx_logging(false)
        .map_sqlx_postgres_opts(move |opts| {
            opts.application_name("myriad-rig-worker").options([
                ("statement_timeout", login.statement_ms().to_string()),
                ("lock_timeout", "3000".to_owned()),
                ("idle_in_transaction_session_timeout", "10000".to_owned()),
                ("transaction_timeout", login.transaction_ms().to_string()),
                ("work_mem", "4MB".to_owned()),
                ("max_parallel_workers_per_gather", "0".to_owned()),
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
    // In production its login is the rig worker's own bounded one, or one
    // held to the same policy: web's login is refused.
    worker_policy::verify(&db, WorkerKind::Rig)
        .await
        .map_err(|error| {
            anyhow::anyhow!(
                "rig-worker's database login is refused: {error}. Give it the \
                 myriad_rig role (set RIG_DB_PASSWORD on web and restart web) or a \
                 login of the same budgets: docs/deployment/WORKER_DATABASE.md"
            )
        })?;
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
        site: rig.clone(),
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
    let mut refresh = tokio::spawn(keep_settings_fresh(rig.clone(), {
        let db = db.clone();
        move || {
            let db = db.clone();
            async move {
                let config = ConfigService::new(db).load_config().await?;
                crate::services::config_service::install_dynamic_config(
                    &crate::GLOBAL_DYNAMIC_CONFIG,
                    config,
                )
                .await;
                Ok(())
            }
        }
    }));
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
/// settings were read at the last refresh, and its loop taking jobs up
/// runs), and its version and commit.
async fn health(State(state): State<HealthState>) -> (StatusCode, Json<serde_json::Value>) {
    let database = matches!(
        tokio::time::timeout(Duration::from_secs(2), state.db.ping()).await,
        Ok(Ok(()))
    );
    let taking_up = state.taking_up.load(Ordering::Acquire);
    let ready = database && taking_up && state.site.settings_fresh();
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
/// (`sweep_rig_jobs`). Neither takes a job up while `site` takes none
/// (`RigSite::takes_up`: its settings were not read at the last refresh);
/// the tick still lets go the jobs whose process went away. `running` is
/// set while the loop runs.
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

/// How long the worker waits before it reads the site's settings again:
/// `REFRESH_EVERY` after a read that went through; after `failures` failed
/// ones in a row `REFRESH_RETRY`, doubled for each after the first, and
/// `REFRESH_EVERY` at most.
fn refresh_wait(failures: u32) -> Duration {
    if failures == 0 {
        return REFRESH_EVERY;
    }
    REFRESH_RETRY
        .saturating_mul(1 << (failures - 1).min(4))
        .min(REFRESH_EVERY)
}

/// Keeps the site's settings fresh for as long as the worker runs: `load`
/// at the usual pace (`refresh_wait`), and `site` told after each read
/// whether it went through (`RigSite::settings_read`). A failed read (the
/// database out of reach, its pool timing out under load) does not stop the
/// worker: it is tried again after a short wait that doubles up to the
/// usual interval, and the first good read has the worker ready again.
async fn keep_settings_fresh<F, Fut>(site: RigSite, mut load: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<()>>,
{
    let mut failures: u32 = 0;
    loop {
        tokio::time::sleep(refresh_wait(failures)).await;
        match load().await {
            Ok(()) => {
                if failures > 0 {
                    tracing::info!(failures, "[rig worker] settings read again");
                }
                failures = 0;
                site.settings_read(true);
            }
            Err(error) => {
                failures = failures.saturating_add(1);
                site.settings_read(false);
                tracing::warn!(%error, failures, "[rig worker] could not read settings; trying again");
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
            site: RigSite::new(Arc::default(), Arc::default(), true),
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
        // Its settings unread at the last refresh: not ready, until a
        // read goes through again.
        state.site.settings_read(false);
        let (status, body) = asked(&state, "/health").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(
            (&body["ready"], &body["database"], &body["taking_up"]),
            (&json!(false), &json!(true), &json!(true)),
            "{body}"
        );
        state.site.settings_read(true);
        assert_eq!(asked(&state, "/health").await.0, StatusCode::OK);
        // No other path is answered.
        for path in ["/", "/api/merope/rig", "/rig-api/v1/me", "/health/x"] {
            assert_eq!(asked(&state, path).await.0, StatusCode::NOT_FOUND, "{path}");
        }
        schema.drop().await;
    }

    #[test]
    fn its_pool_is_no_larger_than_its_logins_connection_limit() {
        let options = connection_options("postgres://rig@localhost/myriad");
        assert_eq!(
            options.get_max_connections(),
            Some(WorkerKind::Rig.connection_limit().unsigned_abs())
        );
        assert_eq!(options.get_max_connections(), Some(8));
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

    #[tokio::test(start_paused = true)]
    async fn a_failed_settings_read_is_tried_again_soon_and_the_worker_is_not_ready_until_one_goes_through()
     {
        use std::sync::atomic::AtomicU32;
        // Every 15 s; after a failure 1 s, then 2 s, 4 s, 8 s, and 15 s at most.
        let waits: Vec<u64> = (0..7).map(|n| refresh_wait(n).as_secs()).collect();
        assert_eq!(waits, [15, 1, 2, 4, 8, 15, 15]);

        let site = RigSite::new(Arc::default(), Arc::default(), true);
        let reads = Arc::new(AtomicU32::new(0));
        let refresh = tokio::spawn(keep_settings_fresh(site.clone(), {
            let reads = reads.clone();
            move || {
                let n = reads.fetch_add(1, Ordering::SeqCst) + 1;
                async move {
                    // The second to fourth reads time out, as under load.
                    if (2..=4).contains(&n) {
                        anyhow::bail!("pool timed out while waiting for an open connection")
                    }
                    Ok(())
                }
            }
        }));
        let read = |n: u32| {
            let reads = reads.clone();
            async move {
                while reads.load(Ordering::SeqCst) < n {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                // The read's outcome is told before the refresh waits again.
                tokio::task::yield_now().await;
            }
        };
        let started = tokio::time::Instant::now();
        read(1).await;
        assert!(site.takes_up(), "read at the usual pace");
        // The reads that fail: not ready, no job taken up, and the worker
        // runs on.
        for n in 2..=4 {
            read(n).await;
            assert!(!site.settings_fresh() && !site.takes_up(), "read {n}");
            assert!(!refresh.is_finished(), "a failed read does not end it");
        }
        // The next comes after the backoff, well before the usual interval
        // three times over, and has the worker ready again.
        read(5).await;
        assert!(site.takes_up(), "ready again on a good read");
        let took = started.elapsed();
        assert!(
            took >= Duration::from_secs(15 + 15 + 1 + 2 + 4) && took < Duration::from_secs(40),
            "{took:?}"
        );
        refresh.abort();
    }
}
