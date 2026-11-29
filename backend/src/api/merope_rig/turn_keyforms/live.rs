//! 本进程正在跑的任务：管线同步地改它们的进度（`update`）。每个任务旁边有一个单独的看守任务
//! （`keep`）：每秒把变了的进度和步骤写进任务记录（`services::rig_jobs`），每十秒续一次租约，
//! 顺带看有没有人要取消。续租和写步骤互不牵连：步骤写不进去只记一行、下一秒再写；看守在自己
//! 的任务里跑，数据库慢不会拖住管线的请求，管线里长的同步计算也拖不住续租。任务做完到结果
//! 写进记录（核对主立绘、存档、写结束）这段时间租约一直续着。
//!
//! 取消时整个任务的 future 被丢掉，等着的拆层请求随之断开；已经发出去的生图不断开，在后台
//! 画完，照常记进账本（记在这个任务名下），图不留（`detached`）。已经做完的生图与拆层在
//! `TurnCache` 里，再提交一次不必重做。
//!
//! 本进程不会把自己还在跑的任务记成中断。租约丢了（数据库有一阵连不上，别的进程把任务记成
//! 中断）时，没有别的任务顶替它、它的主人也还有位置，就把租约拿回来接着跑；否则让这一路
//! 停下，免得和顶替它的那个一起花钱。任务的记录没了（账号被删）时任务停下。任务最多跑
//! `JOB_DEADLINE`，过了就记成超时失败，不让卡住的任务一直占着位置。
//!
//! 任务记录没写成结束之前，页面看到的一直是做完前的最后一个阶段，不会先看到「done」再去取
//! 还没交出来的结果。
//!
//! 站点自己的任务同时能跑几个由 `MYRIAD_RIG_JOBS_AT_ONCE` 决定，默认一个；租户的任务另有它们
//! 共用的份额和各自的上限，不占站点的（`rig_jobs::claim`）。

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use futures::FutureExt;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::{ApiResult, ArchiveMeta, Job, Made, finish};
use crate::services::{ai_cost_ledger::AiLedgerAttribution, rig_jobs};

/// The process running the jobs it claims.
pub(super) fn runner() -> String {
    rig_jobs::this_process().to_owned()
}

/// The jobs this process runs, by id: their progress as the pipeline reports
/// it, and the results of those that ended until the next job is claimed.
pub(super) static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Default::default);

/// How many of the site's own jobs run at once, across processes:
/// `MYRIAD_RIG_JOBS_AT_ONCE`, one by default.
pub(super) fn at_once() -> u32 {
    at_once_from(std::env::var("MYRIAD_RIG_JOBS_AT_ONCE").ok().as_deref())
}

fn at_once_from(value: Option<&str>) -> u32 {
    value
        .and_then(|value| value.trim().parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(1)
}

const WRITE_EVERY: Duration = Duration::from_secs(1);
const RENEW_EVERY: Duration = Duration::from_secs(10);
/// The longest a job runs before it is failed as timed out: well past the
/// tens of minutes a figure with its body takes, short of holding the place
/// for good.
#[cfg(not(test))]
pub(super) const JOB_DEADLINE: Duration = Duration::from_secs(3 * 60 * 60);
/// In a test build, a job a test left running against a provider that never
/// answers ends within minutes, not hours.
#[cfg(test)]
pub(super) const JOB_DEADLINE: Duration = Duration::from_secs(3 * 60);

/// Where a job's steps run.
#[derive(Clone, Debug, Default)]
pub(super) struct Targets {
    /// The See-through Space's name.
    pub space: Option<String>,
    /// The image provider and model, as `provider/model`.
    pub image: Option<String>,
}

/// A step of a job as this process has it, and whether it changed since it was written.
#[derive(Clone, Debug)]
pub(super) struct Step {
    pub row: rig_jobs::StepRow,
    began: Instant,
    /// The job's backend calls when the step began: what it asked is told
    /// from them at its end.
    calls_before: Option<rig_jobs::BackendCalls>,
    version: u64,
    written: u64,
}

tokio::task_local! {
    /// The step running in this future: its job and its place among the job's steps.
    static STEP: (String, usize);
    /// The job this future works for: what its paid calls are recorded in
    /// and written under (`for_ledger`).
    static LEDGER: JobLedger;
}

/// What a job's paid calls are recorded in and written under: its id (their
/// record, `rig_job_calls`), the database it is kept in, its ledger task id
/// and whom they are paid under.
#[derive(Clone)]
struct JobLedger {
    job_id: String,
    db: DatabaseConnection,
    task_id: String,
    subject: rig_jobs::LedgerSubject,
}

/// Where a step's work runs, by the step: the drawings on the image provider;
/// the judging and the fit on the Space, with a turn drawn again on the image
/// provider when it asks for one; every other step on the Space.
/// The backend of a step that asked none.
const NO_BACKEND: &str = "none";

fn backend_of(name: &str, targets: &Targets) -> (&'static str, Option<String>) {
    match name {
        "head-drawings" | "body-drawings" => ("image_provider", targets.image.clone()),
        "head-judging" | "head-fit" => (
            "hf_space+image_provider",
            match (&targets.space, &targets.image) {
                (Some(space), Some(image)) => Some(format!("{space} + {image}")),
                (space, image) => space.clone().or_else(|| image.clone()),
            },
        ),
        _ => ("hf_space", targets.space.clone()),
    }
}

impl Job {
    /// A step begun at `began`, the job's backend calls then being
    /// `calls_before`: its place among the job's steps.
    pub(super) fn step_began(
        &mut self,
        name: &str,
        began: Instant,
        calls_before: Option<rig_jobs::BackendCalls>,
    ) -> usize {
        let seq = self.steps.len();
        let (backend, target) = backend_of(name, &self.targets);
        let place = self.first_step + seq;
        let started_at =
            crate::clock::now() - chrono::Duration::from_std(began.elapsed()).unwrap_or_default();
        self.steps.push(Step {
            row: rig_jobs::StepRow {
                seq: place as i32,
                name: name.to_owned(),
                state: rig_jobs::State::Running,
                attempts: 1,
                backend: backend.to_owned(),
                backend_target: target.as_deref().map(rig_jobs::backend_target),
                started_at,
                ended_at: None,
                wall_seconds: None,
                gpu_seconds: None,
            },
            began,
            calls_before,
            version: 1,
            written: 0,
        });
        seq
    }

    pub(super) fn step_ended(&mut self, seq: usize, ok: bool) {
        if let Some(step) = self.steps.get_mut(seq) {
            step.row.state = if ok {
                rig_jobs::State::Succeeded
            } else {
                rig_jobs::State::Failed
            };
            step.row.ended_at = Some(crate::clock::now());
            step.row.wall_seconds = Some(step.began.elapsed().as_secs_f64());
            // A step that asked its backend nothing (what it needed was in
            // the cache) is not recorded as that backend's work.
            if let (Some(before), Some(now)) = (step.calls_before, rig_jobs::backend_calls()) {
                let space = now.space - before.space;
                let image = now.image - before.image;
                let asked = match step.row.backend.as_str() {
                    "image_provider" => image,
                    "hf_space" => space,
                    _ => space + image,
                };
                if asked == 0 {
                    step.row.backend = NO_BACKEND.to_owned();
                    step.row.backend_target = None;
                    step.row.attempts = 0;
                }
            }
            step.version += 1;
        }
    }

    /// Where the job stands, as its record keeps it; with `notKept` once a
    /// result to keep could not be saved.
    pub(super) fn progress(&self) -> Value {
        let mut progress = json!({
            "stage": self.shown.as_str(),
            "phase": self.phase.as_str(),
            "body": self.body.map(|body| json!({
                "motion": body.motion,
                "stage": body.stage.as_str(),
                "done": body.done,
                "total": body.total,
            })),
            "done": self.done,
            "total": self.total,
        });
        if self.not_kept {
            progress["notKept"] = json!(true);
        }
        progress
    }

    /// Whether every step the job ran took what it needed from its owner's
    /// cache, asking no backend (`NO_BACKEND`); false for a job of no steps.
    pub(super) fn all_from_cache(&self) -> bool {
        !self.steps.is_empty() && self.steps.iter().all(|step| step.row.backend == NO_BACKEND)
    }

    /// This run of the job: this process, at the job's attempt it runs.
    pub(super) fn run(&self) -> rig_jobs::Run {
        rig_jobs::Run::here(self.epoch)
    }

    /// Steps changed since they were written, with the version each is at.
    fn unwritten_steps(&self) -> Vec<(usize, u64, rig_jobs::StepRow)> {
        self.steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.version != step.written)
            .map(|(seq, step)| (seq, step.version, step.row.clone()))
            .collect()
    }
}

/// `read` of the job, when this process runs it.
pub(super) fn with_job<T>(id: &str, read: impl FnOnce(&Job) -> T) -> Option<T> {
    let jobs = JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    jobs.get(id).map(read)
}

/// A job this process has just claimed, tracked from now; the jobs that
/// ended before it are let go.
pub(super) fn track(job: Job) {
    let mut jobs = JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    jobs.retain(|_, job| !job.ended());
    jobs.insert(job.id.clone(), job);
}

/// Cancel told to the job, when this process runs it.
pub(super) fn tell_cancel(id: &str) {
    if let Some(cancel) = with_job(id, |job| job.cancel.clone()) {
        cancel.notify_one();
    }
}

/// One more call made for the step running in this future, when it tries again.
pub(in crate::api::merope_rig) fn note_retry() {
    let _ = STEP.try_with(|(id, seq)| {
        super::update(id, |job| {
            if let Some(step) = job.steps.get_mut(*seq) {
                step.row.attempts += 1;
                step.version += 1;
            }
        });
    });
}

/// `work` run as the job's step `seq`.
pub(super) async fn as_step<T>(id: &str, seq: usize, work: impl Future<Output = T>) -> T {
    STEP.scope((id.to_owned(), seq), work).await
}

/// The ledger attribution of a turned drawing: under the job's ledger id and
/// its owner's subject, so that the job's spend adds up. Outside a job's
/// scope it is refused, never written under no one.
pub(super) fn drawing_attribution() -> ApiResult<AiLedgerAttribution> {
    match LEDGER.try_with(Clone::clone) {
        Ok(JobLedger {
            task_id, subject, ..
        }) => Ok(AiLedgerAttribution {
            task_id,
            tenant_id: subject.tenant_id,
            ..AiLedgerAttribution::site(
                subject.subject_id,
                rig_jobs::DRAWING_SOURCE,
                rig_jobs::DRAWING_OPERATION,
            )
        }),
        // A turned drawing is only ever drawn for a job: one outside its job's
        // scope would be paid for under no one, so it is not sent.
        Err(_) => {
            tracing::error!("a turned drawing outside its job's ledger scope; not sent");
            Err(super::internal_error(
                "a paid call outside its job's ledger scope",
            ))
        }
    }
}

/// `work` run with the job's ledger id and whom its paid calls are written
/// under (`Owner::ledger_subject`), its calls recorded in `db`.
pub(super) async fn for_ledger<T>(
    db: &DatabaseConnection,
    id: &str,
    subject: rig_jobs::LedgerSubject,
    work: impl Future<Output = T>,
) -> T {
    LEDGER
        .scope(
            JobLedger {
                job_id: id.to_owned(),
                db: db.clone(),
                task_id: rig_jobs::ledger_task_id(id),
                subject,
            },
            rig_jobs::counting_backend_calls(work),
        )
        .await
}

/// A paid call of a job's whose record could not be written before it was
/// sent: it is not sent, so that no call goes out that its job would not
/// know of. The platform's own failure.
fn call_unrecorded() -> super::ApiError {
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": "The paid call could not be recorded before it was sent",
            "code": "rig_call_unrecorded"
        })),
    )
}

/// A paid call an earlier run of its job made already (answered, or lost
/// past `rig_jobs::PAID_RESENDS`): not sent again, so that the job never pays
/// twice for one. The platform's own failure.
fn resend_refused() -> super::ApiError {
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": "The paid call was made by an earlier run of the job and is not made again",
            "code": "rig_call_resend_refused"
        })),
    )
}

/// A paid call of a run its job was taken from (run again by another run):
/// nothing is sent for it.
fn superseded() -> super::ApiError {
    (
        axum::http::StatusCode::CONFLICT,
        axum::Json(json!({
            "error": "The job is run by another run now",
            "code": "turn_keyforms_superseded"
        })),
    )
}

/// A job whose owner is gone (a tenant deleted since its job was claimed):
/// nothing is run, nor paid for, for no one.
fn owner_gone() -> super::ApiError {
    (
        axum::http::StatusCode::GONE,
        axum::Json(json!({ "error": "The job's owner is gone", "code": "rig_job_owner_gone" })),
    )
}

/// A paid call of the job's, making `artefact` on `target`
/// (`<provider>/<model>`), run on its own task under `attribution`. It is
/// recorded first, and the record committed, before anything is sent
/// (`rig_jobs::call_sent`, with `estimate` for the ledger should no answer
/// come): a record that cannot be written sends nothing
/// (`rig_call_unrecorded`). Once sent, it is seen to its end, its record
/// settled (`answered` tells an answer from a failure) and its ledger row
/// written under its id, even when the job waiting for it is cancelled and
/// stops waiting. Outside a job's scope nothing is sent.
pub(super) async fn detached<T: Send + 'static>(
    attribution: AiLedgerAttribution,
    artefact: &str,
    target: &str,
    estimate: (i32, i32),
    answered: fn(&T) -> bool,
    call: impl Future<Output = T> + Send + 'static,
) -> ApiResult<Option<T>> {
    let Ok(ledger) = LEDGER.try_with(Clone::clone) else {
        return Err(super::internal_error(
            "a paid call outside its job's ledger scope",
        ));
    };
    let step = STEP
        .try_with(|(id, seq)| {
            with_job(id, |job| {
                job.steps.get(*seq).map(|step| step.row.name.clone())
            })
            .flatten()
        })
        .ok()
        .flatten()
        .unwrap_or_else(|| "job".to_owned());
    let Some(run) = with_job(&ledger.job_id, Job::run) else {
        return Err(owner_gone());
    };
    let call_id = match rig_jobs::call_sent(
        &ledger.db,
        &ledger.job_id,
        &run,
        &step,
        artefact,
        target,
        estimate,
    )
    .await
    {
        Ok(rig_jobs::CallRecorded::Sent(id)) => id,
        Ok(rig_jobs::CallRecorded::Superseded) => {
            tracing::warn!(job = %ledger.job_id, artefact, "a paid call of a run its job was taken from; not sent");
            return Err(superseded());
        }
        Ok(
            refused
            @ (rig_jobs::CallRecorded::AnsweredBefore | rig_jobs::CallRecorded::ResendsUsed),
        ) => {
            tracing::warn!(job = %ledger.job_id, artefact, ?refused, "a paid call earlier runs of its job already made; not sent again");
            return Err(resend_refused());
        }
        Err(error) => {
            tracing::warn!(%error, job = %ledger.job_id, artefact, "a paid call could not be recorded; not sent");
            return Err(call_unrecorded());
        }
    };
    // Counted here, for the step that sends it: the task it runs on is not the step's.
    rig_jobs::note_backend_call(rig_jobs::Backend::Image);
    let attribution = AiLedgerAttribution {
        call_id: Some(call_id.clone()),
        ..attribution
    };
    let db = ledger.db;
    let call = async move {
        // A panic in the call settles it too, as lost: its record never
        // stays `sent` behind a task that is gone, and its estimate is in
        // the ledger unless its answer is.
        let out = std::panic::AssertUnwindSafe(
            crate::services::ai_cost_ledger::with_ai_ledger_attribution(attribution, call),
        )
        .catch_unwind()
        .await
        .ok();
        settle(&db, &call_id, out.as_ref().map(answered)).await;
        out
    };
    Ok(tokio::spawn(call).await.ok().flatten())
}

/// Paid call `call_id` settled as `answered` says, or as lost when its
/// sender panicked (None: `rig_jobs::call_lost`), tried again once after a
/// pause; one still not written is settled from the ledger at the next
/// sweep (`rig_jobs::reconcile_calls`).
async fn settle(db: &DatabaseConnection, call_id: &str, answered: Option<bool>) {
    for wait in [Duration::ZERO, Duration::from_secs(2)] {
        tokio::time::sleep(wait).await;
        let settled = match answered {
            Some(answered) => rig_jobs::call_settled(db, call_id, answered).await,
            None => rig_jobs::call_lost(db, call_id).await,
        };
        match settled {
            Ok(()) => return,
            Err(error) => {
                tracing::warn!(%error, call = %call_id, "a paid call's answer could not be recorded")
            }
        }
    }
}

/// What was last written of a job.
#[derive(Default)]
struct Written {
    version: u64,
    renewed: Option<Instant>,
}

/// What the keeper found the job is to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Keep {
    Go,
    /// Cancelled, or its record is gone: it stops.
    Stop,
}

/// The lease renewed when anything changed or it is due, with the progress;
/// then changed steps written. A step that cannot be written is logged and
/// written again next time; it never holds back the lease.
async fn write(db: &DatabaseConnection, id: &str, written: &mut Written) -> Keep {
    let Some((version, progress, ending)) =
        with_job(id, |job| (job.version, job.progress(), job.ending))
    else {
        return Keep::Stop;
    };
    let changed = version != written.version;
    let due = written
        .renewed
        .is_none_or(|renewed| renewed.elapsed() >= RENEW_EVERY);
    let keep = if changed || due {
        renew(
            db,
            id,
            written,
            version,
            changed.then_some(&progress),
            ending,
        )
        .await
    } else {
        Keep::Go
    };
    let Some(writing) = with_job(id, |job| job.steps_writing.clone()) else {
        return keep;
    };
    let _writing = writing.lock().await;
    let steps = with_job(id, Job::unwritten_steps).unwrap_or_default();
    if !steps.is_empty() {
        let rows: Vec<_> = steps.iter().map(|(_, _, row)| row.clone()).collect();
        #[cfg(test)]
        tests::between_reading_and_writing(id, &rows).await;
        let Some(run) = with_job(id, Job::run) else {
            return keep;
        };
        match rig_jobs::save_steps(db, id, &run, &rows).await {
            Ok(()) => super::update_quietly(id, |job| {
                for (seq, at, _) in &steps {
                    if let Some(step) = job.steps.get_mut(*seq) {
                        step.written = *at;
                    }
                }
            }),
            Err(error) => {
                tracing::warn!(%error, job = %id, "turn keyforms steps could not be written; trying again")
            }
        }
    }
    keep
}

/// The lease renewed. Lost while the job still works (a sweep elsewhere took
/// it for interrupted), it is taken back when nothing took its place;
/// otherwise the job stops, so that it does not run beside the job that took
/// its place. While its end is being written the job only holds on.
async fn renew(
    db: &DatabaseConnection,
    id: &str,
    written: &mut Written,
    version: u64,
    progress: Option<&Value>,
    ending: bool,
) -> Keep {
    let Some(run) = with_job(id, Job::run) else {
        return Keep::Stop;
    };
    match rig_jobs::heartbeat(db, id, &run, progress).await {
        Ok(rig_jobs::Beat::Renewed { cancel_requested }) => {
            written.version = version;
            written.renewed = Some(Instant::now());
            if cancel_requested && !ending {
                Keep::Stop
            } else {
                Keep::Go
            }
        }
        Ok(rig_jobs::Beat::Lost) if ending => Keep::Go,
        // Read again: its work may have ended since this tick began, and a
        // job whose work is over is never taken back.
        Ok(rig_jobs::Beat::Lost) if with_job(id, |job| job.ending).unwrap_or(true) => Keep::Go,
        Ok(rig_jobs::Beat::Lost) => match rig_jobs::retake(db, id, &run, at_once()).await {
            Ok(true) => {
                tracing::warn!(job = %id, "turn keyforms lease was lost while the job ran; taken back");
                // Its steps were ended with it: written again as they stand.
                super::update_quietly(id, |job| {
                    for step in &mut job.steps {
                        step.written = 0;
                    }
                });
                written.renewed = None;
                Keep::Go
            }
            Ok(false) => {
                tracing::warn!(job = %id, "turn keyforms lease was lost and its place taken; stopping the job");
                Keep::Stop
            }
            Err(error) => {
                tracing::warn!(%error, job = %id, "turn keyforms lease could not be taken back");
                Keep::Go
            }
        },
        Ok(rig_jobs::Beat::Gone) if ending => Keep::Go,
        Ok(rig_jobs::Beat::Gone) => {
            tracing::warn!(job = %id, "turn keyforms job's record is gone; stopping it");
            Keep::Stop
        }
        Err(error) => {
            tracing::warn!(%error, job = %id, "turn keyforms lease could not be renewed");
            Keep::Go
        }
    }
}

/// The job's steps as they stand, written, after any write of the keeper's
/// still under way (`Job::steps_writing`).
pub(super) async fn write_steps(db: &DatabaseConnection, id: &str) -> Result<(), sea_orm::DbErr> {
    let Some(writing) = with_job(id, |job| job.steps_writing.clone()) else {
        return Ok(());
    };
    let _writing = writing.lock().await;
    let Some(steps) = with_job(id, Job::unwritten_steps) else {
        return Ok(());
    };
    let rows: Vec<_> = steps.into_iter().map(|(_, _, row)| row).collect();
    let Some(run) = with_job(id, Job::run) else {
        return Ok(());
    };
    rig_jobs::save_steps(db, id, &run, &rows).await
}

/// Keeps a job's record up while it runs and ends, on its own task, until
/// `done`: writes it (`write`) once a second, and tells the job to stop when
/// it is cancelled or its record is gone.
async fn keep(db: DatabaseConnection, id: String, mut done: tokio::sync::watch::Receiver<bool>) {
    let Some(cancel) = with_job(&id, |job| job.cancel.clone()) else {
        return;
    };
    let mut tick = tokio::time::interval(WRITE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut written = Written::default();
    let mut told = false;
    loop {
        tokio::select! {
            _ = done.changed() => return,
            _ = tick.tick() => {
                if write(&db, &id, &mut written).await == Keep::Stop && !told {
                    told = true;
                    cancel.notify_one();
                }
            }
        }
    }
}

/// Runs a claimed job's `work` to its end, or until it is cancelled, its
/// record kept up meanwhile by a keeper on its own task (`keep`); then ends
/// it (`finish`) with the lease still kept. Cancelled, the work is dropped
/// where it stands: what it was waiting on is let go. Past `JOB_DEADLINE` it
/// fails as timed out.
pub(super) async fn run_job(
    db: DatabaseConnection,
    id: String,
    work: impl Future<Output = ApiResult<Made>>,
    meta: ArchiveMeta,
) {
    run_job_within(db, id, work, meta, JOB_DEADLINE).await
}

/// How a job's run ended.
enum Ran {
    Made(Box<ApiResult<Made>>),
    Stopped,
    TimedOut,
}

pub(super) async fn run_job_within(
    db: DatabaseConnection,
    id: String,
    work: impl Future<Output = ApiResult<Made>>,
    meta: ArchiveMeta,
    deadline: Duration,
) {
    let Some((cancel, owner)) = with_job(&id, |job| (job.cancel.clone(), job.owner.clone())) else {
        return;
    };
    let holding = Holding::new(db.clone(), id.clone());
    let (done, watching) = tokio::sync::watch::channel(false);
    let keeper = tokio::spawn(keep(db.clone(), id.clone(), watching));
    // Its paid calls are written under someone: a tenant that is gone has
    // nothing run for it.
    let subject = match owner.ledger_subject(&db).await {
        Ok(Some(subject)) => Ok(subject),
        Ok(None) => Err(owner_gone()),
        Err(error) => Err(super::internal_error(error)),
    };
    let (job_id, ledger_db) = (id.clone(), db.clone());
    let work = async move {
        match subject {
            Ok(subject) => for_ledger(&ledger_db, &job_id, subject, work).await,
            Err(error) => Err(error),
        }
    };
    // A panic in the work ends the job as failed, as any failure does.
    let work = std::panic::AssertUnwindSafe(work).catch_unwind();
    let ran = tokio::select! {
        result = work => Ran::Made(Box::new(result.unwrap_or_else(|_| {
            tracing::error!(job = %id, "turn keyforms job's work panicked");
            Err(crashed())
        }))),
        () = cancel.notified() => Ran::Stopped,
        () = tokio::time::sleep(deadline) => Ran::TimedOut,
    };
    super::update_quietly(&id, |job| job.ending = true);
    match ran {
        Ran::Made(result) => finish(&db, &id, *result, meta).await,
        Ran::Stopped => super::cancelled(&db, &id).await,
        Ran::TimedOut => {
            tracing::warn!(job = %id, ?deadline, "turn keyforms job ran past its deadline");
            finish(&db, &id, Err(timed_out()), meta).await
        }
    }
    holding.end_reached();
    let _ = done.send(true);
    let _ = keeper.await;
}

/// A job held by this process (`rig_jobs::hold`) while it runs and ends. Let
/// go however its run ends; when it did not reach its end (a panic while it
/// ended, the run dropped), it is written failed, so that its place is free
/// rather than held by a record nobody keeps; unless it was let go as
/// interrupted first (the process stopping), which is its end.
pub(super) struct Holding {
    db: DatabaseConnection,
    id: String,
    /// The run it holds the job for: what is written of it is fenced by it.
    run: Option<rig_jobs::Run>,
    ended: bool,
}

impl Holding {
    pub(super) fn new(db: DatabaseConnection, id: String) -> Self {
        rig_jobs::hold(&id);
        let run = with_job(&id, Job::run);
        Self {
            db,
            id,
            run,
            ended: false,
        }
    }
}

impl Holding {
    /// The job's end was written (or given up on at the process's stop): let go only.
    pub(super) fn end_reached(mut self) {
        self.ended = true;
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        rig_jobs::let_go(&self.id);
        if self.ended {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (db, id) = (self.db.clone(), self.id.clone());
        let Some(run) = self.run.clone() else {
            return;
        };
        runtime.spawn(async move {
            // Let go as interrupted already (this process stopping, its jobs let
            // go at its exit; or a sweep): that is its end, nothing went wrong here.
            if let Ok(Some(job)) = rig_jobs::get(&db, &id).await
                && job.interrupted()
            {
                tracing::info!(job = %id, "turn keyforms job stopped after it was let go as interrupted");
                return;
            }
            tracing::error!(job = %id, "turn keyforms job stopped before its end was written");
            let (_, json) = crashed();
            let ending = rig_jobs::Ending::Failed {
                code: json["code"].as_str().map(str::to_owned),
                message: json["error"].as_str().map(str::to_owned),
                detail: json.0,
            };
            if let Err(error) = rig_jobs::finish(&db, &id, &run, ending, &json!({})).await {
                tracing::warn!(%error, job = %id, "turn keyforms job that stopped could not be written failed");
            }
        });
    }
}

/// The failure of a job that stopped on an internal error.
fn crashed() -> super::ApiError {
    (
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({
            "error": "The turn keys job stopped on an internal error",
            "code": "turn_keyforms_crashed"
        })),
    )
}

/// The failure of a job that ran past its deadline.
fn timed_out() -> super::ApiError {
    (
        axum::http::StatusCode::GATEWAY_TIMEOUT,
        axum::Json(json!({
            "error": "The turn keys job took too long",
            "code": "turn_keyforms_timed_out"
        })),
    )
}

/// A notifier for a job's cancel.
pub(super) fn cancel_notifier() -> Arc<Notify> {
    Arc::new(Notify::new())
}

#[cfg(test)]
#[path = "live_tests.rs"]
pub(super) mod tests;
