//! A pass of a private talk gone over by the core's steps
//! (`myriad_memory::keep::pass`): beside the way it is gone over here, held
//! to it, or instead of it (`keeping::way`).
//!
//! In tests its part goes its own way ([`on`]), or as `MYRIAD_PASS_WAY` says
//! (`taped`, `stepped`). What they asked not to keep goes its own way in it
//! (`asked::stepped`). The memory bench goes over its talks with `go_over`,
//! and always as here.

use std::cell::RefCell;
#[cfg(test)]
use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;

use futures::future::BoxFuture;
use myriad_memory::keep::pass::{self, Moment, Pass, ToCommit};
use myriad_memory::keep::step::{self, Done, Note};
use sea_orm::DatabaseConnection;

use super::super::{ChatMemoryUpdates, Rests, SaidNew};
use super::{ASKED_AGAIN, DropCounts, Gone, LEFT, Read, again, next_pass};
use crate::services::agent::memory::unified::Audience;
use crate::services::agent::merope::asked::stepped::{self as asked, Tally};
use crate::services::agent::merope::call::Failure as CallFailure;
use crate::services::agent::merope::keeping::{
    self, Astray, Lane, Part, Replayed, Tape, Verdict, Way, in_lane,
};
#[cfg(test)]
use crate::services::agent::merope::keeping::{Differs, NotPlaced, On};
use crate::services::agent::merope::memory_jobs::{Effect, Failure};
use crate::services::agent::merope::memory_nodes::placing;

type At = chrono::DateTime<chrono::FixedOffset>;

/// What a pass tells beside what is committed: places and counts alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Told {
    pub from: Vec<Vec<usize>>,
    pub asked_again: usize,
    pub left: usize,
    pub dropped: DropCounts,
}

/// What was gone over by the core's steps on this thread, or held to them.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Seen {
    /// How many passes were gone over by the core's steps, and not here.
    pub stepped: usize,
    /// How many were held to a tape, and how many things asked of the port
    /// were the same, by the lane they were on.
    pub times: usize,
    pub same: BTreeMap<Option<Lane>, usize>,
    /// In how many of them two lanes were open at once: held to the tape
    /// with either come first.
    pub beside: usize,
    pub differs: Vec<Differs>,
    /// The same but for what it came to.
    pub ends: usize,
    /// What each pass told, whichever way of the two.
    pub told: Vec<Told>,
    pub not_judged: Vec<NotJudged>,
    /// Why a stretch, or some of it, was not placed.
    pub not_placed: Vec<NotPlaced>,
}

/// What was asked again and could not be told of what they just asked not to
/// keep: how many, and the sort of failure.
type NotJudged = (usize, String);

#[cfg(test)]
thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

tokio::task_local! {
    static TOLD: RefCell<Option<Told>>;
    static NOT_JUDGED: RefCell<Vec<NotJudged>>;
}

/// Passes go `way` on this thread, till what is given back is dropped.
#[cfg(test)]
pub(in crate::services::agent::merope) fn on(way: Way) -> On {
    SEEN.set(Seen::default());
    Part::Pass.on(way)
}

/// What was seen since the way was last said.
#[cfg(test)]
pub(in crate::services::agent::merope) fn seen() -> Seen {
    SEEN.with_borrow(Seen::clone)
}

/// What `gone` tells, kept for what it is held to.
pub(super) fn told(gone: &Gone) {
    let told = || Told {
        from: gone.from.clone(),
        asked_again: gone.asked_again,
        left: gone.left,
        dropped: gone.dropped.clone(),
    };
    let _ = TOLD.try_with(|kept| kept.replace(Some(told())));
}

/// `items` asked again could not be judged, kept as [`told`] is.
pub(super) fn not_judged(items: usize, failure: &Failure) {
    let one = || (items, sort(failure));
    let _ = NOT_JUDGED.try_with(|kept| kept.borrow_mut().push(one()));
}

/// `settle_raw`, another way than here; none as it is gone here.
pub(super) fn gone_over<'a>(
    db: &'a DatabaseConnection,
    user_id: i32,
    present: &'a Audience,
    from: At,
    last: At,
    read: Option<&'a Read>,
) -> Option<BoxFuture<'a, Result<Effect, Failure>>> {
    let way = Part::Pass.way();
    // No group's: the core has none of those.
    if present.is_group() || way == Way::Here {
        return None;
    }
    let begun = begun(user_id, from, last, read);
    if way == Way::Stepped {
        return Some(Box::pin(by_steps(db, begun)));
    }
    Some(Box::pin(async move {
        let here = in_lane(
            Lane::Pass,
            next_pass(db, user_id, present, from, last, read),
        );
        let here = TOLD.scope(RefCell::default(), async {
            let came = here.await;
            (came, TOLD.with(RefCell::take).unwrap_or_default())
        });
        let here = NOT_JUDGED.scope(RefCell::default(), async {
            let (came, told) = here.await;
            (came, told, NOT_JUDGED.with(RefCell::take))
        });
        let (((came, told, not_judged), tape), counts) = asked::tallied(keeping::taped(here)).await;
        let here = Here {
            came: match &came {
                Ok(effect) => Ok(effect.clone()),
                Err(failure) => Err(sort(failure)),
            },
            told,
            not_judged,
            counts,
        };
        beside(tape, begun, here);
        came
    }))
}

/// The core's steps to be held to what is on `tape`, all that was asked for
/// here, and what they come to, tell and count, to what it came to `here`.
fn beside(tape: Tape, begun: Pass, here: Here) {
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| {
        seen.told.push(here.told.clone());
        seen.not_judged.extend(here.not_judged.iter().cloned());
    });
    let held = keeping::compare(Part::Pass, tape, move |tape| held_to(&tape, &begun, &here));
    #[cfg(test)]
    if let Some(held) = held {
        SEEN.with_borrow_mut(|seen| {
            seen.times += 1;
            seen.beside += usize::from(held.beside > 0);
            for (lane, same) in &held.lanes {
                *seen.same.entry(*lane).or_default() += same;
            }
            seen.differs
                .extend(held.differs.iter().map(|(differs, _)| *differs));
            seen.ends += usize::from(held.another_end);
            let not_placed = held.notes.iter().filter_map(|note| match note {
                Note::NotPlaced { why } => Some(why.clone()),
                _ => None,
            });
            seen.not_placed.extend(not_placed);
        });
        held.holds();
    }
    #[cfg(not(test))]
    drop(held);
}

/// Where the core begins on it.
fn begun(owner: i32, from: At, last: At, read: Option<&Read>) -> Pass {
    let lines = read.map_or(&[][..], |read| read.lines.as_slice());
    Pass {
        owner,
        from: Moment(from),
        last: Moment(last),
        read: (lines.iter())
            .map(|(at, id)| pass::ReadLine {
                at: Moment(*at),
                message: id.to_string(),
            })
            .collect(),
        partway: read
            .and_then(|read| read.partway)
            .map(|(id, parts)| pass::Partway {
                message: id.to_string(),
                parts,
            }),
        placing: pass::Placing {
            system: placing::system_prompt(),
            schema: placing::schema(),
        },
    }
}

fn outcome(done: Done) -> Result<pass::Outcome, Astray> {
    match done {
        Done::Pass(outcome) => Ok(*outcome),
        Done::NotToKeep(_) | Done::Nodes(_) => Err(Astray("a pass is gone over, and nothing else")),
    }
}

/// By the core's steps to the end; counted and logged as here.
async fn by_steps(db: &DatabaseConnection, begun: Pass) -> Result<Effect, Failure> {
    let owner = begun.owner;
    let noted = |note| noted(owner, note);
    let done = match keeping::began(|| step::pass(begun)) {
        Ok(begun) => keeping::run_pass(db, owner, begun, &noted).await,
        Err(astray) => Err(astray),
    };
    let came = done.and_then(outcome).and_then(as_here);
    keeping::by_core(Part::Pass, came.is_err());
    let (came, told) = match came {
        Ok(came) => came,
        // Nothing of it is committed. It would most likely go astray again:
        // it is not tried again, but left unread and gone over with the
        // stretch after it (`keep::finish`).
        Err(astray) => {
            tracing::error!(user_id = owner, %astray, "[chat-remember] a stretch not gone over");
            (Err(CallFailure::Unknown.into()), Told::default())
        }
    };
    if came.is_ok() {
        again::log_drops(owner, &told.dropped, told.asked_again, told.left);
    }
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| {
        seen.stepped += 1;
        seen.told.push(told);
    });
    came
}

fn noted(user_id: i32, note: Note) {
    match note {
        // Seen to by the host, and not told.
        Note::Judged | Note::Nodes(_) => {}
        Note::AskedAgain { lines } => {
            ASKED_AGAIN.fetch_add(lines as u64, Relaxed);
        }
        Note::LeftOut { lines } => {
            LEFT.fetch_add(lines as u64, Relaxed);
            tracing::info!(
                user_id,
                lines,
                "[chat-remember] lines of theirs gone over and accounted for nowhere: they stay as said"
            );
        }
        Note::NotJudged { items, why } => {
            let failure = asked::failed(why);
            #[cfg(test)]
            SEEN.with_borrow_mut(|seen| seen.not_judged.push((items, sort(&failure))));
            tracing::warn!(
                user_id,
                %failure,
                items,
                "[chat-remember] second-pass items could not be judged against pass-1 notToKeep; dropping second-pass result"
            );
        }
        Note::Counted(counts) => asked::counted(user_id, &counts),
        // Logged where it is done.
        #[cfg(test)]
        Note::NotPlaced { why } => SEEN.with_borrow_mut(|seen| seen.not_placed.push(why)),
        #[cfg(not(test))]
        Note::NotPlaced { .. } => {}
    }
}

/// What it came to here (of a failure, the sort), and told, and what was
/// counted of what they asked not to keep.
struct Here {
    came: Result<Effect, String>,
    told: Told,
    not_judged: Vec<NotJudged>,
    counts: Tally,
}

/// The sort of `failure`, whole: nothing said.
fn sort(failure: &Failure) -> String {
    format!("{failure:?}")
}

/// Held to with what is on either lane come first, for either may have.
fn held_to(tape: &Tape, begun: &Pass, here: &Here) -> Verdict {
    let mut held = with_first(tape, step::Lane::Doubts, begun, here);
    let other = with_first(tape, step::Lane::Again, begun, here);
    held.another_order |= held != other;
    held
}

fn with_first(tape: &Tape, first: step::Lane, begun: &Pass, here: &Here) -> Verdict {
    let mut replayed = keeping::replay_pass(tape, begun.owner, first, || step::pass(begun.clone()));
    let mut held = Verdict::of(&replayed);
    held.another_order = replayed.over_first.iter().any(|over| *over != first)
        || replayed.over_first.len() != replayed.beside;
    match replayed
        .done
        .take()
        .map(|done| outcome(done).and_then(as_here))
    {
        // Gone another way, what it told is of no more.
        None => return held,
        Some(Err(_)) => held.another_end = true,
        Some(Ok((came, told))) => {
            held.another_end = !same_end(&came, &here.came) || told != here.told;
        }
    }
    held.told_otherwise = told_otherwise(replayed, here);
    held
}

/// Whether what the core tells of it is not what was told and counted here.
fn told_otherwise(replayed: Replayed, here: &Here) -> bool {
    let (mut again, mut left, mut counts) = (0, 0, Tally::default());
    let mut not_judged = Vec::new();
    for note in replayed.notes {
        match note {
            Note::AskedAgain { lines } => again += lines,
            Note::LeftOut { lines } => left += lines,
            Note::Counted(of) => {
                let more = asked::tally_of(&of);
                (counts.iter_mut().zip(more)).for_each(|(all, more)| *all += more);
            }
            Note::NotJudged { items, why } => not_judged.push((items, sort(&asked::failed(why)))),
            // Held to the tape itself.
            Note::NotPlaced { .. } | Note::Judged => {}
            // Told once a pass is over.
            Note::Nodes(_) => return true,
        }
    }
    (again, left, counts) != (here.told.asked_again, here.told.left, here.counts)
        || not_judged != here.not_judged
}

fn same_end(one: &Result<Effect, Failure>, here: &Result<Effect, String>) -> bool {
    match (one, here) {
        (Ok(Effect::NoChange), Ok(Effect::NoChange)) => true,
        (
            Ok(Effect::SettledFromLines {
                updates,
                settled,
                rest,
                read,
                partway,
                let_go,
            }),
            Ok(Effect::SettledFromLines {
                updates: other_updates,
                settled: other_settled,
                rest: other_rest,
                read: other_read,
                partway: other_partway,
                let_go: other_let_go,
            }),
        ) => {
            updates == other_updates
                && settled == other_settled
                && rest == other_rest
                && read == other_read
                && partway == other_partway
                && let_go == other_let_go
        }
        (Err(one), Err(here)) => sort(one) == *here,
        _ => false,
    }
}

fn id(message: &str) -> Result<i32, Astray> {
    message.parse().map_err(|_| Astray("no message of ours"))
}

/// What the core came to, as it is here, and what it tells.
fn as_here(outcome: pass::Outcome) -> Result<(Result<Effect, Failure>, Told), Astray> {
    Ok(match outcome {
        Ok(Some(commit)) => {
            let (effect, told) = effect(commit)?;
            (Ok(effect), told)
        }
        Ok(None) => (Ok(Effect::NoChange), Told::default()),
        Err(failure) => (Err(asked::failed(failure)), Told::default()),
    })
}

fn effect(commit: ToCommit) -> Result<(Effect, Told), Astray> {
    let said_from = (commit.rests.into_iter())
        .map(|(evidence, rests)| {
            let lines = (rests.messages.iter().map(|one| id(one))).collect::<Result<_, _>>()?;
            let first = rests.first;
            Ok((evidence, Rests { first, lines }))
        })
        .collect::<Result<_, Astray>>()?;
    let updates = ChatMemoryUpdates {
        updates: commit.updates.into_iter().map(Into::into).collect(),
        said: commit.said,
        put_onto: commit.put_onto,
        asked: commit.asked,
        said_new: match commit.what_she_had {
            true => SaidNew::WhatSheHad,
            false => SaidNew::default(),
        },
        taken_back_in: (commit.taken_back_in.into_iter())
            .map(|(place, message)| Ok((place, id(&message)?)))
            .collect::<Result<_, Astray>>()?,
        said_from,
    };
    let effect = Effect::SettledFromLines {
        settled: vec![Vec::new(); updates.updates.len()],
        updates,
        rest: commit.rest,
        read: (commit.read.iter())
            .map(|line| Ok((line.at.0, id(&line.message)?)))
            .collect::<Result<_, Astray>>()?,
        partway: (commit.partway)
            .map(|partway| id(&partway.message).map(|id| (id, partway.parts)))
            .transpose()?,
        let_go: (commit.let_go.iter().map(|one| id(one))).collect::<Result<_, _>>()?,
    };
    let dropped = commit.dropped;
    let told = Told {
        from: commit.from,
        asked_again: commit.asked_again,
        left: commit.left,
        dropped: DropCounts {
            parse: dropped.parse,
            doubts_taken_back: dropped.doubts_taken_back,
            again_taken_back: dropped.again_taken_back,
            already_dropped: dropped.already_dropped,
            not_to_keep_dropped: dropped.not_to_keep_dropped,
            kept_lasting: dropped.kept_lasting,
        },
    };
    Ok((effect, told))
}

#[cfg(test)]
#[path = "stepped_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "stepped_place_tests.rs"]
mod place_tests;
