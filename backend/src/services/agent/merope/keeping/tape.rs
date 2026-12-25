//! What some work asked of the port and what it got, each in order: what
//! the core's steps are held to (`super::check`). What people said is on it,
//! so it is in memory only, and has no way to be shown.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use myriad_memory::keep::Model;
use myriad_memory::keep::pass::nodes::{Told, Why};
use myriad_memory::keep::pass::{Moment, NotPlaced, Read, What, Write};
use myriad_memory::keep::step::Got;
use serde_json::Value;
use tokio::task::futures::TaskLocalFuture;

use super::beside::{self, Spoiled, quietly};
use super::port::{Ask, Lane, Want, lane};
use super::{reads_nodes, weight};
use crate::services::agent::memory::unified::Audience;
use crate::services::agent::merope::{call, clock, memory_nodes::Error};

/// Of whom something is read, and in front of whom; none where the request
/// says none.
#[derive(Clone, Default, PartialEq)]
pub(in crate::services::agent::merope) struct Whose {
    pub user: Option<i32>,
    pub present: Option<Audience>,
}

/// One thing asked of the port.
pub(in crate::services::agent::merope) enum Wanted {
    /// How a model was asked (`call::Ask::how`), with what words, for how
    /// long at most, and when it was let go of whatever it was doing.
    Ask {
        how: Value,
        within: Duration,
        cut_after: Option<Duration>,
        system: String,
        input: String,
    },
    Wait {
        long: Duration,
    },
    TimeLeft {
        until: Instant,
    },
    StartDeadline {
        after: Duration,
        until: Instant,
    },
    Clock,
    /// And the zone it was.
    Zone(clock::Zone),
    /// Something read, as the core wants it.
    Read {
        what: What,
        whose: Whose,
    },
    /// Something written, as the core wants it, and of whose.
    Write {
        what: Write,
        user: i32,
    },
    /// Her mind, held if it is here, and let go of.
    HoldMind,
    LetGoMind,
    /// What is asked for from here, all of it, is let go of after so long.
    Limit {
        after: Duration,
    },
    /// And was, whatever of it was being done.
    CutOff,
    /// A stretch, or some of it, was not placed.
    NotPlaced(NotPlaced),
    /// Told of putting what a stretch kept for good on her nodes, or of how
    /// their life stands.
    Told(Told),
    /// The answer to one so called read as one.
    Judged {
        operation: &'static str,
    },
    /// Anything else: no step the core has asks for it.
    Other,
}

pub(super) struct Kept {
    pub(super) lane: Option<Lane>,
    pub(super) wanted: Wanted,
    /// Asked for in what is let go of when its time is up
    /// ([`Wanted::Limit`]).
    pub(super) limited: bool,
    /// None of what is only told, nor of what was cut off before it came;
    /// nor of her zone.
    pub(super) got: Option<Got>,
}

pub(in crate::services::agent::merope) struct Tape {
    pub(super) kept: Vec<Kept>,
    /// How much there is on it, and may be.
    weight: usize,
    room: usize,
    /// It has not all that was asked, and nothing is on it any more.
    spoiled: Option<Spoiled>,
}

impl Tape {
    pub(super) fn with_room(room: usize) -> Self {
        Self {
            kept: Vec::new(),
            weight: 0,
            room,
            spoiled: None,
        }
    }

    pub(super) fn weight(&self) -> usize {
        self.weight
    }

    pub(super) fn spoiled(&self) -> Option<Spoiled> {
        self.spoiled
    }

    fn spoil(&mut self, why: Spoiled) {
        self.spoiled = Some(why);
        self.kept = Vec::new();
    }

    /// `more` of it, if there is room.
    fn weighs(&mut self, more: usize) {
        self.weight = self.weight.saturating_add(more);
        if self.weight > self.room {
            self.spoil(Spoiled::TooMuch);
        }
    }
}

tokio::task_local! {
    static TAPE: RefCell<Tape>;
    /// After how long what is asked now is let go of.
    static CUT: Duration;
    /// Over what is let go of when its time is up, on the tape it is on.
    static LIMITED: bool;
}

/// `asked`, on a tape as let go of after `within`.
pub(super) fn cut_after<F: Future>(within: Duration, asked: F) -> TaskLocalFuture<Duration, F> {
    CUT.scope(within, asked)
}

/// `work`, with what it asked of the port. Seen by what `work` calls and by
/// nothing else, whatever runs beside it in the same task.
pub(in crate::services::agent::merope) async fn taped<F: Future>(work: F) -> (F::Output, Tape) {
    let work = Box::pin(LIMITED.scope(false, work));
    let blank = || RefCell::new(Tape::with_room(beside::room()));
    beside::opened();
    let came = TAPE
        .scope(blank(), async {
            let came = work.await;
            (came, TAPE.with(|tape| tape.replace(Tape::with_room(0))))
        })
        .await;
    beside::over();
    came
}

/// Whether what is asked now is put on a tape.
pub(in crate::services::agent::merope) fn taping() -> bool {
    TAPE.try_with(|_| ()).is_ok()
}

/// Put on the tape, if there is one: which it is there. What breaks of it is
/// the tape, and not the work.
fn begun(wanted: impl FnOnce() -> Wanted, got: Option<Got>) -> Option<usize> {
    let put = |tape: &RefCell<Tape>| {
        if tape.borrow().spoiled.is_some() {
            return None;
        }
        let kept = quietly(|| {
            let kept = Kept {
                lane: lane(),
                wanted: wanted(),
                limited: LIMITED.try_with(|limited| *limited).unwrap_or(false),
                got,
            };
            let weight = weight::of_kept(&kept);
            (kept, weight)
        });
        let mut tape = tape.borrow_mut();
        let Some((kept, weight)) = kept else {
            tape.spoil(Spoiled::Broke);
            return None;
        };
        tape.kept.push(kept);
        tape.weighs(weight);
        tape.kept.len().checked_sub(1)
    };
    TAPE.try_with(put).ok().flatten()
}

/// What came of the `nth`, if it was put on a tape.
fn ended(nth: Option<usize>, got: impl FnOnce() -> Got) {
    let Some(nth) = nth else {
        return;
    };
    let _ = TAPE.try_with(|tape| {
        if tape.borrow().spoiled.is_some() {
            return;
        }
        let got = quietly(|| {
            let got = got();
            let weight = weight::of_got(&got);
            (got, weight)
        });
        let mut tape = tape.borrow_mut();
        let Some((got, weight)) = got else {
            return tape.spoil(Spoiled::Broke);
        };
        if let Some(kept) = tape.kept.get_mut(nth) {
            kept.got = Some(got);
        }
        tape.weighs(weight);
    });
}

pub(super) fn asked(want: &Ask<'_>) -> Option<usize> {
    let wanted = || Wanted::Ask {
        how: want.how.how(want.schema_name, want.schema),
        within: want.how.at_most(),
        cut_after: CUT.try_with(|cut| *cut).ok(),
        system: want.system.to_string(),
        input: want.input.to_string(),
    };
    begun(wanted, None)
}

pub(super) fn answered(nth: Option<usize>, answer: &Result<String, call::Failure>) {
    ended(nth, || Got::Answer(answer.as_ref().cloned().map_err(named)));
}

/// A failure, as the core names it: by the word both keep it by.
pub(super) fn named(failure: &call::Failure) -> Model {
    // There is a word for each (`check_tests`): of none, it is told as not
    // known.
    Model::named(&failure.to_string()).unwrap_or(Model::Unknown)
}

pub(super) fn waiting(long: Duration) -> Option<usize> {
    begun(|| Wanted::Wait { long }, None)
}

pub(super) fn waited(nth: Option<usize>) {
    ended(nth, || Got::Waited);
}

pub(super) fn time_left(until: Instant, left: Duration) {
    begun(|| Wanted::TimeLeft { until }, Some(Got::Left(left)));
}

pub(super) fn started(after: Duration, until: Instant) {
    begun(
        || Wanted::StartDeadline { after, until },
        Some(Got::Started),
    );
}

pub(super) fn clock(now: DateTime<Utc>) {
    let now = Moment(now.fixed_offset());
    begun(|| Wanted::Clock, Some(Got::Read(Read::Now(now))));
}

pub(super) fn topic_key(key: &str) {
    let got = Got::Read(Read::TopicKey(key.to_string()));
    begun(reads_nodes::new_topic_key, Some(got));
}

pub(super) fn zone(zone: clock::Zone) {
    begun(|| Wanted::Zone(zone), None);
}

/// `work`, on a tape as let go of after `within`.
pub(super) fn limited<F: Future>(within: Duration, work: F) -> TaskLocalFuture<bool, F> {
    begun(|| Wanted::Limit { after: within }, Some(Got::Started));
    LIMITED.scope(true, work)
}

pub(super) fn cut_off() {
    begun(|| Wanted::CutOff, None);
}

pub(super) fn mind(held: bool) {
    begun(|| Wanted::HoldMind, Some(Got::Mind(held)));
}

/// Dropped as her mind is let go of, whatever ends its being held.
#[must_use]
pub(in crate::services::agent::merope) struct LetGo(());

/// To be held after what holds her mind, and so dropped just before it.
pub(in crate::services::agent::merope) fn tells_let_go() -> LetGo {
    LetGo(())
}

impl Drop for LetGo {
    fn drop(&mut self) {
        begun(|| Wanted::LetGoMind, None);
    }
}

/// A stretch, or some of it, is not placed.
pub(in crate::services::agent::merope) fn not_placed(why: NotPlaced) {
    begun(|| Wanted::NotPlaced(why), None);
}

/// What was read or written last on the tape failed.
fn last_failed() -> bool {
    let failed = TAPE.try_with(|tape| {
        let tape = tape.borrow();
        let mut kept = tape.kept.iter().rev();
        let last = kept.find(|kept| !matches!(kept.wanted, Wanted::LetGoMind));
        last.is_some_and(|last| {
            matches!(
                last.got,
                Some(Got::Read(Read::Failed)) | Some(Got::Wrote(false))
            )
        })
    });
    failed.unwrap_or(false)
}

/// [`not_placed`], for `error`: what was read or written last failed, or it
/// does not hold to a rule.
pub(in crate::services::agent::merope) fn could_not_place(error: &Error) {
    not_placed(match error {
        Error::Refused(why) if !last_failed() => NotPlaced::Refused(why.clone()),
        _ => NotPlaced::Failed,
    });
}

/// `error`, that ended putting facts on her nodes or how their life stands,
/// as the core tells it: as [`could_not_place`] does.
pub(in crate::services::agent::merope) fn why(error: &Error) -> Why {
    match error {
        Error::Refused(why) if !last_failed() => Why::Refused(why.clone()),
        _ => Why::Failed,
    }
}

pub(in crate::services::agent::merope) fn tell(what: Told) {
    begun(|| Wanted::Told(what), None);
}

pub(super) fn wanted<W: Want>(want: &W) -> Option<usize> {
    begun(|| want.wanted().unwrap_or(Wanted::Other), None)
}

pub(super) fn came<W: Want>(nth: Option<usize>, got: &W::Got) {
    if nth.is_none() {
        return;
    }
    match quietly(|| W::as_got(got)) {
        Some(Some(got)) => ended(nth, || got),
        Some(None) => {}
        None => {
            let _ = TAPE.try_with(|tape| tape.borrow_mut().spoil(Spoiled::Broke));
        }
    }
}

pub(super) fn judged(how: &call::Ask) {
    let operation = how.operation();
    begun(|| Wanted::Judged { operation }, None);
}

pub(super) fn other() {
    begun(|| Wanted::Other, None);
}
