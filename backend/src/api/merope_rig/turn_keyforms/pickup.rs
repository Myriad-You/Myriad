//! 页面不在时任务的去向：任务当初的选择，结果有没有被页面取走，失败有没有向页面报过。
//! 重新打开或刷新的页面据此接上调用方最近的那个任务——还在跑的，做完没被取走的，失败还没
//! 报过的。这些记在任务记录上（`services::rig_jobs`），进程重启后还在；结果和失败各只自动
//! 交给页面一次，刷新不会把同一份结果再预检一遍。做完的结果按任务记录从主人的存储里取：
//! 存了档的在存档里，不存档的在 `results` 里（留 `results::KEPT`），所以别的进程、重启后的
//! 进程也交得出；跑它的进程还留着的就从内存里取。两处都没有的（存不下来，或已经过了留的时间、
//! 被删了）不再交给页面，按 id 问它也和没有这个任务一样。
//! 跑它的进程不在了的任务放回去接着跑（`launch::resume`），接不上的才中断：按 id 问它的页面得到的是它中断了
//! （`turn_keyforms_interrupted`），和没有这个任务（`turn_keyforms_missing`）分开说；
//! 再开始一个时，已经做完的生图和拆层从缓存里取。

use serde::Serialize;

use super::*;
use crate::services::rig_jobs::{JobRow, State as JobState};

/// What a job was asked for: the choices that decide what it draws,
/// decomposes and fits, and what the asking page puts on its result. A page
/// picking the job up shows and uses these, not what its own boxes say.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Asked {
    /// The head's turn keyed. Says nothing of a kept job used again.
    head: bool,
    /// A standing figure's body keyed. Says nothing of a kept job used again.
    body: bool,
    /// The bust split once, no keys.
    plain: bool,
    /// The kept job used instead of drawing and decomposing anew.
    from_archive: Option<FromArchive>,
    #[serde(flatten)]
    beside: Beside,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct FromArchive {
    id: String,
    /// Fitted again; handed over as it was otherwise.
    refit: bool,
}

/// What the asking page makes beside a job and puts on its result: the
/// redrawn expressions, the gesture arms. The job makes neither; it keeps the
/// choice for a page picking it up. None: the page did not say. It rides in
/// the query of the request that starts a job, not in its body: the body is
/// what the job does, and a kept job used again has none.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Beside {
    expressions: Option<bool>,
    arms: Option<bool>,
}

impl Asked {
    /// What a started job does, as `start` reads its request: a bust split
    /// plain keys nothing, a bust has no body to key.
    pub(super) fn started(standing: bool, payload: &TurnKeyformsRequest, beside: Beside) -> Self {
        let plain = !standing && payload.plain;
        Self {
            head: payload.head && !plain,
            body: standing && payload.body,
            plain,
            from_archive: None,
            beside,
        }
    }

    /// A figure's keys as asked: its head's, its body's.
    pub(super) fn figure_keys(&self) -> FigureKeys {
        FigureKeys {
            head: self.head,
            body: self.body,
        }
    }

    /// The kept job used again, and whether it is fitted again.
    pub(super) fn kept_job(&self) -> Option<(&str, bool)> {
        self.from_archive
            .as_ref()
            .map(|kept| (kept.id.as_str(), kept.refit))
    }

    /// A kept job used again, fitted anew or as it was.
    pub(super) fn kept(archive_id: &str, refit: bool, beside: Beside) -> Self {
        Self {
            from_archive: Some(FromArchive {
                id: archive_id.to_owned(),
                refit,
            }),
            beside,
            ..Self::default()
        }
    }
}

/// One of the two files a finished job hands out.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Psd,
    Keys,
}

impl Part {
    /// The part as the job's record counts it delivered.
    fn name(self) -> &'static str {
        match self {
            Self::Psd => "psd",
            Self::Keys => "keys",
        }
    }
}

/// The failure of a job that was cancelled, as a page reads it.
pub(super) fn cancelled_error() -> Value {
    json!({ "error": "The turn keys job was cancelled", "code": "turn_keyforms_cancelled" })
}

/// A job's status as a page reads it. Done and failed come from the record's
/// state alone (cancelled reads failed); until the record has ended, the
/// stage is the last one the job reached before its end (`Job::shown`), so a
/// page never fetches a result whose end is still being written.
pub(super) fn job_status(job: &JobRow) -> Value {
    let progress = &job.progress;
    let (stage, error) = match job.state() {
        JobState::Cancelled => (json!("failed"), cancelled_error()),
        JobState::Succeeded => (json!("done"), Value::Null),
        JobState::Failed => (
            json!("failed"),
            job.error_detail
                .clone()
                .unwrap_or_else(|| json!({ "error": job.error_message, "code": job.error_code })),
        ),
        _ => (progress["stage"].clone(), Value::Null),
    };
    let seconds = (crate::clock::now() - job.created_at).num_seconds().max(0);
    json!({
        "jobId": job.id,
        "outfitId": job.input["outfitId"],
        "sourceMasterAssetId": job.input["sourceMasterAssetId"],
        "stage": stage,
        "phase": progress["phase"],
        "body": progress["body"],
        "done": progress["done"],
        "total": progress["total"],
        "seconds": seconds,
        "error": error,
        "archiveId": job.result_ref.as_deref().and_then(archive::of_result_ref),
        // Done with a result that was to be kept but could not be saved.
        "notKept": progress["notKept"].as_bool().unwrap_or(false),
        "cancelRequested": job.cancel_requested_at.is_some(),
        "asked": job.input["asked"],
    })
}

/// A finished job's two files: from this process, or from where its record
/// says they are kept in its owner's storage (its archive, or `results`).
/// None: neither has them.
pub(super) async fn result_of(job: &JobRow) -> Option<(axum::body::Bytes, axum::body::Bytes)> {
    if let Some(Some(files)) =
        live::with_job(&job.id, |live| live.psd.clone().zip(live.keyforms.clone()))
    {
        return Some(files);
    }
    let (baked, keyforms) = result_paths(job)?;
    let (baked, keyforms) = (
        tokio::fs::read(baked).await.ok()?,
        tokio::fs::read(keyforms).await.ok()?,
    );
    Some((baked.into(), keyforms.into()))
}

/// Where a finished job's record says its files are kept in its owner's
/// storage: its baked PSD and its keys, in its archive or in `results`.
pub(super) fn result_paths(job: &JobRow) -> Option<(std::path::PathBuf, std::path::PathBuf)> {
    let result_ref = job.result_ref.as_deref()?;
    let storage = job.owner()?.storage();
    match archive::of_result_ref(result_ref) {
        Some(archive_id) => archive::result_paths(&storage, archive_id),
        None => results::paths(&storage, results::of_result_ref(result_ref)?),
    }
}

/// Whether a finished job's result can still be had: this process has it,
/// or its owner's storage does where its record says.
pub(super) async fn result_available(job: &JobRow) -> bool {
    if live::with_job(&job.id, |live| {
        live.psd.is_some() && live.keyforms.is_some()
    })
    .unwrap_or(false)
    {
        return true;
    }
    let Some((baked, keyforms)) = result_paths(job) else {
        return false;
    };
    for file in [baked, keyforms] {
        if !tokio::fs::try_exists(file).await.unwrap_or(false) {
            return false;
        }
    }
    true
}

/// Whether a page opened now has something of this job to pick up: it
/// still runs, it is done with a file no page has fetched and still to be
/// had, or it ended without a result (failed, cancelled, or interrupted with
/// its process) and the user has not set that end aside (`dismiss`). A page
/// leaving is not the job's end; a result fetched once is not handed out a
/// second time, so that a reload does not preflight the same result again.
async fn awaits_a_page(job: &JobRow) -> bool {
    match job.state() {
        JobState::Succeeded => {
            !(job.delivered("psd") && job.delivered("keys")) && result_available(job).await
        }
        JobState::Failed | JobState::Cancelled => !job.delivered("failure"),
        JobState::Queued | JobState::Running => true,
    }
}

/// The caller's job, as a page asking by its id may have it: none when it
/// is another caller's or finished with a result that can no longer be had
/// (`turn_keyforms_missing`); interrupted, when the process running it went
/// away (`turn_keyforms_interrupted`): it is not run again.
async fn job_of(db: &DatabaseConnection, caller: &str, id: &str) -> ApiResult<JobRow> {
    let job = rig_jobs::get(db, id)
        .await
        .map_err(internal_error)?
        .filter(|job| job.caller == caller)
        .ok_or_else(served::missing_job)?;
    if job.interrupted() {
        return Err(served::interrupted_job());
    }
    if job.state() == JobState::Succeeded && !result_available(&job).await {
        return Err(served::missing_job());
    }
    Ok(job)
}

/// The status of the job a page opened now picks up, if any: the caller's
/// latest, when it awaits a page.
pub(super) async fn to_pick_up(db: &DatabaseConnection, caller: &str) -> ApiResult<Option<Value>> {
    let Some(job) = rig_jobs::latest(db, caller).await.map_err(internal_error)? else {
        return Ok(None);
    };
    Ok(awaits_a_page(&job).await.then(|| job_status(&job)))
}

/// A job's status for the page asking by its id. Reading how it ended does
/// not set that end aside: a page opened later shows it too, until the user
/// dismisses it (`dismiss`) or starts another.
pub(super) async fn status_for_its_page(
    db: &DatabaseConnection,
    caller: &str,
    id: &str,
) -> ApiResult<Value> {
    Ok(job_status(&job_of(db, caller, id).await?))
}

/// The end of the caller's job `id` without a result (failed, cancelled,
/// interrupted) set aside by the user: no page opened later picks it up.
/// One still running, or one that succeeded, is left as it is.
pub(super) async fn dismiss(db: &DatabaseConnection, caller: &str, id: &str) -> ApiResult<()> {
    let job = rig_jobs::get(db, id)
        .await
        .map_err(internal_error)?
        .filter(|job| job.caller == caller)
        .ok_or_else(served::missing_job)?;
    if matches!(job.state(), JobState::Failed | JobState::Cancelled) && !job.delivered("failure") {
        rig_jobs::deliver(db, id, "failure")
            .await
            .map_err(internal_error)?;
    }
    Ok(())
}

/// One of a finished job's files for the page asking by its id, counted as fetched.
pub(super) async fn fetched(
    db: &DatabaseConnection,
    caller: &str,
    id: &str,
    part: Part,
) -> ApiResult<axum::body::Bytes> {
    let job = job_of(db, caller, id).await?;
    if job.state() != JobState::Succeeded {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({
                "error": "The turn keys are not ready",
                "code": "turn_keyforms_not_ready"
            })),
        ));
    }
    let (psd, keys) = result_of(&job).await.ok_or_else(served::missing_job)?;
    rig_jobs::deliver(db, id, part.name())
        .await
        .map_err(internal_error)?;
    Ok(match part {
        Part::Psd => psd,
        Part::Keys => keys,
    })
}

#[cfg(test)]
#[path = "pickup_tests.rs"]
mod tests;
