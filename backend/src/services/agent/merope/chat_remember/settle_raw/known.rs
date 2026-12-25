//! What she knows of them for good, as a pass of their private talk is
//! shown it: the newest she kept here, what each of their lines brings to
//! mind, and, beside those, what they asked her not to keep and which of
//! that is waiting to be looked at again.

use super::Spoken;
use crate::services::agent::merope::ingest::compact_summary;
use crate::services::agent::merope::keeping::{
    ActiveMemories, AskedNotToKeep, AwaitingSecondLook, BroughtToMind, want,
};
use crate::services::agent::merope::memory_jobs::Failure;

/// What she knows of them for good shown beside it: the newest, then what
/// each line of theirs brings to mind (a correction of something old must
/// see the old), at most so many in all.
const KNOWN_NEWEST: usize = 30;
const KNOWN_PER_LINE: usize = 4;
const KNOWN: usize = 60;

/// What she knows of them for good, as a pass is shown it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::services::agent::merope) struct Known {
    /// The newest, then what each line of theirs brings to mind.
    pub known: Vec<String>,
    /// What they asked her not to keep, all of it, beside that: never
    /// crowded out of it, and holding wherever they asked it.
    pub asked: Vec<String>,
    /// Of those, what they may have let her keep again, not looked at yet.
    pub pending: Vec<String>,
}

pub(in crate::services::agent::merope) async fn what_she_knows(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    present: &crate::services::agent::memory::unified::Audience,
    lines: &[Spoken],
) -> Result<Known, Failure> {
    use crate::services::agent::memory::unified;
    let held = want(db, AskedNotToKeep { user_id })
        .await
        .map_err(|_| Failure::Storage)?;
    let ids: Vec<String> = held.iter().map(|row| row.id.clone()).collect();
    let waiting = want(
        db,
        AwaitingSecondLook {
            user_id,
            memories: &ids,
        },
    )
    .await
    .map_err(|_| Failure::Storage)?;
    let says = |row: &unified::MemoryRecord| compact_summary(&row.content);
    let pending = (held
        .iter()
        .filter(|row| waiting.contains(&row.id))
        .map(says))
    .collect();
    let asked: Vec<String> = held.iter().map(says).collect();
    let rows = want(
        db,
        ActiveMemories {
            user_id,
            present,
            kinds: &unified::MemoryKind::ABOUT_PERSON,
        },
    )
    .await
    .map_err(|_| Failure::Storage)?;
    // What she kept for good from talks here alone can be changed by this:
    // what another end kept, her events and short notes are not among it.
    let mut known: Vec<&unified::MemoryRecord> =
        rows.iter().filter(|row| row.source == "chat").collect();
    let hers: std::collections::HashSet<String> = known
        .iter()
        .map(|row| compact_summary(&row.content))
        .collect();
    known.sort_by_key(|row| std::cmp::Reverse(row.created_at));
    let mut known: Vec<String> = known
        .into_iter()
        .take(KNOWN_NEWEST)
        .map(|row| compact_summary(&row.content))
        .collect();
    for line in lines.iter().filter(|line| !line.gone && line.theirs) {
        let recalled = want(
            db,
            BroughtToMind {
                user_id,
                present,
                said: &line.text,
                at_most: KNOWN_PER_LINE,
            },
        )
        .await
        .map_err(|_| Failure::Storage)?;
        for fact in recalled {
            if known.len() < KNOWN
                && !fact.is_empty()
                && !known.contains(&fact)
                && hers.contains(&fact)
            {
                known.push(fact);
            }
        }
    }
    Ok(Known {
        known,
        asked,
        pending,
    })
}
