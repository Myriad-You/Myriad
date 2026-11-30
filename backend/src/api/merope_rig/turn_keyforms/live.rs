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
//! 本进程不会把自己还在跑的任务记成中断，也不会在还拿着它的一次跑时再接手它。租约丢了（数据库
//! 有一阵连不上，别的进程把任务记成中断或放回去）时，没有别的跑顶替它、它的主人也还有位置，就
//! 把租约拿回来接着跑；否则让这一路停下，免得和顶替它的那个一起花钱。任务的记录没了（账号被删）
//! 时任务停下。任务从开始算最多跑 `JOB_DEADLINE`，过了就记成超时失败，不让卡住的任务一直占着
//! 位置；接着跑的那次时间不够，是中断和等人接手耽误的，记成中断（平台的失败）。
//!
//! 每一次跑在开跑时定下它是谁（`ThisRun`：任务、本进程、第几次），整个跑都在这个范围里
//! （`RUN`）：续租、写步骤、记付费调用、写结束都以它为准，从不按任务 id 回头去读；本进程记的
//! 任务若已换成同一任务的另一次跑，这一次跑读不到也改不了它。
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

use super::ending::Ended;
pub(super) use super::holding::Holding;
pub(super) use super::keeper::write_steps;
use super::{ApiResult, ArchiveMeta, Holds, Job, Made, finish};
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
    pub(super) written: u64,
}

tokio::task_local! {
    /// The run of a job this future works for, and its keeper.
    static RUN: ThisRun;
    /// The step running in this future: its job and its place among the job's steps.
    static STEP: (String, usize);
    /// The job this future works for: what its paid calls are recorded in
    /// and written under (`for_ledger`).
    static LEDGER: JobLedger;
}

/// The site's settings as their keeper has them, read anew by whatever
/// takes up jobs waiting for a place (`launch::take_up_waiting`).
pub(crate) type Settings = Arc<tokio::sync::RwLock<crate::config::DynamicConfig>>;

/// One run of a job by this process, as it was when the run started: the
/// job, the run (`rig_jobs::Run`: what it writes is fenced by), whose the
/// job is, what its result must hold, and how it is told to stop. Passed
/// down the run, never read again from the job's id.
#[derive(Clone)]
pub(super) struct ThisRun {
    pub id: String,
    pub run: rig_jobs::Run,
    pub owner: rig_jobs::Owner,
    pub holds: Holds,
    pub cancel: Arc<Notify>,
    /// Set once its work is over and its end is being written.
    pub ending: Arc<std::sync::atomic::AtomicBool>,
    /// Told when the run has lost its job for good (`abort_lost_runs`).
    pub lost: Arc<super::lost::Lost>,
    /// What a run taken up from its job's record keeps to, as the job was
    /// claimed (`pinned`): None for a run begun at its claim, which is this
    /// build's.
    pub pinned: Option<Arc<Pinned>>,
    /// The site's settings the run was started under: at its end, when its
    /// place is free, the jobs waiting for one are taken up with them
    /// (`launch::take_up_soon`). None: that is left to the resumer's tick.
    pub settings: Option<Settings>,
}

/// What a job was claimed to make its cache keys and drawings with, kept in
/// its record (`launch::RunSpec`) and kept to by every run taken up from it
/// (after it waited for a place, or again after a run of it), so that a
/// deploy changing them meanwhile neither misses the cache nor draws again
/// what was paid for under the old ones.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pinned {
    pub cache_version: String,
    pub prompts: [String; 4],
    pub body: super::body_turn::BodyPins,
}

/// What the run this future works for keeps to (`ThisRun::pinned`).
pub(super) fn pinned() -> Option<Arc<Pinned>> {
    RUN.try_with(|this| this.pinned.clone()).ok().flatten()
}

/// A task aborted when this is dropped: a run's keeper, gone with its run.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl ThisRun {
    /// The run this process has just set up for job `id` (`track`).
    pub(super) fn of(id: &str) -> Option<Self> {
        with_job(id, |job| Self {
            id: job.id.clone(),
            run: rig_jobs::Run::here(job.epoch),
            owner: job.owner.clone(),
            holds: job.holds,
            cancel: job.cancel.clone(),
            ending: Default::default(),
            lost: Default::default(),
            pinned: None,
            settings: None,
        })
    }
}

/// Whether `job` is the run this future works for, or this future works for
/// no run of its job: only then is it read or changed from here.
pub(super) fn is_this_runs(job: &Job) -> bool {
    RUN.try_with(|this| this.id != job.id || this.run.epoch == job.epoch)
        .unwrap_or(true)
}

/// What a job's paid calls are recorded in and written under: its id (their
/// record, `rig_job_calls`), the run sending them, the database it is kept
/// in, its ledger task id and whom they are paid under.
#[derive(Clone)]
struct JobLedger {
    job_id: String,
    run: rig_jobs::Run,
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

    /// Steps changed since they were written, with the version each is at.
    pub(super) fn unwritten_steps(&self) -> Vec<(usize, u64, rig_jobs::StepRow)> {
        self.steps
            .iter()
            .enumerate()
            .filter(|(_, step)| step.version != step.written)
            .map(|(seq, step)| (seq, step.version, step.row.clone()))
            .collect()
    }
}

/// `read` of the job, when this process runs it (and, in a run's scope,
/// when it is that run: `is_this_runs`).
pub(super) fn with_job<T>(id: &str, read: impl FnOnce(&Job) -> T) -> Option<T> {
    let jobs = JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    jobs.get(id).filter(|job| is_this_runs(job)).map(read)
}

/// A job this process has just claimed, tracked from now; the jobs that
/// ended before it are let go, but for those whose run still holds them
/// (writing its end).
pub(super) fn track(job: Job) {
    let mut jobs = JOBS.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    jobs.retain(|_, job| !job.ended() || rig_jobs::holds_run(&job.id, job.epoch));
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

/// `work` run in `this` run's scope (`RUN`), as all of a run is.
pub(super) fn in_scope<F: Future>(this: ThisRun, work: F) -> impl Future<Output = F::Output> {
    RUN.scope(this, work)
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
/// under (`Owner::ledger_subject`), its calls recorded in `db` as `run`'s.
pub(super) async fn for_ledger<T>(
    db: &DatabaseConnection,
    id: &str,
    run: rig_jobs::Run,
    subject: rig_jobs::LedgerSubject,
    work: impl Future<Output = T>,
) -> T {
    LEDGER
        .scope(
            JobLedger {
                job_id: id.to_owned(),
                run,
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

/// A paid call an earlier run of its job made already: answered (an answered
/// call is never sent again), or sent and its answer lost more often than
/// `rig_jobs::PAID_RESENDS` allows (one whose answer was lost may be sent
/// once more, and so may be paid twice). Not sent. The platform's own failure.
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
    // Recorded and, once recorded, sent on a task of its own: a call is never
    // recorded as sent and then left unsent, nor sent unrecorded. The run
    // being dropped (cancelled, or aborted as lost) before the call is
    // handed on stops it: nothing is recorded, or its record is withdrawn.
    // A call handed on before is seen to its end.
    let (recorded_tx, recorded_rx) = tokio::sync::oneshot::channel();
    let (job_id, run, artefact_owned, target_owned) = (
        ledger.job_id.clone(),
        ledger.run.clone(),
        artefact.to_owned(),
        target.to_owned(),
    );
    let db = ledger.db;
    // Set when this future is dropped (its run cancelled, or aborted as
    // lost): from then on its task records nothing more and sends nothing,
    // up to the moment the call is handed to its provider.
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _waiting = Waiting(gone.clone());
    let sending = tokio::spawn(async move {
        #[cfg(test)]
        let ended = artefact_owned.clone();
        let out = async move {
            let dropped = || gone.load(std::sync::atomic::Ordering::Acquire);
            #[cfg(test)]
            tests::held_at("recording", &artefact_owned).await;
            if dropped() {
                let _ = recorded_tx.send(Err(sea_orm::DbErr::Custom("its run was dropped".into())));
                return None;
            }
            let recorded = rig_jobs::call_sent(
                &db,
                &job_id,
                &run,
                &step,
                &artefact_owned,
                &target_owned,
                estimate,
            )
            .await;
            let call_id = match recorded {
                Ok(rig_jobs::CallRecorded::Sent(id)) => id,
                other => {
                    let _ = recorded_tx.send(other);
                    return None;
                }
            };
            #[cfg(test)]
            tests::held_at("sending", &artefact_owned).await;
            // Its run gone while it was recorded: its record withdrawn, nothing sent.
            if dropped() {
                if let Err(error) = rig_jobs::call_withdrawn(&db, &call_id).await {
                    // Left `sent`, it is taken as lost, and settled, at a
                    // later sweep (`rig_jobs::reconcile_calls`).
                    tracing::warn!(%error, call = %call_id, "a paid call never sent could not be withdrawn");
                }
                let _ = recorded_tx.send(Err(sea_orm::DbErr::Custom("its run was dropped".into())));
                return None;
            }
            let _ = recorded_tx.send(Ok(rig_jobs::CallRecorded::Sent(call_id.clone())));
            let attribution = AiLedgerAttribution {
                call_id: Some(call_id.clone()),
                ..attribution
            };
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
        }
        .await;
        #[cfg(test)]
        tests::call_task_ended(&ended);
        out
    });
    match recorded_rx.await {
        Ok(Ok(rig_jobs::CallRecorded::Sent(_))) => {}
        Ok(Ok(rig_jobs::CallRecorded::Superseded)) => {
            tracing::warn!(job = %ledger.job_id, artefact, "a paid call of a run its job was taken from; not sent");
            return Err(superseded());
        }
        Ok(Ok(
            refused
            @ (rig_jobs::CallRecorded::AnsweredBefore | rig_jobs::CallRecorded::ResendsUsed),
        )) => {
            tracing::warn!(job = %ledger.job_id, artefact, ?refused, "a paid call earlier runs of its job already made; not sent again");
            return Err(resend_refused());
        }
        Ok(Err(error)) => {
            tracing::warn!(%error, job = %ledger.job_id, artefact, "a paid call could not be recorded; not sent");
            return Err(call_unrecorded());
        }
        // The task ended before telling: it panicked while recording.
        Err(_) => return Err(call_unrecorded()),
    }
    // Counted here, for the step that sends it: the task it runs on is not the step's.
    rig_jobs::note_backend_call(rig_jobs::Backend::Image);
    Ok(sending.await.ok().flatten())
}

/// Set when the future of a paid call is dropped before its call is handed on.
struct Waiting(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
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

/// Runs the job this process has just claimed (`track`) as its run
/// (`ThisRun::of`, read once, here): `run_job_within`, within `JOB_DEADLINE`.
pub(super) async fn run_job(
    db: DatabaseConnection,
    id: String,
    work: impl Future<Output = ApiResult<Made>>,
    meta: ArchiveMeta,
) {
    let Some(this) = ThisRun::of(&id) else {
        return;
    };
    run_job_within(db, this, work, meta, JOB_DEADLINE).await
}

/// How a job's run ended.
enum Ran {
    Made(Box<ApiResult<Made>>),
    Stopped,
    TimedOut,
}

/// Runs `this` run of a job's `work` to its end, or until it is cancelled,
/// all of it in the run's scope (`RUN`), its record kept up meanwhile by a
/// keeper on its own task (`keeper::keep`); then ends it (`finish`) with the
/// lease still kept. Cancelled, the work is dropped where it stands: what it
/// was waiting on is let go. Past `deadline` it fails as timed out: a job's
/// first run has its whole time, whether or not it waited for a place
/// first; a run taken up again (`launch::resume`), whose time is what its
/// interruption and the wait for it left, fails as interrupted instead, the
/// platform's own failure, and one left no time at all does not start its
/// work. Its end written, the jobs waiting for a place are looked for
/// (`launch::take_up_soon`, when the run has the site's settings).
pub(super) async fn run_job_within(
    db: DatabaseConnection,
    this: ThisRun,
    work: impl Future<Output = ApiResult<Made>>,
    meta: ArchiveMeta,
    deadline: Duration,
) {
    let _under_way = super::lost::UnderWay::new(&this);
    let lost = this.lost.clone();
    // Aborted as lost, the run is dropped where it stands: its holding lets
    // the job go, writing nothing.
    tokio::select! {
        () = in_scope(this.clone(), run_within(db, this, work, meta, deadline)) => {}
        () = lost.told() => {}
    }
}

async fn run_within(
    db: DatabaseConnection,
    this: ThisRun,
    work: impl Future<Output = ApiResult<Made>>,
    meta: ArchiveMeta,
    deadline: Duration,
) {
    let id = this.id.clone();
    let holding = Holding::new(db.clone(), &this);
    let (done, watching) = tokio::sync::watch::channel(false);
    let mut keeper = AbortOnDrop(tokio::spawn(RUN.scope(
        this.clone(),
        super::keeper::keep(db.clone(), this.clone(), watching),
    )));
    // Its paid calls are written under someone: a tenant that is gone has
    // nothing run for it.
    let subject = match this.owner.ledger_subject(&db).await {
        Ok(Some(subject)) => Ok(subject),
        Ok(None) => Err(owner_gone()),
        Err(error) => Err(super::internal_error(error)),
    };
    let (job_id, ledger_db, run) = (id.clone(), db.clone(), this.run.clone());
    let work = async move {
        match subject {
            Ok(subject) => for_ledger(&ledger_db, &job_id, run, subject, work).await,
            Err(error) => Err(error),
        }
    };
    // A panic in the work ends the job as failed, as any failure does.
    let work = std::panic::AssertUnwindSafe(work).catch_unwind();
    let resumed = this.run.epoch > 1;
    let ran = if deadline.is_zero() {
        Ran::TimedOut
    } else {
        tokio::select! {
            result = work => Ran::Made(Box::new(result.unwrap_or_else(|_| {
                tracing::error!(job = %id, "turn keyforms job's work panicked");
                Err(crashed())
            }))),
            () = this.cancel.notified() => Ran::Stopped,
            () = tokio::time::sleep(deadline) => Ran::TimedOut,
        }
    };
    this.ending
        .store(true, std::sync::atomic::Ordering::Release);
    super::update_quietly(&id, |job| job.ending = true);
    let ended = match ran {
        Ran::Made(result) => finish(&db, &this, *result, meta).await,
        Ran::Stopped => super::cancelled(&db, &this).await,
        Ran::TimedOut if resumed => {
            tracing::warn!(job = %id, ?deadline, "turn keyforms job taken up again ran out of what its interruption left of its time");
            finish(&db, &this, Err(out_of_time_after_interruption()), meta).await
        }
        Ran::TimedOut => {
            tracing::warn!(job = %id, ?deadline, "turn keyforms job ran past its deadline");
            finish(&db, &this, Err(timed_out()), meta).await
        }
    };
    holding.end_reached();
    // Its end written, its place is free: the jobs waiting for one are
    // looked for now. A run whose job was taken from it freed none.
    if let (Some(settings), Ended::AsGiven | Ended::Otherwise) = (&this.settings, ended) {
        super::launch::take_up_soon(&db, settings);
    }
    let _ = done.send(true);
    let _ = (&mut keeper.0).await;
}

/// The failure of a job that stopped on an internal error.
pub(super) fn crashed() -> super::ApiError {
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

/// The failure of a run taken up again that ran out of the time its job's
/// interruption, and the wait for it to be taken up, left it: interrupted,
/// the platform's own failure, not the caller's timeout.
fn out_of_time_after_interruption() -> super::ApiError {
    (
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(json!({
            "error": "The turn keys job ran out of time after the process running it went away",
            "code": rig_jobs::INTERRUPTED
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
