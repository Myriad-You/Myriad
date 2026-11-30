//! The rig worker's runtime contract. One definition, read by the Guard when a
//! `rig-worker` container is created and by preflight on the candidate Compose
//! before any downtime, so the two cannot drift.

pub(crate) const SERVICE: &str = "rig-worker";
pub(crate) const CONTAINER: &str = "myriad-rig-worker";
pub(crate) const COMMAND: &str = "/app/myriad-rig-worker";
pub(crate) const USER: &str = "1000:1000";

pub(crate) const MEMORY_CEILING_BYTES: i64 = 2 * 1024 * 1024 * 1024;
pub(crate) const NANO_CPUS_CEILING: i64 = 2_000_000_000;
pub(crate) const PIDS_CEILING: i64 = 64;

pub(crate) const TMPFS_TARGET: &str = "/tmp";
pub(crate) const TMPFS_OPTIONS: &str = "size=32m,mode=1777";

pub(crate) const HEALTH_TEST: [&str; 5] = [
    "CMD",
    "/usr/bin/wget",
    "--spider",
    "-q",
    "http://localhost:1103/health",
];

/// `PATH` may only repeat the image default.
pub(crate) const IMAGE_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Every environment key a rig worker may carry. It serves `GET /health` only,
/// so it has no proxy-trust keys; it starts no MCP client and calls no
/// first-party upstream, so it has none of the persona worker's keys for
/// those; and it runs rig jobs whatever `MYRIAD_RIG_JOBS` says, so that
/// declaration belongs on web and the persona worker, not here.
pub(crate) const ENV_KEYS: [&str; 17] = [
    "MYRIAD_PROCESS_ROLE",
    "DATABASE_URL",
    "SERVER_HOST",
    "SERVER_PORT",
    "DATA_DIR",
    "CACHE_DIR",
    "JWT_SECRET",
    "MYRIAD_DATA_KEY",
    "CORS_ORIGINS",
    "ENVIRONMENT",
    "FRONTEND_URL",
    "BASE_URL",
    "RUST_LOG",
    "TZ",
    "PATH",
    "MYRIAD_VERSION",
    "MYRIAD_COMMIT_SHA",
];

/// Keys that must be present with exactly these values.
pub(crate) const FIXED_ENV: [(&str, &str); 5] = [
    ("MYRIAD_PROCESS_ROLE", "rig-worker"),
    ("DATA_DIR", "/app/data"),
    ("CACHE_DIR", "/app/cache"),
    ("SERVER_PORT", "1103"),
    ("SERVER_HOST", "0.0.0.0"),
];

/// Where a deployment declares its rig jobs run, on web and the persona worker.
pub(crate) const RIG_JOBS_KEY: &str = "MYRIAD_RIG_JOBS";
/// The value that leaves claimed jobs waiting for a rig worker.
pub(crate) const RIG_JOBS_WORKER: &str = "worker";

/// The backend refuses to start, in every role, on any other value; the empty
/// string included.
pub(crate) fn rig_jobs_value_is_valid(value: &str) -> bool {
    matches!(value, "here" | RIG_JOBS_WORKER)
}
