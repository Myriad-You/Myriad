//! 本进程拿着一个任务的一次跑的那段时间（`rig_jobs::hold`）：跑完、写完结束就放手。没写到结束就
//! 停了（结束时 panic、整个跑被丢掉）的，记录上还是这一次跑在跑，就记成失败，免得没人管的记录
//! 一直占着位置；记录已经不是它在跑（进程要停时放回去等人接手、记成中断、被别的跑接走、已经
//! 结束）的，那就是它的结局，什么也不写。

use sea_orm::DatabaseConnection;
use serde_json::json;

use super::live::{ThisRun, crashed};
use crate::services::rig_jobs;

/// A run of a job held by this process (`rig_jobs::hold`) while it runs and
/// ends. Let go however the run ends; when it did not reach its end (a
/// panic while it ended, the run dropped) and its record is still this run's
/// running job, it is written failed, so that its place is free rather than
/// held by a record nobody keeps.
pub(super) struct Holding {
    db: DatabaseConnection,
    id: String,
    /// The run it holds the job for: what is written of it is fenced by it.
    run: rig_jobs::Run,
    /// Told when the run was aborted as lost (`lost::abort_lost_runs`).
    lost: std::sync::Arc<super::lost::Lost>,
    ended: bool,
}

impl Holding {
    pub(super) fn new(db: DatabaseConnection, this: &ThisRun) -> Self {
        rig_jobs::hold(&this.id, &this.run);
        Self {
            db,
            id: this.id.clone(),
            run: this.run.clone(),
            lost: this.lost.clone(),
            ended: false,
        }
    }

    /// The job's end was written (or given up on at the process's stop): let go only.
    pub(super) fn end_reached(mut self) {
        self.ended = true;
    }
}

impl Drop for Holding {
    fn drop(&mut self) {
        rig_jobs::let_go(&self.id, &self.run);
        // A run aborted as lost has nothing of the job's to write.
        if self.ended || self.lost.aborted() {
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let (db, id, run) = (self.db.clone(), self.id.clone(), self.run.clone());
        runtime.spawn(async move {
            let row = rig_jobs::get(&db, &id).await;
            if let Ok(Some(job)) = &row
                && !(job.state() == rig_jobs::State::Running
                    && job.attempts == run.epoch
                    && job.runner.as_deref() == Some(run.runner.as_str()))
            {
                tracing::info!(job = %id, state = job.state().as_str(), "turn keyforms run stopped after its job was let go from it");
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
