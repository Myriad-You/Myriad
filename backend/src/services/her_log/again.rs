//! Whether her memories are to be taken in again ([`super::memories::take_in`])
//! once a comparison is kept ([`super::state::sync`]), not only when a batch
//! comes: comparing found something here that what her log has stands over
//! (the core's `lookAgain`), a merge or an import let what was taken in of
//! them go (`state::look_again`), the server has just started, or a taking
//! in did not all go through. Asked any number of times, it is done once;
//! one that did not go through is tried again later each time it fails
//! again, so a memory that always fails is not read again and again.
//!
//! Kept in the process, for the one site owner. A test's own, on its thread,
//! and not asked to begin with.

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

fn with<T>(change: impl FnOnce(&mut Due) -> T) -> T {
    #[cfg(not(test))]
    {
        let mut due = DUE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        change(&mut due)
    }
    #[cfg(test)]
    {
        DUE.with(|cell| {
            let mut due = cell.get();
            let out = change(&mut due);
            cell.set(due);
            out
        })
    }
}

/// To be taken in again after the next comparison.
pub(crate) fn ask() {
    with(Due::ask);
}

/// Whether to take in now ([`Due::take`]).
pub(crate) fn take() -> bool {
    with(|due| due.take(Instant::now()))
}

/// The taking in did not all go through: tried again later.
pub(crate) fn failed() {
    with(|due| due.failed(Instant::now(), RETRY_FIRST));
}

/// The taking in went through.
pub(crate) fn went() {
    with(Due::went);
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
}
