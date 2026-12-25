//! The one way going over a private talk reaches the site ([`port`]): what
//! it reads and writes, asks a model, and takes from the clock, each a
//! request of its own kind, done from what the request says and nothing
//! beside it. What decides (`chat_remember::settle_raw` and what it calls,
//! `asked`, `memory_nodes::placing`, `facts`, `standing`) only asks here; it
//! moves into the core step by step, and an end answers these.
//!
//! Requests hold her words and theirs: none of them is `Debug`, and none is
//! ever logged. What fails keeps the error it always had, so each caller
//! goes on as it did.
//!
//! Not here: what commits a stretch (`store::memory_jobs`), and the time a
//! step of it is cut off at (`tokio::time::timeout` around it), which are the
//! site's own; one ask let go of when its time is up is ([`cut_after`]), and
//! all of placing a stretch ([`all_within`]).
//!
//! What the core decides a step at a time (`myriad_memory::keep::step`) is
//! done by `host`, and held to a `tape` of the way here by `check`
//! (`asked::stepped`, `settle_raw::stepped`, `memory_nodes::stepped`): as the
//! site's settings say (`way`), and by themselves neither. What is held to it
//! waits for the job to be over (`beside`).

mod beside;
mod check;
mod host;
mod host_nodes;
mod kinds;
mod memories;
mod nodes;
mod port;
mod reads;
mod reads_nodes;
mod talk;
mod tape;
mod way;
mod weight;
mod writes;

#[cfg(test)]
pub(in crate::services::agent::merope) use astray_tests::{breaks_after, goes_astray_after};
pub(crate) use beside::counts as beside_counts;
pub(in crate::services::agent::merope) use beside::{Verdict, around, by_core, compare};
#[cfg(test)]
pub(in crate::services::agent::merope) use beside::{gone_by_core, tests::COUNTED};
#[cfg(test)]
pub(in crate::services::agent::merope) use check::{Differs, How};
pub(in crate::services::agent::merope) use check::{Replayed, replay, replay_nodes, replay_pass};
pub(in crate::services::agent::merope) use host::{Astray, NOT_SAID_WHY, began, run, run_pass};
pub(in crate::services::agent::merope) use host_nodes::run_nodes;
pub(in crate::services::agent::merope) use memories::{
    ActiveMemories, AskedNotToKeep, AwaitingSecondLook, BroughtToMind, MemoriesBroughtToMind,
    SaidOfHerself, SiteOwner,
};
pub(in crate::services::agent::merope) use nodes::{
    FoldedNode, FoldedNodes, Heads, KnownNodes, Landing, LearnedOn, OnNodes, PersonName, Place,
    PlacementOf, PlacementReplaced, StandingOn, StillHeld, SyncNow, person_name, standing_on,
};
pub(in crate::services::agent::merope) use port::{
    Ask, Clock, HoldMind, Judged, Lane, NewTopicKey, StartDeadline, TimeLeft, Wait, Zone,
    all_within, ask, at_once, cut_after, in_lane, lane, wait, want,
};
#[cfg(test)]
pub(in crate::services::agent::merope) use port::{
    answered_on, asked_on, held_as_put_off, let_go_after, really_waiting, waits,
};
pub(in crate::services::agent::merope) use talk::{InAGame, Lines, LinesSaid, TheirMessage};
pub(in crate::services::agent::merope) use tape::{
    Tape, could_not_place, not_placed, taped, taping, tell, tells_let_go, why,
};
#[cfg(test)]
pub(in crate::services::agent::merope) use way::{On, as_though_set};
pub(in crate::services::agent::merope) use way::{Part, Way};
pub(in crate::services::agent::merope) use writes::{
    BuiltEmpty, PlaceLater, StandingSeen, StandingStarted, TakenBackHere, WriteNodes,
};

pub(in crate::services::agent::merope) use myriad_memory::keep::pass::{NotPlaced, nodes::Told};

#[cfg(test)]
mod astray_tests;
#[cfg(test)]
mod check_nodes_tests;
#[cfg(test)]
mod check_pass_tests;
#[cfg(test)]
mod check_place_tests;
#[cfg(test)]
mod check_tests;
#[cfg(test)]
pub(in crate::services::agent::merope) mod logged_tests;
#[cfg(test)]
mod port_tests;
#[cfg(test)]
mod source_tests;
