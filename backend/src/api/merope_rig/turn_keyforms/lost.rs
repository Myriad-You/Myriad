//! 本进程还在跑、却已经把任务丢了的那次跑（`abort_lost_runs`）：别的尝试在跑它，或它早已不是这次跑的，
//! 或租约很久没续、看守也卡住了——就地中止，放手，让任务能再被接手。

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use sea_orm::DatabaseConnection;
use tokio::sync::Notify;

use super::live::ThisRun;
use crate::services::rig_jobs;

/// A run told it has lost its job for good: it is aborted where it stands.
#[derive(Default)]
pub(super) struct Lost {
    told: Notify,
    aborted: std::sync::atomic::AtomicBool,
    /// When the run's keeper last came back from a write: one that has not
    /// for `LOST_AFTER` is hung.
    kept: Mutex<Option<Instant>>,
}

impl Lost {
    /// The run's keeper came back from a write.
    pub(super) fn kept(&self) {
        *self
            .kept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
    }

    /// Whether the run's keeper came back from a write within `LOST_AFTER`.
    fn keeping(&self) -> bool {
        self.kept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some_and(|at| at.elapsed() < LOST_AFTER)
    }

    /// Whether the run was aborted as lost: its holding then writes nothing.
    pub(super) fn aborted(&self) -> bool {
        self.aborted.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// The runs this process has under way, by job and attempt, so that one
/// that lost its job for good is aborted (`abort_lost_runs`).
static UNDER_WAY: LazyLock<Mutex<HashMap<(String, i32), ThisRun>>> =
    LazyLock::new(Default::default);

/// How long a run of this process's may go on after its job stopped being
/// its (put back, or ended) or its lease was last renewed, before it is
/// taken as lost for good: well past a lease and a database that is out of
/// reach for a while.
const LOST_AFTER: Duration = Duration::from_secs(4 * rig_jobs::LEASE.as_secs());

/// This process's runs under way that have lost their jobs for good, as
/// their records say (`rig_jobs::run_lost`): another attempt runs the job,
/// or the job stopped being theirs longer than `LOST_AFTER` ago. One whose
/// record still names it but whose lease went unrenewed that long is renewed
/// here first, while its keeper still comes back from its writes (it may
/// only not have reached the database again yet, after an outage), and is
/// lost only when that renewal is refused, or when its keeper is hung. Each
/// lost run is aborted where it stands: its work, its end and its keeper are
/// dropped. A paid call it had handed to its provider already is seen to
/// its end and settled; one still being recorded is not sent, its record
/// withdrawn (`live::detached`); nothing more is made. A result it was
/// writing is written to its end and left for the sweeps to settle
/// (`archive::settle_unrecorded`, `results::prune`). Its hold is let go, so
/// that the job can be taken up again. How many.
pub(super) async fn abort_lost_runs(db: &DatabaseConnection) -> usize {
    let runs: Vec<ThisRun> = UNDER_WAY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect();
    let mut aborted = 0;
    for this in runs {
        let lost = match rig_jobs::run_lost(db, &this.id, &this.run, LOST_AFTER).await {
            Ok(rig_jobs::RunLost::No) => false,
            Ok(rig_jobs::RunLost::ForGood) => true,
            // Its record still names it: renewed here first (its keeper may
            // only not have reached the database again yet), and lost only
            // when that is refused.
            Ok(rig_jobs::RunLost::Unrenewed) if !this.lost.keeping() => true,
            Ok(rig_jobs::RunLost::Unrenewed) => {
                match rig_jobs::heartbeat(db, &this.id, &this.run, None).await {
                    Ok(rig_jobs::Beat::Renewed { .. }) => false,
                    Ok(rig_jobs::Beat::Lost | rig_jobs::Beat::Gone) => true,
                    Err(error) => {
                        tracing::warn!(%error, job = %this.id, "a turn keyforms run's lease could not be renewed before it was taken as lost");
                        false
                    }
                }
            }
            Err(error) => {
                tracing::warn!(%error, job = %this.id, "whether a turn keyforms run lost its job could not be read");
                false
            }
        };
        if lost {
            tracing::warn!(job = %this.id, attempt = this.run.epoch, "turn keyforms run lost its job for good; aborted");
            this.lost
                .aborted
                .store(true, std::sync::atomic::Ordering::Release);
            this.lost.told.notify_one();
            aborted += 1;
        }
    }
    aborted
}

impl Lost {
    /// Told the run lost its job for good.
    pub(super) async fn told(&self) {
        self.told.notified().await
    }
}

/// A run counted under way (`UNDER_WAY`) until this is dropped, however the
/// run's task ends: one that unwinds is never left to be looked up forever.
pub(super) struct UnderWay((String, i32));

impl UnderWay {
    pub(super) fn new(this: &ThisRun) -> Self {
        let key = (this.id.clone(), this.run.epoch);
        UNDER_WAY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(key.clone(), this.clone());
        Self(key)
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        UNDER_WAY
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.0);
    }
}

/// Run `epoch` of job `id`, while it is under way here.
#[cfg(test)]
pub(super) fn under_way(id: &str, epoch: i32) -> Option<ThisRun> {
    UNDER_WAY
        .lock()
        .unwrap()
        .get(&(id.to_owned(), epoch))
        .cloned()
}

#[cfg(test)]
impl Lost {
    /// The run's keeper taken as not having come back for twice `LOST_AFTER`.
    pub(super) fn keeper_hung(&self) {
        *self.kept.lock().unwrap() = Instant::now().checked_sub(LOST_AFTER * 2);
    }
}
