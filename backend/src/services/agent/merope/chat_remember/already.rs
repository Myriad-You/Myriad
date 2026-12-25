//! A new fact checked against what she had about them but the extraction
//! did not see: alike ones are asked about once, and the answer says which
//! are had already and which they replace.

use std::time::Duration;

pub(super) use myriad_memory::keep::Unshown;
use myriad_memory::keep::{self, Had, New, Replacing};

use super::super::call;
use super::super::ingest::compact_summary;
use super::super::keeping::{ActiveMemories, Ask, ask, want};
use super::{ChatMemoryUpdate, ChatMemoryUpdates};

pub(super) const TIMEOUT: Duration = Duration::from_secs(15);

/// The extraction saw only the facts their words brought to mind. Each new
/// fact is checked, at no cost, against the rest of what she has about them
/// here: one that looks alike and was not seen may be the same thing said
/// another way, or what it now replaces. Only then is the judgment asked,
/// once for all of them (see `myriad_merope::chat_remember::already_system`).
/// Unsure or unanswered, both are kept.
pub(super) async fn check_against_unshown(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    shown: &[String],
    updates: &mut ChatMemoryUpdates,
    within: Duration,
) {
    if !within.is_zero() {
        check(db, user_id, present, shown, updates, within, false).await;
    }
}

/// [`check_against_unshown`] of a talk gone over: against what she kept for
/// good from talks here alone, which is all going over changes, in the time
/// `within` (none left, both are kept).
pub(super) async fn check_for_good(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    shown: &[String],
    updates: &mut ChatMemoryUpdates,
    within: Duration,
) {
    if !within.is_zero() {
        check(db, user_id, present, shown, updates, within, true).await;
    }
}

async fn check(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    shown: &[String],
    updates: &mut ChatMemoryUpdates,
    within: Duration,
    going_over: bool,
) {
    use crate::services::agent::memory::unified;
    use myriad_merope::chat_remember::{
        ALREADY_SCHEMA_NAME, already_input, already_schema, already_system, parse_already,
    };
    if updates.updates.iter().all(|update| update.fact.is_none()) {
        return;
    }
    let Ok(rows) = want(
        db,
        ActiveMemories {
            user_id,
            present,
            kinds: &unified::MemoryKind::ABOUT_PERSON,
        },
    )
    .await
    else {
        return;
    };
    // All she has, for what a correction is made to (`keep::judged`): what it
    // is about, and whether she knows it for good.
    let had: Vec<Had> = rows
        .iter()
        .map(|row| Had {
            text: compact_summary(&row.content),
            concepts: &row.concepts,
            for_good: row.source == "chat",
        })
        .collect();
    let unshown: Vec<Unshown> = had
        .iter()
        .filter(|known| !going_over || known.for_good)
        .filter(|known| !known.text.is_empty() && !shown.contains(&known.text))
        .filter(|known| {
            !updates
                .updates
                .iter()
                .any(|update| update.supersedes.contains(&known.text))
        })
        .map(|known| Unshown {
            text: known.text.clone(),
            concepts: known.concepts.to_vec(),
        })
        .collect();
    // What they asked her not to keep stands on its own words: never the
    // same as, or replacing, something she knows.
    let mut pairs = alike_unshown(&updates.updates, &unshown);
    pairs.retain(|(index, _)| !updates.asked.contains(index));
    if pairs.is_empty() {
        return;
    }
    let texts: Vec<(&str, &str)> = pairs
        .iter()
        .filter_map(|(index, known)| {
            Some((updates.updates[*index].fact.as_deref()?, known.as_str()))
        })
        .collect();
    let Ok(raw) = ask(Ask {
        how: call::Ask::new(call::Voice::Judge, user_id, "chat_already")
            .within(within)
            // At most 410 measured, thinking included.
            .output_at_most(1024),
        system: &already_system(),
        input: &already_input(&texts),
        schema_name: ALREADY_SCHEMA_NAME,
        schema: &already_schema(),
    })
    .await
    else {
        return;
    };
    let verdicts = parse_already(&raw, pairs.len());
    take_judged(updates, &pairs, &verdicts, going_over, &had);
}

/// `updates` as `keep::judged` leaves them.
pub(super) fn take_judged(
    updates: &mut ChatMemoryUpdates,
    pairs: &[(usize, String)],
    verdicts: &[myriad_merope::chat_remember::Already],
    going_over: bool,
    had: &[Had],
) {
    let judged = keep::judged(
        replacing(&updates.updates),
        pairs,
        verdicts,
        going_over,
        had,
    );
    leave(&mut updates.updates, judged.updates);
    if judged.what_she_had {
        updates.said_new = super::SaidNew::WhatSheHad;
    }
}

/// `keep::alike_unshown`, of `updates`.
pub(super) fn alike_unshown(
    updates: &[ChatMemoryUpdate],
    unshown: &[Unshown],
) -> Vec<(usize, String)> {
    let new: Vec<New> = updates
        .iter()
        .map(|update| New {
            fact: update.fact.as_deref(),
            concepts: &update.concepts,
        })
        .collect();
    keep::alike_unshown(&new, unshown)
}

/// `keep::settle_already`, of `updates`.
#[cfg(test)]
pub(super) fn settle_already(
    updates: &mut Vec<ChatMemoryUpdate>,
    pairs: &[(usize, String)],
    verdicts: &[myriad_merope::chat_remember::Already],
    going_over: bool,
) -> Option<(usize, String)> {
    let (left, corrected) = keep::settle_already(replacing(updates), pairs, verdicts, going_over);
    leave(updates, left);
    corrected
}

/// What the judgment may change of `updates`.
fn replacing(updates: &[ChatMemoryUpdate]) -> Vec<Replacing> {
    updates
        .iter()
        .map(|update| Replacing {
            fact: update.fact.clone(),
            supersedes: update.supersedes.clone(),
        })
        .collect()
}

/// `updates` as the judgment leaves them: those `left`, each by its place.
fn leave(updates: &mut Vec<ChatMemoryUpdate>, left: Vec<(usize, Replacing)>) {
    let mut before: Vec<Option<ChatMemoryUpdate>> =
        std::mem::take(updates).into_iter().map(Some).collect();
    *updates = left
        .into_iter()
        .filter_map(|(place, now)| {
            Some(ChatMemoryUpdate {
                fact: now.fact,
                supersedes: now.supersedes,
                ..before.get_mut(place)?.take()?
            })
        })
        .collect();
}

#[cfg(test)]
#[path = "already_tests.rs"]
mod tests;
