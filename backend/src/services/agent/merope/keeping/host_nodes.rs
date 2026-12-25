//! [`super::host`], of putting what a stretch kept for good on her nodes
//! and of how their life stands (`myriad_memory::keep::pass::nodes`): what
//! the core's steps want on [`Lane::Nodes`], one after another; steps that
//! do not fit go astray here as there.
//!
//! Before the site goes by them: in a memory bench question what an ask
//! failed of is not kept till an answer makes up for it
//! (`ai_cost_ledger::spent`), as `standing::ask` keeps it.

use myriad_memory::keep::pass::nodes::{Begun, How, Outcome, Placement, Told};
use myriad_memory::keep::pass::{Moment, Read, Row, What, Write};
use myriad_memory::keep::step::{self, Done, Got, Note, Want};
use myriad_nodes::stands::RowOut;
use sea_orm::DatabaseConnection;

use super::host::{
    Astray, Last, MIND_NOT_HELD, NOT_THE_CORES, NOTHING_WANTED, began, fits, hers, stepped, waited,
};
use super::port::{
    Clock, HoldMind, Lane, NewTopicKey, Want as Request, Zone, at_once, in_lane, want,
};
use super::{
    ActiveMemories, BuiltEmpty, FoldedNode, FoldedNodes, Heads, KnownNodes, Landing, LearnedOn,
    MemoriesBroughtToMind, PersonName, PlacementOf, PlacementReplaced, StandingOn, StandingSeen,
    StandingStarted, StillHeld, SyncNow, TakenBackHere, WriteNodes, reads,
};
use crate::services::agent::memory::unified::{Audience, MemoryKind};
use crate::services::agent::merope::memory_nodes::{Beside, Error, RowIn, placements};
use crate::services::her_log::pen::Thought;

/// From where it is `begun` to its end: what it comes to, and why, if what
/// was read or written last failed. Of what is on her nodes already her mind
/// is held by the caller (`pen`), and else here. What it tells is `told`,
/// with why, if it is of what could not be written.
pub(in crate::services::agent::merope) async fn run_nodes(
    db: &DatabaseConnection,
    begun: Begun,
    pen: Option<&Thought>,
    told: &(dyn Fn(Told, Option<Error>) + Sync),
) -> Result<(Outcome, Option<Error>), Astray> {
    let owner = begun.owner;
    let goes = async move {
        fits()?;
        let mut host = Host {
            db,
            owner,
            present: Audience::private(owner),
            pen,
            mind: None,
            failed: None,
            told,
        };
        let mut last = Last::default();
        let (mut state, mut next) =
            began(|| step::nodes(begun))?.map_err(|_| Astray("of no private talk"))?;
        loop {
            let mut got = None;
            for want in next.wants {
                got = host.does(want, &mut last).await?.or(got);
            }
            match next.done {
                Some(Done::Nodes(outcome)) => return Ok((*outcome, host.failed)),
                Some(_) => return Err(Astray("put on her nodes, and nothing else")),
                None => {}
            }
            next = stepped(&mut state, next.turn, got.ok_or(NOTHING_WANTED)?)?;
        }
    };
    in_lane(Lane::Nodes, goes).await
}

struct Host<'a> {
    db: &'a DatabaseConnection,
    owner: i32,
    present: Audience,
    /// Her mind, held by who asked for it; or here, while the core has it so.
    pen: Option<&'a Thought>,
    mind: Option<Thought>,
    /// Why what was read or written last failed, if it did, for the log.
    failed: Option<Error>,
    told: &'a (dyn Fn(Told, Option<Error>) + Sync),
}

impl Host<'_> {
    /// What came of it; none of what is only told.
    async fn does(&mut self, wanted: Want, last: &mut Last) -> Result<Option<Got>, Astray> {
        Ok(Some(match wanted {
            Want::Note {
                what: Note::Nodes(what),
            } => {
                (self.told)(what, self.failed.take());
                return Ok(None);
            }
            Want::LetGoMind => {
                drop(self.mind.take().ok_or(MIND_NOT_HELD)?);
                return Ok(None);
            }
            Want::HoldMind => {
                self.mind = at_once(HoldMind);
                Got::Mind(self.mind.is_some())
            }
            Want::Ask(ask) => last.asked(&ask).await,
            Want::Wait { long } => waited(long).await,
            Want::Read(what) => Got::Read(self.read(what).await?),
            Want::Write(what) => self.write(what).await?,
            Want::Note { .. }
            | Want::TimeLeft
            | Want::StartDeadline { .. }
            | Want::LeftUntil { .. } => return Err(Astray("wanted of nothing on her nodes")),
        }))
    }

    /// `request`, read; why it failed kept, if it did.
    async fn of<W, T, E>(&mut self, request: W) -> Result<Read, Astray>
    where
        W: Request<Got = Result<T, E>>,
        E: Into<Error>,
    {
        let got = want(self.db, request).await;
        let read = W::as_read(&got).ok_or(NOT_THE_CORES)?;
        self.failed = got.err().map(Into::into);
        Ok(read)
    }

    /// `got`, of something written, as [`Self::of`].
    fn wrote<W, T>(&mut self, got: Result<T, Error>) -> Result<Got, Astray>
    where
        W: Request<Got = Result<T, Error>>,
    {
        let came = W::as_got(&got).ok_or(Astray("nothing the core writes"))?;
        self.failed = got.err();
        Ok(came)
    }

    async fn write(&mut self, what: Write) -> Result<Got, Astray> {
        let (db, user_id) = (self.db, self.owner);
        match what {
            Write::PutOnNodes {
                audience,
                rows,
                placements,
                unless_built,
            } => {
                let placed = |one: Placement| placements::Placement {
                    memory_id: one.memory,
                    user_id,
                    audience: audience.clone(),
                    how: match one.at.how {
                        How::Node => placements::How::Node,
                        How::About => placements::How::About,
                        How::Nowhere => placements::How::Nowhere,
                    },
                    node_id: one.at.node,
                };
                let beside = Beside {
                    placements: placements.into_iter().map(placed).collect(),
                    unless_built,
                    ..Beside::default()
                };
                let rows: Vec<RowIn> = rows.into_iter().map(hers).collect();
                let pen = self.pen.or(self.mind.as_ref());
                let request = WriteNodes {
                    user_id,
                    audience: &audience,
                    rows: &rows,
                    pen: pen.ok_or(MIND_NOT_HELD)?,
                    beside: &beside,
                };
                let wrote = want(db, request).await;
                self.wrote::<WriteNodes, _>(wrote)
            }
            Write::TakenBack { audience } => {
                let audience = &audience;
                let gone = want(db, TakenBackHere { user_id, audience }).await;
                self.wrote::<TakenBackHere, _>(gone)
            }
            Write::BuiltEmpty {
                audience,
                node,
                seen,
            } => {
                let request = BuiltEmpty {
                    user_id,
                    audience: &audience,
                    node: &node,
                    seen: &seen,
                };
                want(db, request).await;
                Ok(Got::Wrote(true))
            }
            Write::StandingStarted { audience, rows } => {
                let rows: Vec<RowOut> = rows.into_iter().map(started).collect();
                let request = StandingStarted {
                    user_id,
                    audience: &audience,
                    rows: &rows,
                };
                want(db, request).await;
                Ok(Got::Wrote(true))
            }
            Write::StandingSeen {
                audience,
                memory,
                still,
            } => {
                let request = StandingSeen {
                    user_id,
                    audience: &audience,
                    fact: &memory,
                    still: &still,
                };
                want(db, request).await;
                Ok(Got::Wrote(true))
            }
            Write::OnNodes { .. } | Write::PlaceLater { .. } => {
                Err(Astray("written of a pass alone"))
            }
        }
    }

    async fn read(&mut self, what: What) -> Result<Read, Astray> {
        let user_id = self.owner;
        let present = self.present.clone();
        let present = &present;
        let kinds = &MemoryKind::ABOUT_PERSON;
        match what {
            What::KeptAboutThem => {
                let request = ActiveMemories {
                    user_id,
                    present,
                    kinds,
                };
                self.of(request).await
            }
            What::PlaceBefore { memory } => self.of(PlacementReplaced { memory: &memory }).await,
            What::PlaceOf { memory } => self.of(PlacementOf { memory: &memory }).await,
            What::Nodes { audience } => {
                let audience = &audience;
                self.of(KnownNodes { user_id, audience }).await
            }
            What::Landing { audience, node } => {
                let request = Landing {
                    user_id,
                    audience: &audience,
                    node: &node,
                };
                self.of(request).await
            }
            What::FoldedNode { audience, node } => {
                let request = FoldedNode {
                    user_id,
                    audience: &audience,
                    node: &node,
                };
                self.of(request).await
            }
            What::FoldedNodes { audience, nodes } => {
                let request = FoldedNodes {
                    user_id,
                    audience: &audience,
                    nodes: &nodes,
                };
                self.of(request).await
            }
            What::Heads { audience } => {
                let audience = &audience;
                self.of(Heads { user_id, audience }).await
            }
            What::StandingOn { audience, nodes } => {
                let request = StandingOn {
                    user_id,
                    audience: &audience,
                    nodes: &nodes,
                };
                self.of(request).await
            }
            What::StillHeld { memories } => self.of(StillHeld { memories }).await,
            What::LearnedOn { memories } => self.of(LearnedOn { memories }).await,
            What::RemindedOf { said, at_most } => {
                let request = MemoriesBroughtToMind {
                    user_id,
                    present,
                    said: &said,
                    kinds,
                    at_most,
                };
                self.of(request).await
            }
            What::TheirName => self.of(PersonName { user_id }).await,
            What::NewTopicKey => Ok(Read::TopicKey(at_once(NewTopicKey))),
            What::SyncNow => Ok(Read::Sync(want(self.db, SyncNow { owner: user_id }).await)),
            What::Now => Ok(Read::Now(Moment(at_once(Clock).fixed_offset()))),
            What::HerClock { times } => {
                let offsets = times.into_iter().map(|at| reads::offset(at, at_once(Zone)));
                Ok(Read::Offsets(offsets.collect()))
            }
            What::LinesBefore { .. }
            | What::LinesFrom { .. }
            | What::SiteOwner
            | What::KeptUnder { .. }
            | What::OnNodes { .. }
            | What::AskedNotToKeep
            | What::AwaitingSecondLook { .. }
            | What::AboutThem
            | What::BroughtToMind { .. }
            | What::SaidOfHerself { .. } => Err(Astray("read of a pass alone")),
        }
    }
}

fn started(row: Row) -> RowOut {
    RowOut {
        id: row.id,
        node: row.node,
        kind: row.kind,
        body: row.body,
    }
}
