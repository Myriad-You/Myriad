//! Whether her records and memories are to be taken in again
//! ([`super::state::take_in`], [`super::memories::take_in`]) once a
//! comparison is kept ([`super::state::sync`]) or, while her mind is not
//! here and nothing is compared, within the minute
//! ([`super::state::each_minute`]), not only when a batch comes:
//! comparing found something here that what her log has stands over (the
//! core's `lookAgain`), a merge or an import let what was taken in of them
//! go (`state::look_again`), the server has just started, or a taking in did
//! not all go through, or gave way to comparisons each time it tried. Asked
//! any number of times, it is done once; one that did not go through is
//! tried again later each time it fails again, so what always fails is not
//! read again and again. Only such a try waits longer: what a merge or an
//! import asks, or what comes and fails, meanwhile is due [`RETRY_FIRST`]
//! after, however long what failed before it waits. A comparison's asking is
//! not: one of a memory that is not taken in may be said at each.
//!
//! Kept in the process, for the one site owner. A test's own, on its thread,
//! and not asked to begin with: in a test whose runtime has more than one
//! thread (`multi_thread`), what one task asks another may not see.

use std::time::{Duration, Instant};

/// How long after the first failure it is tried again; each try that fails
/// after doubles it, up to [`RETRY_MOST`]. Under the minute between two looks
/// (`retention`), so a try made at one that fails is due at the next. None in
/// a test: tried again at once.
const RETRY_FIRST: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(45)
};
const RETRY_MOST: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Due {
    asked: bool,
    /// Not before then, while it keeps failing.
    retry_at: Option<Instant>,
    waited: Duration,
}

impl Due {
    /// As the server starts: asked.
    pub(crate) const START: Due = Due {
        asked: true,
        retry_at: None,
        waited: Duration::ZERO,
    };

    /// Waits as long as what failed before it does.
    fn ask(&mut self) {
        self.asked = true;
    }

    /// Asked for something new: due at once, or `first` from now while what
    /// failed before waits, and the waits start over.
    fn ask_new(&mut self, now: Instant, first: Duration) {
        self.asked = true;
        self.waited = Duration::ZERO;
        if self.retry_at.is_some() {
            self.came(now, first);
        }
    }

    /// Something new came and failed: due `first` from now, or sooner when a
    /// try is due before that, and the waits start over.
    fn came(&mut self, now: Instant, first: Duration) {
        let at = now + first;
        self.retry_at = Some(self.retry_at.map_or(at, |due| due.min(at)));
        self.waited = first;
    }

    /// Whether to take in now; if so, it is no longer asked, so what asks
    /// meanwhile is not lost.
    fn take(&mut self, now: Instant) -> bool {
        let go = match self.retry_at {
            Some(at) => at <= now,
            None => self.asked,
        };
        if go {
            self.asked = false;
            self.retry_at = None;
        }
        go
    }

    /// A try [`Due::take`] gave did not go through. When another is due
    /// already (something new came and failed meanwhile, or a try made beside
    /// this one failed), that one is of this too.
    fn failed(&mut self, now: Instant, first: Duration) {
        if self.retry_at.is_some() {
            return;
        }
        self.waited = if self.waited.is_zero() {
            first
        } else {
            (self.waited * 2).min(RETRY_MOST)
        };
        self.retry_at = Some(now + self.waited);
    }

    fn went(&mut self) {
        self.waited = Duration::ZERO;
    }
}

#[cfg(not(test))]
static DUE: std::sync::Mutex<Due> = std::sync::Mutex::new(Due::START);

#[cfg(test)]
thread_local! {
    static DUE: std::cell::Cell<Due> = const {
        std::cell::Cell::new(Due {
            asked: false,
            retry_at: None,
            waited: Duration::ZERO,
        })
    };
}

#[cfg(not(test))]
fn with<T>(change: impl FnOnce(&mut Due) -> T) -> T {
    let mut due = DUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(&mut due)
}

#[cfg(test)]
fn with<T>(change: impl FnOnce(&mut Due) -> T) -> T {
    DUE.with(|cell| {
        let mut due = cell.get();
        let out = change(&mut due);
        cell.set(due);
        out
    })
}

/// To be taken in again: asked by a comparison or a taking in, which may ask
/// each time, so it does not shorten a wait.
pub(crate) fn ask() {
    with(Due::ask);
}

/// To be taken in again: asked by what is done once (a merge, an import).
pub(crate) fn ask_new() {
    with(|due| due.ask_new(Instant::now(), RETRY_FIRST));
}

/// Whether to take in now ([`Due::take`]): if so, the taking in, to be
/// said to have gone through or not.
pub(crate) fn take() -> Option<Taking> {
    // Not made unless taken: one let go says it failed.
    if with(|due| due.take(Instant::now())) {
        Some(Taking { said: false })
    } else {
        None
    }
}

/// A taking in [`take`] gave. Let go before it is said how it went (its task
/// dropped, or a panic), it did not go through.
#[must_use]
pub(crate) struct Taking {
    said: bool,
}

impl Taking {
    /// It went through.
    pub(crate) fn went(mut self) {
        self.said = true;
        with(Due::went);
    }

    /// It did not all go through: tried again later.
    pub(crate) fn failed(self) {
        // As let go unsaid.
        drop(self);
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        if !self.said {
            with(|due| due.failed(Instant::now(), RETRY_FIRST));
        }
    }
}

/// What came (a batch, a picture) did not all go in as it came: due
/// [`RETRY_FIRST`] after, however many say so meanwhile. One that always fails
/// says so at each batch too; each batch has read it all already.
pub(crate) fn came_and_failed() {
    with(|due| due.came(Instant::now(), RETRY_FIRST));
}

/// As the server has just started, on this test's thread.
#[cfg(test)]
pub(crate) fn start() {
    with(|due| *due = Due::START);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asked_once_is_done_once_and_what_fails_waits_longer_each_time() {
        let now = Instant::now();
        let mut due = Due::START;
        assert!(due.take(now));
        assert!(!due.take(now));
        let minute = Duration::from_secs(60);
        due.ask();
        due.ask();
        assert!(due.take(now));
        assert!(!due.take(now));
        due.failed(now, minute);
        // Asked again while it waits: still waits.
        due.ask();
        assert!(!due.take(now + minute / 2));
        assert!(due.take(now + minute));
        due.failed(now + minute, minute);
        assert!(!due.take(now + minute * 2));
        assert!(due.take(now + minute * 3));
        let late = failing_long(&mut due, now, minute);
        assert_eq!(due.retry_at, Some(late + RETRY_MOST));
        assert!(due.take(late + RETRY_MOST));
        due.went();
        due.failed(now, minute);
        assert_eq!(due.retry_at, Some(now + minute));
    }

    /// Tried and failed until it waits the longest: when it last failed.
    fn failing_long(due: &mut Due, now: Instant, first: Duration) -> Instant {
        due.failed(now, first);
        let mut at = now;
        for _ in 0..10 {
            at = due.retry_at.expect("it waits");
            assert!(due.take(at));
            due.failed(at, first);
        }
        at
    }

    /// What always fails does not hold back what is new: one that comes and
    /// fails, or is asked, while it waits, or while it is tried, is tried
    /// within the first wait. Many at once (each picture of a record) count
    /// as one, and none puts off a try that is due sooner.
    #[test]
    fn what_is_new_does_not_wait_for_what_always_fails() {
        let minute = Duration::from_secs(60);
        let start = Instant::now();
        let mut due = Due::START;
        assert!(due.take(start));
        let long = failing_long(&mut due, start, minute);

        // Failing as it comes.
        let mut came = due;
        for second in 0..10 {
            came.came(long + Duration::from_secs(second), minute);
        }
        assert!(!came.take(long + minute / 2));
        assert!(came.take(long + minute));
        came.failed(long + minute, minute);
        assert_eq!(came.retry_at, Some(long + minute * 3));

        // Asked by what is done once; by a comparison, it waits.
        let mut asked = due;
        asked.ask_new(long, minute);
        assert!(!asked.take(long + minute / 2));
        assert!(asked.take(long + minute));
        let mut compared = due;
        compared.ask();
        assert!(!compared.take(long + minute));
        assert!(compared.take(long + RETRY_MOST));

        // A try about to be made is not put off.
        let mut soon = due;
        let at = long + RETRY_MOST;
        soon.came(at - minute / 2, minute);
        assert!(soon.take(at));

        // While it is tried.
        let mut meanwhile = due;
        assert!(meanwhile.take(at));
        let mut asked = meanwhile;
        meanwhile.came(at, minute);
        meanwhile.failed(at + minute / 2, minute);
        assert!(meanwhile.take(at + minute));
        asked.ask_new(at, minute);
        asked.failed(at, minute);
        assert!(asked.take(at + minute));
        // Even when a try beside it took what was asked.
        let mut beside = due;
        assert!(beside.take(at));
        beside.ask_new(at, minute);
        assert!(beside.take(at));
        beside.failed(at, minute);
        beside.failed(at, minute);
        assert!(beside.take(at + minute));
        beside.failed(at + minute, minute);
        assert_eq!(beside.retry_at, Some(at + minute * 3));
    }

    /// A comparison that asks each time does not make what always fails be
    /// tried each time.
    #[test]
    fn a_comparison_asking_each_time_does_not_shorten_the_waits() {
        let minute = Duration::from_secs(60);
        let mut now = Instant::now();
        let mut due = Due::START;
        let mut tries = 0;
        for _ in 0..24 * 60 {
            due.ask();
            if due.take(now) {
                tries += 1;
                due.ask();
                due.failed(now, minute);
            }
            now += minute;
        }
        assert!(tries < 35, "{tries}");
    }

    /// A taking in let go before it was said how it went, dropped or in a
    /// panic, is tried again (at once, in a test).
    #[test]
    fn a_taking_in_let_go_unsaid_is_tried_again() {
        start();
        drop(take().expect("asked as the server starts"));
        assert!(take().map(Taking::went).is_some());
        assert!(take().is_none());
        start();
        let panicked = std::panic::catch_unwind(|| {
            let _taking = take().expect("asked as the server starts");
            panic!("a taking in that panics");
        });
        assert!(panicked.is_err());
        assert!(take().map(Taking::went).is_some());
        assert!(take().is_none());
    }
}
