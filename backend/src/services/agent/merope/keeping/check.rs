//! The core's steps held to a tape: given what the way here got, they want
//! the same things, in the same order, asked in the same words. Nothing is
//! asked of the port. What differs is told by where and what sort it is,
//! never by what was said.

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use myriad_memory::keep::Model;
use myriad_memory::keep::pass::{Read, What};
use myriad_memory::keep::step::{self, Deadline, Done, Got, Next, Note, State, Want, step};

use super::beside::quietly;
use super::port::Lane;
use super::tape::{Kept, Tape, Wanted};
use super::{host, kinds, reads};
use crate::services::agent::merope::memory_nodes::audience;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::services::agent::merope) enum How {
    /// Something else was wanted there.
    AnotherKind,
    /// The same, asked for otherwise.
    AskedOtherwise,
    /// The core wants more than was asked for.
    More,
    /// The core is done, and more was asked for.
    Less,
    /// The core broke, or did not take what it got.
    Broke,
}

/// Where they first differ: the `nth` on its lane, from one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Differs {
    pub lane: Option<Lane>,
    pub nth: usize,
    pub how: How,
}

#[derive(Default)]
pub(in crate::services::agent::merope) struct Replayed {
    /// What it came to, gone over to its end.
    pub done: Option<Done>,
    pub differs: Option<Differs>,
    /// How many were compared and are the same, and by the lane they are on.
    pub same: usize,
    pub by_lane: BTreeMap<Option<Lane>, usize>,
    /// And by what was wanted there; `at`, what was wanted last.
    pub by_step: BTreeMap<(Option<Lane>, &'static str), usize>,
    pub at: &'static str,
    /// Of the asks, those that might have taken longer or less long. None,
    /// for the core is given the time left that is on the tape: apart from
    /// `differs`, for the one who compares to hold it to.
    pub other_limits: usize,
    /// The tape ends in the middle of something, cut off there.
    pub cut: bool,
    /// How often two lanes were open at once, and which of them was over
    /// first each time.
    pub beside: usize,
    pub over_first: Vec<step::Lane>,
    /// What is told but for an answer that reads: what it counts is on no
    /// tape.
    pub notes: Vec<Note>,
}

/// What `begin` begins, given what is on `tape`, all of it on `lane`; timed,
/// it was told by `until`.
pub(in crate::services::agent::merope) fn replay(
    tape: Tape,
    lane: Option<Lane>,
    until: Option<Instant>,
    begin: impl FnOnce() -> (State, Next),
) -> Replayed {
    let mut held = Held::to(&tape);
    held.timed = until;
    held.replay(lane, step::Lane::Pass, begin)
}

/// A pass of `owner`'s talk that `begin` begins, given what is on `tape`:
/// where two lanes are open, what is on `first` came first.
pub(in crate::services::agent::merope) fn replay_pass(
    tape: &Tape,
    owner: i32,
    first: step::Lane,
    begin: impl FnOnce() -> (State, Next),
) -> Replayed {
    let mut held = Held::to(tape);
    held.owner = Some(owner);
    held.replay(Some(Lane::Pass), first, begin)
}

/// What `begin` begins on her nodes, of `owner`'s talk, given what is on
/// `tape`.
pub(in crate::services::agent::merope) fn replay_nodes(
    tape: &Tape,
    owner: i32,
    begin: impl FnOnce() -> (State, Next),
) -> Replayed {
    let mut held = Held::to(tape);
    held.owner = Some(owner);
    held.replay(Some(Lane::Nodes), step::Lane::Nodes, begin)
}

pub(super) fn lane_of(lane: step::Lane) -> Lane {
    match lane {
        step::Lane::Pass => Lane::Pass,
        step::Lane::Doubts => Lane::Doubts,
        step::Lane::Again => Lane::Again,
        step::Lane::Nodes => Lane::Nodes,
    }
}

/// What is left on the tape, lane by lane, and what the core goes by.
#[derive(Default)]
struct Held<'a> {
    on: BTreeMap<Option<Lane>, VecDeque<&'a Kept>>,
    timed: Option<Instant>,
    owner: Option<i32>,
    /// By [`step::Deadline`], as each was begun on the tape.
    deadlines: [Option<Instant>; 3],
    /// Her mind is held.
    mind: bool,
    /// What was asked last, by lane.
    asked: BTreeMap<Option<Lane>, &'static str>,
    replayed: Replayed,
}

/// What came of what a step wants.
enum Met {
    /// It was only told.
    Told,
    Got(Got),
    /// Cut off there.
    Cut,
}

/// Where it goes another way.
type Another = (Option<Lane>, How);

impl<'a> Held<'a> {
    fn to(tape: &'a Tape) -> Self {
        let mut held = Self::default();
        for kept in &tape.kept {
            held.on.entry(kept.lane).or_default().push_back(kept);
        }
        held
    }

    fn replay(
        mut self,
        here: Option<Lane>,
        first: step::Lane,
        begin: impl FnOnce() -> (State, Next),
    ) -> Replayed {
        let gone = quietly(|| self.goes(here, first, begin()).err());
        let mut differs = gone.unwrap_or(Some((here, How::Broke)));
        if differs.is_none() {
            // Cut off, there may be more on its lane; on another, where the
            // core wants nothing, never.
            let cut = self.replayed.cut;
            let more =
                (self.on.iter()).find(|(lane, on)| !on.is_empty() && !(cut && **lane == here));
            differs = more.map(|(lane, _)| (*lane, How::Less));
            self.replayed.at = "";
        }
        if differs.is_some() {
            self.replayed.done = None;
        }
        self.replayed.differs = differs.map(|(lane, how)| Differs {
            lane,
            nth: self.replayed.by_lane.get(&lane).copied().unwrap_or(0) + 1,
            how,
        });
        self.replayed
    }

    fn goes(
        &mut self,
        here: Option<Lane>,
        first: step::Lane,
        (mut state, next): (State, Next),
    ) -> Result<(), Another> {
        let mut open = vec![next];
        while !open.is_empty() {
            let of_first = |next: &Next| next.turn.is_some_and(|turn| turn.lane == first);
            let now = open.remove(open.iter().position(of_first).unwrap_or(0));
            let lane = now.turn.map_or(here, |turn| Some(lane_of(turn.lane)));
            let met = self.all(now.wants, now.within, lane);
            let met = met.map_err(|how| (lane, how))?;
            if matches!(met, Met::Cut) {
                self.replayed.cut = true;
                return Ok(());
            }
            if let Some(done) = now.done {
                self.replayed.done = Some(done);
                return match open.is_empty() {
                    true => Ok(()),
                    false => Err((lane, How::Broke)),
                };
            }
            let Met::Got(got) = met else {
                return Err((lane, How::Broke));
            };
            let stepped = step(&mut state, now.turn, got);
            let mut next = stepped.map_err(|_| (lane, How::Broke))?;
            if let Some(beside) = next.beside.take() {
                self.replayed.beside += 1;
                open.push(*beside);
            }
            if let Some(turn) = now.turn
                && next.turn.is_none()
                && next.done.is_none()
            {
                // This lane is over, and the other is not.
                self.replayed.over_first.push(turn.lane);
                let told = self.all(next.wants, None, lane);
                told.map_err(|how| (lane, how))?;
            } else {
                open.push(next);
            }
        }
        Err((here, How::Broke))
    }

    fn all(
        &mut self,
        wants: Vec<Want>,
        within: Option<Deadline>,
        lane: Option<Lane>,
    ) -> Result<Met, How> {
        let mut met = Met::Told;
        for want in wants {
            match self.one(&want, within, lane)? {
                Met::Told => {}
                Met::Cut => return Ok(Met::Cut),
                got => met = got,
            }
        }
        Ok(met)
    }

    fn next(&mut self, lane: Option<Lane>) -> Result<&'a Kept, How> {
        let on = self.on.get_mut(&lane).and_then(VecDeque::pop_front);
        on.ok_or(How::More)
    }

    /// [`Self::next`], asked for in what is let go of when its time is up,
    /// or not, as the core has it.
    fn next_within(
        &mut self,
        within: Option<Deadline>,
        lane: Option<Lane>,
    ) -> Result<&'a Kept, How> {
        let kept = self.next(lane)?;
        match kept.limited == within.is_some() {
            true => Ok(kept),
            false => Err(How::AskedOtherwise),
        }
    }

    /// What never came: cut off with all that goes on here, or as the time
    /// of what it was asked for in was up, and that went on without it; her
    /// mind, if it was held, let go of first.
    fn let_go_of(&mut self, within: Option<Deadline>, lane: Option<Lane>) -> Result<Met, How> {
        let ends = |held: &Self| held.on.get(&lane).is_none_or(VecDeque::is_empty);
        if within.is_none() || ends(self) {
            return Ok(Met::Cut);
        }
        if std::mem::take(&mut self.mind) {
            let Wanted::LetGoMind = self.next(lane)?.wanted else {
                return Err(How::AnotherKind);
            };
            if ends(self) {
                return Ok(Met::Cut);
            }
        }
        match self.next(lane)?.wanted {
            Wanted::CutOff => Ok(Met::Got(Got::Cut)),
            _ => Err(How::AnotherKind),
        }
    }

    fn one(
        &mut self,
        want: &Want,
        within: Option<Deadline>,
        lane: Option<Lane>,
    ) -> Result<Met, How> {
        let step = kinds::of(want);
        self.replayed.at = step;
        let met = match want {
            Want::Note {
                what: what @ Note::NotPlaced { why },
            } => {
                let Wanted::NotPlaced(here) = &self.next(lane)?.wanted else {
                    return Err(How::AnotherKind);
                };
                if why != here {
                    return Err(How::AskedOtherwise);
                }
                self.replayed.notes.push(what.clone());
                Met::Told
            }
            Want::Note {
                what: what @ Note::Nodes(told),
            } => {
                let Wanted::Told(here) = &self.next(lane)?.wanted else {
                    return Err(How::AnotherKind);
                };
                if told != here {
                    return Err(How::AskedOtherwise);
                }
                self.replayed.notes.push(what.clone());
                Met::Told
            }
            Want::Note { what } if *what != Note::Judged => {
                self.replayed.notes.push(what.clone());
                return Ok(Met::Told);
            }
            Want::LetGoMind => {
                let held = std::mem::take(&mut self.mind);
                match self.next(lane)?.wanted {
                    Wanted::LetGoMind if held => Met::Told,
                    _ => return Err(How::AnotherKind),
                }
            }
            // At hand here, and asked of no one.
            Want::Read(What::KeptUnder { site_owner }) => {
                let owner = self.owner.ok_or(How::Broke)?;
                let audience = audience::private_talk(owner, *site_owner);
                return Ok(Met::Got(Got::Read(Read::KeptUnder(audience))));
            }
            // Here her zone is asked for each of them.
            Want::Read(What::HerClock { times }) => {
                let mut offsets = Vec::with_capacity(times.len());
                for at in times {
                    let Wanted::Zone(zone) = &self.next_within(within, lane)?.wanted else {
                        return Err(How::AnotherKind);
                    };
                    offsets.push(reads::offset(*at, *zone));
                }
                Met::Got(Got::Read(Read::Offsets(offsets)))
            }
            _ => {
                let kept = match want {
                    Want::Note { .. } => self.next(lane)?,
                    _ => self.next_within(within, lane)?,
                };
                if !self.same(want, &kept.wanted, lane)? {
                    return Err(How::AskedOtherwise);
                }
                match (&kept.got, want) {
                    (_, Want::Note { .. }) => Met::Told,
                    (Some(got), _) => {
                        if let Got::Mind(held) = got {
                            self.mind = *held;
                        }
                        Met::Got(got.clone())
                    }
                    // Let go of when its own time was up, and it went on.
                    (None, Want::Ask(ask)) if ask.cut_after.is_some() => {
                        Met::Got(Got::Answer(Err(Model::Timeout)))
                    }
                    (None, _) => self.let_go_of(within, lane)?,
                }
            }
        };
        self.replayed.same += 1;
        *self.replayed.by_lane.entry(lane).or_default() += 1;
        *self.replayed.by_step.entry((lane, step)).or_default() += 1;
        Ok(met)
    }

    /// Whether what the core wants is what was asked for there.
    fn same(&mut self, want: &Want, wanted: &Wanted, lane: Option<Lane>) -> Result<bool, How> {
        Ok(match (want, wanted) {
            (
                Want::Ask(want),
                Wanted::Ask {
                    how,
                    within,
                    cut_after,
                    system,
                    input,
                },
            ) => {
                self.asked.insert(lane, want.operation);
                let asks = host::how(want);
                self.replayed.other_limits += usize::from(asks.at_most() != *within);
                asks.how(want.schema_name, &want.schema) == *how
                    && want.cut_after == *cut_after
                    && want.system == *system
                    && want.input == *input
            }
            (Want::Wait { long }, Wanted::Wait { long: waited }) => long == waited,
            (Want::TimeLeft, Wanted::TimeLeft { until }) => self.timed == Some(*until),
            (Want::LeftUntil { deadline, more }, Wanted::TimeLeft { until }) => {
                let begun = self.deadlines[*deadline as usize];
                begun.map(|begun| begun + *more) == Some(*until)
            }
            (
                Want::StartDeadline {
                    deadline: Deadline::Place,
                    after,
                },
                Wanted::Limit { after: long },
            ) => after == long,
            // Not taken for one of the others.
            (
                Want::StartDeadline {
                    deadline: Deadline::Place,
                    ..
                },
                _,
            ) => return Err(How::AnotherKind),
            (
                Want::StartDeadline { deadline, after },
                Wanted::StartDeadline { after: long, until },
            ) => {
                self.deadlines[*deadline as usize] = Some(*until);
                after == long
            }
            (Want::Read(What::Now), Wanted::Clock) => true,
            (Want::Read(what), Wanted::Read { what: here, whose }) => {
                if std::mem::discriminant(what) != std::mem::discriminant(here) {
                    return Err(How::AnotherKind);
                }
                let owner = self.owner.ok_or(How::Broke)?;
                matches!(reads::asked_for(what, owner),
                    Wanted::Read { what, whose: of } if what == *here && of == *whose)
            }
            (Want::HoldMind, Wanted::HoldMind) => true,
            (Want::Write(what), Wanted::Write { what: here, user }) => {
                if std::mem::discriminant(what) != std::mem::discriminant(here) {
                    return Err(How::AnotherKind);
                }
                what == here && self.owner == Some(*user)
            }
            (Want::Note { what: Note::Judged }, Wanted::Judged { operation }) => {
                self.asked.get(&lane) == Some(operation)
            }
            _ => return Err(How::AnotherKind),
        })
    }
}
