//! What a stretch of a private talk kept for good put on her nodes, and how
//! their life stands by it, gone over by the core's steps
//! (`myriad_memory::keep::pass::nodes`): beside the way it is gone over here,
//! held to it, or instead of it (`keeping::way`). A group's goes as here
//! always: the core has none of those.
//!
//! In tests its part goes its own way ([`on`]), or as `MYRIAD_NODES_WAY` says
//! (`taped`, `stepped`).

use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicU64;

use futures::future::BoxFuture;
use myriad_memory::keep::pass::nodes::{Begun, Came, Committed, Fact, Of, Outcome, Told, Why};
use myriad_memory::keep::step::{self, Done, Note};
use sea_orm::DatabaseConnection;

use super::standing::{ASKED_AGAIN, NOT_WRITTEN, UNANSWERED, UNREADABLE, counted, log_left};
use super::{Error, audience, facts};
use crate::services::agent::memory::unified::Audience;
use crate::services::agent::merope::chat_remember::ChatMemoryUpdates;
use crate::services::agent::merope::keeping::{self, Astray, Part, Tape, Verdict, Way};
#[cfg(test)]
use crate::services::agent::merope::keeping::{Differs, On};
use crate::services::her_log::pen::Thought;

/// What was gone over by the core's steps on this thread, or held to them.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Seen {
    /// How often something was gone over by the core's steps, and not here.
    pub stepped: usize,
    /// How often something was held to a tape, and how many things asked of
    /// the port were the same.
    pub times: usize,
    pub same: usize,
    /// How often, whichever way of the two, it was of what is on her nodes
    /// already.
    pub put: usize,
    pub differs: Vec<Differs>,
    /// The same but for what it came to.
    pub ends: usize,
    /// What each came to, and all that was told: ids, keys and counts alone.
    pub came: Vec<Outcome>,
    pub told: Vec<Told>,
}

/// What is counted of it: how much of each of [`COUNTED`].
pub(in crate::services::agent::merope) type Tally = [u64; 4];

static COUNTED: [&AtomicU64; 4] = [&ASKED_AGAIN, &UNANSWERED, &UNREADABLE, &NOT_WRITTEN];

/// What it came to here.
#[derive(Default)]
struct Here {
    placed: Option<Result<usize, Why>>,
    written: Option<Result<usize, Why>>,
}

impl Here {
    /// What it came to, as the core tells it; none where it was not told to
    /// its end.
    fn ended(self) -> Option<Outcome> {
        Some(match self.placed? {
            Ok(placed) => Ok(Came {
                placed,
                written: self.written?,
            }),
            Err(why) => Err(why),
        })
    }
}

#[cfg(test)]
thread_local! {
    static SEEN: RefCell<Seen> = RefCell::default();
}

tokio::task_local! {
    static HERE: RefCell<Here>;
    static TALLY: Cell<Tally>;
}

/// It goes `way` on this thread, till what is given back is dropped.
#[cfg(test)]
pub(in crate::services::agent::merope) fn on(way: Way) -> On {
    SEEN.set(Seen::default());
    Part::Nodes.on(way)
}

/// What was seen since the way was last said.
#[cfg(test)]
pub(in crate::services::agent::merope) fn seen() -> Seen {
    SEEN.with_borrow(Seen::clone)
}

/// As here too within a tape, which is of that.
fn way() -> Way {
    match keeping::taping() {
        true => Way::Here,
        false => Part::Nodes.way(),
    }
}

/// Her mind is on another device, and nothing is put.
pub(super) fn elsewhere() {
    let _ = HERE.try_with(|here| here.borrow_mut().placed = Some(Err(Why::MindElsewhere)));
}

/// How many rows say how their life stands now.
pub(super) fn stands(written: &Result<usize, Error>) {
    let _ = HERE.try_with(|here| here.borrow_mut().written = Some(as_told(written)));
}

/// How many facts were placed, at its end.
pub(super) fn ended(placed: &Result<usize, Error>) {
    let _ = HERE.try_with(|here| here.borrow_mut().placed = Some(as_told(placed)));
}

fn as_told(came: &Result<usize, Error>) -> Result<usize, Why> {
    came.as_ref().copied().map_err(keeping::why)
}

/// `facts::settled`, gone `here` or another way.
pub(super) fn settled<'a>(
    db: &'a DatabaseConnection,
    user_id: i32,
    site_owner: Option<i32>,
    present: &'a Audience,
    updates: &'a ChatMemoryUpdates,
    here: impl Future<Output = ()> + Send + 'a,
) -> BoxFuture<'a, ()> {
    let way = way();
    if user_id <= 0 || present.is_group() || way == Way::Here {
        return Box::pin(here);
    }
    let begun = committed(user_id, site_owner, updates);
    if way == Way::Stepped {
        return Box::pin(settled_by_steps(db, begun));
    }
    Box::pin(async move {
        let here = HERE.scope(RefCell::default(), async {
            here.await;
            HERE.with(RefCell::take)
        });
        let ((here, tape), counts) = tallied(keeping::taped(here)).await;
        beside(tape, begun, here, counts);
    })
}

/// Where the core begins on what a stretch kept for good.
fn committed(user_id: i32, site_owner: Option<i32>, updates: &ChatMemoryUpdates) -> Begun {
    let audience = audience::private_talk(user_id, site_owner);
    let facts = (updates.updates.iter()).filter_map(|update| {
        Some(Committed {
            fact: update.fact.clone()?,
            topic: update.topic.clone(),
            standing: update.standing.clone(),
        })
    });
    Begun {
        owner: user_id,
        of: Of::Committed {
            their_key: audience::person_key(&audience, user_id),
            facts: facts.collect(),
        },
        audience,
    }
}

/// By the core's steps to the end; counted and logged as here.
async fn settled_by_steps(db: &DatabaseConnection, begun: Begun) {
    let (came, failed) = by_steps(db, begun, None).await;
    let Came { placed, written } = match came {
        Ok(came) => came,
        Err(Why::MindElsewhere) => {
            tracing::info!(
                "[memory-nodes] what a stretch kept not put on nodes: her mind is elsewhere"
            );
            return;
        }
        Err(why) => {
            let error = as_here(why, failed);
            tracing::warn!(%error, "[memory-nodes] what a stretch kept not put on nodes");
            return;
        }
    };
    match written {
        Ok(0) => {}
        Ok(written) => tracing::info!(written, "[memory-nodes] how their life stands is written"),
        Err(why) => {
            let error = as_here(why, failed);
            tracing::warn!(%error, "[memory-nodes] how their life stands not written");
        }
    }
    if placed > 0 {
        tracing::info!(placed, "[memory-nodes] what a stretch kept is on her nodes");
    }
}

/// `standing::after_settled` of what a stretch never read kept, another way
/// than here; none as it is gone here.
#[allow(clippy::too_many_arguments)]
pub(super) fn after_settled<'a>(
    db: &'a DatabaseConnection,
    user_id: i32,
    owner: i32,
    present: &'a Audience,
    audience: &'a str,
    facts: &'a [facts::Fact],
    replaced: &'a [String],
    pen: &'a Thought,
) -> Option<BoxFuture<'a, Result<usize, Error>>> {
    let way = way();
    // Their own talk with her, as every private one is: of another's the
    // core has none.
    if present.is_group() || user_id != owner || way == Way::Here {
        return None;
    }
    let put = |fact: &facts::Fact| Fact {
        memory: fact.memory.clone(),
        text: fact.text.clone(),
        standing: fact.standing.clone(),
        replaced: replaced.contains(&fact.memory),
    };
    let begun = Begun {
        owner,
        audience: audience.to_string(),
        of: Of::Put(facts.iter().map(put).collect()),
    };
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| seen.put += 1);
    match way {
        Way::Stepped => Some(Box::pin(async move {
            let (came, failed) = by_steps(db, begun, Some(pen)).await;
            let written = came.and_then(|came| came.written);
            written.map_err(|why| as_here(why, failed))
        })),
        _ => Some(Box::pin(async move {
            let here = async {
                let came = super::standing::after_settled(
                    db, user_id, owner, present, audience, facts, replaced, pen,
                )
                .await;
                let written = as_told(&came);
                (came, written)
            };
            let (((came, written), tape), counts) = tallied(keeping::taped(here)).await;
            let here = Here {
                placed: Some(Ok(0)),
                written: Some(written),
            };
            beside(tape, begun, here, counts);
            came
        })),
    }
}

/// What ended it, as it is told here.
fn as_here(why: Why, failed: Option<Error>) -> Error {
    match why {
        Why::MindElsewhere => Error::NoPen,
        Why::Refused(why) => Error::Refused(why),
        Why::Failed => failed.unwrap_or_else(not_said_why),
    }
}

fn not_said_why() -> Error {
    Error::Refused(keeping::NOT_SAID_WHY.into())
}

async fn by_steps(
    db: &DatabaseConnection,
    begun: Begun,
    pen: Option<&Thought>,
) -> (Outcome, Option<Error>) {
    let done = keeping::run_nodes(db, begun, pen, &noted).await;
    keeping::by_core(Part::Nodes, done.is_err());
    let (came, failed) =
        done.unwrap_or_else(|astray| (Err(Why::Refused(astray.to_string())), None));
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| {
        seen.stepped += 1;
        seen.came.push(came.clone());
    });
    (came, failed)
}

/// Counted and logged as here; `failed`, why what was written last was not.
fn noted(what: Told, failed: Option<Error>) {
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| seen.told.push(what.clone()));
    match what {
        Told::NotPut { node } => {
            let error = failed.unwrap_or_else(not_said_why);
            tracing::warn!(%error, node, "[memory-nodes] facts not put on a node");
        }
        Told::AskedAgain { operation, asked } => {
            let total = counted(&ASKED_AGAIN);
            tracing::info!(
                operation,
                asked,
                total,
                "[memory-nodes] how things stand: asked again"
            );
        }
        Told::Unanswered { operation, asked } => {
            let total = counted(&UNANSWERED);
            tracing::warn!(
                operation,
                asked,
                total,
                "[memory-nodes] how things stand: no answer, not written"
            );
        }
        Told::NoAnswer { building: true } => {
            tracing::info!("[memory-nodes] how things stand on a node not built: no answer");
        }
        Told::NoAnswer { building: false } => {
            tracing::info!("[memory-nodes] how things stand not asked: no answer");
        }
        Told::Unreadable { building: true } => {
            let total = counted(&UNREADABLE);
            tracing::info!(
                total,
                "[memory-nodes] how things stand on a node not built: the answer read as nothing"
            );
        }
        Told::Unreadable { building: false } => {
            let total = counted(&UNREADABLE);
            tracing::info!(
                total,
                "[memory-nodes] how things stand not written: the answer read as nothing"
            );
        }
        Told::ItemsLeftOut {
            node,
            kept,
            dropped,
        } => tracing::info!(
            %node,
            kept,
            ?dropped,
            "[memory-nodes] how things stand on a node: items left out"
        ),
        Told::LeftAsItIs { memory, left } => log_left(memory.as_deref(), &left),
        Told::NotWritten { node } => {
            let error = failed.unwrap_or_else(not_said_why);
            let total = counted(&NOT_WRITTEN);
            tracing::warn!(%error, node, total, "[memory-nodes] how things stand not written");
        }
    }
}

/// The core's steps to be held to what is on `tape`, all that was asked for
/// and told here, and what they come to and count, to what it came to `here`
/// and what was counted.
fn beside(tape: Tape, begun: Begun, here: Here, counts: Tally) {
    let here = here.ended();
    #[cfg(test)]
    SEEN.with_borrow_mut(|seen| seen.came.extend(here.clone()));
    let held = keeping::compare(Part::Nodes, tape, move |tape| {
        held_to(&tape, begun, here.as_ref(), counts)
    });
    #[cfg(test)]
    if let Some(held) = held {
        SEEN.with_borrow_mut(|seen| {
            seen.times += 1;
            seen.same += held.lanes.values().sum::<usize>();
            seen.differs
                .extend(held.differs.iter().map(|(differs, _)| *differs));
            seen.ends += usize::from(held.another_end);
            seen.told.extend(told(&held.notes).unwrap());
        });
        held.holds();
    }
    #[cfg(not(test))]
    drop(held);
}

fn held_to(tape: &Tape, begun: Begun, here: Option<&Outcome>, counts: Tally) -> Verdict {
    let owner = begun.owner;
    let Ok(begins) = step::nodes(begun) else {
        // Of no private talk: the core has it end before it begins.
        return Verdict {
            another_end: true,
            ..Verdict::default()
        };
    };
    let replayed = keeping::replay_nodes(tape, owner, || begins);
    let mut held = Verdict::of(&replayed);
    if let Some(done) = &replayed.done {
        held.another_end = !matches!(done, Done::Nodes(came) if Some(&**came) == here);
        held.told_otherwise = told(&replayed.notes).map(|told| tally_of(&told)) != Ok(counts);
    }
    held
}

/// What is told of putting things on her nodes, and nothing else.
fn told(notes: &[Note]) -> Result<Vec<Told>, Astray> {
    let told = |note: &Note| match note {
        Note::Nodes(told) => Ok(told.clone()),
        _ => Err(Astray("told of a pass alone")),
    };
    notes.iter().map(told).collect()
}

/// What [`noted`] counts of all that is `told`.
fn tally_of(told: &[Told]) -> Tally {
    let of = |is: fn(&Told) -> bool| told.iter().filter(|told| is(told)).count() as u64;
    [
        of(|told| matches!(told, Told::AskedAgain { .. })),
        of(|told| matches!(told, Told::Unanswered { .. })),
        of(|told| matches!(told, Told::Unreadable { .. })),
        of(|told| matches!(told, Told::NotWritten { .. })),
    ]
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
pub(super) fn tally(one: &AtomicU64, more: u64) {
    let _ = TALLY.try_with(|tally| {
        let mut counts = tally.get();
        let nth = COUNTED.iter().position(|each| std::ptr::eq(*each, one));
        if let Some(nth) = nth {
            counts[nth] += more;
        }
        tally.set(counts);
    });
}

#[cfg(test)]
#[path = "stepped_tests.rs"]
mod tests;
