//! The core's steps held to the way a talk was gone over here, beside it:
//! while the site's settings say so (`super::way`), a job is gone over as it
//! always was, on tapes (`super::tape`); once it is over, with all that
//! follows its commit, the core's steps are given what is on them
//! (`super::check`). Nothing is written by them and no model is asked.
//!
//! One job's tapes are gone over at a time, apart from the queue of jobs, and
//! no more than [`WAITING`] wait, with [`ROOM_WAITING`] on them; a job's hold
//! no more than [`ROOM`]. What is past any is not held to, and counted.
//! Whatever goes wrong here, the job itself goes on as though it were not on
//! a tape.
//!
//! What people said is on the tapes: what is logged and counted is where the
//! two part, by lane, step and sort, and never what was said; one that breaks
//! prints nothing ([`quietly`]), for what it prints may quote it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::check::{Differs, How, Replayed};
use super::port::Lane;
use super::tape::Tape;
use super::way::{Part, Way};
use crate::services::agent::merope::{background, clock};

/// Bytes on the tapes of one job, at most.
pub(super) const ROOM: usize = 32 << 20;
/// Jobs whose tapes wait to be gone over, at most, and the bytes on them all.
const WAITING: usize = 8;
const ROOM_WAITING: usize = 2 * ROOM;

/// How the core's steps held to a tape. Of nothing that was said.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Verdict {
    /// How many things were wanted the same, by lane, and by step on it.
    pub lanes: BTreeMap<Option<Lane>, usize>,
    pub steps: BTreeMap<(Option<Lane>, &'static str), usize>,
    /// Where they part, and at what the core wanted there.
    pub differs: Vec<(Differs, &'static str)>,
    /// Gone over to its end here, and not by them.
    pub unended: bool,
    /// The same but for what it came to, or what is counted and told of it.
    pub another_end: bool,
    pub told_otherwise: bool,
    /// What went on side by side ended in another order than was said, or
    /// came to something else by which of them ended first.
    pub another_order: bool,
    /// Asked with another time to answer in: no difference by itself.
    pub other_limits: usize,
    /// How often two lanes were open at once.
    pub beside: usize,
    /// What the core told.
    #[cfg(test)]
    pub notes: Vec<myriad_memory::keep::step::Note>,
}

impl Verdict {
    /// As far as going over the tape tells it.
    pub(in crate::services::agent::merope) fn of(replayed: &Replayed) -> Self {
        Self {
            lanes: replayed.by_lane.clone(),
            steps: replayed.by_step.clone(),
            differs: (replayed.differs.into_iter())
                .map(|differs| (differs, replayed.at))
                .collect(),
            unended: replayed.differs.is_none() && (replayed.cut || replayed.done.is_none()),
            other_limits: replayed.other_limits,
            beside: replayed.beside,
            #[cfg(test)]
            notes: replayed.notes.clone(),
            ..Self::default()
        }
    }

    /// Each sort of difference there is.
    fn sorts(&self) -> Vec<&'static str> {
        let parts = self.differs.iter().map(|(differs, _)| match differs.how {
            How::AnotherKind => "anotherKind",
            How::AskedOtherwise => "askedOtherwise",
            How::More => "more",
            How::Less => "less",
            How::Broke => "broke",
        });
        let ends = [
            (self.unended, "unended"),
            (self.another_end, "anotherEnd"),
            (self.told_otherwise, "toldOtherwise"),
            (self.another_order, "anotherOrder"),
        ];
        let ends = ends.into_iter().filter_map(|(so, sort)| so.then_some(sort));
        parts.chain(ends).collect()
    }

    /// Red where anything is not the same.
    #[cfg(test)]
    pub(in crate::services::agent::merope) fn holds(&self) {
        assert!(self.sorts().is_empty(), "not the same: {self:?}");
        assert_eq!(self.other_limits, 0, "asked for longer or less long");
    }
}

/// Why a tape has not all that was asked of the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Spoiled {
    /// There was more than there is room for.
    TooMuch,
    /// Putting something on it broke.
    Broke,
}

type Compare = Box<dyn FnOnce(Tape) -> Verdict + Send>;

/// One job, and what of it is to be held to.
struct Round {
    way: Way,
    held: Vec<(Part, Tape, Compare)>,
    weight: usize,
    /// Tapes begun, and not over.
    open: u64,
    spoiled: Option<Spoiled>,
}

tokio::task_local! {
    static ROUND: RefCell<Round>;
}

impl Round {
    fn new(way: Way) -> Self {
        Self {
            way,
            held: Vec::new(),
            weight: 0,
            open: 0,
            spoiled: None,
        }
    }

    fn takes(&mut self, part: Part, tape: Tape, compare: Compare) {
        self.weight = self.weight.saturating_add(tape.weight());
        self.spoiled = self.spoiled.or(tape.spoiled());
        if self.spoiled.is_some() {
            self.held.clear();
        } else {
            self.held.push((part, tape, compare));
        }
    }

    /// All of it held to, counted and logged.
    fn compared(self) {
        let begun = Instant::now();
        let verdicts: Vec<_> = (self.held.into_iter())
            .map(|(part, tape, compare)| (part, quietly(move || compare(tape))))
            .collect();
        let took = begun.elapsed();
        counting(|counts| counts.compared(&verdicts, took));
        let (mut things, mut other) = (0, 0);
        for (part, verdict) in &verdicts {
            let part = part.name();
            let Some(verdict) = verdict else {
                other += 1;
                tracing::warn!(
                    part,
                    "[settling-beside] holding the core's steps to it broke"
                );
                continue;
            };
            things += verdict.lanes.values().sum::<usize>();
            let sorts = verdict.sorts();
            if sorts.is_empty() {
                continue;
            }
            other += 1;
            let at = verdict.differs.first();
            let lane = at.map(|(differs, _)| lane_name(differs.lane));
            let nth = at.map(|(differs, _)| differs.nth);
            let step = at.map(|(_, step)| *step);
            tracing::warn!(
                part,
                ?sorts,
                lane,
                nth,
                step,
                "[settling-beside] the core's steps go another way"
            );
        }
        tracing::info!(
            held = verdicts.len(),
            things,
            other,
            took_ms = millis(took),
            "[settling-beside] a job held to by the core's steps"
        );
    }
}

/// The way of the job this is of; of none, as it always went.
pub(super) fn way() -> Way {
    ROUND
        .try_with(|round| round.borrow().way)
        .unwrap_or(Way::Here)
}

/// What there is room for on a tape begun now.
pub(super) fn room() -> usize {
    ROUND
        .try_with(|round| ROOM.saturating_sub(round.borrow().weight))
        .unwrap_or(ROOM)
}

/// A tape is begun; not over by the end of the job, it was cut off.
pub(super) fn opened() {
    let _ = ROUND.try_with(|round| round.borrow_mut().open += 1);
}

pub(super) fn over() {
    let _ = ROUND.try_with(|round| round.borrow_mut().open -= 1);
}

/// `tape`, held to by `compare` once the job it is of is over. In a test that
/// says the way of `part` itself, now: what comes of it.
pub(in crate::services::agent::merope) fn compare(
    part: Part,
    tape: Tape,
    compare: impl FnOnce(Tape) -> Verdict + Send + 'static,
) -> Option<Verdict> {
    #[cfg(test)]
    if part.said().is_some() {
        return Some(compare(tape));
    }
    let _ = ROUND.try_with(|round| round.borrow_mut().takes(part, tape, Box::new(compare)));
    None
}

/// `job`, all of it gone the way the settings say as it begins, and held to
/// after if they say so.
pub(in crate::services::agent::merope) async fn around<F: Future>(job: F) -> F::Output {
    let way = Way::as_set().await;
    let job = Box::pin(job);
    if way == Way::Here {
        return job.await;
    }
    let (came, round) = ROUND
        .scope(RefCell::new(Round::new(way)), async {
            let came = job.await;
            (came, ROUND.with(|round| round.replace(Round::new(way))))
        })
        .await;
    if way == Way::Taped {
        hand_over(round);
    }
    came
}

/// Not waited for: what comes after the job goes on as though it were not
/// held to.
fn hand_over(round: Round) {
    let cut_off = round.open;
    let spoiled = round.spoiled;
    counting(|counts| {
        counts.cut_off += cut_off;
        match spoiled {
            Some(Spoiled::TooMuch) => counts.too_much += 1,
            Some(Spoiled::Broke) => counts.not_taped += 1,
            None => {}
        }
    });
    if spoiled.is_some() || round.held.is_empty() {
        return;
    }
    let taken = queue().takes(round);
    match taken {
        Taken::Waits => {}
        Taken::Full => not_held(1),
        Taken::Begins => {
            // Never begun, it is let go of all the same.
            let going = Going { over: false };
            background::spawn("the core's steps held to a job", goes(going));
        }
    }
}

/// Jobs whose tapes wait to be gone over, and whether any are being.
struct Queue {
    waiting: VecDeque<Round>,
    going: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Taken {
    /// None are being gone over: this is to begin it.
    Begins,
    Waits,
    Full,
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());

fn queue() -> MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Queue {
    const fn new() -> Self {
        Self {
            waiting: VecDeque::new(),
            going: false,
        }
    }

    fn takes(&mut self, round: Round) -> Taken {
        let weight: usize = self.waiting.iter().map(|round| round.weight).sum();
        if self.waiting.len() >= WAITING || weight + round.weight > ROOM_WAITING {
            return Taken::Full;
        }
        self.waiting.push_back(round);
        match std::mem::replace(&mut self.going, true) {
            true => Taken::Waits,
            false => Taken::Begins,
        }
    }

    fn next(&mut self) -> Option<Round> {
        let next = self.waiting.pop_front();
        self.going = next.is_some();
        next
    }
}

/// Held while they are gone over: let go of before the last, as the site
/// stops, those left are not held to.
struct Going {
    over: bool,
}

impl Drop for Going {
    fn drop(&mut self) {
        if !self.over {
            let mut queue = queue();
            let left = std::mem::take(&mut queue.waiting).len();
            queue.going = false;
            drop(queue);
            not_held(left as u64);
        }
    }
}

async fn goes(mut going: Going) {
    while !background::stopping() {
        let next = queue().next();
        let Some(round) = next else {
            going.over = true;
            return;
        };
        // Nothing in it waits: it is all work.
        if tokio::task::spawn_blocking(move || round.compared())
            .await
            .is_err()
        {
            counting(|counts| counts.broke += 1);
        }
    }
}

fn not_held(more: u64) {
    counting(|counts| counts.not_held += more);
}

/// Something of it gone over by the core's steps, and whether they went
/// astray.
pub(in crate::services::agent::merope) fn by_core(part: Part, astray: bool) {
    #[cfg(test)]
    BY_CORE.with_borrow_mut(|all| all.push((part, astray)));
    counting(|counts| {
        *counts.by_core.entry(part.name()).or_default() += 1;
        if astray {
            *counts.astray.entry(part.name()).or_default() += 1;
        }
    });
}

#[cfg(test)]
thread_local! {
    /// Of this thread alone, for others' are counted with it.
    static BY_CORE: RefCell<Vec<(Part, bool)>> = const { RefCell::new(Vec::new()) };
}

/// What was gone over by them on this thread since this was last asked.
#[cfg(test)]
pub(in crate::services::agent::merope) fn gone_by_core() -> Vec<(Part, bool)> {
    BY_CORE.take()
}

/// Where they parted last.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Parted {
    at: String,
    part: &'static str,
    sorts: Vec<&'static str>,
    lane: Option<&'static str>,
    nth: Option<usize>,
    step: Option<&'static str>,
}

/// How the core's steps fared since the site started, for its status: counts
/// and names only.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Counts {
    /// Jobs held to, and of those what of it was, by part.
    jobs: u64,
    held: BTreeMap<&'static str, u64>,
    /// Things wanted the same: part, lane and step.
    steps: BTreeMap<String, u64>,
    /// What of it was not the same, and by what sort of difference.
    differs: u64,
    sorts: BTreeMap<&'static str, u64>,
    last_parted: Option<Parted>,
    other_limits: u64,
    /// Holding the core's steps to it broke.
    broke: u64,
    /// Not held to: cut off in the middle, more than there is room for, not
    /// put on a tape, or too many waiting (or the site stopping).
    cut_off: u64,
    too_much: u64,
    not_taped: u64,
    not_held: u64,
    took_ms: u64,
    most_ms: u64,
    /// Gone over by the core's steps, and of those gone astray, by part.
    by_core: BTreeMap<&'static str, u64>,
    astray: BTreeMap<&'static str, u64>,
}

impl Counts {
    fn compared(&mut self, verdicts: &[(Part, Option<Verdict>)], took: Duration) {
        self.jobs += 1;
        self.took_ms += millis(took);
        self.most_ms = self.most_ms.max(millis(took));
        for (part, verdict) in verdicts {
            let part = part.name();
            *self.held.entry(part).or_default() += 1;
            let Some(verdict) = verdict else {
                self.broke += 1;
                continue;
            };
            for ((lane, step), same) in &verdict.steps {
                let step = format!("{part}.{}.{step}", lane_name(*lane));
                *self.steps.entry(step).or_default() += *same as u64;
            }
            self.other_limits += verdict.other_limits as u64;
            let sorts = verdict.sorts();
            if sorts.is_empty() {
                continue;
            }
            self.differs += 1;
            for sort in &sorts {
                *self.sorts.entry(sort).or_default() += 1;
            }
            let at = verdict.differs.first();
            self.last_parted = Some(Parted {
                at: clock::now().to_rfc3339(),
                part,
                sorts,
                lane: at.map(|(differs, _)| lane_name(differs.lane)),
                nth: at.map(|(differs, _)| differs.nth),
                step: at.map(|(_, step)| *step),
            });
        }
    }
}

static COUNTS: Mutex<Option<Counts>> = Mutex::new(None);

fn counting<T>(count: impl FnOnce(&mut Counts) -> T) -> T {
    let mut counts = COUNTS.lock().unwrap_or_else(PoisonError::into_inner);
    count(counts.get_or_insert_default())
}

/// [`Counts`] so far.
pub(crate) fn counts() -> Counts {
    counting(|counts| counts.clone())
}

fn lane_name(lane: Option<Lane>) -> &'static str {
    match lane {
        None => "none",
        Some(Lane::Pass) => "pass",
        Some(Lane::Doubts) => "doubts",
        Some(Lane::Again) => "again",
        Some(Lane::Nodes) => "nodes",
    }
}

fn millis(took: Duration) -> u64 {
    u64::try_from(took.as_millis()).unwrap_or(u64::MAX)
}

thread_local! {
    static QUIET: Cell<bool> = const { Cell::new(false) };
    /// Where in the code it broke last while [`QUIET`].
    static BROKE_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// What `work` gives, or nothing as it breaks; and then nothing is printed of
/// it, for a panic may say the words it broke on: only where in the code is
/// logged.
pub(super) fn quietly<T>(work: impl FnOnce() -> T) -> Option<T> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !QUIET.try_with(Cell::get).unwrap_or(false) {
                return before(info);
            }
            let at = info.location();
            let at = at.map(|at| format!("{}:{}", at.file(), at.line()));
            let _ = BROKE_AT.try_with(|broke_at| broke_at.replace(at));
        }));
    });
    let before = QUIET.replace(true);
    let came = panic::catch_unwind(AssertUnwindSafe(work)).ok();
    QUIET.set(before);
    if came.is_none() {
        let at = BROKE_AT.take();
        tracing::error!(at, "[Merope] going over a talk broke");
    }
    came
}

#[cfg(test)]
#[path = "beside_tests.rs"]
pub(super) mod tests;
