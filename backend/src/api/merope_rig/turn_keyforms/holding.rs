//! 本进程拿着一个任务的那段时间（`rig_jobs::hold`）：任务跑完、写完结束就放手；没写到结束就停了
//! （结束时 panic、整个跑被丢掉）的，记成失败，免得没人管的记录一直占着位置。

use sea_orm::DatabaseConnection;
use serde_json::json;

use super::Job;
use super::live::{crashed, with_job};
use crate::services::rig_jobs;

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
