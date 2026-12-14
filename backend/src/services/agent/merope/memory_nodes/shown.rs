//! What of one audience's nodes she may be shown before she speaks: every
//! node as its head stands, each entry sorted by how far she may take it
//! (decision D4, `myriad_nodes::trust`), and the memory rows they name.
//!
//! The types and everything that reads no row are the shared core's
//! (`myriad_memory::shown`, moved from here), so every end sorts and shows
//! the same; here are the read itself ([`load`]) and the rows as this site
//! keeps them ([`Shown::memories`]).
//!
//! - **Live only**: an entry whose memory was replaced, faded or let go is
//!   never shown ([`super::known::held`]); one naming no memory stands on
//!   its own.
//! - **By trust**, in a private talk: what counts (the person's own words,
//!   hers) is a fact; what was heard about them from others and they never
//!   confirmed is 「听说」, kept apart; what was only seen, or is not for this
//!   talk at all (`trust::usable_in_private`), is not brought. The site keeps
//!   no provenance of its own yet (who was there, what was typed), so it
//!   gives none: everything here is weighed by who said it and where. In a
//!   group or her own audience everything said there is that audience's
//!   own, brought as it always was there (N4).
//!
//! One read of one account's one audience: two never mix.

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};

use myriad_memory::shown as seen;
pub(crate) use myriad_memory::shown::{Entry, Node, cited, tier_of};
use serde_json::Value;

use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::KEPT_APART;

mod load;

pub(crate) use load::shown;

/// An audience as she may be shown it: what the core goes by
/// (`myriad_memory::shown::Shown`: the nodes, and what is known of the
/// memories they name), and the live memory rows themselves.
#[derive(Debug, Clone, Default)]
pub(crate) struct Shown {
    seen: seen::Shown,
    /// The live memory rows its entries, views and open items name, by id.
    pub memories: HashMap<String, agent_memories::Model>,
}

impl Deref for Shown {
    type Target = seen::Shown;

    fn deref(&self) -> &seen::Shown {
        &self.seen
    }
}

impl DerefMut for Shown {
    fn deref_mut(&mut self) -> &mut seen::Shown {
        &mut self.seen
    }
}

impl Shown {
    /// `seen` with the live rows it names: what the core is told of each
    /// (`held`) is made here, the day she learned it (the day kept for it
    /// in `seen.learned`, [`super::known::learned`], else when its row was
    /// written) and whether it is one of her other sources that has a
    /// place of its own when she speaks (`unified::KEPT_APART`).
    pub(crate) fn new(
        mut seen: seen::Shown,
        memories: HashMap<String, agent_memories::Model>,
    ) -> Self {
        seen.held = memories
            .iter()
            .map(|(id, row)| {
                let held = seen::Held {
                    learned: seen
                        .learned
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| row.created_at.timestamp_micros()),
                    apart: KEPT_APART.contains(&row.source.as_str()),
                };
                (id.clone(), held)
            })
            .collect();
        Self { seen, memories }
    }

    /// The live memory row an item of a head (a view, an open item) rests
    /// on: the first it names.
    pub(crate) fn memory_of(&self, item: &Value) -> Option<&agent_memories::Model> {
        cited(&item["value"]["because"])
            .iter()
            .find_map(|id| self.memories.get(id))
    }
}
