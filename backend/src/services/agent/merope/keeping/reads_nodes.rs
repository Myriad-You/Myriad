//! [`super::reads`], of putting what a stretch kept for good on her nodes
//! and of how their life stands (`myriad_memory::keep::pass::nodes`): what is
//! asked for on [`Lane::Nodes`], as the core would want it there, and what
//! was got as the core reads it.

use std::collections::{HashMap, HashSet};

use chrono::DateTime;
use myriad_memory::keep::pass::nodes::{Head, How, Kept, Place, Placement, Reminded};
use myriad_memory::keep::pass::{Moment, Read, Row, What, Write};
use myriad_memory::keep::step::Got;
use myriad_nodes::entries;
use myriad_nodes::stands::{DueNodeIn, RowOut};
use sea_orm::DbErr;
use serde_json::Value;

use super::port::{Lane, lane};
use super::reads::{asked_for, of, of_theirs, read, rows};
use super::tape::{Wanted, Whose};
use super::{
    BuiltEmpty, FoldedNode, FoldedNodes, Heads, LearnedOn, MemoriesBroughtToMind, PersonName,
    PlacementOf, PlacementReplaced, StandingOn, StandingSeen, StandingStarted, StillHeld, SyncNow,
    TakenBackHere, WriteNodes,
};
use crate::services::agent::memory::unified::{MemoryKind, MemoryRecord};
use crate::services::agent::merope::memory_nodes::{
    Beside, Error, Written, placements, read::Head as HeadHere,
};

/// Whether what is asked for now is of that: some of it is asked for in a
/// pass too, and wanted otherwise there.
pub(super) fn of_nodes() -> bool {
    lane() == Some(Lane::Nodes)
}

fn wanted(what: What, whose: Whose) -> Option<Wanted> {
    Some(Wanted::Read { what, whose })
}

fn write(what: Write, user: i32) -> Option<Wanted> {
    Some(Wanted::Write { what, user })
}

/// The request says of no one whose memory it is, as none of those by a
/// memory's id alone do.
pub(super) fn place_of(want: &PlacementOf<'_>) -> Option<Wanted> {
    let memory = want.memory.to_string();
    wanted(What::PlaceOf { memory }, Whose::default())
}

pub(super) fn place_before(want: &PlacementReplaced<'_>) -> Option<Wanted> {
    let memory = want.memory.to_string();
    wanted(What::PlaceBefore { memory }, Whose::default())
}

pub(super) fn folded_node(want: &FoldedNode<'_>) -> Option<Wanted> {
    let what = What::FoldedNode {
        audience: want.audience.to_string(),
        node: want.node.to_string(),
    };
    wanted(what, of(want.user_id))
}

pub(super) fn folded_nodes(want: &FoldedNodes<'_>) -> Option<Wanted> {
    let what = What::FoldedNodes {
        audience: want.audience.to_string(),
        nodes: want.nodes.to_vec(),
    };
    wanted(what, of(want.user_id))
}

pub(super) fn heads(want: &Heads<'_>) -> Option<Wanted> {
    let audience = want.audience.to_string();
    wanted(What::Heads { audience }, of(want.user_id))
}

pub(super) fn standing_on(want: &StandingOn<'_>) -> Option<Wanted> {
    let what = What::StandingOn {
        audience: want.audience.to_string(),
        nodes: want.nodes.to_vec(),
    };
    wanted(what, of(want.user_id))
}

pub(super) fn still_held(want: &StillHeld) -> Option<Wanted> {
    let memories = want.memories.clone();
    wanted(What::StillHeld { memories }, Whose::default())
}

pub(super) fn learned_on(want: &LearnedOn) -> Option<Wanted> {
    let memories = want.memories.clone();
    wanted(What::LearnedOn { memories }, Whose::default())
}

/// None of other kinds: no step of the core's asks for them.
pub(super) fn reminded_of(want: &MemoriesBroughtToMind<'_>) -> Option<Wanted> {
    if want.kinds != MemoryKind::ABOUT_PERSON.as_slice() {
        return None;
    }
    let what = What::RemindedOf {
        said: want.said.to_string(),
        at_most: want.at_most,
    };
    wanted(what, of_theirs(want.user_id, want.present))
}

pub(super) fn their_name(want: &PersonName) -> Option<Wanted> {
    wanted(What::TheirName, of(want.user_id))
}

pub(super) fn sync_now(want: &SyncNow) -> Option<Wanted> {
    wanted(What::SyncNow, of(want.owner))
}

/// Of no one: at hand here.
pub(super) fn new_topic_key() -> Wanted {
    asked_for(&What::NewTopicKey, 0)
}

/// None with a row that is not hers, a placement of another talk, or
/// anything else beside them: no step of the core's writes those there.
pub(super) fn put_on(want: &WriteNodes<'_>) -> Option<Wanted> {
    let Beside {
        placements,
        inbox,
        taken_out,
        unshared,
        unless_built,
        instruction,
    } = want.beside;
    let more =
        !inbox.is_empty() || !taken_out.is_empty() || !unshared.is_empty() || instruction.is_some();
    if more {
        return None;
    }
    let placed = |one: &placements::Placement| {
        let of_this = one.user_id == want.user_id && one.audience == want.audience;
        of_this.then(|| Placement {
            memory: one.memory_id.clone(),
            at: place(one),
        })
    };
    let what = Write::PutOnNodes {
        audience: want.audience.to_string(),
        rows: rows(want)?,
        placements: placements.iter().map(placed).collect::<Option<_>>()?,
        unless_built: *unless_built,
    };
    write(what, want.user_id)
}

pub(super) fn taken_back(want: &TakenBackHere<'_>) -> Option<Wanted> {
    let audience = want.audience.to_string();
    write(Write::TakenBack { audience }, want.user_id)
}

pub(super) fn built_empty(want: &BuiltEmpty<'_>) -> Option<Wanted> {
    let what = Write::BuiltEmpty {
        audience: want.audience.to_string(),
        node: want.node.to_string(),
        seen: want.seen.to_string(),
    };
    write(what, want.user_id)
}

pub(super) fn standing_seen(want: &StandingSeen<'_>) -> Option<Wanted> {
    let what = Write::StandingSeen {
        audience: want.audience.to_string(),
        memory: want.fact.to_string(),
        still: want.still.to_vec(),
    };
    write(what, want.user_id)
}

pub(super) fn standing_started(want: &StandingStarted<'_>) -> Option<Wanted> {
    let row = |row: &RowOut| Row {
        id: row.id.clone(),
        node: row.node.clone(),
        kind: row.kind.clone(),
        body: row.body.clone(),
    };
    let what = Write::StandingStarted {
        audience: want.audience.to_string(),
        rows: want.rows.iter().map(row).collect(),
    };
    write(what, want.user_id)
}

/// How many of the rows are written now: by the names they are kept under,
/// which a talk that moved gives them, not by those they were sent with.
pub(super) fn wrote(got: &Result<Written, Error>) -> Got {
    match got {
        Ok(written) => Got::WroteRows(written.rows.len()),
        Err(_) => Got::Wrote(false),
    }
}

pub(super) fn kept(got: &Result<Vec<MemoryRecord>, DbErr>) -> Read {
    let one = |row: &MemoryRecord| Kept {
        id: row.id.clone(),
        text: row.content.clone(),
        for_good: row.source == "chat",
        hers: row.speaker == "agent",
    };
    read(got, |rows| Read::Kept(rows.iter().map(one).collect()))
}

pub(super) fn reminded(got: &Result<Vec<MemoryRecord>, DbErr>) -> Read {
    let one = |row: &MemoryRecord| Reminded {
        id: row.id.clone(),
        text: row.content.clone(),
    };
    read(got, |rows| Read::Reminded(rows.iter().map(one).collect()))
}

fn place(at: &placements::Placement) -> Place {
    Place {
        how: match at.how {
            placements::How::Node => How::Node,
            placements::How::About => How::About,
            placements::How::Nowhere => How::Nowhere,
        },
        node: at.node_id.clone(),
    }
}

pub(super) fn placed(got: &Result<Option<placements::Placement>, Error>) -> Read {
    read(got, |at| Read::Place(at.as_ref().map(place)))
}

/// Which node 「关于你」 is, is not told: there is one. Nor is one put
/// already ever still to be started: such a one is as though not read.
pub(super) fn placed_before(got: &Result<Option<entries::Placement>, Error>) -> Read {
    let (how, node) = match got {
        Err(_) | Ok(Some(entries::Placement::Start { .. })) => return Read::Failed,
        Ok(None) => return Read::Place(None),
        Ok(Some(entries::Placement::Node { node })) => (How::Node, Some(node.clone())),
        Ok(Some(entries::Placement::AboutThem)) => (How::About, None),
        Ok(Some(entries::Placement::Nowhere)) => (How::Nowhere, None),
    };
    Read::Place(Some(Place { how, node }))
}

pub(super) fn folded(got: &Result<Option<Value>, Error>) -> Read {
    read(got, |folded| Read::FoldedNode(folded.clone()))
}

pub(super) fn all_folded(got: &Result<HashMap<String, Value>, Error>) -> Read {
    read(got, |folded| {
        let each = folded.iter().map(|(id, node)| (id.clone(), node.clone()));
        Read::FoldedNodes(each.collect())
    })
}

pub(super) fn headed(got: &Result<Vec<HeadHere>, Error>) -> Read {
    let one = |head: &HeadHere| Head {
        id: head.node_id.clone(),
        key: head.node_key.clone(),
        kind: head.kind.clone(),
        name: head.name.clone(),
        aliases: head.aliases.clone(),
        status: head.status.clone(),
    };
    read(got, |heads| Read::Heads(heads.iter().map(one).collect()))
}

pub(super) fn stands(got: &Result<Vec<DueNodeIn>, Error>) -> Read {
    read(got, |on| Read::StandingOn(on.clone()))
}

pub(super) fn held(got: &Result<HashSet<String>, Error>) -> Read {
    read(got, |held| Read::Held(held.iter().cloned().collect()))
}

/// A time that is none is left out, as no day is made of it here.
pub(super) fn learned(got: &Result<HashMap<String, i64>, Error>) -> Read {
    let one = |(memory, at): (&String, &i64)| {
        let at = DateTime::from_timestamp_micros(*at)?;
        Some((memory.clone(), Moment(at.fixed_offset())))
    };
    read(got, |all| {
        Read::Learned(all.iter().filter_map(one).collect())
    })
}

pub(super) fn named(got: &Result<String, Error>) -> Read {
    read(got, |name| Read::TheirName(name.clone()))
}
