//! Whether her records and memories are to be taken in again
//! ([`super::state::take_in`], [`super::memories::take_in`]) once a
//! comparison is kept ([`super::state::sync`]), not only when a batch comes:
//! comparing found something here that what her log has stands over (the
//! core's `lookAgain`), a merge or an import let what was taken in of them
//! go (`state::look_again`), the server has just started, or a taking in did
//! not all go through, or gave way to comparisons each time it tried. Asked
//! any number of times, it is done once; one that did not go through is
//! tried again later each time it fails again, so what always fails is not
//! read again and again.
//!
//! Kept in the process, for the one site owner. A test's own, on its thread,
//! and not asked to begin with: in a test whose runtime has more than one
//! thread (`multi_thread`), what one task asks another may not see.

use std::time::{Duration, Instant};

/// How long after the first failure it is tried again; each failure after
/// doubles it, up to [`RETRY_MOST`]. None in a test: tried again at once.
const RETRY_FIRST: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(60)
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

    fn ask(&mut self) {
        self.asked = true;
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

    fn failed(&mut self, now: Instant, first: Duration) {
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

/// To be taken in again after the next comparison.
pub(crate) fn ask() {
    with(Due::ask);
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
    pub(crate) fn failed(mut self) {
        self.said = true;
        failed();
    }
}

impl Drop for Taking {
    fn drop(&mut self) {
        if !self.said {
            failed();
        }
    }
}

/// A taking in did not all go through: tried again later.
pub(crate) fn failed() {
    with(|due| due.failed(Instant::now(), RETRY_FIRST));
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
        due.ask();
        due.ask();
        assert!(due.take(now));
        assert!(!due.take(now));
        let minute = Duration::from_secs(60);
        due.failed(now, minute);
        // Asked again while it waits: still waits.
        due.ask();
        assert!(!due.take(now + minute / 2));
        assert!(due.take(now + minute));
        due.failed(now + minute, minute);
        assert!(!due.take(now + minute * 2));
        assert!(due.take(now + minute * 3));
        for _ in 0..10 {
            due.failed(now, minute);
        }
        assert_eq!(due.retry_at, Some(now + RETRY_MOST));
        due.went();
        due.failed(now, minute);
        assert_eq!(due.retry_at, Some(now + minute));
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
