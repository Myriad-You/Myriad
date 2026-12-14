//! What comes to mind of her nodes as she answers (§4 of the plan): the
//! site ranks what she keeps for their words as it
//! always has (`unified::recall`, decision D3); the core picks from that
//! ranking which nodes come, and which entries of each
//! (`myriad_nodes::recall::pick`: three nodes, three entries each, five of
//! 「关于你」); what it ranked and showed on none comes as it did before.
//!
//! - **Facts only**: what she may take as a fact ([`super::shown`]). What
//!   was heard about them from others comes apart, as 「听说」; what was
//!   only seen does not come, though the ranking found it.
//! - **Going through all of a kind** ("which ones", "how many"): code lists
//!   every entry of the nodes of the kind their words found, once each,
//!   in the stretch of time and the state asked about
//!   (`myriad_nodes::listing`), their own words beside a fact where they
//!   add something; instead of the rest of a topic, up to 24, she counts
//!   herself.
//!
//! Pure: the audience as shown, and the ranking, in; lines out.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use myriad_merope::remembering::Cues;
use myriad_nodes::{
    listing::{self, ListEntry, ListInput, ListNode, RangeInput},
    recall::{self, PickEntry, PickInput, PickNode, PickStanding, Ranked},
    stands,
};

use super::shown::{Entry, Shown, cited};
use crate::services::agent::memory::unified::MemoryRecord;
use crate::services::agent::merope::clock::{self, Zone};
use crate::services::agent::merope::store::{self, Recalled};

#[cfg(test)]
pub(crate) use times::recollect_times;

/// Heard pieces about them shown, at most (the native budget).
pub(crate) const HEARD: usize = 2;

/// Her own two nodes in the audience, never picked: 「关于你」 and hers.
#[derive(Debug, Clone, Default)]
pub(crate) struct Own {
    pub about: Option<String>,
    pub her: Option<String>,
}

/// In a group: who is talking, and the names the group knows its members
/// by. What is about anyone else there is said as theirs, as recall has
/// always said it (`store::theirs_here`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Here {
    pub speaker: i32,
    pub names: HashMap<i32, String>,
}

impl Here {
    /// `text`, of the memory row `row`, said as whose it is.
    fn theirs(&self, text: String, row: Option<&MemoryRecord>) -> String {
        match row.and_then(|row| row.user_id) {
            Some(other) if other != self.speaker => {
                store::theirs_here(&text, other, Some(&self.names))
            }
            _ => text,
        }
    }
}

/// What comes to mind.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Recollection {
    /// What she knows of them, as facts: of the nodes their words touch
    /// (each under its name), what the ranking found on none, and what she
    /// keeps of them as a person.
    pub named: Vec<String>,
    /// 「听说」: heard about them, not confirmed.
    pub heard: Vec<String>,
    /// Going through all of a kind: the list code made.
    pub listed: Option<String>,
    /// The nodes picked, by id.
    pub picked: Vec<String>,
    /// How their life stands, shown every time in a private talk: each
    /// `node name：text`, as the core chose them. None in a group.
    pub resident: Vec<String>,
    /// Thorough topics left unlisted whose kept count still exceeds what is shown.
    pub not_all_here: Vec<(String, usize, usize)>,
}

/// The ranking as the core takes it: each memory once, most relevant
/// first, named when their words found it (not when it only fills); and
/// each memory's line.
fn ranking(recalled: &Recalled) -> (Vec<Ranked>, HashMap<String, String>) {
    let mut ranked = Vec::new();
    let mut lines = HashMap::new();
    for line in &recalled.named {
        let Some((_, id)) = recalled.ids.iter().find(|(seen, _)| seen == line) else {
            continue;
        };
        if lines.contains_key(id) {
            continue;
        }
        lines.insert(id.clone(), line.clone());
        ranked.push(Ranked {
            id: id.clone(),
            named: !recalled.recent.contains(line),
        });
    }
    (ranked, lines)
}

/// The line of an entry as she reads it: the ranking's own when it found
/// it, else its memory's as recall would write it, else its text; going
/// through all of it, with their words beside it.
struct Lines<'a> {
    shown: &'a Shown,
    ranked: HashMap<String, String>,
    said: &'a HashMap<String, String>,
    thorough: bool,
    zone: Zone,
    /// The year it is as she speaks: left out of a day in it.
    year: i32,
    here: Option<&'a Here>,
}

impl Lines<'_> {
    /// The memory row `id`, dated the day she learned it.
    fn record(&self, id: &str) -> Option<MemoryRecord> {
        let mut record = MemoryRecord::from(self.shown.memories.get(id).cloned()?);
        if let Some(learned) = self.shown.learned_of(id)
            && let Some(at) = DateTime::from_timestamp_micros(learned)
        {
            record.created_at = at.fixed_offset();
        }
        Some(record)
    }

    /// The line itself, and with its happened mark and their words beside it when shown.
    fn of(
        &self,
        entry_id: &str,
        text: &str,
        at: i64,
        happened: Option<&myriad_merope::happened::Happened>,
    ) -> (String, String) {
        let (line, said) = match self.ranked.get(entry_id) {
            Some(line) => (line.clone(), self.said.get(line).cloned()),
            None => match self.record(entry_id) {
                Some(record) => {
                    let line = store::as_known_in(&record, self.year);
                    let line = match self.here {
                        Some(here) => here.theirs(line, Some(&record)),
                        None => line,
                    };
                    (line, store::their_words(&record))
                }
                None => {
                    let day = DateTime::from_timestamp_micros(at)
                        .unwrap_or_default()
                        .with_timezone(&self.zone);
                    (format!("[{}] {}", day.format("%m-%d"), text.trim()), None)
                }
            },
        };
        let shown = match happened {
            Some(happened) => myriad_merope::speaking::with_happened(&line, happened),
            None => line.clone(),
        };
        let shown = match said.filter(|_| self.thorough) {
            Some(said) => myriad_merope::speaking::with_their_words(&shown, &said),
            None => shown,
        };
        (line, shown)
    }

    /// How one thing on `node` stands now (`node.standing` `item`), with
    /// since when ([`super::since`]): dated as every other line she reads,
    /// by what was said, not by when the row was written.
    fn standing(&self, node: &super::shown::Node, item: &str) -> Option<(String, String)> {
        let standing = node.head.get("standing")?.get(item)?;
        let text = standing.get("value")?.get("text")?.as_str()?.trim();
        if text.is_empty() {
            return None;
        }
        let by_rule = standing.get("author").and_then(|author| author.as_str()) == Some("rule");
        let line = super::since::now(text, &self.since(node, item)?, by_rule);
        Some((line.clone(), line))
    }

    /// What ended on `node` ([`super::since::ended_lines`]): the words of each and its
    /// line, with since when and what stood before it. One resting on
    /// nothing is not said; nor one any version of which rested on a memory
    /// they took back ([`Lines::since`]): the whole line goes, what stood
    /// and what ended it.
    fn ended(&self, node: &super::shown::Node) -> Vec<(String, String)> {
        let since = |item: &str| {
            let rests_on = cited(&node.head["standing"][item]["value"]["because"]);
            if rests_on.is_empty() {
                return None;
            }
            let was = self.shown.stood.get(&(node.id.clone(), item.to_string()));
            Some((self.since(node, item)?, was.cloned()))
        };
        super::since::ended_lines(node, since, super::since::MOST_ENDED)
    }

    /// Since when `item` on `node` stands or ended, as its line says it
    /// ([`super::since::dated`]): told the latest day she learned a memory
    /// it rests on, held or since replaced, and seen to still hold the latest
    /// day one not since corrected showed it so ([`Shown::still_so`]). None when any of them, or any
    /// an earlier version of it rested on, was taken back
    /// ([`Shown::unsaid_item`]): it is then not said at all, standing or
    /// ended.
    fn since(&self, node: &super::shown::Node, item: &str) -> Option<String> {
        let standing = node.head.get("standing")?.get(item)?;
        let value = standing.get("value")?;
        let because = value.get("because").unwrap_or(&serde_json::Value::Null);
        if self.shown.unsaid_item(&node.id, item, because) {
            return None;
        }
        let learned = cited(because)
            .iter()
            .filter_map(|id| self.shown.told_of(id))
            .max();
        Some(super::since::dated(
            value.get("since"),
            learned,
            // Ended, it holds no longer: whatever was noted of it says
            // nothing (its notes go as it ends, but not always first).
            (value.get("ended").and_then(|ended| ended.as_bool()) != Some(true))
                .then(|| self.shown.still_so(&node.id, item))
                .flatten(),
            standing.get("at")?.as_i64()?,
            &self.zone,
            self.year,
        ))
    }
}

/// The words `items` of `node`'s 「现在」 stand on, trimmed.
fn standing_texts(node: &super::shown::Node, items: &[String]) -> HashSet<String> {
    items
        .iter()
        .filter_map(|item| {
            let text = node
                .head
                .get("standing")?
                .get(item)?
                .get("value")?
                .get("text")?;
            Some(text.as_str()?.trim().to_string())
        })
        .filter(|text| !text.is_empty())
        .collect()
}

/// That more stands on a node than she is shown (`left_out`, the core's
/// count, less those the list of how their life stands shows: `elsewhere`)
/// said plainly, so she knows not all of it is in front of her.
fn more_standing(left_out: usize, elsewhere: usize) -> Option<(String, String)> {
    let left_out = left_out.saturating_sub(elsewhere);
    (left_out > 0).then(|| {
        let line = format!("now: {left_out} more about how things stand here, not shown");
        (line.clone(), line)
    })
}

/// What stands now on `node` as the fold gave it: each item of its
/// `standing`, when it was written, whether the whole of it ended, and the
/// days of the memories its version rests on (what it tells of, from the
/// entry on the node; when she learned it), by which the core says when it
/// is due. A memory not on the node, or not held, has no days.
fn standing_of(shown: &Shown, node: &super::shown::Node) -> Vec<PickStanding> {
    let rests_on = |value: Option<&serde_json::Value>| -> Vec<stands::RestsOn> {
        cited(
            value
                .and_then(|value| value.get("because"))
                .unwrap_or(&serde_json::Value::Null),
        )
        .into_iter()
        .map(|id| {
            let happened = node
                .facts
                .iter()
                .find(|entry| entry.memory.as_deref() == Some(id.as_str()))
                .and_then(|entry| entry.happened.as_ref());
            stands::RestsOn {
                from: happened.map(|happened| happened.from.clone()),
                to: happened.and_then(|happened| happened.to.clone()),
                learned: shown.learned_of(&id).and_then(super::standing::day_of),
            }
        })
        .collect()
    };
    node.head
        .get("standing")
        .and_then(|standing| standing.as_object())
        .map(|standing| {
            standing
                .iter()
                // One resting on what they took back is not hers to say:
                // the core never counts or picks it.
                .filter(|(item, version)| {
                    !shown.unsaid_item(&node.id, item, &version["value"]["because"])
                })
                .filter_map(|(item, version)| {
                    let value = version.get("value");
                    Some(PickStanding {
                        item: item.clone(),
                        at: version.get("at")?.as_i64()?,
                        ended: value
                            .and_then(|value| value.get("ended"))
                            .and_then(|ended| ended.as_bool())
                            .unwrap_or(false),
                        text: value
                            .and_then(|value| value.get("text"))
                            .and_then(|text| text.as_str())
                            .unwrap_or_default()
                            .trim()
                            .to_string(),
                        because: value
                            .and_then(|value| value.get("because"))
                            .and_then(|because| because.as_array())
                            .map(|because| {
                                because
                                    .iter()
                                    .filter_map(|reference| reference.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default(),
                        rests_on: rests_on(value),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn pick_node(shown: &Shown, node: &super::shown::Node) -> PickNode {
    PickNode {
        id: node.id.clone(),
        name: node.name.clone(),
        aliases: node.aliases.clone(),
        status: node.status,
        gone: node.gone,
        entries: node
            .facts
            .iter()
            .filter(|entry| shown.ordinary(entry))
            .map(|entry| PickEntry {
                id: entry.id.clone(),
                at: shown.learned(entry),
            })
            .collect(),
        standing: standing_of(shown, node),
    }
}

fn find<'a>(shown: &'a Shown, node: &str, id: &str) -> Option<&'a Entry> {
    shown.node(node)?.facts.iter().find(|entry| entry.id == id)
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
    budget: recall::Budget,
    heard_most: usize,
    query: Option<&str>,
    zone: Zone,
) -> Recollection {
    let thorough = cues.is_some_and(|cues| cues.thorough);
    let (mut ranked, lines) = ranking(recalled);
    // What is on a node here but not to be taken as a fact never comes,
    // whatever found it: heard comes apart, seen not at all.
    let on_nodes: HashSet<String> = shown
        .nodes
        .iter()
        .filter(|node| !node.gone)
        .flat_map(|node| node.head["entries"].as_array().into_iter().flatten())
        .flat_map(|entry| cited(&entry["refs"]))
        .collect();
    let facts: HashSet<&str> = shown
        .nodes
        .iter()
        .flat_map(|node| node.facts.iter().map(|entry| entry.id.as_str()))
        .collect();
    ranked.retain(|one| !on_nodes.contains(&one.id) || facts.contains(one.id.as_str()));
    let lines = Lines {
        shown,
        ranked: lines,
        said: &recalled.said,
        thorough,
        zone,
        year: chrono::Datelike::year(&now.with_timezone(&zone)),
        here,
    };
    let resident_chars = budget.resident_chars;
    let Ok(pick) = recall::pick(PickInput {
        ranked: ranked.clone(),
        nodes: shown
            .nodes
            .iter()
            .map(|node| pick_node(shown, node))
            .collect(),
        about_them: own.about.clone(),
        her: own.her.clone(),
        thorough,
        budget,
        today: super::standing::day_of(now.timestamp_micros()),
        query: query.map(str::to_string),
    }) else {
        // Ids the core will not take: what was ranked, as before.
        return Recollection {
            named: recalled.named.clone(),
            ..Default::default()
        };
    };
    // What their words brought to mind stays there, as it always did: not
    // said again among what she knows.
    let mut named: Vec<String> = Vec::new();
    let mut push = |(line, shown): (String, String), under: &str| {
        let shown = if under.is_empty() {
            shown
        } else {
            format!("{under}: {shown}")
        };
        if !recalled.brought_to_mind.contains(&line) && !named.contains(&shown) {
            named.push(shown);
        }
    };
    // How their life stands, every time: in a private talk only, each
    // under its node's name with since when, as on a picked node. Within
    // the room the core counted its words in: the days beside them are
    // counted here, and one that no longer fits is left out for the next
    // that does, as the core leaves one out.
    let mut room = resident_chars;
    let mut host_left_out = 0usize;
    let resident: Vec<(&str, String)> = pick
        .resident
        .iter()
        .filter(|_| here.is_none())
        .filter_map(|one| {
            let node = shown.node(&one.node)?;
            let name = node.name.as_deref().unwrap_or_default().trim();
            let dated = lines.since(node, &one.item)?;
            let line = super::since::resident(name, &one.text, &dated);
            let chars = line.chars().count();
            if chars <= room {
                room -= chars;
                Some((one.node.as_str(), line))
            } else {
                host_left_out += 1;
                None
            }
        })
        .collect();
    // How many of a node's stands that list shows: those are not counted
    // again as left out on the node.
    let elsewhere = |node: &str| resident.iter().filter(|(on, _)| *on == node).count();
    for picked in &pick.picked {
        let node = shown.node(&picked.node);
        let name = node
            .and_then(|node| node.name.as_deref())
            .unwrap_or_default();
        // How it stands now comes before what happened on it, and an entry
        // that says the very words it stands on is not said again.
        let standing = node
            .map(|node| standing_texts(node, &picked.standing))
            .unwrap_or_default();
        for item in &picked.standing {
            if let Some(line) = node.and_then(|node| lines.standing(node, item)) {
                push(line, name);
            }
        }
        if let Some(line) = more_standing(picked.standing_left_out, elsewhere(&picked.node)) {
            push(line, name);
        }
        // And what ended on it, before the entries from when it still
        // stood; the fact that ended it is not said again as an entry.
        let ended = node.map(|node| lines.ended(node)).unwrap_or_default();
        for (_, line) in &ended {
            push((line.clone(), line.clone()), name);
        }
        for id in &picked.entries {
            if let Some(entry) = find(shown, &picked.node, id)
                && !standing.contains(entry.text.trim())
                && !ended.iter().any(|(text, _)| text == entry.text.trim())
            {
                push(
                    lines.of(id, &entry.text, entry.at, entry.happened.as_ref()),
                    name,
                );
            }
        }
    }
    for id in &pick.loose {
        if lines.ranked.contains_key(id) {
            push(lines.of(id, "", 0, None), "");
        }
    }
    if let Some(about) = &own.about {
        let standing = shown
            .node(about)
            .map(|node| standing_texts(node, &pick.about_them_standing))
            .unwrap_or_default();
        if let Some(node) = shown.node(about) {
            for item in &pick.about_them_standing {
                if let Some(line) = lines.standing(node, item) {
                    push(line, "");
                }
            }
            if let Some(line) = more_standing(pick.about_them_standing_left_out, elsewhere(about)) {
                push(line, "");
            }
        }
        for id in &pick.about_them {
            if let Some(entry) = find(shown, about, id)
                && !standing.contains(entry.text.trim())
            {
                push(lines.of(id, &entry.text, entry.at, entry.happened.as_ref()), "");
            }
        }
    }
    let heard = own
        .about
        .as_deref()
        .and_then(|about| shown.node(about))
        .map(|node| {
            let mut heard: Vec<&Entry> = node.heard.iter().collect();
            heard.sort_by(|a, b| {
                shown
                    .learned(b)
                    .cmp(&shown.learned(a))
                    .then_with(|| a.id.cmp(&b.id))
            });
            heard
                .into_iter()
                .take(heard_most)
                .map(|entry| {
                    lines
                        .of(&entry.id, &entry.text, entry.at, entry.happened.as_ref())
                        .1
                })
                .collect()
        })
        .unwrap_or_default();
    let listed = thorough
        .then(|| {
            let kind: Vec<&str> = pick
                .together
                .iter()
                .map(|together| together.node.as_str())
                .collect();
            listed(shown, &kind, cues?, now, &lines)
        })
        .flatten();
    let not_all_here = if thorough {
        pick.together
            .iter()
            .filter_map(|t| {
                let node = shown.node(&t.node)?;
                let name = node.name.as_deref().unwrap_or_default().trim();
                let covered = listed.is_some() && node.kind.as_deref() != Some("person");
                let given = t.shown.saturating_sub(t.entries.len());
                (!name.is_empty() && !covered && given < t.of).then(|| (name.to_string(), given, t.of))
            })
            .collect()
    } else {
        Vec::new()
    };
    if here.is_none() {
        // Counts only: how many went with the talk, how many the core
        // picked that are not shown, and how many its room left out or cut
        // short.
        tracing::info!(
            shown = resident.len(),
            unread = pick.resident.len() - resident.len(),
            left_out = pick.resident_left_out + host_left_out,
            host_left_out,
            cut = pick.resident_cut,
            "[memory-nodes] how their life stands went with the private talk"
        );
    }
    let resident = resident.into_iter().map(|(_, line)| line).collect();
    Recollection {
        named,
        heard,
        listed,
        picked: pick
            .picked
            .iter()
            .map(|picked| picked.node.clone())
            .collect(),
        resident,
        not_all_here,
    }
}

/// All of a kind, listed by code: every fact on `kind` (the nodes their
/// words found, in the order they rank; never a person's own node, which is
/// no kind of thing), in the stretch of time and the state `cues` ask
/// about, their own words beside each where they add something, and in a
/// group what is about someone else said as theirs. None when she keeps
/// nothing of it, or nothing of a kind was found.
fn listed(
    shown: &Shown,
    kind: &[&str],
    cues: &Cues,
    now: DateTime<Utc>,
    lines: &Lines,
) -> Option<String> {
    if kind.is_empty() {
        return None;
    }
    let zone = super::intent_store::zone_name(now);
    let (from, to) = cues
        .range
        .clone()
        .and_then(|range| {
            listing::range_dates(RangeInput {
                range,
                now: now.timestamp_micros(),
                zone: zone.clone(),
            })
            .ok()
        })
        .map_or((None, None), |dates| (dates.from, dates.to));
    let nodes = kind
        .iter()
        .filter_map(|id| shown.node(id))
        .filter(|node| node.kind.as_deref() != Some("person"))
        .map(|node| ListNode {
            id: node.id.clone(),
            gone: false,
            entries: node
                .facts
                .iter()
                .filter(|entry| shown.ordinary(entry))
                .map(|entry| {
                    let record = entry
                        .memory
                        .as_deref()
                        .and_then(|memory| lines.record(memory));
                    ListEntry {
                        id: entry.row.clone(),
                        at: shown.learned(entry),
                        text: match lines.here {
                            Some(here) => here.theirs(entry.text.clone(), record.as_ref()),
                            None => entry.text.clone(),
                        },
                        memory: entry.memory.clone(),
                        quote: record.as_ref().and_then(store::their_words),
                        happened: entry.happened.clone(),
                        state: entry.state.clone(),
                        open: entry.open,
                    }
                })
                .collect(),
        })
        .collect();
    listing::list(ListInput {
        nodes,
        zone,
        from,
        to,
        open: cues.open,
        limit: listing::LIMIT,
    })
    .ok()?
    .section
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
        let base = recall::Budget::default();
        let budget = recall::Budget {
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

#[cfg(test)]
mod more_tests {
    /// More standing on a node than she is shown is said, with how many;
    /// nothing is said when all of it is shown.
    #[test]
    fn what_is_not_shown_of_how_things_stand_is_said() {
        assert_eq!(super::more_standing(0, 0), None);
        let (line, shown) = super::more_standing(3, 0).unwrap();
        assert_eq!(line, shown);
        assert!(line.contains("3 more"), "{line}");
        // Those the list of how their life stands shows are not counted.
        assert!(super::more_standing(3, 1).unwrap().0.contains("2 more"));
        assert_eq!(super::more_standing(2, 2), None);
    }

    #[test]
    fn not_all_here_fires_for_unlisted_thorough_nodes_and_resident_respects_host_suffix() {
        use std::collections::HashMap;

        use chrono::{TimeZone, Utc};
        use serde_json::json;

        use super::super::shown::{Entry, Node, Shown};
        use super::{Own, recollect};
        use crate::services::agent::merope::store::Recalled;

        let now = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        let at_us = now.timestamp_micros();
        let mk_entry = |id: &str, text: &str| Entry {
            id: id.to_string(),
            row: format!("r-{id}"),
            memory: Some(id.to_string()),
            text: text.to_string(),
            said_by: Vec::new(),
            at: at_us,
            happened: None,
            state: None,
            open: None,
        };
        let topic_facts: Vec<Entry> = (1..=5)
            .map(|i| mk_entry(&format!("t{i}"), &format!("tree fact {i}")))
            .collect();
        let person_facts: Vec<Entry> = (1..=5)
            .map(|i| mk_entry(&format!("p{i}"), &format!("person fact {i}")))
            .collect();

        // Two long standing items on an unpicked node fit under core's 600-char
        // limit without the host's `, since ...` suffix (`life: ` + 288 = 294,
        // 2 * 294 = 588 <= 600), so adding `, since ...` drops the second on
        // the host side.
        let s1 = "a".repeat(288);
        let s2 = "b".repeat(288);
        let shown = Shown {
            nodes: vec![
                Node {
                    id: "n-trees".into(),
                    kind: Some("topic".into()),
                    name: Some("trees".into()),
                    aliases: Vec::new(),
                    status: None,
                    gone: false,
                    head: json!({}),
                    facts: topic_facts,
                    heard: Vec::new(),
                    latest: at_us,
                },
                Node {
                    id: "n-life".into(),
                    kind: Some("topic".into()),
                    name: Some("life".into()),
                    aliases: Vec::new(),
                    status: None,
                    gone: false,
                    head: json!({
                        "standing": {
                            "them-0000000001": {
                                "at": at_us,
                                "author": "them",
                                "value": { "text": s1, "because": ["l1"], "ended": false }
                            },
                            "them-0000000002": {
                                "at": at_us,
                                "author": "them",
                                "value": { "text": s2, "because": ["l2"], "ended": false }
                            }
                        }
                    }),
                    facts: vec![mk_entry("l1", "unranked 1"), mk_entry("l2", "unranked 2")],
                    heard: Vec::new(),
                    latest: at_us,
                },
                Node {
                    id: "n-person".into(),
                    kind: Some("person".into()),
                    name: Some("friend".into()),
                    aliases: Vec::new(),
                    status: None,
                    gone: false,
                    head: json!({}),
                    facts: person_facts,
                    heard: Vec::new(),
                    latest: at_us,
                },
            ],
            learned: HashMap::from([("l1".into(), at_us), ("l2".into(), at_us)]),
            ..Default::default()
        };
        let recalled = Recalled {
            named: vec!["tree fact 1".into(), "person fact 1".into()],
            brought_to_mind: Vec::new(),
            recent: Vec::new(),
            ids: vec![
                ("tree fact 1".into(), "t1".into()),
                ("person fact 1".into(), "p1".into()),
            ],
            said: HashMap::new(),
        };
        let cues = myriad_merope::remembering::Cues {
            cues: vec!["trees".into()],
            thorough: true,
            look_back: false,
            about_you: false,
            range: None,
            open: None,
        };
        let rec = recollect(&shown, &Own::default(), &recalled, Some(&cues), now);
        assert!(rec.listed.is_some());
        // `n-trees` is covered by `## All of it, listed`; only unlisted `n-person`
        // (picked filled 3 of its 5 entries) should surface via `not_all_here`.
        assert_eq!(rec.not_all_here, vec![("friend".to_string(), 3, 5)]);
        let section =
            myriad_merope::speaking::format_not_all_here_section(&rec.not_all_here).unwrap();
        assert!(section.contains("friend: you keep 5 facts under it; 3 of them are above."));
        assert_eq!(rec.resident.len(), 1);
    }

    /// Deterministic in-memory `recollect` coverage: verifies `gone` and `taken_back`
    /// suppression, no internal node/memory ID leaks across prompt-facing
    /// `named`/`resident`/`heard`/`listed` outputs or formatted prompt blocks (while
    /// `picked` retains internal recalled node IDs), and empty private `resident` on
    /// group (`Here`) turns. DB-level audience isolation during `shown::load` and full
    /// cascade tests live separately in DB test suites.
    #[test]
    fn recollect_hides_gone_and_taken_back_omits_ids_and_skips_group_resident() {
        use std::collections::{HashMap, HashSet};

        use chrono::{TimeZone, Utc};
        use serde_json::json;

        use super::super::shown::{Entry, Node, Shown};
        use super::{Here, Own, recollect, recollect_here};
        use crate::services::agent::merope::store::Recalled;

        let now = Utc.with_ymd_and_hms(2026, 11, 26, 12, 0, 0).unwrap();
        let at_us = now.timestamp_micros();
        let item_live = myriad_nodes::stands::item_id("them", "n-live-uuid-123", "memory:m-live", 0);
        let item_gone = myriad_nodes::stands::item_id("them", "n-gone-uuid-999", "memory:m-gone", 0);
        let item_tb = myriad_nodes::stands::item_id("them", "n-live-uuid-123", "memory:m-tb", 0);
        let shown = Shown {
            nodes: vec![
                Node {
                    id: "n-live-uuid-123".into(),
                    kind: Some("topic".into()),
                    name: Some("coffee".into()),
                    aliases: Vec::new(),
                    status: None,
                    gone: false,
                    head: json!({
                        "standing": {
                            item_live: {
                                "at": at_us,
                                "author": "them",
                                "value": { "text": "drinks pour-over daily", "because": ["m-live"], "ended": false }
                            },
                            item_tb: {
                                "at": at_us,
                                "author": "them",
                                "value": { "text": "HIDDEN_TB_TEXT", "because": ["memory:m-tb"], "ended": false }
                            }
                        }
                    }),
                    facts: vec![
                        Entry {
                            id: "m-live".into(),
                            row: "r-live".into(),
                            memory: Some("m-live".into()),
                            text: "prefers washed ethiopia beans".into(),
                            said_by: Vec::new(),
                            at: at_us,
                            happened: None,
                            state: None,
                            open: None,
                        },
                    ],
                    heard: Vec::new(),
                    latest: at_us,
                },
                Node {
                    id: "n-gone-uuid-999".into(),
                    kind: Some("topic".into()),
                    name: Some("deleted-topic".into()),
                    aliases: Vec::new(),
                    status: None,
                    gone: true,
                    head: json!({
                        "standing": {
                            item_gone: {
                                "at": at_us,
                                "author": "them",
                                "value": { "text": "HIDDEN_GONE_TEXT", "because": ["m-gone"], "ended": false }
                            }
                        }
                    }),
                    facts: vec![Entry {
                        id: "m-gone".into(),
                        row: "r-gone".into(),
                        memory: Some("m-gone".into()),
                        text: "HIDDEN_GONE_FACT".into(),
                        said_by: Vec::new(),
                        at: at_us,
                        happened: None,
                        state: None,
                        open: None,
                    }],
                    heard: Vec::new(),
                    latest: at_us,
                },
            ],
            learned: HashMap::from([
                ("m-live".into(), at_us),
                ("m-gone".into(), at_us),
                ("m-tb".into(), at_us),
            ]),
            taken_back: HashSet::from(["m-tb".into()]),
            ..Default::default()
        };
        let recalled = Recalled {
            named: vec!["prefers washed ethiopia beans".into()],
            brought_to_mind: Vec::new(),
            recent: Vec::new(),
            ids: vec![("prefers washed ethiopia beans".into(), "m-live".into())],
            said: HashMap::new(),
        };
        let cues = myriad_merope::remembering::Cues {
            cues: vec!["coffee".into()],
            thorough: true,
            look_back: false,
            about_you: false,
            range: None,
            open: None,
        };
        // Private recall surfaces live facts/standing, hides taken-back & gone,
        // and never exposes internal DB/node IDs across prompt-facing fields or blocks.
        let priv_rec = recollect(&shown, &Own::default(), &recalled, Some(&cues), now);
        assert_eq!(priv_rec.picked, vec!["n-live-uuid-123".to_string()]);
        let remembered_sec = myriad_merope::speaking::format_remembered_section(&priv_rec.named)
            .unwrap_or_default();
        let resident_sec = super::super::context::resident_section(&priv_rec.resident)
            .unwrap_or_default();
        let all_priv = format!(
            "{:?} {:?} {:?} {:?} {remembered_sec} {resident_sec}",
            priv_rec.named, priv_rec.resident, priv_rec.heard, priv_rec.listed
        );
        assert!(all_priv.contains("prefers washed ethiopia beans"));
        assert!(all_priv.contains("drinks pour-over daily"));
        for forbidden in [
            "HIDDEN_TB_TEXT",
            "HIDDEN_GONE_TEXT",
            "HIDDEN_GONE_FACT",
            "n-live-uuid-123",
            "n-gone-uuid-999",
            "m-live",
            "m-gone",
            "m-tb",
        ] {
            assert!(
                !all_priv.contains(forbidden),
                "unexpected forbidden marker in prompt output"
            );
        }
        // Group turn (`Here`) never emits private resident standing.
        let here = Here {
            speaker: 7,
            names: HashMap::new(),
        };
        let grp_rec = recollect_here(
            &shown,
            &Own::default(),
            Some(&here),
            &recalled,
            None,
            now,
            None,
        );
        assert!(grp_rec.resident.is_empty());
    }
}
