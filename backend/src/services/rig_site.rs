//! Where one process stands to the site's rig jobs (`RigSite`): the site's
//! settings and database as it has them, whether rig jobs run in it, whether
//! it takes any up now, and its one look at the jobs waiting for a place. A
//! process builds one as it starts, from its role and what its deployment
//! declares (`runtime_role::RigJobs`), and hands it to its router's state
//! and its timers; a test builds its own. Nothing of it is the process's
//! alone, so two of them in one process (a test's web side and its worker
//! side) each keep to their own.
//!
//! A process that reads the site's settings again on a timer of its own (a
//! rig worker) says here whether its last read went through
//! (`settings_read`): while it did not, the jobs it runs go on and it takes
//! no other up (`takes_up`), so that none starts on settings that may be
//! stale.
//!
//! The look is asked for by whatever may have made a job due a place (a run
//! ended here, a job was claimed waiting, a timer) and never run twice at
//! once for one `RigSite`: asking while one is under way marks it, and the
//! one under way looks once more before it stops (`looks`). So however many
//! ask, the passes are one after another, and none asked for is lost.

use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};

use sea_orm::DatabaseConnection;
use tokio::sync::RwLock as TokioRwLock;

use crate::config::DynamicConfig;

/// One process's standing to the site's rig jobs.
#[derive(Clone)]
pub struct RigSite {
    /// The slot its process (or its test) keeps its database connection in:
    /// read anew by each look, so a reconnect is followed.
    db: Arc<RwLock<Option<DatabaseConnection>>>,
    /// The site's settings as their keeper has them, read anew for each job
    /// taken up.
    settings: Arc<TokioRwLock<DynamicConfig>>,
    /// Whether rig jobs run in this process: false, it claims them waiting
    /// and takes none up, for a rig worker to run.
    runs_jobs: bool,
    /// Whether the settings were read at their keeper's last refresh
    /// (`settings_read`). True where nothing says otherwise.
    fresh: Arc<AtomicBool>,
    look: Arc<Look>,
}

/// One `RigSite`'s look at the waiting jobs: whether one was asked for
/// since the last began, and whether one is under way.
#[derive(Default)]
struct Look {
    asked: AtomicBool,
    under_way: AtomicBool,
}

/// A look under way, until this is dropped: however its pass ends (done,
/// panicked, its task dropped), the next one asked for can begin.
pub struct Looking(Arc<Look>);

impl Drop for Looking {
    fn drop(&mut self) {
        self.0.under_way.store(false, Ordering::SeqCst);
    }
}

impl RigSite {
    pub fn new(
        db: Arc<RwLock<Option<DatabaseConnection>>>,
        settings: Arc<TokioRwLock<DynamicConfig>>,
        runs_jobs: bool,
    ) -> Self {
        Self {
            db,
            settings,
            runs_jobs,
            fresh: Arc::new(AtomicBool::new(true)),
            look: Arc::default(),
        }
    }

    /// The process's own: its database slot and its settings
    /// (`process_db`, `GLOBAL_DYNAMIC_CONFIG`).
    pub fn of_process(runs_jobs: bool) -> Self {
        Self::new(
            crate::services::process_db::shared_database_slot(),
            crate::GLOBAL_DYNAMIC_CONFIG.clone(),
            runs_jobs,
        )
    }

    /// A site of a test's own over `db` and `config`.
    #[cfg(test)]
    pub fn alone(db: &DatabaseConnection, config: DynamicConfig, runs_jobs: bool) -> Self {
        Self::new(
            Arc::new(RwLock::new(Some(db.clone()))),
            Arc::new(TokioRwLock::new(config)),
            runs_jobs,
        )
    }

    /// Whether rig jobs run in this process.
    pub fn runs_jobs(&self) -> bool {
        self.runs_jobs
    }

    pub fn settings(&self) -> &Arc<TokioRwLock<DynamicConfig>> {
        &self.settings
    }

    /// Told by what keeps the settings fresh after each read of them:
    /// whether it went through.
    pub fn settings_read(&self, read: bool) {
        self.fresh.store(read, Ordering::Release);
    }

    /// Whether the settings were read at their keeper's last refresh.
    pub fn settings_fresh(&self) -> bool {
        self.fresh.load(Ordering::Acquire)
    }

    /// Whether this process takes waiting jobs up now: rig jobs run in it,
    /// and its settings were read at their last refresh.
    pub fn takes_up(&self) -> bool {
        self.runs_jobs && self.settings_fresh()
    }

    /// The database as its slot has it now; None while it has none.
    pub fn database(&self) -> Option<DatabaseConnection> {
        self.db
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// A look asked for. The look to run when none is under way; None when
    /// one is, which looks once more for this asking before it stops.
    pub fn ask(&self) -> Option<Looking> {
        self.look.asked.store(true, Ordering::SeqCst);
        self.begin()
    }

    /// The look to run when none is under way; None when one is. For `ask`
    /// and `looks` only: a look runs a pass only for what was asked
    /// (`looks`), so whatever wants one asks.
    fn begin(&self) -> Option<Looking> {
        (!self.look.under_way.swap(true, Ordering::SeqCst)).then(|| Looking(self.look.clone()))
    }

    /// Runs `pass` as `looking` for as long as a look is asked for: once
    /// for all that was asked before each pass began, and again for what
    /// was asked while it ran, until nothing more is. What the passes
    /// returned, added up.
    pub async fn looks<F, Fut>(&self, looking: Looking, mut pass: F) -> usize
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = usize>,
    {
        let mut looking = looking;
        let mut found = 0;
        loop {
            while self.look.asked.swap(false, Ordering::SeqCst) {
                found += pass().await;
            }
            // Let go first, then looked at again: one asking in between
            // either sees none under way and begins its own, or is seen here.
            drop(looking);
            if !self.look.asked.load(Ordering::SeqCst) {
                return found;
            }
            match self.begin() {
                Some(again) => looking = again,
                None => return found,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn site() -> RigSite {
        RigSite::new(Arc::default(), Arc::default(), true)
    }

    #[tokio::test]
    async fn many_askings_while_a_look_runs_are_one_more_pass_and_none_is_lost() {
        let site = site();
        let passes = Arc::new(AtomicUsize::new(0));
        let (begun, mut begins) = tokio::sync::mpsc::unbounded_channel::<()>();
        let go = Arc::new(tokio::sync::Notify::new());
        let looking = site.ask().expect("none under way");
        let running = {
            let (site, passes, go) = (site.clone(), passes.clone(), go.clone());
            tokio::spawn(async move {
                site.looks(looking, || {
                    let (passes, go, begun) = (passes.clone(), go.clone(), begun.clone());
                    async move {
                        passes.fetch_add(1, Ordering::SeqCst);
                        let _ = begun.send(());
                        go.notified().await;
                        1
                    }
                })
                .await
            })
        };
        // The first pass is under way: a hundred more askings begin none.
        begins.recv().await.unwrap();
        for _ in 0..100 {
            assert!(site.ask().is_none(), "one is under way");
        }
        assert_eq!(passes.load(Ordering::SeqCst), 1);
        // It ends: all that was asked meanwhile is one more pass.
        go.notify_one();
        begins.recv().await.unwrap();
        assert_eq!(passes.load(Ordering::SeqCst), 2);
        // Nothing more asked: that pass is the last, and the next asking
        // begins a look of its own.
        go.notify_one();
        assert_eq!(running.await.unwrap(), 2);
        assert_eq!(passes.load(Ordering::SeqCst), 2);
        assert!(site.ask().is_some(), "none under way");
    }

    #[tokio::test]
    async fn a_look_that_panics_or_is_dropped_keeps_no_later_one_from_beginning() {
        let site = site();
        let looking = site.ask().expect("none under way");
        let panicked = {
            let site = site.clone();
            tokio::spawn(async move {
                site.looks(looking, || async { panic!("a pass that panics") })
                    .await
            })
        };
        assert!(panicked.await.is_err());
        let looking = site.ask().expect("the panicked one let go");
        drop(looking);
        assert!(site.ask().is_some(), "the dropped one let go");
    }

    #[tokio::test]
    async fn two_sites_each_keep_their_own_look() {
        let (web, worker) = (site(), site());
        let _web = web.ask().expect("none under way");
        assert!(web.ask().is_none());
        assert!(worker.ask().is_some(), "another site's look is its own");
    }

    #[test]
    fn jobs_are_taken_up_only_where_they_run_and_the_settings_were_read() {
        let (running, claiming) = (site(), RigSite::new(Arc::default(), Arc::default(), false));
        assert!(running.takes_up());
        assert!(!claiming.takes_up(), "rig jobs do not run in it");
        // A failed refresh: none taken up until a read goes through again,
        // by any clone of the site.
        running.clone().settings_read(false);
        assert!(!running.settings_fresh() && !running.takes_up());
        assert!(running.runs_jobs(), "what it runs, it runs on");
        running.settings_read(true);
        assert!(running.takes_up());
        claiming.settings_read(true);
        assert!(!claiming.takes_up());
    }
}
