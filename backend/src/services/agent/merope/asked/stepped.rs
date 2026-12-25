//! What they asked not to keep, gone over by the core's steps
//! (`myriad_memory::keep::not_to_keep`): beside the way it is gone over
//! here, held to it, or instead of it (`keeping::way`).
//!
//! In tests its part goes its own way ([`Way::on`]), or as
//! `MYRIAD_NOT_TO_KEEP_WAY` says (`taped`, `stepped`).

use std::cell::Cell;
use std::sync::atomic::AtomicU64;
use std::time::Instant;
#[cfg(test)]
use std::{cell::RefCell, collections::BTreeMap};

use futures::future::BoxFuture;
use myriad_memory::keep::not_to_keep::{self as steps, NotToKeep, Of};
use myriad_memory::keep::step::{Done, Next, State, not_to_keep};
use myriad_memory::keep::{Failure as CoreFailure, Model};

#[cfg(test)]
use super::round;
use super::{
    ALL_LEFT_OUT, ASKS, By, CallFailure, Failure, LEFT_OUT, LOOKED_AGAIN, NOT_WRITTEN, Told,
    UNANSWERED, count,
};
pub(in crate::services::agent::merope) use crate::services::agent::merope::keeping::Way;
use crate::services::agent::merope::keeping::{self, Astray, Lane, Part, Tape, Verdict};
#[cfg(test)]
use crate::services::agent::merope::keeping::{Differs, On};

/// What was gone over by the core's steps on this thread, or held to them.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Seen {
    /// How often something was gone over by the core's steps, and not here.
    pub stepped: usize,
    /// How often something was held to a tape, and how many things asked of
    /// the port were the same, by the lane they were on.
    pub times: usize,
    pub same: BTreeMap<Option<Lane>, usize>,
    pub differs: Vec<Differs>,
    /// The same but for what it came to.
    pub ends: usize,
}

#[cfg(test)]
thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

/// What is counted of a going over: how much of each of [`COUNTED`].
pub(in crate::services::agent::merope) type Tally = [u64; 6];

static COUNTED: [&AtomicU64; 6] = [
    &ASKS,
    &LOOKED_AGAIN,
    &ALL_LEFT_OUT,
    &LEFT_OUT,
    &UNANSWERED,
    &NOT_WRITTEN,
];

tokio::task_local! {
    static TALLY: Cell<Tally>;
}

#[cfg(test)]
impl Way {
    /// On this thread, till what is given back is dropped.
    pub(in crate::services::agent::merope) fn on(self) -> On {
        SEEN.set(Seen::default());
        Part::NotToKeep.on(self)
    }
}

/// What was seen since the way was last said.
#[cfg(test)]
pub(in crate::services::agent::merope) fn seen() -> Seen {
    SEEN.with_borrow(Seen::clone)
}

/// `told_among`, another way than here; none as it is gone here.
pub(super) fn among<'a>(
    user_id: i32,
    asked: &'a [String],
    by: &'a By<'a>,
    items: &'a [String],
) -> Option<BoxFuture<'a, Result<Told, Failure>>> {
    let of = if by.only_now { Of::Now } else { Of::Again };
    match way()? {
        Way::Stepped => Some(Box::pin(async move {
            match run(user_id, || begun(user_id, asked, by, items, of), by.until).await {
                Ok(outcome) => told(outcome.told),
                // Asked again it would most likely go astray again, and some
                // of what waits on this is asked till it is told.
                Err(_) => super::told_here(user_id, asked, by, items).await,
            }
        })),
        _ => Some(Box::pin(async move {
            let here = super::told_among(user_id, asked, by, items);
            let ((here, tape), counts) = tallied(keeping::taped(here)).await;
            let ended = format!("{here:?}");
            beside(
                tape,
                by.until,
                over(user_id, asked, by, items, of),
                ended,
                counts,
            );
            here
        })),
    }
}

/// What `told_by` goes over once it knows what they asked, so.
pub(super) fn held<'a>(
    user_id: i32,
    asked: &'a [String],
    by: &'a By<'a>,
    items: &'a [String],
) -> Option<BoxFuture<'a, Told>> {
    let of = Of::Held;
    match way()? {
        Way::Stepped => Some(Box::pin(async move {
            let came = run(user_id, || begun(user_id, asked, by, items, of), by.until).await;
            let told = came.ok().and_then(|outcome| {
                let told = told(outcome.told);
                told.inspect_err(|failure| {
                    tracing::error!(
                        user_id,
                        %failure,
                        "[Merope] what not to keep came to an error of a pass alone: gone over the old way"
                    );
                })
                .ok()
            });
            match told {
                Some(told) => told,
                None => super::held_here(user_id, asked, by, items).await,
            }
        })),
        _ => Some(Box::pin(async move {
            let here = keeping::taped(super::held_here(user_id, asked, by, items));
            let ((here, tape), counts) = tallied(here).await;
            let as_told: Result<&Told, Failure> = Ok(&here);
            let ended = format!("{as_told:?}");
            beside(
                tape,
                by.until,
                over(user_id, asked, by, items, of),
                ended,
                counts,
            );
            here
        })),
    }
}

/// The way to go but for here; none within a tape, which is of this one.
fn way() -> Option<Way> {
    match Part::NotToKeep.way() {
        Way::Here => None,
        Way::Taped if keeping::taping() => None,
        way => Some(way),
    }
}

/// What the core is to go over.
fn over(user_id: i32, asked: &[String], by: &By<'_>, items: &[String], of: Of) -> NotToKeep {
    NotToKeep {
        owner: user_id,
        asked: asked.to_vec(),
        who: by.who.map(str::to_string),
        items: items.to_vec(),
        of,
        timed: by.until.is_some(),
    }
}

/// Where the core begins on it.
pub(super) fn begun(
    user_id: i32,
    asked: &[String],
    by: &By<'_>,
    items: &[String],
    of: Of,
) -> (State, Next) {
    not_to_keep(over(user_id, asked, by, items, of))
}

fn outcome(done: Done) -> Result<steps::Outcome, Astray> {
    match done {
        Done::NotToKeep(outcome) => Ok(outcome),
        Done::Pass(_) | Done::Nodes(_) => Err(Astray("what they asked is gone over, and no pass")),
    }
}

/// What the core counts of it, counted here, and said where some of it could
/// not be told.
pub(in crate::services::agent::merope) fn counted(user_id: i32, counts: &steps::Counts) {
    if counts.unanswered > 0 {
        tracing::warn!(
            user_id,
            untold = counts.unanswered,
            of = counts.of,
            "[Merope] what not to keep could not be told of all of it"
        );
    }
    for (one, more) in COUNTED.into_iter().zip(tally_of(counts)) {
        count(one, more as usize);
    }
}

/// By the core's steps to the end, and counted; where they go astray, that
/// is said here, and it is gone over as it was before them.
async fn run(
    user_id: i32,
    begin: impl FnOnce() -> (State, Next),
    until: Option<Instant>,
) -> Result<steps::Outcome, Astray> {
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| seen.stepped += 1);
    let done = match keeping::began(begin) {
        Ok(begun) => keeping::run(begun, until).await.and_then(outcome),
        Err(astray) => Err(astray),
    };
    keeping::by_core(Part::NotToKeep, done.is_err());
    let outcome = done.inspect_err(|astray| {
        tracing::error!(user_id, %astray, "[Merope] what not to keep: gone over the old way");
    })?;
    counted(user_id, &outcome.counts);
    Ok(outcome)
}

/// The core's steps to be held to what is on `tape`, all that was asked for
/// here, and what they come to and count, to how it `ended` here (places and
/// failures: nothing said) and what was counted.
fn beside(tape: Tape, until: Option<Instant>, over: NotToKeep, ended: String, counts: Tally) {
    let lane = keeping::lane();
    let held = keeping::compare(Part::NotToKeep, tape, move |tape| {
        held_to(tape, lane, until, over, &ended, counts)
    });
    #[cfg(test)]
    if let Some(held) = held {
        SEEN.with_borrow_mut(|seen| {
            seen.times += 1;
            for (lane, same) in &held.lanes {
                *seen.same.entry(*lane).or_default() += same;
            }
            seen.differs
                .extend(held.differs.iter().map(|(differs, _)| *differs));
            seen.ends += usize::from(held.another_end);
        });
        held.holds();
    }
    #[cfg(not(test))]
    drop(held);
}

fn held_to(
    tape: Tape,
    lane: Option<Lane>,
    until: Option<Instant>,
    over: NotToKeep,
    ended: &str,
    counts: Tally,
) -> Verdict {
    let mut replayed = keeping::replay(tape, lane, until, || not_to_keep(over));
    let mut held = Verdict::of(&replayed);
    match replayed.done.take().map(outcome) {
        None => {}
        Some(Err(_)) => held.another_end = true,
        Some(Ok(outcome)) => {
            held.told_otherwise = tally_of(&outcome.counts) != counts;
            held.another_end = format!("{:?}", told(outcome.told)) != ended;
        }
    }
    held
}

/// `work`, with what was counted of it.
pub(in crate::services::agent::merope) async fn tallied<F: Future>(work: F) -> (F::Output, Tally) {
    let work = Box::pin(work);
    let (came, counts) = TALLY
        .scope(Cell::default(), async {
            let came = work.await;
            (came, TALLY.with(Cell::get))
        })
        .await;
    // Of what is around it too.
    for (one, more) in COUNTED.into_iter().zip(counts) {
        tally(one, more);
    }
    (came, counts)
}

/// `more` of `one`, in what is tallied now, if anything is.
pub(super) fn tally(one: &'static AtomicU64, more: u64) {
    let _ = TALLY.try_with(|tally| {
        let mut counts = tally.get();
        let nth = COUNTED.iter().position(|each| std::ptr::eq(*each, one));
        if let Some(nth) = nth {
            counts[nth] += more;
        }
        tally.set(counts);
    });
}

pub(in crate::services::agent::merope) fn tally_of(counts: &steps::Counts) -> Tally {
    [
        counts.asks,
        counts.looked_again,
        counts.all_left_out,
        counts.left_out,
        counts.unanswered,
        counts.not_written,
    ]
}

/// What the core came to, as it is told here.
fn told(told: Result<steps::Told, CoreFailure>) -> Result<Told, Failure> {
    match told {
        Ok(told) => Ok(Told {
            out: told.out,
            untold: told.untold,
            failure: told.failure.map(|failure| here(failure).into()),
            shown: told.shown.map(here),
        }),
        Err(failure) => Err(failed(failure)),
    }
}

/// A failure of the core's, as it is told here.
pub(in crate::services::agent::merope) fn failed(failure: CoreFailure) -> Failure {
    match failure {
        CoreFailure::Model(failure) => here(failure).into(),
        CoreFailure::NotTold(failure) => Failure::NotTold(here(failure)),
        CoreFailure::Unreached { last, shown } => Failure::Unreached {
            last: here(last),
            shown: here(shown),
        },
        CoreFailure::Storage => Failure::Storage,
    }
}

fn here(failure: Model) -> CallFailure {
    match failure {
        Model::Unavailable => CallFailure::Unavailable,
        Model::Timeout => CallFailure::Timeout,
        Model::Transport => CallFailure::Transport,
        Model::Upstream => CallFailure::Upstream,
        Model::RateLimited => CallFailure::RateLimited,
        Model::Rejected => CallFailure::Rejected,
        Model::Refused => CallFailure::Refused,
        Model::InvalidOutput => CallFailure::InvalidOutput,
        Model::StreamInterrupted => CallFailure::StreamInterrupted,
        Model::Quota => CallFailure::Quota,
        Model::CutOff => CallFailure::CutOff,
        Model::Unknown => CallFailure::Unknown,
    }
}

#[cfg(test)]
#[path = "stepped_tests.rs"]
mod tests;
