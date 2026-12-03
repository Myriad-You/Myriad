//! Rig generation jobs as rows (`migrations/rig_jobs.sql`): what a job was
//! asked for and by whom, whose it is (`Owner`) and what its steps run from,
//! where it stands, how it ended, where its result is
//! kept, every step it ran with its time and compute, the ledger id its paid
//! calls are written under, and the callers' keys for their submissions.
//!
//! A job is claimed in one transaction under one lock: the caller's key gives
//! the job it gave before (unless that job failed or was cancelled, which
//! lets the key go), a running job of the same subject asked the same way is
//! joined (and takes the key) while one asked another way is refused with
//! its id, and the job holds a place only while its owner has room
//! (`room`): the site its own share of `site_at_once` places, the tenants a
//! pool they share (`rig_api_jobs_at_once`) with each tenant within its own
//! limit of jobs at once, so that no tenant takes the site's places or all
//! the tenants'. A tenant's job with no place in the pool, or with tenants'
//! jobs waiting for one already, is claimed waiting (`Claimed::Queued`),
//! within the queue's bound (on those waiting with no place free for them),
//! and taken up in its turn (`pick_up`): until its first run its deadline is
//! the latest it may start, and from then it has its whole time. One that
//! never started is never held against its tenant (`NOT_STARTED`). Keys last
//! `KEY_TTL`; ended jobs are kept `RETENTION`.
//!
//! The process running a job renews its lease (`heartbeat`); a running job
//! whose lease has lapsed is one whose process went away (`interrupt_lapsed`:
//! always before a claim, and at most every `SWEEP_EVERY` before a read). One
//! its record can run again (`run_spec`), within its deadline and `RESUMES`
//! runs, is put back to be run again and taken up as its next attempt
//! (`pick_up`); any other is failed as interrupted. Each run is fenced by its
//! runner and attempt (`Run`): a run whose job was taken from it writes no
//! progress, step, paid call or end. A paid call whose answer came is never
//! sent again by a later run; one whose answer was lost with its run may be
//! sent once more (`PAID_RESENDS`, `call_sent`). A cancel asked of a job put
//! back ends it cancelled before it runs again. A process never sweeps the
//! jobs it still runs itself (`hold`), nor takes one up again while it still
//! holds a run of it: their lease lapsing means its database was out of
//! reach, not that they stopped. A job swept by another process while its
//! own lived on takes its lease back when nothing has taken its place
//! (`retake`).
//!
//! A process told to stop claims nothing more (`begin_stopping`), and lets
//! its jobs go once it has stopped answering requests (`release_at_exit`):
//! until then a page polling one of them reads it running.

use std::{
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, DbErr, FromQueryResult, Statement,
    TransactionTrait, Value as SeaValue,
};
use serde_json::Value;

#[path = "rig_job_owner.rs"]
mod owner;
#[cfg(test)]
pub use owner::test_data_root;
pub use owner::{LedgerSubject, Owner, Storage, TenantId, remove_within};

/// The calls a job made of its backends so far: the See-through Space, and
/// the image provider. Counted where the calls are sent, for the job whose
/// work runs in this future (`counting_backend_calls`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackendCalls {
    pub space: u32,
    pub image: u32,
}

/// A backend a job's step calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Space,
    Image,
}

#[derive(Default)]
struct CallCounts {
    space: std::sync::atomic::AtomicU32,
    image: std::sync::atomic::AtomicU32,
}

tokio::task_local! {
    static BACKEND_CALLS: std::sync::Arc<CallCounts>;
}

/// One call sent to `backend` for the job whose work runs in this future;
/// nothing outside one.
pub fn note_backend_call(backend: Backend) {
    use std::sync::atomic::Ordering::Relaxed;
    let _ = BACKEND_CALLS.try_with(|calls| match backend {
        Backend::Space => calls.space.fetch_add(1, Relaxed),
        Backend::Image => calls.image.fetch_add(1, Relaxed),
    });
}

/// The calls the job whose work runs in this future has sent so far; None
/// outside one.
pub fn backend_calls() -> Option<BackendCalls> {
    use std::sync::atomic::Ordering::Relaxed;
    BACKEND_CALLS
        .try_with(|calls| BackendCalls {
            space: calls.space.load(Relaxed),
            image: calls.image.load(Relaxed),
        })
        .ok()
}

/// `work` run as a job's work, its backend calls counted from none.
pub async fn counting_backend_calls<T>(work: impl std::future::Future<Output = T>) -> T {
    BACKEND_CALLS.scope(Default::default(), work).await
}

/// How long a running job's lease lasts without being renewed.
pub const LEASE: Duration = Duration::from_secs(45);

/// How long a caller's key gives the job it gave.
pub const KEY_TTL: Duration = Duration::from_secs(24 * 60 * 60);

/// How long an ended job is kept.
pub const RETENTION: Duration = Duration::from_secs(90 * 24 * 60 * 60);

/// How often a read fails the jobs whose lease lapsed.
const SWEEP_EVERY: Duration = Duration::from_secs(5);

/// Ended jobs removed at most per claim.
const RETENTION_BATCH: i64 = 100;

/// Longest `backend_target` and `result_ref` kept (their columns' width).
const TARGET_MAX: usize = 255;

/// Longest `error_code` kept (its column's width).
const CODE_MAX: usize = 64;

/// The error code of a job whose process went away while it ran.
pub const INTERRUPTED: &str = "job_interrupted";

/// How long letting this process's jobs go may hold up its exit.
const RELEASE_WITHIN: Duration = Duration::from_secs(5);

/// How long letting this process's jobs go waits for the claim lock, and
/// for any other lock while it holds it: short of `RELEASE_WITHIN`, so that
/// time is left to let them go without the lock.
const RELEASE_LOCK_WITHIN: Duration = Duration::from_secs(2);

/// This process was told to stop: it claims nothing more. What makes a job
/// this process's (`claim`, `retake`, `pick_up`) reads it at its start and
/// again once it holds the claim lock; what lets this process's jobs go at
/// its exit (`release_once`) takes that lock first. So nothing becomes this
/// process's after its jobs were let go: a claim or a take that held the
/// lock before is seen by the letting go, and one that gets it after reads
/// that the process is stopping.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This process's jobs were let go at its exit.
static RELEASED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The runs of jobs this process still holds, by job and attempt: no sweep
/// of its own interrupts their jobs, and none is taken up again here
/// (`pick_up`) while a run of it is held.
static HELD: LazyLock<Mutex<std::collections::HashSet<(String, i32)>>> =
    LazyLock::new(Default::default);

/// This process stops claiming jobs: it is going away.
pub fn begin_stopping() {
    STOPPING.store(true, std::sync::atomic::Ordering::Release);
}

pub fn stopping() -> bool {
    STOPPING.load(std::sync::atomic::Ordering::Acquire)
}

/// Run `run` of job `id`, held by this process until `let_go`.
pub fn hold(id: &str, run: &Run) {
    HELD.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert((id.to_owned(), run.epoch));
}

pub fn let_go(id: &str, run: &Run) {
    HELD.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(&(id.to_owned(), run.epoch));
}

/// Whether `run` has lost job `id`, as its record says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLost {
    /// The record is `run`'s, its lease renewed within the bound.
    No,
    /// The record still names `run`, but its lease went unrenewed longer
    /// than the bound: lost only if a renewal now is refused.
    Unrenewed,
    /// For good: the job is gone, another attempt runs it, or it stopped
    /// being `run`'s (put back, or ended) longer than the bound ago.
    ForGood,
}

/// Whether `run` has lost job `id` (`RunLost`), `after` being the bound.
pub async fn run_lost(
    db: &impl ConnectionTrait,
    id: &str,
    run: &Run,
    after: Duration,
) -> Result<RunLost, DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT attempts <> $3 \
               OR ((state <> 'running' OR runner IS DISTINCT FROM $2) \
                   AND updated_at < NOW() - $4::interval) AS for_good, \
             (state = 'running' AND runner = $2 \
               AND (heartbeat_at IS NULL OR heartbeat_at < NOW() - $4::interval)) AS unrenewed \
             FROM rig_jobs WHERE id = $1",
            [
                id.into(),
                run.runner.clone().into(),
                run.epoch.into(),
                format!("{} seconds", after.as_secs()).into(),
            ],
        ))
        .await?;
    let Some(row) = row else {
        return Ok(RunLost::ForGood);
    };
    Ok(if row.try_get::<bool>("", "for_good")? {
        RunLost::ForGood
    } else if row.try_get::<bool>("", "unrenewed")? {
        RunLost::Unrenewed
    } else {
        RunLost::No
    })
}

/// Whether this process holds run `epoch` of job `id` (`hold`).
pub fn holds_run(id: &str, epoch: i32) -> bool {
    HELD.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .contains(&(id.to_owned(), epoch))
}

/// Whether this process holds a run of job `id` (`hold`).
#[cfg(test)]
pub fn held_here(id: &str) -> bool {
    HELD.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .iter()
        .any(|(held, _)| held == id)
}

/// The jobs this process holds a run of.
fn held() -> Vec<String> {
    let held = HELD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut ids: Vec<String> = held.iter().map(|(id, _)| id.clone()).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// This process, as the runner of the jobs it claims.
static RUNNER: LazyLock<String> =
    LazyLock::new(|| format!("proc-{}", uuid::Uuid::new_v4().simple()));

pub fn this_process() -> &'static str {
    &RUNNER
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "succeeded" => Self::Succeeded,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub fn ended(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// A job to claim.
#[derive(Clone, Debug)]
pub struct NewJob {
    pub id: String,
    pub kind: String,
    /// Whose it is: its caller (`Owner::caller`), and whose storage its
    /// results are kept in.
    pub owner: Owner,
    pub idempotency_key: Option<String>,
    /// SHA-256 hex of what was asked (`digest`).
    pub request_digest: String,
    /// A running job of the same subject is joined instead of started again.
    pub subject: Option<String>,
    /// What was asked, in the caller's terms (`request_digest` is of it).
    pub input: Value,
    /// What the job's steps run from: its picture and what is made of it.
    pub pipeline_input: Value,
    pub progress: Value,
    pub ledger_task_id: String,
    /// The process that will run it.
    pub runner: String,
    /// A file the job runs from (a picture its owner supplied): the claim is
    /// refused (`ClaimError::InputGone`) when it is not there under the claim
    /// lock, which is the lock what removes such files holds.
    pub requires: Option<std::path::PathBuf>,
    /// What a run of the job needs besides its input, kept so that a job
    /// whose process went away is run again from its record (`resume`):
    /// None for a job that is not.
    pub run_spec: Option<Value>,
    /// How long the job may take, from its claim, over all its runs. One
    /// claimed waiting (`Claimed::Queued`) may wait as long for its first
    /// run, and has as long again from it (`pick_up_one`).
    pub deadline: Duration,
}

/// One run of a job: the process running it and the job's attempt it is
/// (`rig_jobs.attempts`, its epoch). A run is fenced by both: once its job
/// was taken from it (run again by another run, or ended), nothing it
/// writes lands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub runner: String,
    pub epoch: i32,
}

impl Run {
    /// A run by this process of the job's attempt `epoch`.
    pub fn here(epoch: i32) -> Self {
        Self {
            runner: this_process().to_owned(),
            epoch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Claimed {
    /// The job claimed is a new one, and the caller runs it.
    New(String),
    /// The job given for the same key, or the running job of the same subject.
    Existing(String),
    /// The job claimed is a new one, waiting for a place (the tenants' pool
    /// is full, or tenants' jobs wait for one already): it is taken up in
    /// its turn (`pick_up`), not run by the caller.
    Queued(String),
}

#[derive(Debug)]
pub enum ClaimError {
    /// The site's share of places is taken. A tenant's job is never refused
    /// so: it waits (`Claimed::Queued`), or its queue is full (`QueueFull`).
    Busy,
    /// A job of the same subject, asked another way, is running: its id.
    Running(String),
    /// The job of the same subject running is being cancelled: its id. It
    /// is neither joined nor told as running; a start comes again once it
    /// has stopped.
    Cancelling(String),
    /// The file the job runs from was not there (`NewJob::requires`).
    InputGone,
    /// No place is offered to the owner's jobs at all (the tenants' pool is 0).
    NotOffered,
    /// As many tenants' jobs wait for a place as may
    /// (`quota::tenants_queued_max`).
    QueueFull,
    /// The tenant's quotas do not let the job start.
    Refused(crate::services::rig_api::admission::Refusal),
    /// The key was used before for something else.
    KeyReused,
    /// This process is stopping.
    Stopping,
    Db(DbErr),
}

impl From<DbErr> for ClaimError {
    fn from(error: DbErr) -> Self {
        Self::Db(error)
    }
}

/// SHA-256 hex of a job's input, to tell one submission from another.
pub fn digest(input: &Value) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(input.to_string().as_bytes()))
}

/// The caller of a site account.
pub fn user_caller(user_id: i32) -> String {
    format!("user:{user_id}")
}

/// The ledger task id a job's paid calls are written under.
pub fn ledger_task_id(job_id: &str) -> String {
    format!("rig-job:{job_id}")
}

/// `target` cut to what its column keeps.
pub fn backend_target(target: &str) -> String {
    cut(target, TARGET_MAX)
}

/// `value` cut to `chars` characters.
fn cut(value: &str, chars: usize) -> String {
    match value.char_indices().nth(chars) {
        Some((at, _)) => value[..at].to_owned(),
        None => value.to_owned(),
    }
}

/// Whether the database refused a statement for what it says (bad data, a
/// broken constraint, a statement it cannot run), so that the same
/// statement fails the same way however often it is tried; a dropped
/// connection or an exhausted pool is not.
pub fn refused_for_good(error: &DbErr) -> bool {
    let (DbErr::Exec(sea_orm::RuntimeErr::SqlxError(error))
    | DbErr::Query(sea_orm::RuntimeErr::SqlxError(error))) = error
    else {
        return false;
    };
    let sea_orm::sqlx::Error::Database(error) = error.as_ref() else {
        return false;
    };
    error.code().is_some_and(|code| {
        ["22", "23", "42"]
            .iter()
            .any(|class| code.starts_with(class))
    })
}

const CLAIM_LOCK: &str = "rig_jobs:claim";

/// What a caller's key gave: its job, what was asked under it, and how the job stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keyed {
    pub job_id: String,
    pub request_digest: String,
    pub state: State,
}

impl Keyed {
    /// The key still gives its job: the job has not failed or been cancelled.
    /// A key that no longer holds is free, for any request.
    pub fn holds(&self) -> bool {
        !matches!(self.state, State::Failed | State::Cancelled)
    }
}

/// Claims `job`: the job a key gave before, the running job of the same
/// subject asked the same way, or `job` itself when its owner has room
/// (`room`, the site's share being `site_at_once`).
pub async fn claim(
    db: &DatabaseConnection,
    job: NewJob,
    site_at_once: u32,
) -> Result<Claimed, ClaimError> {
    claim_unless(db, job, site_at_once, &STOPPING).await
}

/// `claim`, refused once `stopping` is set. A claim the database broke off
/// as one side of a deadlock is made once more (`deadlocked`): its
/// transaction left nothing behind. One is possible with a site account
/// being deleted, whose cascade takes that account's job rows and its
/// tenants' rows in an order the schema does not fix, while a claim holds
/// job rows (`interrupt_lapsed`) and then waits on a tenant's row.
pub(crate) async fn claim_unless(
    db: &DatabaseConnection,
    job: NewJob,
    site_at_once: u32,
    stopping: &std::sync::atomic::AtomicBool,
) -> Result<Claimed, ClaimError> {
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Err(ClaimError::Stopping);
    }
    match claim_once(db, &job, site_at_once, stopping).await {
        Err(ClaimError::Db(error)) if deadlocked(&error) => {
            tracing::warn!(job = %job.id, "rig job claim broke off as a deadlock; claimed again");
            claim_once(db, &job, site_at_once, stopping).await
        }
        claimed => claimed,
    }
}

/// Whether the database broke a statement off as one side of a deadlock
/// (`40P01`): its transaction is rolled back, and made again it may well go
/// through.
pub fn deadlocked(error: &DbErr) -> bool {
    let (DbErr::Exec(sea_orm::RuntimeErr::SqlxError(error))
    | DbErr::Query(sea_orm::RuntimeErr::SqlxError(error))) = error
    else {
        return false;
    };
    let sea_orm::sqlx::Error::Database(error) = error.as_ref() else {
        return false;
    };
    error.code().as_deref() == Some("40P01")
}

async fn claim_once(
    db: &DatabaseConnection,
    job: &NewJob,
    site_at_once: u32,
    stopping: &std::sync::atomic::AtomicBool,
) -> Result<Claimed, ClaimError> {
    let txn = db.begin().await?;
    // The owner's pictures lock first, held to the commit: a prune deciding
    // meanwhile waits, then finds the job naming its picture. Taken before
    // the claim lock, so that a claim waiting on its owner's upload holds up
    // no other owner's claim.
    if let Some(path) = &job.requires {
        lock_pictures(&txn, &job.owner).await?;
        if !tokio::fs::try_exists(path).await.unwrap_or(false) {
            return Err(ClaimError::InputGone);
        }
    }
    lock_claims(&txn).await?;
    // Told to stop while it waited for the lock: see `STOPPING`.
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Err(ClaimError::Stopping);
    }
    interrupt_lapsed(&txn).await?;
    tidy(&txn).await?;
    let caller = job.owner.caller();
    if let Some(key) = &job.idempotency_key
        && let Some(keyed) = by_key(&txn, &caller, key).await?
    {
        if keyed.holds() {
            if keyed.request_digest != job.request_digest {
                return Err(ClaimError::KeyReused);
            }
            txn.commit().await?;
            return Ok(Claimed::Existing(keyed.job_id));
        }
        // Its job failed or was cancelled: the key is let go, free for any request.
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_job_keys WHERE caller = $1 AND idempotency_key = $2",
            [caller.clone().into(), key.clone().into()],
        ))
        .await?;
    }
    if let Some(subject) = &job.subject {
        let running = txn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id, input, cancel_requested_at IS NOT NULL AS cancelling \
                 FROM rig_jobs WHERE caller = $1 AND subject = $2 \
                 AND state IN ('queued', 'running') ORDER BY created_at DESC LIMIT 1",
                [caller.clone().into(), subject.clone().into()],
            ))
            .await?;
        if let Some(row) = running {
            let id: String = row.try_get("", "id")?;
            // One being cancelled is not handed back as the job asked for:
            // it is about to end with nothing.
            if row.try_get::<bool>("", "cancelling")? {
                return Err(ClaimError::Cancelling(id));
            }
            // Joined only when asked the same way: a job of the same picture
            // made another way is not the job asked for.
            if row.try_get::<Value>("", "input")? != job.input {
                return Err(ClaimError::Running(id));
            }
            keep_key(&txn, job, &id).await?;
            txn.commit().await?;
            return Ok(Claimed::Existing(id));
        }
    }
    // A tenant's job runs now only with a place free and no tenant's job
    // waiting for one: with none free, or behind those waiting, it waits
    // too, and `pick_up` says whose turn it is. The site's has its own
    // share and is refused.
    let found = room(&txn, &job.owner, None, site_at_once).await?;
    let tenants = matches!(job.owner, Owner::Tenant { .. });
    let (waiting, free) = match found {
        Room::Free(places) if tenants => (tenants_waiting(&txn).await?, places),
        Room::Full if tenants => (tenants_waiting(&txn).await?, 0),
        _ => (0, 0),
    };
    let queued = match found {
        Room::Free(_) | Room::Full if tenants => found == Room::Full || waiting > 0,
        Room::Free(_) => false,
        Room::Full => return Err(ClaimError::Busy),
        Room::Closed => return Err(closed(&txn, &job.owner).await),
        Room::NotOffered => return Err(ClaimError::NotOffered),
        // Told as its quota tells it.
        Room::AtOwnLimit { limit, running } => {
            return Err(ClaimError::Refused(
                crate::services::rig_api::admission::Refusal::Concurrency { limit, running },
            ));
        }
    };
    // A tenant's job is let start by its quotas in this transaction, under
    // its row lock taken after the claim lock, and counted in its period;
    // a transaction that does not commit leaves no count behind.
    if let Owner::Tenant { tenant_id } = &job.owner {
        use crate::services::rig_api::admission::{AdmitError, admit_job_in};
        use crate::services::rig_api::quota::Clock;
        match admit_job_in(&txn, tenant_id, Clock::Database).await {
            Ok(admission) => debug_assert_eq!(admission.caller(), caller),
            Err(AdmitError::Refused(refusal)) => return Err(ClaimError::Refused(refusal)),
            Err(AdmitError::Db(error)) => return Err(ClaimError::Db(error)),
        }
    }
    // The queue's bound (`quota::tenants_queued_max`) is on the tenants'
    // jobs waiting with no place for them: those waiting, less the pool's
    // places free, which the first of them are only waiting to be taken up
    // into. A job that would wait is refused when, with it, more than the
    // bound would be so. With the pool full that is as many waiting as the
    // bound. Told only to a job its tenant's quotas let start: one they
    // refuse is told so, since no wait would change it. Refused here, the
    // transaction is dropped uncommitted: its count and its key are not kept.
    if queued
        && waiting + 1 - free
            > i64::from(crate::services::rig_api::quota::tenants_queued_max(&txn).await?)
    {
        return Err(ClaimError::QueueFull);
    }
    // One waiting (`$14`) has no runner, no lease and no attempt yet: its
    // first run is the attempt `pick_up` takes, and until then its deadline
    // is the latest it may start.
    txn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO rig_jobs (id, kind, caller, owner_user_id, owner_scope, subject, input, \
         pipeline_input, state, progress, attempts, ledger_task_id, runner, heartbeat_at, \
         started_at, run_spec, deadline_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, \
         CASE WHEN $14 THEN 'queued' ELSE 'running' END, $9, CASE WHEN $14 THEN 0 ELSE 1 END, \
         $10, CASE WHEN $14 THEN NULL ELSE $11 END, CASE WHEN $14 THEN NULL ELSE NOW() END, \
         CASE WHEN $14 THEN NULL ELSE NOW() END, $12, NOW() + $13::interval)",
        [
            job.id.clone().into(),
            job.kind.clone().into(),
            caller.into(),
            job.owner.user_id().into(),
            job.owner.scope().into(),
            job.subject.clone().into(),
            job.input.clone().into(),
            job.pipeline_input.clone().into(),
            job.progress.clone().into(),
            job.ledger_task_id.clone().into(),
            job.runner.clone().into(),
            job.run_spec.clone().into(),
            format!("{} seconds", job.deadline.as_secs()).into(),
            queued.into(),
        ],
    ))
    .await?;
    keep_key(&txn, job, &job.id).await?;
    txn.commit().await?;
    Ok(if queued {
        Claimed::Queued(job.id.clone())
    } else {
        Claimed::New(job.id.clone())
    })
}

/// Tenants' jobs waiting for a place: never started, or put back to be run
/// again, whether or not one could be taken up now.
async fn tenants_waiting(txn: &impl ConnectionTrait) -> Result<i64, DbErr> {
    Ok(txn
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COUNT(*)::BIGINT AS n FROM rig_jobs \
             WHERE owner_scope LIKE 'tenant:%' AND state = 'queued' AND runner IS NULL",
        ))
        .await?
        .map(|row| row.try_get::<i64>("", "n"))
        .transpose()?
        .unwrap_or(0))
}

/// Why an owner with no room at all (`Room::Closed`) is refused: its tenant
/// disabled, or gone, as its admission would tell it.
async fn closed(txn: &impl ConnectionTrait, owner: &Owner) -> ClaimError {
    use crate::services::rig_api::{admission::Refusal, tenants};
    let Owner::Tenant { tenant_id } = owner else {
        return ClaimError::Busy;
    };
    match tenants::get_locked(txn, tenant_id).await {
        Ok(Some(_)) => ClaimError::Refused(Refusal::TenantDisabled),
        Ok(None) => ClaimError::Refused(Refusal::TenantMissing),
        Err(error) => ClaimError::Db(error),
    }
}

/// A transaction holding `owner`'s pictures lock: what removes or counts
/// the files its jobs run from runs in it, and a claim of a job that runs
/// from one checks the file under the same lock (`NewJob::requires`). Lock
/// order: a claim takes its own owner's pictures lock (only that owner's,
/// so claims of different owners never wait on one another here), then the
/// claim lock, then a tenant's row; what else takes a pictures lock takes
/// neither of the others. Let go when the transaction commits or is dropped.
pub async fn pictures_held(
    db: &DatabaseConnection,
    owner: &Owner,
) -> Result<sea_orm::DatabaseTransaction, DbErr> {
    let txn = db.begin().await?;
    lock_pictures(&txn, owner).await?;
    Ok(txn)
}

async fn lock_pictures(db: &impl ConnectionTrait, owner: &Owner) -> Result<(), DbErr> {
    advisory_lock(db, &format!("rig_jobs:pictures:{}", owner.scope())).await
}

/// Claims wait on one another: one lock for every claim and retake.
async fn lock_claims(db: &impl ConnectionTrait) -> Result<(), DbErr> {
    advisory_lock(db, CLAIM_LOCK).await
}

/// The transaction's advisory lock named `name`. Advisory locks are the
/// database's, not a schema's: a test build names them by the schema too,
/// so that tests in schemas of their own never wait on one another's.
async fn advisory_lock(db: &impl ConnectionTrait, name: &str) -> Result<(), DbErr> {
    #[cfg(not(test))]
    const LOCK: &str = "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))";
    #[cfg(test)]
    const LOCK: &str =
        "SELECT pg_advisory_xact_lock(hashtextextended($1 || ':' || current_schema(), 0))";
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        LOCK,
        [name.into()],
    ))
    .await?;
    Ok(())
}

/// Whether `owner` has room for one more job that holds a place, under the
/// claim lock in `txn` (`except` not counted), and with how many places
/// free (`Room::Free`): the site within its own share of `site_at_once`
/// places (one at least); a tenant within its own
/// limit of jobs at once, read under its row lock (taken after the claim
/// lock), and within the pool all tenants share (`quota::tenants_at_once`),
/// so that no tenant takes the site's places or all the tenants'. A tenant
/// that is gone or disabled has none. At a claim (no `except`) a tenant's
/// own jobs are counted as its quotas count them (`quota::running_jobs`:
/// waiting ones too), so the two cannot disagree. A job taken up or taken
/// back (`except`) is held only to its tenant's jobs running
/// (`quota::jobs_running`): the others waiting run nothing yet, so a limit
/// lowered under them lets them start one by one. The pool's places are
/// held by running jobs only, so that jobs waiting for one never keep each
/// other from it. The site's share is held likewise: at a claim by its jobs
/// waiting and running, so that no more are claimed than its share; for a
/// job taken up or taken back by its jobs running only, so that its jobs
/// waiting (put back) never keep each other from a place, whatever share
/// the process taking them up reads.
async fn room(
    txn: &impl ConnectionTrait,
    owner: &Owner,
    except: Option<&str>,
    site_at_once: u32,
) -> Result<Room, DbErr> {
    // The jobs holding a place of the owner's (`scope`), or of every
    // tenant's (`TENANTS`: running ones), `except` aside.
    const TENANTS: &str = "owner_scope LIKE 'tenant:%' AND state = 'running'";
    let active = |which: &str, scope: Option<String>| {
        Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!(
                "SELECT COUNT(*)::BIGINT AS n FROM rig_jobs \
                 WHERE {which} AND state IN ('queued', 'running') AND id IS DISTINCT FROM $1"
            ),
            std::iter::once(SeaValue::from(except.map(str::to_owned)))
                .chain(scope.map(SeaValue::from))
                .collect::<Vec<_>>(),
        )
    };
    let own = || active("owner_scope = $2", Some(owner.scope()));
    let count = |row: Option<sea_orm::QueryResult>| -> Result<i64, DbErr> {
        Ok(row
            .map(|row| row.try_get::<i64>("", "n"))
            .transpose()?
            .unwrap_or(0))
    };
    match owner {
        Owner::Tenant { tenant_id } => {
            use crate::services::rig_api::quota;
            let Some(limit) = quota::concurrent_jobs_locked(txn, tenant_id).await? else {
                return Ok(Room::Closed);
            };
            let pool = quota::tenants_at_once(txn).await?;
            if pool == 0 {
                return Ok(Room::NotOffered);
            }
            let running = match except {
                Some(_) => quota::jobs_running(txn, tenant_id, except).await?,
                None => quota::running_jobs(txn, tenant_id, None).await?,
            };
            if running >= i64::from(limit) {
                return Ok(Room::AtOwnLimit { limit, running });
            }
            let all = count(txn.query_one_raw(active(TENANTS, None)).await?)?;
            Ok(Room::of(i64::from(pool) - all))
        }
        _ => {
            let its = match except {
                Some(_) => active(
                    "owner_scope = $2 AND state = 'running'",
                    Some(owner.scope()),
                ),
                None => own(),
            };
            let its = count(txn.query_one_raw(its).await?)?;
            Ok(Room::of(i64::from(site_at_once.max(1)) - its))
        }
    }
}

/// What `room` found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Room {
    /// So many places of the owner's share are free (one at least): of the
    /// site's, or of the pool every tenant shares.
    Free(i64),
    /// The owner's share of places is taken: the site's, or every tenant's.
    Full,
    /// The tenants have no place at all.
    NotOffered,
    /// The tenant is gone or disabled: it has none, and nothing of it waits.
    /// Its claim is refused as its admission would refuse it (`closed`).
    Closed,
    /// A tenant has its own limit of jobs at once running.
    AtOwnLimit { limit: i32, running: i64 },
}

impl Room {
    /// What a share with `places` left is.
    fn of(places: i64) -> Self {
        if places > 0 {
            Self::Free(places)
        } else {
            Self::Full
        }
    }
}

/// A job of this process's taken from `run` by a sweep while it ran on
/// (failed as interrupted, or put back to be run again and not run again
/// yet), taken back as running by it: only while no later attempt has run
/// it, no other job has taken the place of it (none active for its subject)
/// and its owner has room for it again (`room`), under the claim lock. A
/// job put back that is taken back was not run again: its put-back is not
/// counted against its resumes after a lapse (`LAPSE_RESUMES`), and it waits
/// no back-off. False: it stays as the sweep left it.
///
/// Only a put-back that counted a lapse gives one back, and it is known by
/// its back-off (`not_before`): every put-back after a lapse sets one
/// (`LAPSE_BACKOFF` is never zero), none other does, and a job is taken up
/// with none (`pick_up_one`), so one left from an earlier put-back is never
/// read as this one's. In a rolling deploy a process of a build from before
/// back-offs puts a job back counting no lapse and setting no back-off:
/// taken back, it gives nothing back, whatever its lapses before. Without
/// this mark a run taken back from such a process would give back a lapse
/// counted by an earlier put-back, and its job could be put back after a
/// lapse once more than `LAPSE_RESUMES` (still within `RESUMES` runs).
pub async fn retake(
    db: &DatabaseConnection,
    id: &str,
    run: &Run,
    site_at_once: u32,
) -> Result<bool, DbErr> {
    retake_unless(db, id, run, site_at_once, &STOPPING).await
}

async fn retake_unless(
    db: &DatabaseConnection,
    id: &str,
    run: &Run,
    site_at_once: u32,
    stopping: &std::sync::atomic::AtomicBool,
) -> Result<bool, DbErr> {
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(false);
    }
    let txn = db.begin().await?;
    lock_claims(&txn).await?;
    // Told to stop while it waited for the lock: see `STOPPING`.
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(false);
    }
    let row = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT j.owner_scope, j.owner_user_id, j.refunded_at IS NOT NULL AS refunded, \
             (j.created_at AT TIME ZONE 'UTC')::date AS counted_on, \
             EXISTS (SELECT 1 FROM rig_jobs o WHERE o.id <> j.id \
               AND o.caller = j.caller AND o.subject IS NOT DISTINCT FROM j.subject \
               AND o.state IN ('queued', 'running')) AS replaced \
             FROM rig_jobs j WHERE j.id = $1 FOR UPDATE OF j",
            [id.into()],
        ))
        .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let replaced: bool = row.try_get("", "replaced")?;
    let owner = Owner::of_record(
        &row.try_get::<String>("", "owner_scope")?,
        row.try_get("", "owner_user_id")?,
    );
    let Some(owner) = owner else {
        return Ok(false);
    };
    if replaced
        || !matches!(
            room(&txn, &owner, Some(id), site_at_once).await?,
            Room::Free(_)
        )
    {
        return Ok(false);
    }
    let taken = txn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'running', error_code = NULL, error_message = NULL, \
             ended_at = NULL, runner = $2, heartbeat_at = NOW(), updated_at = NOW(), \
             refunded_at = NULL, ended_by = NULL, not_before = NULL, \
             lapse_resumes = CASE WHEN state = 'queued' AND not_before IS NOT NULL \
               THEN GREATEST(lapse_resumes - 1, 0) ELSE lapse_resumes END \
             WHERE id = $1 AND attempts = $4 AND ((state = 'failed' AND error_code = $3) \
             OR (state = 'queued' AND runner IS NULL))",
            [
                id.into(),
                run.runner.clone().into(),
                INTERRUPTED.into(),
                run.epoch.into(),
            ],
        ))
        .await?
        .rows_affected()
        == 1;
    // Given back when it was taken for interrupted, it is counted again now
    // that it runs on.
    if taken
        && row.try_get::<bool>("", "refunded")?
        && let Owner::Tenant { tenant_id } = &owner
    {
        let day: chrono::NaiveDate = row.try_get("", "counted_on")?;
        crate::services::rig_api::quota::count_job(&txn, tenant_id, day).await?;
    }
    txn.commit().await?;
    Ok(taken)
}

/// The submission's key kept as giving `job_id`.
async fn keep_key(db: &impl ConnectionTrait, job: &NewJob, job_id: &str) -> Result<(), DbErr> {
    let Some(key) = &job.idempotency_key else {
        return Ok(());
    };
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO rig_job_keys (caller, idempotency_key, job_id, request_digest) \
         VALUES ($1, $2, $3, $4)",
        [
            job.owner.caller().into(),
            key.clone().into(),
            job_id.into(),
            job.request_digest.clone().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Expired keys and ended jobs past their retention removed, a batch at a time.
async fn tidy(db: &impl ConnectionTrait) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM rig_job_keys WHERE created_at < NOW() - $1::interval",
        [format!("{} seconds", KEY_TTL.as_secs()).into()],
    ))
    .await?;
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "DELETE FROM rig_jobs WHERE id IN (SELECT id FROM rig_jobs \
         WHERE ended_at < NOW() - $1::interval ORDER BY ended_at LIMIT $2)",
        [
            format!("{} seconds", RETENTION.as_secs()).into(),
            RETENTION_BATCH.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// What a caller's key, unexpired, gave.
pub async fn by_key(
    db: &impl ConnectionTrait,
    caller: &str,
    key: &str,
) -> Result<Option<Keyed>, DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT k.job_id, k.request_digest, j.state FROM rig_job_keys k \
             JOIN rig_jobs j ON j.id = k.job_id \
             WHERE k.caller = $1 AND k.idempotency_key = $2 \
             AND k.created_at >= NOW() - $3::interval",
            [
                caller.into(),
                key.into(),
                format!("{} seconds", KEY_TTL.as_secs()).into(),
            ],
        ))
        .await?;
    row.map(|row| {
        Ok(Keyed {
            job_id: row.try_get("", "job_id")?,
            request_digest: row.try_get("", "request_digest")?,
            state: State::parse(&row.try_get::<String>("", "state")?),
        })
    })
    .transpose()
}

/// Running jobs whose lease lapsed, put back to be run again or failed as
/// interrupted (`interrupt_gone`), with their running steps; never those
/// this process still runs itself (`hold`). Jobs waiting whose cancel was
/// asked end cancelled (`end_waiting_cancelled`); those that never started
/// by the latest they might fail as not started (`fail_unstarted`); those
/// put back and not run again within their deadline are failed as
/// interrupted. How many were put back or failed as interrupted.
pub async fn interrupt_lapsed(
    db: &(impl ConnectionTrait + TransactionTrait),
) -> Result<u64, DbErr> {
    end_waiting_cancelled(db).await?;
    fail_unstarted(db).await?;
    interrupt_gone(db).await
}

/// The jobs whose process went away let go (`interrupt`): running ones
/// whose lease lapsed, and ones put back that were not run again within
/// their deadline. One that never started (no attempt yet) is none of
/// these, whatever its deadline: it is `fail_unstarted`'s.
async fn interrupt_gone(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<u64, DbErr> {
    interrupt(
        db,
        "(state = 'running' \
          AND (heartbeat_at IS NULL OR heartbeat_at < NOW() - $2::interval) \
          AND NOT (runner IS NOT DISTINCT FROM $3 AND id = ANY($4))) \
         OR (state = 'queued' AND runner IS NULL AND attempts > 0 AND deadline_at <= NOW())",
        vec![
            format!("{} seconds", LEASE.as_secs()).into(),
            this_process().into(),
            held().into(),
        ],
        Gone::Lapsed,
    )
    .await
}

/// This process's running jobs let go at once (`interrupt`: put back to be
/// run again, or failed as interrupted), so that they do not wait for their
/// leases to lapse. Once, at its exit, after it was told to stop
/// (`begin_stopping`) and stopped answering requests; given at most
/// `RELEASE_WITHIN`. Under the claim lock, so that a job being claimed or
/// taken up by this process meanwhile is let go with the rest (`STOPPING`);
/// when the lock cannot be had within `RELEASE_LOCK_WITHIN`, or letting go
/// under it fails, its jobs are let go without it, as they stand then.
pub async fn release_at_exit(db: &(impl ConnectionTrait + TransactionTrait)) {
    release_once(db, &RELEASED).await;
}

/// `release_at_exit`, done once per `released`.
pub(crate) async fn release_once(
    db: &(impl ConnectionTrait + TransactionTrait),
    released: &std::sync::atomic::AtomicBool,
) {
    if released.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let released = tokio::time::timeout(RELEASE_WITHIN, async {
        match release_under_claim_lock(db).await {
            Ok(jobs) => Ok(jobs),
            Err(error) => {
                tracing::warn!(%error, "rig jobs not let go under the claim lock; let go without it");
                release(db).await
            }
        }
    })
    .await;
    match released {
        Ok(Ok(0)) => {}
        Ok(Ok(released)) => tracing::info!(released, "rig jobs let go as the process stops"),
        Ok(Err(error)) => {
            tracing::warn!(%error, "rig jobs could not be let go as the process stops")
        }
        Err(_) => {
            tracing::warn!("rig jobs not let go in time as the process stops; their leases lapse")
        }
    }
}

/// This process's jobs let go (`interrupt`), and the calls still out of
/// jobs that ended here already (`unsettle_own_calls`). How many jobs.
async fn release(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<u64, DbErr> {
    let jobs = interrupt(
        db,
        "state IN ('queued', 'running') AND runner = $2",
        vec![this_process().into()],
        Gone::Stopped,
    )
    .await?;
    unsettle_own_calls(db).await?;
    Ok(jobs)
}

/// `release` in one transaction holding the claim lock, waited for at most
/// `RELEASE_LOCK_WITHIN`.
async fn release_under_claim_lock(
    db: &(impl ConnectionTrait + TransactionTrait),
) -> Result<u64, DbErr> {
    use sea_orm::TransactionSession;
    let txn = db.begin().await?;
    txn.execute_unprepared(&format!(
        "SET LOCAL lock_timeout = {}",
        RELEASE_LOCK_WITHIN.as_millis()
    ))
    .await?;
    lock_claims(&txn).await?;
    let jobs = release(&txn).await?;
    txn.commit().await?;
    Ok(jobs)
}

/// How the process running a job went away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gone {
    /// It let the job go as it stopped (`release_at_exit`).
    Stopped,
    /// Its lease lapsed: it may have died of the job itself.
    Lapsed,
}

/// How many times a job whose run's lease lapsed (its process may have died
/// of it) is put back to be run again; a job let go by a process stopping
/// is put back up to `RESUMES` times.
pub const LAPSE_RESUMES: i32 = 1;

/// The wait before a job put back after its run's lease lapsed may be taken
/// up again, so that a job that takes its process down does not take the
/// next one down at once. A job let go by a process stopping (a deploy) is
/// taken up again at once. With one resume after a lapse
/// (`LAPSE_RESUMES`), this is the only wait a job ever has. Never zero: a
/// back-off is how `retake` knows a put-back counted a lapse.
pub const LAPSE_BACKOFF: Duration = Duration::from_secs(60);
const _: () = assert!(LAPSE_BACKOFF.as_secs() > 0);

async fn interrupt(
    db: &(impl ConnectionTrait + TransactionTrait),
    which: &str,
    values: Vec<SeaValue>,
    gone: Gone,
) -> Result<u64, DbErr> {
    use sea_orm::TransactionSession;
    // In a transaction of its own (a savepoint in a claim's): a tenant's job
    // interrupted is given back with its failure, or not at all.
    let txn = db.begin().await?;
    // A job its record can run again, within its runs (and, when its lease
    // lapsed, within `LAPSE_RESUMES` such), and within its deadline once its
    // back-off is waited out (`LAPSE_BACKOFF`, after a lapse only), is put
    // back to be run again (`pick_up`): the same job, counted once, its step
    // under way and its calls still out ended as its run's. Any other is
    // failed as interrupted at once, rather than holding its owner's place
    // until a deadline it can no longer make.
    let lapsed = i32::from(gone == Gone::Lapsed);
    let wait = match gone {
        Gone::Lapsed => LAPSE_BACKOFF.as_secs(),
        Gone::Stopped => 0,
    };
    let rows = txn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!(
                "WITH requeued AS ( \
                   UPDATE rig_jobs SET state = 'queued', runner = NULL, heartbeat_at = NULL, \
                   updated_at = NOW(), lapse_resumes = lapse_resumes + {lapsed}, \
                   not_before = CASE WHEN {wait} > 0 THEN NOW() + make_interval(secs => {wait}) END \
                   WHERE ({which}) AND run_spec IS NOT NULL \
                   AND deadline_at > NOW() + make_interval(secs => {wait}) AND attempts <= {RESUMES} \
                   AND lapse_resumes + {lapsed} <= {LAPSE_RESUMES} \
                   RETURNING id), \
                 failed AS ( \
                   UPDATE rig_jobs SET state = 'failed', error_code = $1, \
                   error_message = 'The job stopped when the process running it went away', \
                   ended_at = NOW(), updated_at = NOW(), runner = NULL \
                   WHERE ({which}) AND id NOT IN (SELECT id FROM requeued) \
                   RETURNING id, owner_scope, (created_at AT TIME ZONE 'UTC')::date AS counted_on) \
                 SELECT id, NULL::varchar AS owner_scope, NULL::date AS counted_on, TRUE AS requeued \
                 FROM requeued \
                 UNION ALL SELECT id, owner_scope, counted_on, FALSE FROM failed"
            ),
            std::iter::once(SeaValue::from(INTERRUPTED))
                .chain(values)
                .collect::<Vec<_>>(),
        ))
        .await?;
    let mut requeued = Vec::new();
    let rows: Vec<_> = rows
        .into_iter()
        .filter_map(|row| match row.try_get::<bool>("", "requeued") {
            Ok(true) => {
                requeued.push(row.try_get::<String>("", "id"));
                None
            }
            Ok(false) => Some(Ok(row)),
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<_, _>>()?;
    let requeued = requeued.into_iter().collect::<Result<Vec<_>, _>>()?;
    // Given back tenant by tenant in the order of their ids, as every
    // transaction that locks more than one tenant's row takes them.
    let mut rows = rows;
    rows.sort_by_cached_key(|row| row.try_get::<String>("", "owner_scope").unwrap_or_default());
    let mut ids = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: String = row.try_get("", "id")?;
        // Interrupted is the platform's own failure: given back within the
        // tenant's refunds (`give_back`). A job running has not been given
        // back: one taken back is counted again (`retake`).
        if let Some(Owner::Tenant { tenant_id }) =
            Owner::of_record(&row.try_get::<String>("", "owner_scope")?, None)
        {
            let day: chrono::NaiveDate = row.try_get("", "counted_on")?;
            give_back(&txn, &id, &tenant_id, day, Some(INTERRUPTED), None).await?;
        }
        ids.push(id);
    }
    if !ids.is_empty() {
        tracing::warn!(jobs = ?ids, "rig jobs interrupted: their process went away");
    }
    if !requeued.is_empty() {
        tracing::warn!(jobs = ?requeued, "rig jobs put back to run again: their process went away");
    }
    let db = &txn;
    let ids: Vec<String> = ids.into_iter().chain(requeued).collect();
    if !ids.is_empty() {
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_job_steps SET state = 'failed', ended_at = NOW() \
             WHERE job_id = ANY($1) AND state = 'running'",
            [ids.clone().into()],
        ))
        .await?;
        unsettle_calls(db, "c.job_id = ANY($3)", vec![ids.clone().into()]).await?;
    }
    txn.commit().await?;
    Ok(ids.len() as u64)
}

/// A job waiting for a place, taken by this process as the job's next
/// attempt (`attempts` one more: the run before it, should it still be
/// about, is fenced out): put back to be run again (`interrupt`), or never
/// started (a tenant's, queued at its claim). Whose turn it is: a job that
/// ran before (it has spent already) goes ahead of every never-started one,
/// whoever's; then the owner with the fewest jobs running; then the job
/// waiting longest. Never one whose owner has no room for it (`room`, the
/// job itself aside), nor one this process still holds a run of (`hold`):
/// that run is the job's until it stops. Jobs waiting whose cancel was
/// asked end cancelled first, never run again (`end_waiting_cancelled`).
/// Each job found is tried in a transaction of its own (`pick_up_one`), so
/// that no transaction here locks more than one tenant's row. The same job,
/// not counted again; None when none waits or none has room.
pub async fn pick_up(db: &DatabaseConnection, site_at_once: u32) -> Result<Option<JobRow>, DbErr> {
    pick_up_unless(db, site_at_once, &STOPPING).await
}

/// `pick_up`, taking nothing once `stopping` is set.
pub(crate) async fn pick_up_unless(
    db: &DatabaseConnection,
    site_at_once: u32,
    stopping: &std::sync::atomic::AtomicBool,
) -> Result<Option<JobRow>, DbErr> {
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(None);
    }
    end_waiting_cancelled(db).await?;
    // One per owner (an owner without room has none for any of its jobs, so
    // it holds up no other owner's, however many it has): the one of its
    // jobs whose turn comes first, by the order all are tried in.
    let waiting = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id FROM (SELECT DISTINCT ON (owner_scope) id, owner_scope, attempts, \
               created_at FROM rig_jobs \
               WHERE state = 'queued' AND runner IS NULL AND deadline_at > NOW() \
               AND (not_before IS NULL OR not_before <= NOW()) AND NOT (id = ANY($1)) \
               ORDER BY owner_scope, (attempts > 0) DESC, created_at, id) next \
             ORDER BY (next.attempts > 0) DESC, \
                      (SELECT COUNT(*) FROM rig_jobs r \
                       WHERE r.owner_scope = next.owner_scope AND r.state = 'running'), \
                      next.created_at, next.id",
            [held().into()],
        ))
        .await?;
    for row in waiting {
        let id: String = row.try_get("", "id")?;
        if let Some(taken) = pick_up_one(db, &id, site_at_once, stopping).await? {
            return Ok(Some(taken));
        }
    }
    Ok(None)
}

/// Job `id` taken up as `pick_up` takes one, in one transaction under the
/// claim lock: its row locked first (skipped when another transaction holds
/// it), then at most its tenant's (the order every end takes them in), then
/// taken and read in one statement. Taken for its first run (no attempt
/// yet), its deadline, the latest it might start until then, becomes the
/// end of its whole time from now: as long as its claim gave it
/// (`NewJob::deadline`, its `deadline_at - created_at`). Taken up again, it
/// keeps the deadline it has; taken up either way, it keeps no back-off
/// (see `retake`). One whose tenant is gone or disabled is failed where it
/// waits (`fail_waiting`), so that it holds no place it will never run in.
/// None when it is not to be taken, or `stopping` is set once the claim lock
/// is held (`STOPPING`).
async fn pick_up_one(
    db: &DatabaseConnection,
    id: &str,
    site_at_once: u32,
    stopping: &std::sync::atomic::AtomicBool,
) -> Result<Option<JobRow>, DbErr> {
    let txn = db.begin().await?;
    lock_claims(&txn).await?;
    if stopping.load(std::sync::atomic::Ordering::Acquire) {
        return Ok(None);
    }
    let Some(row) = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT owner_scope, owner_user_id FROM rig_jobs \
             WHERE id = $1 AND state = 'queued' AND runner IS NULL AND deadline_at > NOW() \
             AND (not_before IS NULL OR not_before <= NOW()) \
             AND cancel_requested_at IS NULL AND NOT (id = ANY($2)) FOR UPDATE SKIP LOCKED",
            [id.into(), held().into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let Some(owner) = Owner::of_record(
        &row.try_get::<String>("", "owner_scope")?,
        row.try_get("", "owner_user_id")?,
    ) else {
        return Ok(None);
    };
    if let Owner::Tenant { tenant_id } = &owner
        && crate::services::rig_api::quota::concurrent_jobs_locked(&txn, tenant_id)
            .await?
            .is_none()
    {
        fail_waiting(&txn, id, tenant_id).await?;
        txn.commit().await?;
        return Ok(None);
    }
    if !matches!(
        room(&txn, &owner, Some(id), site_at_once).await?,
        Room::Free(_)
    ) {
        return Ok(None);
    }
    let taken = JobRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "UPDATE rig_jobs SET state = 'running', runner = $2, attempts = attempts + 1, \
             heartbeat_at = NOW(), updated_at = NOW(), started_at = COALESCE(started_at, NOW()), \
             not_before = NULL, \
             deadline_at = CASE WHEN attempts = 0 THEN NOW() + (deadline_at - created_at) \
               ELSE deadline_at END \
             WHERE id = $1 AND state = 'queued' AND runner IS NULL \
             AND cancel_requested_at IS NULL AND deadline_at > NOW() \
             RETURNING {JOB_COLUMNS}"
        ),
        [id.into(), this_process().into()],
    ))
    .one(&txn)
    .await?;
    txn.commit().await?;
    Ok(taken)
}

/// Tenant `tenant_id`'s job `id`, waiting for a place while its tenant is
/// gone or disabled, failed where it waits, in `txn` (its row locked
/// already). One put back to be run again fails as interrupted, given back
/// as any interrupted job is (`give_back`, nothing for a tenant gone); one
/// that never started fails as not started (`NOT_STARTED`), given back
/// whatever its tenant's refunds (`give_back_unstarted`).
async fn fail_waiting(txn: &impl ConnectionTrait, id: &str, tenant_id: &str) -> Result<(), DbErr> {
    let failed = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'failed', \
             error_code = CASE WHEN attempts = 0 THEN $3 ELSE $2 END, \
             error_message = CASE WHEN attempts = 0 \
               THEN 'The job waited for a place and its tenant was disabled before it started' \
               ELSE 'The job stopped when the process running it went away' END, \
             ended_at = NOW(), updated_at = NOW() \
             WHERE id = $1 AND state = 'queued' AND runner IS NULL \
             RETURNING attempts, (created_at AT TIME ZONE 'UTC')::date AS counted_on",
            [id.into(), INTERRUPTED.into(), NOT_STARTED.into()],
        ))
        .await?;
    if let Some(failed) = failed {
        let day: chrono::NaiveDate = failed.try_get("", "counted_on")?;
        if failed.try_get::<i32>("", "attempts")? == 0 {
            tracing::warn!(job = %id, tenant = %tenant_id, "rig job waiting failed as not started: its tenant is gone or disabled");
            give_back_unstarted(txn, id, tenant_id, day).await?;
        } else {
            tracing::warn!(job = %id, tenant = %tenant_id, "rig job put back failed as interrupted: its tenant is gone or disabled");
            give_back(txn, id, tenant_id, day, Some(INTERRUPTED), None).await?;
        }
    }
    Ok(())
}

/// Jobs waiting for a place (put back to be run again, or never started)
/// whose cancel was asked, ended cancelled where they wait, in one
/// transaction: no run of them starts, and nothing more is paid for them.
/// The steps and calls of one that ran were ended with the run it was taken
/// from; one that never started is given back (`give_back_if_unstarted`).
/// How many.
async fn end_waiting_cancelled(
    db: &(impl ConnectionTrait + TransactionTrait),
) -> Result<u64, DbErr> {
    use sea_orm::TransactionSession;
    let txn = db.begin().await?;
    let ended = txn
        .query_all_raw(Statement::from_string(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'cancelled', ended_at = NOW(), updated_at = NOW() \
             WHERE state = 'queued' AND runner IS NULL AND cancel_requested_at IS NOT NULL \
             RETURNING id, owner_scope, attempts, (created_at AT TIME ZONE 'UTC')::date AS counted_on",
        ))
        .await?;
    for row in by_owner(&ended) {
        give_back_if_unstarted(&txn, row).await?;
    }
    txn.commit().await?;
    Ok(ended.len() as u64)
}

/// The failure of a job that never ran anything: it waited for a place past
/// the latest it might start (`fail_unstarted`), its tenant was disabled
/// while it waited (`fail_waiting`), or it could not be started as it was
/// accepted when it was taken up with nothing of it run
/// (`fail_not_started`). The platform's own; given back whatever the
/// tenant's refunds (`give_back_unstarted`).
pub const NOT_STARTED: &str = "job_not_started";

/// Jobs that waited for a place and never started, past the latest they
/// might (their deadline while no run of them began), failed as not started
/// (`NOT_STARTED`) and given back, in one transaction. Nothing of them was
/// run, nor paid for. How many.
async fn fail_unstarted(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<u64, DbErr> {
    use sea_orm::TransactionSession;
    let txn = db.begin().await?;
    let failed = txn
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'failed', error_code = $1, \
             error_message = 'The job waited for a place and could not start in time', \
             ended_at = NOW(), updated_at = NOW() \
             WHERE state = 'queued' AND runner IS NULL AND attempts = 0 AND deadline_at <= NOW() \
             RETURNING id, owner_scope, attempts, (created_at AT TIME ZONE 'UTC')::date AS counted_on",
            [NOT_STARTED.into()],
        ))
        .await?;
    for row in by_owner(&failed) {
        give_back_if_unstarted(&txn, row).await?;
    }
    txn.commit().await?;
    Ok(failed.len() as u64)
}

/// `rows` (each with its `owner_scope`) in the order of their owners, as
/// every transaction that touches more than one tenant's counts takes them.
fn by_owner(rows: &[sea_orm::QueryResult]) -> Vec<&sea_orm::QueryResult> {
    let mut rows: Vec<_> = rows.iter().collect();
    rows.sort_by_cached_key(|row| row.try_get::<String>("", "owner_scope").unwrap_or_default());
    rows
}

/// A tenant's job, ended as `row` has it (`id`, `owner_scope`, `attempts`,
/// `counted_on`), given back when no run of it ever began (no attempt):
/// `give_back_unstarted`. One that ran, and the site's, are left as they are.
async fn give_back_if_unstarted(
    txn: &impl ConnectionTrait,
    row: &sea_orm::QueryResult,
) -> Result<(), DbErr> {
    if row.try_get::<i32>("", "attempts")? != 0 {
        return Ok(());
    }
    let Some(Owner::Tenant { tenant_id }) =
        Owner::of_record(&row.try_get::<String>("", "owner_scope")?, None)
    else {
        return Ok(());
    };
    let id: String = row.try_get("", "id")?;
    let day: chrono::NaiveDate = row.try_get("", "counted_on")?;
    give_back_unstarted(txn, &id, &tenant_id, day).await
}

/// Job `id` of `tenant_id`'s, counted on `day`, of which nothing ever ran,
/// given back to its period's count and marked (`refunded_at`), in `txn`:
/// whatever the tenant's refunds (`refunds_per_period`), of which it is not
/// one (`CAPPED_REFUND`). Under the tenant's row lock, taken before its
/// count's row as every end takes them (`give_back`); nothing for a tenant
/// gone. The requests that asked for it still count against its per-minute
/// limit, which is not of jobs.
async fn give_back_unstarted(
    txn: &impl ConnectionTrait,
    id: &str,
    tenant_id: &str,
    day: chrono::NaiveDate,
) -> Result<(), DbErr> {
    use crate::services::rig_api::tenants;
    if tenants::get_locked(txn, tenant_id).await?.is_none() {
        return Ok(());
    }
    crate::services::rig_api::admission::refund_job_in(txn, tenant_id, day).await?;
    txn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_jobs SET refunded_at = NOW() WHERE id = $1",
        [id.into()],
    ))
    .await?;
    Ok(())
}

/// Job `id`, taken up as `run` and found unable to start as it was
/// accepted, failed as not started (`NOT_STARTED`), saying `message`, and
/// given back whatever its tenant's refunds (`give_back_unstarted`), in one
/// transaction: only while it is `run`'s running job and its record has
/// nothing of any run of it, neither a step (`rig_job_steps`) nor a paid
/// call (`rig_job_calls`), whichever attempt `run` is: a job taken up
/// before and put back with nothing begun never started either. A paid
/// call is recorded before it is sent, so none was sent; a step is written
/// by its run's keeper within about a second of beginning (`save_steps`),
/// so a run that went away sooner after its first step began, or while the
/// database was out of its reach, leaves none, though it may have asked
/// the Space. It is as if the job had not begun (`started_at` none). Only
/// a tenant's job ends so: it is what its count is given back for. The
/// site's is left to end as interrupted, as its pages tell it.
/// False: it is left as it is.
pub async fn fail_not_started(
    db: &DatabaseConnection,
    id: &str,
    run: &Run,
    message: &str,
) -> Result<bool, DbErr> {
    let txn = db.begin().await?;
    let failed = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'failed', error_code = $4, error_message = $5, \
             ended_at = NOW(), updated_at = NOW(), started_at = NULL, runner = NULL, \
             ended_by = $2 \
             WHERE id = $1 AND state = 'running' AND runner = $2 AND attempts = $3 \
             AND owner_scope LIKE 'tenant:%' \
             AND NOT EXISTS (SELECT 1 FROM rig_job_calls c WHERE c.job_id = rig_jobs.id) \
             AND NOT EXISTS (SELECT 1 FROM rig_job_steps s WHERE s.job_id = rig_jobs.id) \
             RETURNING owner_scope, (created_at AT TIME ZONE 'UTC')::date AS counted_on",
            [
                id.into(),
                run.runner.clone().into(),
                run.epoch.into(),
                NOT_STARTED.into(),
                message.into(),
            ],
        ))
        .await?;
    let Some(failed) = failed else {
        return Ok(false);
    };
    if let Some(Owner::Tenant { tenant_id }) =
        Owner::of_record(&failed.try_get::<String>("", "owner_scope")?, None)
    {
        let day: chrono::NaiveDate = failed.try_get("", "counted_on")?;
        give_back_unstarted(&txn, id, &tenant_id, day).await?;
    }
    txn.commit().await?;
    Ok(true)
}

/// How many times a job whose process went away is run again (`pick_up`)
/// before it is failed as interrupted.
pub const RESUMES: i32 = 3;

/// The source and operation a job's paid drawing is written under in the
/// ledger (`live::drawing_attribution`), and so its estimate too.
pub const DRAWING_SOURCE: &str = "merope";
pub const DRAWING_OPERATION: &str = "turn-reference";

/// The paid calls still waiting for an answer that `which` names (`c`, from
/// `$3` on its `values`), in `db`'s transaction: `unsettled`, and each
/// written to the ledger under its id as the estimate it was sent with,
/// under the job's ledger id and whom it is paid under (the site account,
/// or the account keeping the tenant, with the tenant: as its job's
/// `owner_scope` names it, so a tenant gone since keeps its id on the row).
/// An answer that still comes writes over the estimate
/// (`ai_cost_ledger::record_ai_cost_of_call`); one already in the ledger is
/// left as it is.
async fn unsettle_calls(
    db: &impl ConnectionTrait,
    which: &str,
    values: Vec<SeaValue>,
) -> Result<u64, DbErr> {
    let values: Vec<SeaValue> = [DRAWING_SOURCE.into(), DRAWING_OPERATION.into()]
        .into_iter()
        .chain(values)
        .collect();
    let unsettled = db
        .execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("WITH unsettled AS (\
             UPDATE rig_job_calls c SET state = 'unsettled' \
             WHERE ({which}) AND c.state = 'sent' \
             RETURNING c.id, c.job_id, c.target, c.estimated_input_tokens, c.estimated_output_tokens) \
         INSERT INTO ai_cost_ledger \
             (subject_id, owner_id, task_id, source, operation, provider, model, \
              input_tokens, output_tokens, tokens_estimated, status, tenant_id, call_id) \
         SELECT COALESCE(j.owner_user_id, t.owner_user_id, 0), \
                COALESCE(j.owner_user_id, t.owner_user_id, 0), \
                j.ledger_task_id, $1, $2, \
                split_part(c.target, '/', 1), \
                substr(c.target, length(split_part(c.target, '/', 1)) + 2), \
                c.estimated_input_tokens, c.estimated_output_tokens, TRUE, 'unsettled', \
                CASE WHEN j.owner_scope LIKE 'tenant:%' THEN substr(j.owner_scope, 8) END, c.id \
         FROM unsettled c JOIN rig_jobs j ON j.id = c.job_id \
         LEFT JOIN rig_api_tenants t ON j.owner_scope = 'tenant:' || t.id \
         ON CONFLICT (call_id) WHERE call_id IS NOT NULL DO NOTHING"),
        values,
    ))
    .await?
    .rows_affected();
    Ok(unsettled)
}

/// How long a paid call may still be answered after it was sent: past the
/// image client's whole request limit (15 minutes), with room to spare. A
/// call still `sent` past it was lost with whoever sent it.
const CALL_ANSWERED_WITHIN: Duration = Duration::from_secs(30 * 60);

/// The paid calls this process sent that wait for an answer still, at its
/// exit: their jobs may have ended (cancelled, or done with a redrawing
/// still out), so the jobs' interruption does not reach them. `unsettled`,
/// with their estimates in the ledger.
async fn unsettle_own_calls(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<u64, DbErr> {
    use sea_orm::TransactionSession;
    let txn = db.begin().await?;
    let unsettled = unsettle_calls(&txn, "c.runner = $3", vec![this_process().into()]).await?;
    txn.commit().await?;
    Ok(unsettled)
}

/// The record of paid calls kept true, at the periodic sweep: a call whose
/// answer is in the ledger (its settling could not be written) settled as
/// the ledger has it; and a call `sent` longer ago than an answer can still
/// come (`CALL_ANSWERED_WITHIN`), its sender gone without saying (a crash),
/// `unsettled` with its estimate.
async fn reconcile_calls(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<(), DbErr> {
    use sea_orm::TransactionSession;
    let txn = db.begin().await?;
    txn.execute_raw(Statement::from_string(
        DbBackend::Postgres,
        "UPDATE rig_job_calls c SET \
             state = CASE WHEN l.status = 'completed' THEN 'answered' ELSE 'failed' END, \
             settled_at = NOW() \
         FROM ai_cost_ledger l \
         WHERE l.call_id = c.id AND l.status <> 'unsettled' AND c.state IN ('sent', 'unsettled')",
    ))
    .await?;
    unsettle_calls(
        &txn,
        "c.sent_at < NOW() - $3::interval",
        vec![format!("{} seconds", CALL_ANSWERED_WITHIN.as_secs()).into()],
    )
    .await?;
    txn.commit().await
}

/// How many times a paid call of an artefact whose answer never came (its
/// run went away with it: `unsettled`) is sent again by a later run of the
/// job. One whose answer came is never sent again.
pub const PAID_RESENDS: i64 = 1;

/// A paid call of a job's about to be sent, as its record has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallRecorded {
    /// Recorded under this id: it may be sent.
    Sent(String),
    /// The run asking is not the job's run any more: nothing is sent for it.
    Superseded,
    /// An earlier run of the job had this artefact answered (paid for): an
    /// answered call is never sent again, whether or not what it made was kept.
    AnsweredBefore,
    /// Earlier runs sent this artefact and lost it more than `PAID_RESENDS`
    /// times.
    ResendsUsed,
}

/// A paid call of job `job_id`'s about to be sent by `run`, recorded first:
/// for `step` (as the job's steps are named), making `artefact`, to `target`
/// (`<provider>/<model>`), under the run's attempt, with what the ledger is
/// to be told of it if no answer comes (`estimate`, input and output
/// tokens). Its id, for the ledger row of its answer
/// (`AiLedgerAttribution::call_id`) and `call_settled`. Recorded only while
/// `run` runs the job (`CallRecorded::Superseded` otherwise, as for a job
/// that is gone), and only within what earlier runs of it sent of the same
/// artefact (`PAID_RESENDS`); calls of the run's own attempt are its own to
/// make.
pub async fn call_sent(
    db: &impl ConnectionTrait,
    job_id: &str,
    run: &Run,
    step: &str,
    artefact: &str,
    target: &str,
    estimate: (i32, i32),
) -> Result<CallRecorded, DbErr> {
    let artefact = cut(artefact, 64);
    let before = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT COUNT(*) FILTER (WHERE state = 'answered') AS answered, \
             COUNT(*) FILTER (WHERE state IN ('sent', 'unsettled')) AS lost \
             FROM rig_job_calls WHERE job_id = $1 AND artefact = $2 AND attempt < $3",
            [job_id.into(), artefact.clone().into(), run.epoch.into()],
        ))
        .await?;
    if let Some(before) = before {
        if before.try_get::<i64>("", "answered")? > 0 {
            return Ok(CallRecorded::AnsweredBefore);
        }
        if before.try_get::<i64>("", "lost")? > PAID_RESENDS {
            return Ok(CallRecorded::ResendsUsed);
        }
    }
    let id = format!("call_{}", uuid::Uuid::new_v4().simple());
    let recorded = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "INSERT INTO rig_job_calls \
                 (id, job_id, attempt, step, artefact, target, \
                  estimated_input_tokens, estimated_output_tokens, runner) \
             SELECT $1, id, attempts, $3, $4, $5, $6, $7, $10 FROM rig_jobs \
             WHERE id = $2 AND state = 'running' AND runner = $8 AND attempts = $9 \
             RETURNING id",
            [
                id.clone().into(),
                job_id.into(),
                cut(step, 64).into(),
                artefact.into(),
                backend_target(target).into(),
                estimate.0.max(0).into(),
                estimate.1.max(0).into(),
                run.runner.clone().into(),
                run.epoch.into(),
                this_process().into(),
            ],
        ))
        .await?;
    Ok(match recorded {
        Some(_) => CallRecorded::Sent(id),
        None => CallRecorded::Superseded,
    })
}

/// Paid call `id`, recorded but never sent (its run was dropped first),
/// withdrawn in one transaction: as if it had not been recorded. One a sweep
/// took for lost meanwhile (`unsettled`, `unsettle_calls`) is withdrawn too,
/// with the estimate that sweep wrote to the ledger for it, so that it is
/// neither counted as a lost send nor paid for. One settled with an answer
/// stays: it was made.
pub async fn call_withdrawn(db: &DatabaseConnection, id: &str) -> Result<(), DbErr> {
    let txn = db.begin().await?;
    let withdrawn = txn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_job_calls WHERE id = $1 AND state IN ('sent', 'unsettled')",
            [id.into()],
        ))
        .await?
        .rows_affected();
    if withdrawn > 0 {
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM ai_cost_ledger WHERE call_id = $1 AND status = 'unsettled' \
             AND tokens_estimated",
            [id.into()],
        ))
        .await?;
    }
    txn.commit().await
}

/// Paid call `id`'s answer come: `answered`, or failed. A call let go as
/// unsettled meanwhile is settled too: its answer replaced the estimate.
pub async fn call_settled(
    db: &impl ConnectionTrait,
    id: &str,
    answered: bool,
) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_job_calls SET state = $2, settled_at = NOW() \
         WHERE id = $1 AND state IN ('sent', 'unsettled')",
        [
            id.into(),
            if answered { "answered" } else { "failed" }.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Paid call `id` whose sender panicked: whether an answer came is not known
/// to it. Settled as the ledger has it when its answer is there already (it
/// came before the panic); otherwise `unsettled`, its estimate written to the
/// ledger under its id (`unsettle_calls`), for an answer that comes after
/// all to write over.
pub async fn call_lost(db: &impl ConnectionTrait, id: &str) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_job_calls c SET \
             state = CASE WHEN l.status = 'completed' THEN 'answered' ELSE 'failed' END, \
             settled_at = NOW() \
         FROM ai_cost_ledger l \
         WHERE c.id = $1 AND l.call_id = c.id AND l.status <> 'unsettled' AND c.state = 'sent'",
        [id.into()],
    ))
    .await?;
    unsettle_calls(db, "c.id = $3", vec![id.into()]).await?;
    Ok(())
}

/// A job's paid calls, oldest first, as its record shows them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallRow {
    pub id: String,
    pub attempt: i32,
    pub step: String,
    pub artefact: String,
    pub target: String,
    pub state: String,
    pub sent_at: DateTime<Utc>,
    pub settled_at: Option<DateTime<Utc>>,
}

pub async fn calls(db: &impl ConnectionTrait, job_id: &str) -> Result<Vec<CallRow>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT id, attempt, step, artefact, target, state, sent_at, settled_at \
             FROM rig_job_calls WHERE job_id = $1 ORDER BY sent_at, id",
            [job_id.into()],
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(CallRow {
                id: row.try_get("", "id")?,
                attempt: row.try_get("", "attempt")?,
                step: row.try_get("", "step")?,
                artefact: row.try_get("", "artefact")?,
                target: row.try_get("", "target")?,
                state: row.try_get("", "state")?,
                sent_at: row.try_get("", "sent_at")?,
                settled_at: row.try_get("", "settled_at")?,
            })
        })
        .collect()
}

/// `interrupt_lapsed`, when this process has not swept for `SWEEP_EVERY`.
async fn sweep(db: &(impl ConnectionTrait + TransactionTrait)) -> Result<(), DbErr> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
            return Ok(());
        }
        *last = Some(Instant::now());
    }
    interrupt_lapsed(db).await?;
    reconcile_calls(db).await
}

/// A job as its row has it.
#[derive(Clone, Debug, FromQueryResult)]
pub struct JobRow {
    pub id: String,
    pub kind: String,
    pub caller: String,
    pub owner_user_id: Option<i32>,
    /// `site` for the site's own jobs (`Owner::scope`).
    pub owner_scope: String,
    pub input: Value,
    /// What its steps run from; a row without one is not run from its record.
    pub pipeline_input: Option<Value>,
    state: String,
    pub progress: Value,
    pub attempts: i32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub error_detail: Option<Value>,
    pub result_ref: Option<String>,
    pub ledger_task_id: String,
    pub runner: Option<String>,
    pub cancel_requested_at: Option<DateTime<Utc>>,
    /// When a tenant's job was given back to its period's count: it failed
    /// for the platform's own reasons (`give_back`), or nothing of it ever
    /// ran (`give_back_unstarted`).
    pub refunded_at: Option<DateTime<Utc>>,
    pub delivered: Value,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    /// What a run of it needs besides its input (`NewJob::run_spec`).
    pub run_spec: Option<Value>,
    /// While no run of it has begun, the latest it may start; from its
    /// first run, when it is past its time, over all its runs.
    pub deadline_at: Option<DateTime<Utc>>,
}

impl JobRow {
    pub fn state(&self) -> State {
        State::parse(&self.state)
    }

    /// Whose the job is, as its record names it (`Owner::of_record`).
    pub fn owner(&self) -> Option<Owner> {
        Owner::of_record(&self.owner_scope, self.owner_user_id)
    }

    pub fn interrupted(&self) -> bool {
        self.state() == State::Failed && self.error_code.as_deref() == Some(INTERRUPTED)
    }

    /// Whether the caller has had `part` of the job's end.
    pub fn delivered(&self, part: &str) -> bool {
        self.delivered[part].as_bool().unwrap_or(false)
    }
}

const JOB_COLUMNS: &str = "id, kind, caller, owner_user_id, owner_scope, input, pipeline_input, \
    state, progress, attempts, error_code, error_message, error_detail, result_ref, \
    ledger_task_id, runner, cancel_requested_at, refunded_at, delivered, created_at, started_at, \
    ended_at, run_spec, deadline_at";

/// The job, the jobs whose lease lapsed let go first (`sweep`).
pub async fn get(db: &DatabaseConnection, id: &str) -> Result<Option<JobRow>, DbErr> {
    sweep(db).await?;
    JobRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT {JOB_COLUMNS} FROM rig_jobs WHERE id = $1"),
        [id.into()],
    ))
    .one(db)
    .await
}

/// The caller's job claimed last, the jobs whose lease lapsed let go first (`sweep`).
pub async fn latest(db: &DatabaseConnection, caller: &str) -> Result<Option<JobRow>, DbErr> {
    sweep(db).await?;
    JobRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "SELECT {JOB_COLUMNS} FROM rig_jobs WHERE caller = $1 \
             ORDER BY created_at DESC, id DESC LIMIT 1"
        ),
        [caller.into()],
    ))
    .one(db)
    .await
}

/// The caller's jobs claimed last, newest first, at most `limit`, the jobs
/// whose lease lapsed let go first (`sweep`).
pub async fn recent(
    db: &DatabaseConnection,
    caller: &str,
    limit: u32,
) -> Result<Vec<JobRow>, DbErr> {
    sweep(db).await?;
    JobRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!(
            "SELECT {JOB_COLUMNS} FROM rig_jobs WHERE caller = $1 \
             ORDER BY created_at DESC, id DESC LIMIT $2"
        ),
        [caller.into(), i64::from(limit).into()],
    ))
    .all(db)
    .await
}

/// What a lease renewal found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Beat {
    /// Still this run's and running: renewed.
    Renewed { cancel_requested: bool },
    /// The job is there but no longer this run's running job: it was failed
    /// as interrupted, or put back to be run again (and maybe run again by
    /// another run), while its lease could not be renewed.
    Lost,
    /// The job is gone: its account was deleted.
    Gone,
}

/// The lease renewed by its runner, with the progress when given.
pub async fn heartbeat(
    db: &impl ConnectionTrait,
    id: &str,
    run: &Run,
    progress: Option<&Value>,
) -> Result<Beat, DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "WITH renewed AS (UPDATE rig_jobs SET heartbeat_at = NOW(), updated_at = NOW(), \
             progress = COALESCE($3, progress) \
             WHERE id = $1 AND runner = $2 AND attempts = $4 AND state = 'running' \
             RETURNING cancel_requested_at IS NOT NULL AS cancel) \
             SELECT (SELECT cancel FROM renewed) AS cancel, \
             EXISTS (SELECT 1 FROM rig_jobs WHERE id = $1) AS there",
            [
                id.into(),
                run.runner.clone().into(),
                progress.cloned().into(),
                run.epoch.into(),
            ],
        ))
        .await?
        .ok_or_else(|| DbErr::Custom("lease renewal answered nothing".into()))?;
    Ok(match row.try_get::<Option<bool>>("", "cancel")? {
        Some(cancel_requested) => Beat::Renewed { cancel_requested },
        None if row.try_get::<bool>("", "there")? => Beat::Lost,
        None => Beat::Gone,
    })
}

/// A step of a job, as it is written.
#[derive(Clone, Debug, PartialEq)]
pub struct StepRow {
    pub seq: i32,
    pub name: String,
    pub state: State,
    pub attempts: i32,
    pub backend: String,
    pub backend_target: Option<String>,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub wall_seconds: Option<f64>,
    pub gpu_seconds: Option<f64>,
}

/// The job's steps written to its record. A step that has ended is written
/// as it ended. One still running is written only while the job itself
/// runs as `run` (running, with its runner and attempt): once its end, or
/// another process's sweep, has ended the job and its steps or put it back
/// to be run again, no reading taken before that sets them running again.
/// A run that takes its job back (`retake`) is the job's run again, so it
/// rewrites as they stand the steps its interruption ended; a run whose job
/// was run again by another (`pick_up`, a later attempt) writes nothing,
/// ended or not.
pub async fn save_steps(
    db: &impl ConnectionTrait,
    job_id: &str,
    run: &Run,
    steps: &[StepRow],
) -> Result<(), DbErr> {
    const COLUMNS: &str = "INSERT INTO rig_job_steps (job_id, seq, name, state, attempts, backend, \
         backend_target, started_at, ended_at, wall_seconds, gpu_seconds) ";
    const UPDATE: &str = " ON CONFLICT (job_id, seq) DO UPDATE SET state = EXCLUDED.state, \
         attempts = EXCLUDED.attempts, backend = EXCLUDED.backend, \
         backend_target = EXCLUDED.backend_target, ended_at = EXCLUDED.ended_at, \
         wall_seconds = EXCLUDED.wall_seconds, gpu_seconds = EXCLUDED.gpu_seconds";
    for step in steps {
        let mut values: Vec<SeaValue> = vec![
            job_id.into(),
            step.seq.into(),
            step.name.clone().into(),
            step.state.as_str().into(),
            step.attempts.into(),
            step.backend.clone().into(),
            step.backend_target.as_deref().map(backend_target).into(),
            step.started_at.into(),
            step.ended_at.into(),
            step.wall_seconds.into(),
            step.gpu_seconds.into(),
        ];
        values.push(run.runner.clone().into());
        values.push(run.epoch.into());
        // An ended step lands while no later attempt runs the job; a running
        // one only while this run runs it. The job's row is read locked
        // (`FOR SHARE`): an end or a sweep that has changed it and its steps
        // but not committed is waited for, and the fence is read again over
        // what it committed, rather than over the row as it was. Every writer
        // takes the job's row before its steps' (`finish`, `interrupt`), so
        // the two never wait on each other the other way round.
        let fence = if step.state.ended() {
            "attempts = $13 AND (state <> 'running' OR runner = $12)"
        } else {
            "attempts = $13 AND state = 'running' AND runner = $12"
        };
        let sql = format!(
            "{COLUMNS}SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11 \
             WHERE EXISTS (SELECT 1 FROM rig_jobs WHERE id = $1 AND {fence} FOR SHARE){UPDATE}"
        );
        db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            values,
        ))
        .await?;
    }
    Ok(())
}

/// A job's steps in the order they began.
pub async fn steps(db: &impl ConnectionTrait, job_id: &str) -> Result<Vec<StepRow>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT seq, name, state, attempts, backend, backend_target, started_at, ended_at, \
             wall_seconds, gpu_seconds FROM rig_job_steps WHERE job_id = $1 ORDER BY seq",
            [job_id.into()],
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(StepRow {
                seq: row.try_get("", "seq")?,
                name: row.try_get("", "name")?,
                state: State::parse(&row.try_get::<String>("", "state")?),
                attempts: row.try_get("", "attempts")?,
                backend: row.try_get("", "backend")?,
                backend_target: row.try_get("", "backend_target")?,
                started_at: row.try_get("", "started_at")?,
                ended_at: row.try_get("", "ended_at")?,
                wall_seconds: row.try_get("", "wall_seconds")?,
                gpu_seconds: row.try_get("", "gpu_seconds")?,
            })
        })
        .collect()
}

/// How a job ended.
#[derive(Clone, Debug)]
pub enum Ending {
    Succeeded {
        result_ref: Option<String>,
    },
    Failed {
        code: Option<String>,
        message: Option<String>,
        /// The failure as the API answered it.
        detail: Value,
    },
    Cancelled,
}

/// How writing a job's end went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// Written over the running job.
    Written,
    /// A success written over the job failed as interrupted while it ran on.
    Reconciled,
    /// Not written again: this very run's end, as given, is the job's record
    /// already (its first write was committed, and its answer lost).
    WrittenBefore,
    /// Not written: the job had ended otherwise already, or is gone.
    Already,
    /// Not written: the run ending it is not the job's run any more (the job
    /// was put back to be run again, or run again by a later attempt).
    Superseded,
}

/// The job's end written, with its progress as it ended, as `run`'s
/// (`ended_by`); steps still running end with it. A success is written over
/// a job failed as interrupted too: the process went on and the result was
/// kept. An end the record already has as this run's, as given (its state,
/// code and result, by this runner at this attempt), is told apart
/// (`Ended::WrittenBefore`): an end tried again after its commit's answer
/// was lost changes, counts and gives back nothing more.
pub async fn finish(
    db: &DatabaseConnection,
    id: &str,
    run: &Run,
    ending: Ending,
    progress: &Value,
) -> Result<Ended, DbErr> {
    let (state, code, message, detail, result_ref) = match ending {
        Ending::Succeeded { result_ref } => (State::Succeeded, None, None, None, result_ref),
        Ending::Failed {
            code,
            message,
            detail,
        } => (State::Failed, code, message, Some(detail), None),
        Ending::Cancelled => (State::Cancelled, None, None, None, None),
    };
    // Written within their columns, so that a long value never keeps the end from its record.
    let code = code.map(|code| cut(&code, CODE_MAX));
    let result_ref = result_ref.map(|result_ref| cut(&result_ref, TARGET_MAX));
    let txn = db.begin().await?;
    let row = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT state, error_code, owner_scope, refunded_at IS NOT NULL AS refunded, \
             (created_at AT TIME ZONE 'UTC')::date AS counted_on, \
             runner IS NOT DISTINCT FROM $2 AND attempts = $3 AS this_run, attempts = $3 AS this_attempt, \
             (attempts = $3 AND ended_by = $2 AND state = $4 AND error_code IS NOT DISTINCT FROM $5 \
              AND result_ref IS NOT DISTINCT FROM $6) AS written_before \
             FROM rig_jobs WHERE id = $1 FOR UPDATE",
            [
                id.into(),
                run.runner.clone().into(),
                run.epoch.into(),
                state.as_str().into(),
                code.clone().into(),
                result_ref.clone().into(),
            ],
        ))
        .await?;
    if row
        .as_ref()
        .map(|row| row.try_get::<Option<bool>>("", "written_before"))
        .transpose()?
        .flatten()
        .unwrap_or(false)
    {
        txn.commit().await?;
        return Ok(Ended::WrittenBefore);
    }
    let this_run = row
        .as_ref()
        .map(|row| row.try_get::<bool>("", "this_run"))
        .transpose()?
        .unwrap_or(false);
    let this_attempt = row
        .as_ref()
        .map(|row| row.try_get::<bool>("", "this_attempt"))
        .transpose()?
        .unwrap_or(false);
    let was = row
        .as_ref()
        .map(|row| {
            Ok::<_, DbErr>((
                State::parse(&row.try_get::<String>("", "state")?),
                row.try_get::<Option<String>>("", "error_code")?,
            ))
        })
        .transpose()?;
    let ended = match &was {
        Some((State::Running, _)) if this_run => Ended::Written,
        Some((State::Queued | State::Running, _)) => Ended::Superseded,
        Some((State::Failed, Some(code)))
            if code == INTERRUPTED && state == State::Succeeded && this_attempt =>
        {
            Ended::Reconciled
        }
        Some(_) if !this_attempt => Ended::Superseded,
        _ => Ended::Already,
    };
    if ended == Ended::Superseded {
        txn.commit().await?;
        return Ok(ended);
    }
    if matches!(ended, Ended::Written | Ended::Reconciled) {
        txn.execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = $2, error_code = $3, error_message = $4, \
             error_detail = $5, result_ref = $6, progress = $7, ended_at = NOW(), \
             updated_at = NOW(), runner = NULL, ended_by = $8 WHERE id = $1",
            [
                id.into(),
                state.as_str().into(),
                code.clone().into(),
                message.into(),
                detail.clone().into(),
                result_ref.into(),
                progress.clone().into(),
                run.runner.clone().into(),
            ],
        ))
        .await?;
        if let Some(row) = &row {
            settle_count(
                &txn,
                id,
                row,
                ended,
                state,
                code.as_deref(),
                detail.as_ref(),
            )
            .await?;
        }
    } else if let (Some(row), Some((State::Failed, Some(was_code)))) = (&row, &was)
        && was_code == INTERRUPTED
    {
        // Taken for interrupted while its process ran on to a failure or a
        // cancel: it stays as it was told, but it spent, so a count given
        // back for it is taken again.
        settle_count(
            &txn,
            id,
            row,
            Ended::Reconciled,
            state,
            code.as_deref(),
            None,
        )
        .await?;
    }
    // A step still running when the job succeeded is one it went on without.
    let step_state = if state == State::Succeeded {
        State::Cancelled
    } else {
        state
    };
    txn.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_job_steps SET state = $2, ended_at = NOW() \
         WHERE job_id = $1 AND state = 'running'",
        [id.into(), step_state.as_str().into()],
    ))
    .await?;
    #[cfg(test)]
    held_before_commit(id).await;
    txn.commit().await?;
    #[cfg(test)]
    if answer_lost(id) {
        return Err(DbErr::Custom(
            "the answer to a committed end was lost".into(),
        ));
    }
    Ok(ended)
}

/// Ends held with all written and not yet committed, by job: each told it is
/// held, then let go (`hold_next_end_before_commit`).
#[cfg(test)]
static HELD_ENDS: LazyLock<
    Mutex<
        std::collections::HashMap<
            String,
            (
                std::sync::Arc<tokio::sync::Notify>,
                std::sync::Arc<tokio::sync::Notify>,
            ),
        >,
    >,
> = LazyLock::new(Default::default);

/// Job `id`'s next end held before its commit, until this is dropped: told
/// on `held` once it is, committed once `go` is told. Dropped first, it
/// holds nothing.
#[cfg(test)]
pub struct HeldEnd {
    id: String,
    pub held: std::sync::Arc<tokio::sync::Notify>,
    pub go: std::sync::Arc<tokio::sync::Notify>,
}

#[cfg(test)]
impl Drop for HeldEnd {
    fn drop(&mut self) {
        HELD_ENDS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
    }
}

#[cfg(test)]
pub fn hold_next_end_before_commit(id: &str) -> HeldEnd {
    let held = HeldEnd {
        id: id.to_owned(),
        held: Default::default(),
        go: Default::default(),
    };
    HELD_ENDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.to_owned(), (held.held.clone(), held.go.clone()));
    held
}

#[cfg(test)]
async fn held_before_commit(id: &str) {
    let held = HELD_ENDS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(id);
    if let Some((held, go)) = held {
        held.notify_one();
        go.notified().await;
    }
}

/// Jobs whose next committed end answers its writer with an error, as a
/// connection lost between the commit and its answer would (`lose_next_answer`).
#[cfg(test)]
static ANSWERS_LOST: LazyLock<Mutex<std::collections::HashSet<String>>> =
    LazyLock::new(Default::default);

/// The answer to job `id`'s next committed end lost, until this is dropped:
/// its writer is told it failed.
#[cfg(test)]
pub struct AnswerLost(String);

#[cfg(test)]
impl Drop for AnswerLost {
    fn drop(&mut self) {
        ANSWERS_LOST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.0);
    }
}

#[cfg(test)]
pub fn lose_next_answer(id: &str) -> AnswerLost {
    ANSWERS_LOST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(id.to_owned());
    AnswerLost(id.to_owned())
}

#[cfg(test)]
fn answer_lost(id: &str) -> bool {
    ANSWERS_LOST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(id)
}

/// The failures that are the platform's own, the only ones a tenant's job
/// is given back to its period's count for: its process went away; it never
/// started (`NOT_STARTED`, given back apart from the tenant's refunds); the
/// image provider out of credits, refusing the site's key, not set up,
/// limiting the site's rate or failing on its side; the See-through Space
/// down, waking, out of quota, refusing the site's token or failing on its
/// side; an internal error, an end that could not be written, or a paid
/// call that could not be recorded before it was sent (and so was not). Every
/// other failure is the caller's own, and its count stays: what it handed
/// in was refused or could not be made (`image_provider_rejected`,
/// `see_through_invalid_input`, a fit that failed), or it ran past its
/// deadline.
const PLATFORM_FAILURES: &[&str] = &[
    INTERRUPTED,
    "image_provider_credits",
    "image_provider_unauthorized",
    "image_provider_unconfigured",
    "image_provider_rate_limited",
    "image_provider_invalid_response",
    "ai_not_configured",
    "see_through_space_unavailable",
    "see_through_space_waking",
    "see_through_quota_unavailable",
    "see_through_busy",
    "see_through_auth_failed",
    "see_through_token_required",
    "see_through_upstream_failed",
    "service_unavailable",
    "internal_error",
    "turn_keyforms_crashed",
    "turn_keyforms_untracked",
    "turn_keyforms_end_unwritable",
    "rig_call_unrecorded",
    "rig_call_resend_refused",
    NOT_STARTED,
];

/// Whether a failure is the platform's own (`PLATFORM_FAILURES`), its
/// answer `detail` as the job's end recorded it. A Space failure is told
/// apart by its `cause` (`decompose::see_through_error`): the Space refusing
/// the job (`rejected`), or answering 400 or 422 (`client`), is about what
/// it was handed, and the caller's; a dropped connection, another 4xx (the
/// site's calling of it: `endpoint`), a 5xx, output it could not have made,
/// or the Space saying it failed in itself (out of memory, its model not
/// loaded: `space`) is the platform's. One with no cause (an older end) is
/// taken as the caller's.
pub fn platform_failure(code: Option<&str>, detail: Option<&Value>) -> bool {
    let Some(code) = code else {
        return false;
    };
    if code == "see_through_upstream_failed" {
        let cause = detail
            .and_then(|detail| detail.get("cause"))
            .and_then(Value::as_str);
        return matches!(
            cause,
            Some("transport" | "server" | "endpoint" | "output" | "space")
        );
    }
    PLATFORM_FAILURES.contains(&code)
}

/// Which of a tenant's jobs given back (`refunded_at`) are of its refunds a
/// period (`refunds_per_period`), as a condition on `rig_jobs`: those of
/// which something ran. One that never started (no attempt, or failed as
/// `NOT_STARTED`) is given back apart from them (`give_back_unstarted`).
pub const CAPPED_REFUND: &str =
    "refunded_at IS NOT NULL AND attempts > 0 AND error_code IS DISTINCT FROM 'job_not_started'";

/// Job `id` of `tenant_id`'s, counted on `day`, that failed with `code`,
/// given back to the count when the failure is the platform's own and the
/// tenant has not had `refunds_per_period` given back this period
/// (`quota::refunds_used`); marked (`refunded_at`) in `db`'s transaction.
/// Whether it was.
async fn give_back(
    db: &impl ConnectionTrait,
    id: &str,
    tenant_id: &str,
    day: chrono::NaiveDate,
    code: Option<&str>,
    detail: Option<&Value>,
) -> Result<bool, DbErr> {
    use crate::services::rig_api::{admission, quota, tenants};
    if !platform_failure(code, detail) {
        return Ok(false);
    }
    // Under the tenant's row lock (after the job's row, as every end takes
    // them), so that two ends at once cannot both count under the cap.
    let Some(tenant) = tenants::get_locked(db, tenant_id).await? else {
        return Ok(false);
    };
    let limits = quota::limits_for(db, tenant.overrides).await?;
    let period =
        quota::period_use(db, tenant_id, limits.job_period, quota::Clock::Database).await?;
    let given = quota::refunds_used(db, tenant_id, period.start).await?;
    if given >= i64::from(limits.refunds_per_period) {
        tracing::info!(job = %id, tenant = %tenant_id, given, "tenant's refunds this period used up");
        return Ok(false);
    }
    admission::refund_job_in(db, tenant_id, day).await?;
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_jobs SET refunded_at = NOW() WHERE id = $1",
        [id.into()],
    ))
    .await?;
    Ok(true)
}

/// A tenant's period count as a job's end leaves it, in the end's
/// transaction (`row`: the job as it was, locked): a job that failed for the
/// platform's own reasons given back, once (`give_back`); a job taken for
/// interrupted, and given back then, whose process ran on to an end of any
/// kind, counted again: it spent. A cancelled job keeps its count.
async fn settle_count(
    txn: &impl ConnectionTrait,
    id: &str,
    row: &sea_orm::QueryResult,
    ended: Ended,
    state: State,
    code: Option<&str>,
    detail: Option<&Value>,
) -> Result<(), DbErr> {
    use crate::services::rig_api::quota;
    let scope: String = row.try_get("", "owner_scope")?;
    let Some(Owner::Tenant { tenant_id }) = Owner::of_record(&scope, None) else {
        return Ok(());
    };
    let refunded: bool = row.try_get("", "refunded")?;
    let day: chrono::NaiveDate = row.try_get("", "counted_on")?;
    match ended {
        Ended::Written if state == State::Failed && !refunded => {
            give_back(txn, id, &tenant_id, day, code, detail).await?;
        }
        Ended::Reconciled if refunded => {
            quota::count_job(txn, &tenant_id, day).await?;
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE rig_jobs SET refunded_at = NULL WHERE id = $1",
                [id.into()],
            ))
            .await?;
        }
        _ => {}
    }
    Ok(())
}

/// Cancel asked of the caller's job: told to its run at its next renewal,
/// or, for a job waiting for a place (put back, or never started), ended
/// cancelled at once, in one transaction with what it gives back: one that
/// never started is given back (`give_back_if_unstarted`); one that ran
/// keeps its count. The job as it stands; None: no such job of the caller's.
pub async fn request_cancel(
    db: &DatabaseConnection,
    caller: &str,
    id: &str,
) -> Result<Option<JobRow>, DbErr> {
    let txn = db.begin().await?;
    let asked = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET cancel_requested_at = COALESCE(cancel_requested_at, NOW()), \
             state = CASE WHEN state = 'queued' AND runner IS NULL THEN 'cancelled' ELSE state END, \
             ended_at = CASE WHEN state = 'queued' AND runner IS NULL THEN NOW() ELSE ended_at END, \
             updated_at = NOW() WHERE id = $1 AND caller = $2 AND state IN ('queued', 'running') \
             RETURNING id, owner_scope, state, attempts, \
             (created_at AT TIME ZONE 'UTC')::date AS counted_on",
            [id.into(), caller.into()],
        ))
        .await?;
    // Ended where it waited, never started: given back.
    if let Some(row) = &asked
        && row.try_get::<String>("", "state")? == State::Cancelled.as_str()
    {
        give_back_if_unstarted(&txn, row).await?;
    }
    txn.commit().await?;
    Ok(get(db, id).await?.filter(|job| job.caller == caller))
}

/// `part` of the job's end counted as had by its caller.
pub async fn deliver(db: &DatabaseConnection, id: &str, part: &str) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE rig_jobs SET delivered = delivered || jsonb_build_object($2::text, true), \
         updated_at = NOW() WHERE id = $1",
        [id.into(), part.into()],
    ))
    .await?;
    Ok(())
}

/// Paid calls of one outcome, as the ledger has them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Calls {
    pub calls: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// What the calls that reported a cost cost, in micro-dollars.
    pub priced_micro_usd: i64,
    /// Calls with no cost reported (their tokens may be estimates).
    pub unpriced_calls: i64,
}

/// What a job's paid calls cost: those that completed, and apart from them
/// those that failed (a provider may or may not bill a failed call) and
/// those sent with no answer known (their process went away: estimates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spend {
    pub completed: Calls,
    pub failed: Calls,
    pub unsettled: Calls,
}

/// The ledger rows written under the job's ledger id since it was claimed.
pub async fn spend(db: &DatabaseConnection, job: &JobRow) -> Result<Spend, DbErr> {
    let (filter, values): (&str, Vec<SeaValue>) = match job.owner_user_id {
        // The ledger is indexed by subject and time.
        Some(owner) => (
            "subject_id = $3 AND",
            vec![
                job.ledger_task_id.clone().into(),
                job.created_at.into(),
                owner.into(),
            ],
        ),
        None => (
            "",
            vec![job.ledger_task_id.clone().into(), job.created_at.into()],
        ),
    };
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            format!(
                "SELECT status, COUNT(*) AS calls, \
                 COALESCE(SUM(input_tokens), 0)::BIGINT AS input_tokens, \
                 COALESCE(SUM(output_tokens), 0)::BIGINT AS output_tokens, \
                 COALESCE(SUM(cost_micro_usd), 0)::BIGINT AS priced, \
                 COUNT(*) FILTER (WHERE cost_micro_usd IS NULL) AS unpriced \
                 FROM ai_cost_ledger WHERE {filter} task_id = $1 AND occurred_at >= $2 \
                 GROUP BY 1"
            ),
            values,
        ))
        .await?;
    let mut spend = Spend::default();
    for row in rows {
        let calls = Calls {
            calls: row.try_get("", "calls")?,
            input_tokens: row.try_get("", "input_tokens")?,
            output_tokens: row.try_get("", "output_tokens")?,
            priced_micro_usd: row.try_get("", "priced")?,
            unpriced_calls: row.try_get("", "unpriced")?,
        };
        let status: String = row.try_get("", "status")?;
        let into = match status.as_str() {
            "completed" => &mut spend.completed,
            "unsettled" => &mut spend.unsettled,
            _ => &mut spend.failed,
        };
        // Any status other than these is a failure, added up with them.
        into.calls += calls.calls;
        into.input_tokens += calls.input_tokens;
        into.output_tokens += calls.output_tokens;
        into.priced_micro_usd += calls.priced_micro_usd;
        into.unpriced_calls += calls.unpriced_calls;
    }
    Ok(spend)
}

#[cfg(test)]
#[path = "rig_jobs_tests.rs"]
mod tests;
