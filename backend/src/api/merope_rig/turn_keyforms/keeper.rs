//! 一次跑旁边的看守（`keep`）：每秒把变了的进度和步骤写进任务记录，每十秒续一次租约，顺带看
//! 有没有人要取消。它写的一切都以这一次跑（`ThisRun`，开跑时定下）为准，从不按任务 id 回头
//! 去读：任务被别的跑接走了，它写的什么都落不了地，这一次跑也就停下。

use std::time::{Duration, Instant};

use sea_orm::DatabaseConnection;
use serde_json::Value;

use super::Job;
use super::live::{ThisRun, at_once, with_job};
use crate::services::rig_jobs;

const WRITE_EVERY: Duration = Duration::from_secs(1);
const RENEW_EVERY: Duration = Duration::from_secs(10);

/// What was last written of a job.
#[derive(Default)]
pub(super) struct Written {
    version: u64,
    renewed: Option<Instant>,
}

/// What the keeper found the job is to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Keep {
    Go,
    /// Cancelled, its record is gone, or it is not this run's any more: it stops.
    Stop,
}

/// The lease renewed when anything changed or it is due, with the progress;
/// then changed steps written. A step that cannot be written is logged and
/// written again next time; it never holds back the lease.
async fn write(db: &DatabaseConnection, this: &ThisRun, written: &mut Written) -> Keep {
    let id = this.id.as_str();
    let Some((version, progress, ending)) =
        with_job(id, |job| (job.version, job.progress(), job.ending))
    else {
        // A run still writing its end keeps its lease whatever this process
        // tracks: its result is not to be given up and made again.
        if this.ending.load(std::sync::atomic::Ordering::Acquire) {
            let due = written
                .renewed
                .is_none_or(|renewed| renewed.elapsed() >= RENEW_EVERY);
            return if due {
                renew(db, this, written, written.version, None, true).await
            } else {
                Keep::Go
            };
        }
        return Keep::Stop;
    };
    let changed = version != written.version;
    let due = written
        .renewed
        .is_none_or(|renewed| renewed.elapsed() >= RENEW_EVERY);
    let keep = if changed || due {
        renew(
            db,
            this,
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
        super::live::tests::between_reading_and_writing(id, &rows).await;
        match rig_jobs::save_steps(db, id, &this.run, &rows).await {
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
/// it for interrupted, or put it back to be run again), it is taken back
/// when nothing took its place; otherwise the job stops, so that it does not
/// run beside the job that took its place. While its end is being written
/// the job only holds on.
pub(super) async fn renew(
    db: &DatabaseConnection,
    this: &ThisRun,
    written: &mut Written,
    version: u64,
    progress: Option<&Value>,
    ending: bool,
) -> Keep {
    let id = this.id.as_str();
    match rig_jobs::heartbeat(db, id, &this.run, progress).await {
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
        Ok(rig_jobs::Beat::Lost) => match rig_jobs::retake(db, id, &this.run, at_once()).await {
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

/// The run's steps as they stand, written, after any write of the keeper's
/// still under way (`Job::steps_writing`).
pub(super) async fn write_steps(
    db: &DatabaseConnection,
    this: &ThisRun,
) -> Result<(), sea_orm::DbErr> {
    let id = this.id.as_str();
    let Some(writing) = with_job(id, |job| job.steps_writing.clone()) else {
        return Ok(());
    };
    let _writing = writing.lock().await;
    let Some(steps) = with_job(id, Job::unwritten_steps) else {
        return Ok(());
    };
    let rows: Vec<_> = steps.into_iter().map(|(_, _, row)| row).collect();
    rig_jobs::save_steps(db, id, &this.run, &rows).await
}

/// Keeps a run's record up while it runs and ends, on its own task (in the
/// run's scope), until `done`: writes it (`write`) once a second, and tells
/// the run to stop when it is cancelled, its record is gone or the job is
/// not this run's any more.
pub(super) async fn keep(
    db: DatabaseConnection,
    this: ThisRun,
    mut done: tokio::sync::watch::Receiver<bool>,
) {
    let cancel = this.cancel.clone();
    let mut tick = tokio::time::interval(WRITE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut written = Written::default();
    let mut told = false;
    loop {
        tokio::select! {
            _ = done.changed() => return,
            _ = tick.tick() => {
                let keep = write(&db, &this, &mut written).await;
                this.lost.kept();
                if keep == Keep::Stop && !told {
                    told = true;
                    cancel.notify_one();
                }
            }
        }
    }
}
