//! What comes to mind of her nodes as she answers (§4 of the plan): the
//! site ranks what she keeps for their words as it
//! always has (`unified::recall`, decision D3); the shared core makes of
//! that ranking what comes (`myriad_memory::recall::compose`, moved from
//! here: which nodes, which entries of each, what stands and ended on
//! them, 「关于你」, how their life stands, the list of all of a kind), so
//! every end brings the same.
//!
//! What stays here is the site's own: its rows as lines
//! (`store::as_known_in`, their words beside a fact, whose a fact is in a
//! group), her clock ([`clock::zone`]), and the counts it logs.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use myriad_memory::recall::{self as core, Asked, Row, Turn};
pub(crate) use myriad_memory::recall::{HEARD, Own, Recollection};
use myriad_merope::remembering::Cues;
use myriad_nodes::recall::Budget;

use super::shown::Shown;
use crate::services::agent::memory::unified::MemoryRecord;
use crate::services::agent::merope::clock::{self, Zone};
use crate::services::agent::merope::store::{self, Recalled};

#[cfg(test)]
pub(crate) use times::recollect_times;

/// In a group: who is talking, and the names the group knows its members
/// by. What is about anyone else there is said as theirs, as recall has
/// always said it (`store::theirs_here`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Here {
    pub speaker: i32,
    pub names: HashMap<i32, String>,
}

/// Each live memory row of `shown` as the core reads it when nothing
/// ranked it: its line as recall would write it, dated the day she learned
/// it (`year`: this one, left out of a day in it); their words, where they
/// add something; and in a group (`here`) the name of whom it is about,
/// when that is not the one talking.
fn rows(shown: &Shown, here: Option<&Here>, year: i32) -> HashMap<String, Row> {
    shown
        .memories
        .iter()
        .map(|(id, row)| {
            let mut record = MemoryRecord::from(row.clone());
            if let Some(learned) = shown.learned_of(id)
                && let Some(at) = DateTime::from_timestamp_micros(learned)
            {
                record.created_at = at.fixed_offset();
            }
            let about = here.and_then(|here| match record.user_id {
                Some(other) if other != here.speaker => {
                    Some(store::name_here(other, Some(&here.names)).to_string())
                }
                _ => None,
            });
            let row = Row {
                line: store::as_known_in(&record, year),
                quote: store::their_words(&record),
                about,
            };
            (id.clone(), row)
        })
        .collect()
}

/// What comes to mind of `shown` for what `recalled` ranked; going through
/// all of a kind when `cues` say so, at `now`. In a private talk.
pub(crate) fn recollect(
    shown: &Shown,
    own: &Own,
    recalled: &Recalled,
    cues: Option<&Cues>,
    now: DateTime<Utc>,
) -> Recollection {
    recollect_here(shown, own, None, recalled, cues, now, None)
}

/// [`recollect`]; `here` in a group, on her clock ([`clock::zone`], read
/// here and given to what makes the lines). `query`: their words, by which a node
/// not gone, with something on it, comes when they say its name or another
/// it goes by, though the ranking found nothing on it (the core's
/// `recall::pick`).
pub(crate) fn recollect_here(
    shown: &Shown,
    own: &Own,
    here: Option<&Here>,
    recalled: &Recalled,
    cues: Option<&Cues>,
    now: DateTime<Utc>,
    query: Option<&str>,
) -> Recollection {
    recollect_within(
        shown,
        own,
        here,
        recalled,
        cues,
        now,
        Default::default(),
        HEARD,
        query,
        clock::zone(),
    )
}

#[allow(clippy::too_many_arguments)]
fn recollect_within(
    shown: &Shown,
    own: &Own,
    here: Option<&Here>,
    recalled: &Recalled,
    cues: Option<&Cues>,
    now: DateTime<Utc>,
    budget: Budget,
    heard_most: usize,
    query: Option<&str>,
    zone: Zone,
) -> Recollection {
    let year = chrono::Datelike::year(&now.with_timezone(&zone));
    let rows = rows(shown, here, year);
    let recalled = core::Recalled {
        named: recalled.named.clone(),
        brought_to_mind: recalled.brought_to_mind.clone(),
        recent: recalled.recent.clone(),
        ids: recalled.ids.clone(),
        said: recalled.said.clone(),
    };
    let asked = cues.map(|cues| Asked {
        thorough: cues.thorough,
        range: cues.range.clone(),
        open: cues.open,
    });
    let (recollection, went) = core::compose(
        &Turn {
            shown,
            rows: &rows,
            own,
            private: here.is_none(),
            recalled: &recalled,
            asked: asked.as_ref(),
            now: now.timestamp_micros(),
            zone_name: &super::intent_store::zone_name(now),
            budget,
            heard_most,
            query,
        },
        &zone,
    );
    if let Some(went) = went {
        // Counts only: how many went with the talk, how many the core
        // picked that are not shown, and how many its room left out or cut
        // short.
        tracing::info!(
            shown = went.shown,
            unread = went.unread,
            left_out = went.left_out,
            host_left_out = went.host_left_out,
            cut = went.cut,
            "[memory-nodes] how their life stands went with the private talk"
        );
    }
    recollection
}

/// The memory bench's control that only recalls more: test code, kept
/// apart from what she is shown.
#[cfg(test)]
mod times {
    use super::*;

    /// [`recollect`] with `times` the budget of nodes and entries (and of
    /// heard); `query` as in [`recollect_here`].
    pub(crate) fn recollect_times(
        shown: &Shown,
        own: &Own,
        recalled: &Recalled,
        cues: Option<&Cues>,
        now: DateTime<Utc>,
        times: usize,
        query: Option<&str>,
    ) -> Recollection {
        let base = Budget::default();
        let budget = Budget {
            picked: base.picked * times,
            entries: base.entries * times,
            about_them: base.about_them * times,
            together: base.together * times,
            ..base
        };
        let heard = HEARD * times;
        recollect_within(
            shown,
            own,
            None,
            recalled,
            cues,
            now,
            budget,
            heard,
            query,
            clock::zone(),
        )
    }
}
