//! What a pass has read and written here beside what the core wants of it
//! (`myriad_memory::keep::pass`): each request as the core would want it,
//! and what was got as the core reads it.

use std::collections::BTreeMap;

use chrono::{DateTime, Offset};
use myriad_memory::keep::pass::{
    AskedBefore, InInbox, Kind, Line, Memory, Moment, Node, Read, Row, What, Write,
};
use myriad_merope::settle_raw as raw;
use sea_orm::DbErr;

use super::reads_nodes::of_nodes;
use super::tape::{Wanted, Whose};
use super::{
    ActiveMemories, AskedNotToKeep, AwaitingSecondLook, BroughtToMind, KnownNodes, Landing, Lines,
    LinesSaid, OnNodes, PlaceLater, SaidOfHerself, WriteNodes,
};
use crate::services::agent::memory::unified::{Audience, MemoryKind, MemoryRecord};
use crate::services::agent::merope::chat_remember::settle_raw::Spoken;
use crate::services::agent::merope::clock;
use crate::services::agent::merope::memory_jobs::Failure;
use crate::services::agent::merope::memory_nodes::{
    Author, Beside, Error, RowIn, inbox, known::Known,
};

/// What her nodes cite a message by.
const MESSAGE: &str = "message:";

pub(super) fn of_theirs(user: i32, present: &Audience) -> Whose {
    Whose {
        user: Some(user),
        present: Some(present.clone()),
    }
}

pub(super) fn of(user: i32) -> Whose {
    Whose {
        user: Some(user),
        ..Whose::default()
    }
}

/// `what` the core wants read in a pass of `owner`'s talk, as it would be
/// asked for here.
pub(super) fn asked_for(what: &What, owner: i32) -> Wanted {
    let present = Audience::private(owner);
    let whose = match what {
        What::SiteOwner
        | What::Now
        | What::HerClock { .. }
        | What::PlaceOf { .. }
        | What::PlaceBefore { .. }
        | What::StillHeld { .. }
        | What::LearnedOn { .. }
        | What::NewTopicKey => Whose::default(),
        What::LinesBefore { .. }
        | What::LinesFrom { .. }
        | What::AboutThem
        | What::BroughtToMind { .. }
        | What::KeptAboutThem
        | What::RemindedOf { .. } => of_theirs(owner, &present),
        What::KeptUnder { .. }
        | What::OnNodes { .. }
        | What::Landing { .. }
        | What::Nodes { .. }
        | What::AskedNotToKeep
        | What::AwaitingSecondLook { .. }
        | What::FoldedNode { .. }
        | What::FoldedNodes { .. }
        | What::Heads { .. }
        | What::StandingOn { .. }
        | What::TheirName
        | What::SyncNow => of(owner),
        What::SaidOfHerself { .. } => in_front_of(&present),
    };
    let what = what.clone();
    Wanted::Read { what, whose }
}

fn in_front_of(present: &Audience) -> Whose {
    Whose {
        present: Some(present.clone()),
        ..Whose::default()
    }
}

pub(super) fn her_nodes(want: &KnownNodes<'_>) -> Wanted {
    Wanted::Read {
        what: What::Nodes {
            audience: want.audience.to_string(),
        },
        whose: of(want.user_id),
    }
}

/// None of what is no message.
pub(super) fn on_nodes(want: &OnNodes<'_>) -> Option<Wanted> {
    let message = |cited: &String| cited.strip_prefix(MESSAGE).map(str::to_string);
    Some(Wanted::Read {
        what: What::OnNodes {
            audience: want.audience.to_string(),
            messages: want.refs.iter().map(message).collect::<Option<_>>()?,
        },
        whose: of(want.user_id),
    })
}

/// `messages` the core names, as her nodes cite them.
pub(super) fn cited(messages: &[String]) -> Vec<String> {
    (messages.iter())
        .map(|message| format!("{MESSAGE}{message}"))
        .collect()
}

pub(super) fn landing(want: &Landing<'_>) -> Wanted {
    Wanted::Read {
        what: What::Landing {
            audience: want.audience.to_string(),
            node: want.node.to_string(),
        },
        whose: of(want.user_id),
    }
}

/// None with a row that is not hers, or anything beside them but for what
/// goes in the inbox: no step of the core's writes those.
pub(super) fn written(want: &WriteNodes<'_>) -> Option<Wanted> {
    let Beside {
        placements,
        inbox,
        taken_out,
        unshared,
        unless_built,
        instruction,
    } = want.beside;
    let more = !placements.is_empty()
        || !taken_out.is_empty()
        || !unshared.is_empty()
        || *unless_built
        || instruction.is_some();
    if more {
        return None;
    }
    Some(Wanted::Write {
        what: Write::OnNodes {
            audience: want.audience.to_string(),
            rows: rows(want)?,
            inbox: inbox.iter().map(in_inbox).collect::<Option<_>>()?,
        },
        user: want.user_id,
    })
}

/// The rows of `want`; none with one that is not hers.
pub(super) fn rows(want: &WriteNodes<'_>) -> Option<Vec<Row>> {
    let hers = |row: &RowIn| {
        (row.author == Author::Her).then(|| Row {
            id: row.id.clone(),
            node: row.node.clone(),
            kind: row.kind.clone(),
            body: row.body.clone(),
        })
    };
    want.rows.iter().map(hers).collect()
}

fn in_inbox(item: &inbox::Item) -> Option<InInbox> {
    let at = |micros| {
        let at = DateTime::from_timestamp_micros(micros)?;
        Some(Moment(at.fixed_offset()))
    };
    Some(InInbox {
        day: item.day?.format("%Y-%m-%d").to_string(),
        id: item.id.clone(),
        said_by: item.said_by.clone(),
        text: item.text.clone(),
        refs: item.refs.clone(),
        from: at(item.from?)?,
        to: at(item.to?)?,
    })
}

pub(super) fn placed_later(want: &PlaceLater) -> Wanted {
    Wanted::Write {
        what: Write::PlaceLater {
            from: Moment(want.from),
            until: Moment(want.until),
        },
        user: want.user_id,
    }
}

pub(super) fn site_owner() -> Wanted {
    Wanted::Read {
        what: What::SiteOwner,
        whose: Whose::default(),
    }
}

pub(super) fn lines_said(want: &LinesSaid<'_>) -> Wanted {
    let from = Moment(want.from);
    let what = match want.which {
        Lines::Before => What::LinesBefore {
            before: from,
            at_most: raw::BEFORE_SHOWN,
        },
        Lines::From(at_most) => What::LinesFrom {
            from,
            at_most: usize::try_from(at_most).unwrap_or(usize::MAX),
        },
    };
    Wanted::Read {
        what,
        whose: of_theirs(want.user_id, want.present),
    }
}

pub(super) fn asked_not_to_keep(want: &AskedNotToKeep) -> Wanted {
    Wanted::Read {
        what: What::AskedNotToKeep,
        whose: of(want.user_id),
    }
}

pub(super) fn awaiting(want: &AwaitingSecondLook<'_>) -> Wanted {
    Wanted::Read {
        what: What::AwaitingSecondLook {
            memories: want.memories.to_vec(),
        },
        whose: of(want.user_id),
    }
}

/// None of other kinds: no step of the core's asks for them.
pub(super) fn about_them(want: &ActiveMemories<'_>) -> Option<Wanted> {
    (want.kinds == MemoryKind::ABOUT_PERSON.as_slice()).then(|| Wanted::Read {
        what: match of_nodes() {
            true => What::KeptAboutThem,
            false => What::AboutThem,
        },
        whose: of_theirs(want.user_id, want.present),
    })
}

pub(super) fn brought_to_mind(want: &BroughtToMind<'_>) -> Wanted {
    Wanted::Read {
        what: What::BroughtToMind {
            said: want.said.to_string(),
            at_most: want.at_most,
        },
        whose: of_theirs(want.user_id, want.present),
    }
}

pub(super) fn said_of_herself(want: &SaidOfHerself<'_>) -> Wanted {
    Wanted::Read {
        what: What::SaidOfHerself {
            talk: want.talk.to_string(),
            at_most: want.at_most,
        },
        whose: in_front_of(want.present),
    }
}

/// What was got, read `so`; none of why it could not be.
pub(super) fn read<T, E>(got: &Result<T, E>, so: impl FnOnce(&T) -> Read) -> Read {
    got.as_ref().map_or(Read::Failed, so)
}

pub(super) fn lines(got: &Result<Vec<Spoken>, Failure>) -> Read {
    let line = |line: &Spoken| Line {
        message: line.id.to_string(),
        theirs: line.theirs,
        text: line.text.clone(),
        at: Moment(line.at),
        gone: line.gone,
        in_game: line.in_game,
        passed: line.passed.clone(),
    };
    read(got, |lines| Read::Lines(lines.iter().map(line).collect()))
}

pub(super) fn asked(got: &Result<Vec<MemoryRecord>, DbErr>) -> Read {
    let one = |row: &MemoryRecord| AskedBefore {
        id: row.id.clone(),
        text: row.content.clone(),
    };
    read(got, |rows| Read::Asked(rows.iter().map(one).collect()))
}

pub(super) fn waiting(got: &Result<std::collections::HashSet<String>, DbErr>) -> Read {
    read(got, |waiting| {
        Read::Waiting(waiting.iter().cloned().collect())
    })
}

pub(super) fn memories(got: &Result<Vec<MemoryRecord>, DbErr>) -> Read {
    let one = |row: &MemoryRecord| Memory {
        text: row.content.clone(),
        for_good: row.source == "chat",
        at: Moment(row.created_at),
        concepts: row.concepts.clone(),
    };
    read(got, |rows| Read::Memories(rows.iter().map(one).collect()))
}

pub(super) fn said(got: &[myriad_merope::own_said::Recalled]) -> Read {
    Read::Said(got.iter().map(|said| said.said.clone()).collect())
}

pub(super) fn nodes(got: &Result<Vec<Known>, Error>) -> Read {
    let one = |node: &Known| Node {
        id: node.id.clone(),
        key: node.key.clone(),
        kind: match node.kind.as_deref() {
            None => Kind::Untold,
            Some("topic") => Kind::Topic,
            Some("task") => Kind::Task,
            Some("person") => Kind::Person,
            Some(_) => Kind::Other,
        },
        name: node.name.clone(),
        aliases: node.aliases.clone(),
        holds: node.holds.clone(),
    };
    read(got, |nodes| Read::Nodes(nodes.iter().map(one).collect()))
}

pub(super) fn landed(got: &Result<Option<String>, Error>) -> Read {
    read(got, |node| Read::Landing(node.clone()))
}

pub(super) fn there(got: &Result<BTreeMap<String, Option<String>>, Error>) -> Read {
    let message = |cited: &String| cited.strip_prefix(MESSAGE).unwrap_or(cited).to_string();
    read(got, |there| {
        let there = there.iter().map(|(cited, on)| (message(cited), on.clone()));
        Read::OnNodes(there.collect())
    })
}

/// How far from UTC, in seconds, her clock in `zone` is `at` then.
pub(super) fn offset(at: Moment, zone: clock::Zone) -> i32 {
    let there = at.0.with_timezone(&zone);
    there.offset().fix().local_minus_utc()
}
