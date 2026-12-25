//! What the core's steps want, done: each by the port, as what goes over a
//! talk here does it. The site goes by them where its settings say so
//! (`super::way`), and not by itself.
//!
//! Her mind is held here, for the core only says when: let go of when it says
//! so, as the time of what it is held in is up, and with the host itself,
//! done, broken or let go of.
//!
//! Where a step and what it got do not fit, nothing more is done of it
//! ([`Astray`]), and what it was to give is not there: of a pass nothing is
//! committed. What it had put on her nodes, or off till later, stays, as
//! where a read or a write fails: gone over again, that is passed by.
//!
//! Before the site goes by them:
//! - what is counted of that is counted once it is over, or as the time of
//!   placing is up (`Note::Counted`): of a pass cut off in the middle of it
//!   nothing is, where the way here counts each ask as it is made;
//! - the key of their own node is worked out as it begins, and here only once
//!   a fact goes there (`facts::target`): where the site owner's talk is moved
//!   to the partner's name in between, here it is `person:<account>`, which is
//!   not their own node in that talk, and there the one of the name it began
//!   under, as it should be. The notes of the change are to say so.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use myriad_memory::keep::Model;
use myriad_memory::keep::pass::{InInbox, NotPlaced, Read, Row, What, Write};
use myriad_memory::keep::step::{self, Deadline, Done, Got, Next, Note, State, Want};
use sea_orm::DatabaseConnection;

use super::beside::quietly;
use super::check::lane_of;
use super::port::{
    Ask, Clock, HoldMind, Judged, StartDeadline, TimeLeft, Wait, Want as Request, Zone, ask,
    at_once, cut_after, in_lane, sooner, wait, waits, want,
};
use super::tape::named;
use super::{
    ActiveMemories, AskedNotToKeep, AwaitingSecondLook, BroughtToMind, KnownNodes, Landing, Lines,
    LinesSaid, OnNodes, PlaceLater, SaidOfHerself, SiteOwner, WriteNodes, reads,
};
use crate::services::agent::memory::unified::{Audience, MemoryKind};
use crate::services::agent::merope::call::{self, Voice};
use crate::services::agent::merope::memory_nodes::{Author, Beside, Error, RowIn, audience, inbox};
use crate::services::analyzer::{CachedSystem, Kept};
use crate::services::her_log::pen::Thought;

/// A step and what it got do not fit, or it wants what is not to be done
/// here; where, for the log. Never of what anyone said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Astray(
    pub(in crate::services::agent::merope) &'static str,
);

impl std::fmt::Display for Astray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the steps went astray: {}", self.0)
    }
}

impl From<step::Unfit> for Astray {
    fn from(_: step::Unfit) -> Self {
        Self("what was got is not what was wanted")
    }
}

/// How the site asks what the core wants asked.
pub(super) fn how(ask: &step::Ask) -> call::Ask {
    let voice = match ask.voice {
        step::Voice::Judge => Voice::Judge,
        step::Voice::Keeping => Voice::Keeping,
    };
    let mut how = call::Ask::new(voice, ask.owner, ask.operation)
        .billed_as(ask.source)
        .within(ask.within);
    how = match ask.shape {
        step::Shape::ByProvider => how,
        step::Shape::Strict => how.strict(),
        step::Shape::InPrompt => how.shape_in_prompt(),
    };
    if ask.read_by_asker {
        how = how.read_by_asker();
    }
    if let Some(tokens) = ask.output_at_most {
        how = how.output_at_most(tokens);
    }
    if let Some(cached) = ask.cached {
        how = how.cached(CachedSystem {
            until: cached.until,
            session: cached.session,
            kept: match cached.kept {
                step::Kept::Minutes => Kept::Minutes,
                step::Kept::Hour => Kept::Hour,
            },
        });
    }
    how
}

pub(super) const MIND_NOT_HELD: Astray = Astray("her mind is not held");
pub(super) const NOT_THE_CORES: Astray = Astray("nothing the core reads");
/// Something failed, and nothing kept of why: said in the log so.
pub(in crate::services::agent::merope) const NOT_SAID_WHY: &str = "why is not known";
const BROKE: Astray = Astray("a step broke");
pub(super) const NOTHING_WANTED: Astray = Astray("not done, and nothing wanted");

/// What was asked last on a lane, kept for when its answer reads as one.
#[derive(Default)]
pub(super) struct Last(Option<call::Ask>);

impl Last {
    pub(super) async fn asked(&mut self, want: &step::Ask) -> Got {
        let how = how(want);
        self.0 = Some(how);
        let answer = ask(Ask {
            how,
            system: &want.system,
            input: &want.input,
            schema_name: want.schema_name,
            schema: &want.schema,
        });
        let answer = match want.cut_after {
            None => answer.await.map_err(|failure| named(&failure)),
            Some(after) => match cut_after(after, answer).await {
                Ok(answer) => answer.map_err(|failure| named(&failure)),
                Err(_) => Err(Model::Timeout),
            },
        };
        Got::Answer(answer)
    }

    fn judged(&self) -> Result<(), Astray> {
        let how = self.0.ok_or(Astray("read, and never asked"))?;
        at_once(Judged { how });
        Ok(())
    }
}

/// Where the core begins on something; what breaks there or at a step after,
/// and says nothing of what it broke on ([`quietly`]), went astray.
pub(in crate::services::agent::merope) fn began<T>(begin: impl FnOnce() -> T) -> Result<T, Astray> {
    quietly(begin).ok_or(BROKE)
}

/// The step after what was wanted, and `got`.
pub(super) fn stepped(
    state: &mut State,
    turn: Option<step::Turn>,
    got: Got,
) -> Result<Next, Astray> {
    fits()?;
    Ok(began(|| {
        #[cfg(test)]
        super::astray_tests::breaks();
        step::step(state, turn, got)
    })??)
}

/// But where a test says it goes astray (`super::astray_tests`).
#[allow(clippy::unnecessary_wraps, clippy::missing_const_for_fn)]
pub(super) fn fits() -> Result<(), Astray> {
    #[cfg(test)]
    super::astray_tests::fits()?;
    Ok(())
}

pub(super) async fn waited(long: Duration) -> Got {
    if waits(long) {
        wait(Wait { long }).await;
    }
    Got::Waited
}

/// What they asked not to keep, from where it begins to its end, told by
/// `until` if it is timed.
pub(in crate::services::agent::merope) async fn run(
    begun: (State, Next),
    until: Option<Instant>,
) -> Result<Done, Astray> {
    fits()?;
    let (mut state, mut next) = begun;
    let mut last = Last::default();
    loop {
        let mut got = None;
        for want in next.wants {
            match want {
                Want::Ask(want) => got = Some(last.asked(&want).await),
                Want::Wait { long } => got = Some(waited(long).await),
                Want::TimeLeft => {
                    let until = until.ok_or(Astray("timed, and not told by when"))?;
                    got = Some(Got::Left(at_once(TimeLeft { until })));
                }
                Want::Note { what: Note::Judged } => last.judged()?,
                Want::Note { .. }
                | Want::Read(_)
                | Want::Write(_)
                | Want::HoldMind
                | Want::LetGoMind
                | Want::StartDeadline { .. }
                | Want::LeftUntil { .. } => return Err(Astray("wanted of a pass alone")),
            }
        }
        if let Some(done) = next.done {
            return Ok(done);
        }
        next = stepped(&mut state, None, got.ok_or(NOTHING_WANTED)?)?;
    }
}

/// A pass of `owner`'s private talk, from where it begins to its end: what
/// goes on side by side in it is, each on its lane. What it notes but for an
/// answer that reads is `told`.
pub(in crate::services::agent::merope) async fn run_pass(
    db: &DatabaseConnection,
    owner: i32,
    begun: (State, Next),
    told: &(dyn Fn(Note) + Sync),
) -> Result<Done, Astray> {
    fits()?;
    let (state, mut now) = begun;
    let host = Host {
        db,
        owner,
        present: Audience::private(owner),
        state: Mutex::new(state),
        deadlines: Mutex::default(),
        limit: Mutex::default(),
        mind: Mutex::default(),
        failed: Mutex::default(),
        told,
    };
    loop {
        if let Some(done) = now.done {
            host.tell(now.wants)?;
            return Ok(done);
        }
        now = match now.beside.take() {
            None => host.along(now).await?,
            Some(beside) => {
                // One gone astray, the other is let go of.
                let (one, other) = tokio::try_join!(host.along(now), host.along(*beside))?;
                // Told on the lane that ended last.
                let goes_on = |next: &Next| next.turn.is_some() || next.done.is_some();
                match (goes_on(&one), goes_on(&other)) {
                    (true, false) => one,
                    (false, true) => other,
                    _ => return Err(Astray("both lanes over, and it goes on from one")),
                }
            }
        };
    }
}

struct Host<'a> {
    db: &'a DatabaseConnection,
    owner: i32,
    present: Audience,
    /// Taken for each step, and never while something is waited for.
    state: Mutex<State>,
    /// By [`step::Deadline`].
    deadlines: Mutex<[Option<Instant>; 3]>,
    /// Of placing ([`Deadline::Place`]): by the clock it is cut off by.
    limit: Mutex<Option<tokio::time::Instant>>,
    /// Her mind, while the core has it held.
    mind: Mutex<Option<Thought>>,
    /// Why what was read or written of placing last failed, for the log.
    failed: Mutex<Option<Error>>,
    told: &'a (dyn Fn(Note) + Sync),
}

fn held<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Host<'_> {
    /// `now` and what comes after it on its lane: what is next once this
    /// lane is over, or it goes on on others.
    async fn along(&self, mut now: Next) -> Result<Next, Astray> {
        let lane = now.turn.ok_or(Astray("on no lane"))?.lane;
        let goes = async move {
            let mut last = Last::default();
            loop {
                let turn = now.turn;
                let does = self.does(now.wants, now.within, &mut last);
                let got = match now.within {
                    None => does.await?,
                    Some(deadline) => self.limited(deadline, does).await?,
                };
                let mut next = self.step(turn, got.ok_or(NOTHING_WANTED)?)?;
                let same = next.turn.is_some_and(|turn| turn.lane == lane);
                if same && next.beside.is_none() {
                    now = next;
                    continue;
                }
                if next.turn.is_none() && next.done.is_none() {
                    self.tell(std::mem::take(&mut next.wants))?;
                }
                return Ok(next);
            }
        };
        in_lane(lane_of(lane), goes).await
    }

    fn step(&self, turn: Option<step::Turn>, got: Got) -> Result<Next, Astray> {
        let mut state = held(&self.state);
        stepped(&mut state, turn, got)
    }

    /// What `does` gives, let go of once the time of what it is within is
    /// up: her mind with it, whether the host held it or what was let go of.
    async fn limited(
        &self,
        deadline: Deadline,
        does: impl Future<Output = Result<Option<Got>, Astray>>,
    ) -> Result<Option<Got>, Astray> {
        if deadline != Deadline::Place {
            return Err(Astray("nothing but placing is cut off so"));
        }
        let limit = *held(&self.limit);
        let limit = limit.ok_or(Astray("within what never began"))?;
        match tokio::time::timeout_at(limit, does).await {
            Ok(got) => got,
            Err(_) => {
                drop(held(&self.mind).take());
                Ok(Some(Got::Cut))
            }
        }
    }

    /// Only notes, and nothing after them.
    fn tell(&self, wants: Vec<Want>) -> Result<(), Astray> {
        for want in wants {
            match want {
                Want::Note { what } if what != Note::Judged => self.note(what)?,
                _ => return Err(Astray("over, and something wanted")),
            }
        }
        Ok(())
    }

    /// Logged as it is where a stretch is placed here, and told.
    fn note(&self, what: Note) -> Result<(), Astray> {
        match &what {
            Note::NotPlaced { why } => self.not_placed(why),
            Note::Nodes(_) => return Err(Astray("told once a pass is over")),
            _ => {}
        }
        (self.told)(what);
        Ok(())
    }

    fn not_placed(&self, why: &NotPlaced) {
        match why {
            NotPlaced::OutOfTime => {
                tracing::info!("[memory-nodes] a stretch not placed in time: placed later");
            }
            NotPlaced::Failed => {
                let error = held(&self.failed).take();
                let error = error.unwrap_or_else(|| Error::Refused(NOT_SAID_WHY.into()));
                tracing::warn!(%error, "[memory-nodes] a stretch could not be placed");
            }
            NotPlaced::Refused(why) => {
                let error = Error::Refused(why.clone());
                tracing::warn!(%error, "[memory-nodes] a stretch could not be placed");
            }
            NotPlaced::MindElsewhere => {
                tracing::info!(
                    "[memory-nodes] a stretch not placed: her mind is on another device"
                );
            }
            NotPlaced::Unread(why) => {
                tracing::info!(
                    ?why,
                    "[memory-nodes] her placing did not read: nothing placed"
                );
            }
        }
    }

    async fn does(
        &self,
        wants: Vec<Want>,
        within: Option<Deadline>,
        last: &mut Last,
    ) -> Result<Option<Got>, Astray> {
        let mut got = None;
        for want in wants {
            got = Some(match want {
                Want::Note { what: Note::Judged } => {
                    last.judged()?;
                    continue;
                }
                Want::Note { what } => {
                    self.note(what)?;
                    continue;
                }
                Want::LetGoMind => {
                    let mind = held(&self.mind).take();
                    drop(mind.ok_or(MIND_NOT_HELD)?);
                    continue;
                }
                Want::HoldMind => {
                    let mind = at_once(HoldMind);
                    let here = mind.is_some();
                    *held(&self.mind) = mind;
                    Got::Mind(here)
                }
                Want::Write(what) => Got::Wrote(self.write(what).await?),
                Want::Ask(want) => last.asked(&want).await,
                Want::Wait { long } => waited(long).await,
                Want::StartDeadline {
                    deadline: Deadline::Place,
                    after,
                } => {
                    let limit = tokio::time::Instant::now() + sooner(after);
                    *held(&self.limit) = Some(limit);
                    Got::Started
                }
                Want::StartDeadline { deadline, after } => {
                    let until = at_once(StartDeadline { after });
                    held(&self.deadlines)[deadline as usize] = Some(until);
                    Got::Started
                }
                Want::LeftUntil { deadline, more } => {
                    let begun = held(&self.deadlines)[deadline as usize];
                    let until = begun.ok_or(Astray("a time that never began"))? + more;
                    Got::Left(at_once(TimeLeft { until }))
                }
                Want::TimeLeft => return Err(Astray("a pass names its deadlines")),
                Want::Read(what) => Got::Read(self.read(what, within).await?),
            });
        }
        Ok(got)
    }

    /// `got`, read or written of placing: why it failed kept, if it did.
    fn of_placing<W, T>(&self, got: Result<T, Error>) -> Result<Got, Astray>
    where
        W: Request<Got = Result<T, Error>>,
    {
        let came = W::as_got(&got).ok_or(NOT_THE_CORES)?;
        *held(&self.failed) = got.err();
        Ok(came)
    }

    async fn read_of_placing<W, T>(&self, request: W) -> Result<Read, Astray>
    where
        W: Request<Got = Result<T, Error>>,
    {
        match self.of_placing::<W, T>(want(self.db, request).await)? {
            Got::Read(read) => Ok(read),
            _ => Err(Astray("a read, and nothing else")),
        }
    }

    async fn write(&self, what: Write) -> Result<bool, Astray> {
        let (db, user_id) = (self.db, self.owner);
        match what {
            Write::OnNodes {
                audience,
                rows,
                inbox,
            } => {
                // Out of the host while it is written: what is cut off then
                // lets go of it too.
                let pen = held(&self.mind).take().ok_or(MIND_NOT_HELD)?;
                let request = WriteNodes {
                    user_id,
                    audience: &audience,
                    rows: &rows.into_iter().map(hers).collect::<Vec<_>>(),
                    pen: &pen,
                    beside: &Beside {
                        inbox: inbox.into_iter().map(in_inbox).collect::<Result<_, _>>()?,
                        ..Beside::default()
                    },
                };
                let wrote = want(db, request).await;
                *held(&self.mind) = Some(pen);
                let wrote = self.of_placing::<WriteNodes, _>(wrote)?;
                Ok(matches!(wrote, Got::Wrote(true)))
            }
            Write::PlaceLater { from, until } => {
                let (from, until) = (from.0, until.0);
                let request = PlaceLater {
                    user_id,
                    from,
                    until,
                };
                want(db, request).await;
                Ok(true)
            }
            Write::PutOnNodes { .. }
            | Write::TakenBack { .. }
            | Write::BuiltEmpty { .. }
            | Write::StandingStarted { .. }
            | Write::StandingSeen { .. } => Err(Astray("written once a pass is over")),
        }
    }

    async fn read(&self, what: What, within: Option<Deadline>) -> Result<Read, Astray> {
        let (db, user_id, present) = (self.db, self.owner, &self.present);
        match what {
            What::LinesBefore { before, at_most } => {
                if at_most != myriad_merope::settle_raw::BEFORE_SHOWN {
                    return Err(Astray("another many lines before"));
                }
                let (from, which) = (before.0, Lines::Before);
                as_read(
                    db,
                    LinesSaid {
                        user_id,
                        present,
                        from,
                        which,
                    },
                )
                .await
            }
            What::LinesFrom { from, at_most } => {
                let at_most = i64::try_from(at_most).map_err(|_| Astray("so many lines"))?;
                let which = Lines::From(at_most);
                as_read(
                    db,
                    LinesSaid {
                        user_id,
                        present,
                        from: from.0,
                        which,
                    },
                )
                .await
            }
            What::SiteOwner => as_read(db, SiteOwner).await,
            What::KeptUnder { site_owner } => {
                Ok(Read::KeptUnder(audience::private_talk(user_id, site_owner)))
            }
            What::OnNodes { audience, messages } => {
                self.read_of_placing(OnNodes {
                    user_id,
                    audience: &audience,
                    refs: &reads::cited(&messages),
                })
                .await
            }
            What::Landing { audience, node } => {
                self.read_of_placing(Landing {
                    user_id,
                    audience: &audience,
                    node: &node,
                })
                .await
            }
            What::Now => Ok(Read::Now(myriad_memory::keep::pass::Moment(
                at_once(Clock).fixed_offset(),
            ))),
            What::HerClock { times } => {
                let offsets = times.into_iter().map(|at| reads::offset(at, at_once(Zone)));
                Ok(Read::Offsets(offsets.collect()))
            }
            What::AskedNotToKeep => as_read(db, AskedNotToKeep { user_id }).await,
            What::AwaitingSecondLook { memories } => {
                let memories = &memories;
                as_read(db, AwaitingSecondLook { user_id, memories }).await
            }
            What::AboutThem => {
                as_read(
                    db,
                    ActiveMemories {
                        user_id,
                        present,
                        kinds: &MemoryKind::ABOUT_PERSON,
                    },
                )
                .await
            }
            What::BroughtToMind { said, at_most } => {
                as_read(
                    db,
                    BroughtToMind {
                        user_id,
                        present,
                        said: &said,
                        at_most,
                    },
                )
                .await
            }
            What::Nodes { audience } => {
                let audience = &audience;
                let nodes = KnownNodes { user_id, audience };
                if within.is_some() {
                    return self.read_of_placing(nodes).await;
                }
                let nodes = want(db, nodes).await;
                if let Err(error) = &nodes {
                    tracing::warn!(%error, "[memory-nodes] her nodes could not be shown");
                }
                Ok(reads::nodes(&nodes))
            }
            What::SaidOfHerself { talk, at_most } => {
                let talk = &talk;
                as_read(
                    db,
                    SaidOfHerself {
                        present,
                        talk,
                        at_most,
                    },
                )
                .await
            }
            What::KeptAboutThem
            | What::PlaceOf { .. }
            | What::PlaceBefore { .. }
            | What::FoldedNode { .. }
            | What::FoldedNodes { .. }
            | What::Heads { .. }
            | What::StandingOn { .. }
            | What::StillHeld { .. }
            | What::LearnedOn { .. }
            | What::RemindedOf { .. }
            | What::TheirName
            | What::NewTopicKey
            | What::SyncNow => Err(Astray("read once a pass is over")),
        }
    }
}

/// A row the core writes on her nodes: hers, all of them.
pub(super) fn hers(row: Row) -> RowIn {
    RowIn {
        id: row.id,
        node: row.node,
        kind: row.kind,
        body: row.body,
        author: Author::Her,
    }
}

fn in_inbox(item: InInbox) -> Result<inbox::Item, Astray> {
    Ok(inbox::Item {
        day: Some(item.day.parse().map_err(|_| Astray("no day"))?),
        id: item.id,
        said_by: item.said_by,
        text: item.text,
        refs: item.refs,
        from: Some(item.from.0.timestamp_micros()),
        to: Some(item.to.0.timestamp_micros()),
    })
}

async fn as_read<W: Request>(db: &DatabaseConnection, request: W) -> Result<Read, Astray> {
    let got = want(db, request).await;
    W::as_read(&got).ok_or(NOT_THE_CORES)
}
