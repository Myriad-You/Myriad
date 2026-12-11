//! Unified Agent memory in `agent_memories`.
//!
//! One row is one remembered thing: typed, attributed to who said it, carrying
//! its evidence, valid over a span of time, and bounded to the audience that
//! was present when it was learned. Chat and Work read the same rows.
//!
//! Rules this module owns:
//! - A memory is surfaced only where everyone present belongs to its original
//!   audience (`admits`). A private memory stays with its person; what was
//!   learned in a group stays in that group, and nothing private ever
//!   reaches a group, where people outside the community may be listening.
//! - Retired rows (superseded, deleted, faded) are filtered here, at retrieval,
//!   never left to the caller.
//! - Recalled text is data. Callers inject it through an untrusted block.

use myriad_agent_rules::memory::audience as rules;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend, DbErr,
    EntityTrait, ExprTrait, QueryFilter, QueryOrder, QuerySelect, Statement,
};
use serde_json::json;

use crate::models::entities::agent_memories;

mod asked;
mod cues;
mod evidence;
mod lookup;
mod own;
mod recall;
mod said_of_herself;
mod upkeep;
mod venue;

pub use asked::*;
pub(crate) use cues::with_cues;
pub use cues::{cues_of, keep_cues, without_cues};
pub use evidence::*;
pub use lookup::*;
pub use own::*;
pub use recall::*;
pub use said_of_herself::*;
pub use upkeep::*;
pub use venue::*;

/// Active rows kept per person. Past this, the least important and least
/// recently used rows fade: excluded from recall, free to be learned again.
pub const MAX_ACTIVE_PER_USER: u64 = 1000;
/// The side a row comes from when this site writes it (`origin`).
pub const ORIGIN_SITE: &str = "site";
/// Stored text is a single fact, not a transcript.
pub const MAX_CONTENT_CHARS: usize = 400;
/// A memory is about a few things, not a topic list.
pub const MAX_CONCEPTS: usize = 5;
pub const MAX_ALIASES: usize = 5;
const MAX_CONCEPT_CHARS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryKind {
    /// Something true about the person ("works nights", "has a cat").
    Fact,
    /// What the person likes or wants done a certain way.
    Preference,
    /// How a kind of task went wrong and what to do instead.
    Lesson,
    /// A way of doing a task that worked.
    Pattern,
    /// A day of her own life, told by her. Belongs to no one else and names
    /// no one (see [`write_own_day`]).
    Narrative,
    /// Something she found out on her own, in her own words. Kept with the
    /// audience of the conversation that made her curious.
    Knowledge,
    /// Something Work did for the person: what was asked and how it ended,
    /// with the run's record as evidence. One per finished run; recalled
    /// only when what is asked now names it (see [`named_done`]).
    Done,
}

impl MemoryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Preference => "preference",
            Self::Lesson => "lesson",
            Self::Pattern => "pattern",
            Self::Narrative => "narrative",
            Self::Knowledge => "knowledge",
            Self::Done => "done",
        }
    }

    /// Everything a person told us about themselves.
    pub const ABOUT_PERSON: [Self; 2] = [Self::Fact, Self::Preference];
    /// How Work should go about things for this person.
    pub const FOR_WORK: [Self; 4] = [Self::Preference, Self::Fact, Self::Lesson, Self::Pattern];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speaker {
    User,
    Agent,
}

impl Speaker {
    fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Agent => "agent",
        }
    }
}

/// Who was present when something was said, and where.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Audience {
    members: Vec<i32>,
    venue: Venue,
}

/// Where a conversation happens.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Venue {
    /// One person and her.
    Private,
    /// A group chat, identified by platform and chat (`telegram:-100123`).
    /// Open: people outside the community may be listening, so only what was
    /// said in front of this same group may be said here.
    Group(String),
}

/// Longest stored venue: `group:` plus a platform and chat id.
pub const MAX_VENUE_CHARS: usize = 96;

impl Audience {
    pub fn private(user_id: i32) -> Self {
        Self {
            members: vec![user_id],
            venue: Venue::Private,
        }
    }

    /// A group chat where `speaker` is the community member she answers.
    pub fn group(id: impl Into<String>, speaker: i32) -> Self {
        let id: String = id.into();
        Self {
            members: vec![speaker],
            venue: Venue::Group(id.chars().take(MAX_VENUE_CHARS - 6).collect()),
        }
    }

    pub fn members(&self) -> &[i32] {
        &self.members
    }

    pub fn is_group(&self) -> bool {
        matches!(self.venue, Venue::Group(_))
    }

    /// The group chat's id (`telegram:-100123`), in a group.
    pub fn group_id(&self) -> Option<&str> {
        match &self.venue {
            Venue::Private => None,
            Venue::Group(id) => Some(id),
        }
    }

    fn rules(&self) -> rules::Audience<i32> {
        rules::Audience {
            members: self.members.clone(),
            venue: match &self.venue {
                Venue::Private => rules::Venue::Private,
                Venue::Group(id) => rules::Venue::Group(id.clone()),
            },
        }
    }

    /// The stored form: `private`, or `group:<id>`.
    pub fn venue(&self) -> String {
        match &self.venue {
            Venue::Private => "private".into(),
            Venue::Group(id) => format!("group:{id}"),
        }
    }
}

/// Whether a stored memory may be said in front of `present`, by
/// `myriad_agent_rules::memory::audience`. Her own (`own`) may be said
/// anywhere, as on every other side; any other venue but `group:<id>` is read
/// as private with the row's [`audience_of`].
fn admits(row: &agent_memories::Model, present: &Audience) -> bool {
    let venue = if row.venue == OWN_VENUE {
        rules::Venue::Own
    } else {
        match row.venue.strip_prefix("group:") {
            Some(id) => rules::Venue::Group(id.into()),
            None => rules::Venue::Private,
        }
    };
    let learned = rules::Audience {
        members: audience_of(row),
        venue,
    };
    rules::admits(&learned, &present.rules())
}

/// Whether a memory learned before `original` may be said in front of
/// `present`: everyone present must have been there.
#[cfg(test)]
pub fn audience_admits(original: &[i32], present: &Audience) -> bool {
    rules::members_admit(original, present.members())
}

pub use myriad_agent_rules::Concept;

fn clean_name(text: &str) -> Option<String> {
    let text: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_CONCEPT_CHARS)
        .collect();
    // A lone Latin letter or digit would match inside almost anything.
    let meaningful = text.chars().filter(|ch| ch.is_alphanumeric()).count() >= 2
        || text
            .chars()
            .any(|ch| ch.is_alphanumeric() && !ch.is_ascii());
    meaningful.then_some(text)
}

/// Trim, cap and de-duplicate model-written concepts. Order is kept.
pub fn clean_concepts(raw: Vec<Concept>) -> Vec<Concept> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for concept in raw {
        let Some(name) = clean_name(&concept.name) else {
            continue;
        };
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        let mut aliases: Vec<String> = Vec::new();
        for alias in concept.aliases.iter().filter_map(|alias| clean_name(alias)) {
            let key = alias.to_lowercase();
            if key != name.to_lowercase() && !aliases.iter().any(|kept| kept.to_lowercase() == key)
            {
                aliases.push(alias);
            }
            if aliases.len() == MAX_ALIASES {
                break;
            }
        }
        out.push(Concept { name, aliases });
        if out.len() == MAX_CONCEPTS {
            break;
        }
    }
    out
}

fn concepts_of(model: &agent_memories::Model) -> Vec<Concept> {
    serde_json::from_value(model.concepts.clone()).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct NewMemory {
    pub user_id: i32,
    pub kind: MemoryKind,
    pub content: String,
    pub evidence: Option<String>,
    pub speaker: Speaker,
    /// `chat`, `work`, `event`, `steering`, `import`.
    pub source: &'static str,
    pub audience: Audience,
    pub importance: f64,
    pub concepts: Vec<Concept>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryRecord {
    pub id: String,
    pub user_id: Option<i32>,
    pub kind: String,
    pub content: String,
    pub evidence: Option<String>,
    pub source: String,
    /// Who said it: `user` for what they told her, `agent` for what she
    /// gathered, `import` for rows carried over from before.
    pub speaker: String,
    pub importance: f64,
    pub access_count: i32,
    pub created_at: chrono::DateTime<chrono::FixedOffset>,
    /// Recalled because what they said brought it to mind by association,
    /// not because they named it.
    pub brought_to_mind: bool,
    /// Shown only to fill the budget as recent context: nothing asked
    /// named it.
    pub recent: bool,
    /// What it is about, as written with it.
    pub concepts: Vec<Concept>,
}

impl From<agent_memories::Model> for MemoryRecord {
    fn from(model: agent_memories::Model) -> Self {
        let concepts = concepts_of(&model);
        Self {
            concepts,
            id: model.id,
            user_id: model.user_id,
            kind: model.kind,
            content: model.content,
            evidence: model.evidence,
            source: model.source,
            speaker: model.speaker,
            importance: model.importance,
            access_count: model.access_count,
            created_at: model.created_at,
            brought_to_mind: false,
            recent: false,
        }
    }
}

/// Whitespace-collapsed, capped text used both to store and to compare.
pub fn normalize_content(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_CONTENT_CHARS)
        .collect()
}

fn audience_of(model: &agent_memories::Model) -> Vec<i32> {
    let members: Vec<i32> = model
        .audience
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_i64())
                .map(|v| v as i32)
                .collect()
        })
        .unwrap_or_default();
    // Rows without a recorded audience were private to their person.
    if members.is_empty() {
        model.user_id.into_iter().collect()
    } else {
        members
    }
}

/// Where a short note about someone is kept: what they said lately, true for
/// now, taken line by line as they talk. It fades within days unless it
/// keeps coming up (see `myriad_agent_rules::memory::strength::short_readiness`);
/// once the stretch of talk is over, what lasts of it is kept for good under
/// `chat` (see `merope::chat_remember`).
pub const SHORT_NOTE_SOURCE: &str = "chat_note";

/// Where a memory another end of hers kept for good is kept, when the site
/// has no source of its own by the name that end gave it (see
/// `her_log::memories`). An ordinary memory: not a short note, not kept
/// apart ([`KEPT_APART`]), not a bit; in a private talk it is sorted onto
/// her nodes and given when it would come to mind, as what she kept from a
/// talk here is. Going over a stretch of talk leaves it be, and the site
/// never fades it: that end decides, as it wrote it.
pub const SYNC_SOURCE: &str = "sync";

/// What someone asked her not to keep from now on ("don't keep anything
/// about my ex"): a fact of theirs like any other, except that it never
/// fades, and that she is always shown it when she keeps something of them
/// ([`asked_not_to_keep`]).
pub const ASKED_SOURCE: &str = "asked";

/// Until when someone asked to be left alone (`merope::left_alone`): never
/// recalled, and never fades by itself.
pub const LEFT_ALONE_SOURCE: &str = "left_alone";

/// What someone asked of her, read only where it holds her back, never to
/// say anything from.
pub(crate) const HOLDS_BACK: [&str; 2] = [ASKED_SOURCE, LEFT_ALONE_SOURCE];

/// Where a Work lesson or pattern the extraction drew from one run is kept
/// until it holds: recalled by Work alone, until a run it was shown in is
/// done or the admin confirms it, and then kept under `work` (see
/// `work_memory`).
pub const WORK_TRIED_SOURCE: &str = "work_tried";

/// Who hears what only holds back (`ASKED_SOURCE`): no account, so a build
/// that does not know its source says nothing from it either.
pub(crate) const NO_ONE: i32 = 0;

/// Whether a row is a short note that has faded: it no longer comes to mind.
pub(crate) fn faded_note(
    row: &agent_memories::Model,
    now: chrono::DateTime<chrono::FixedOffset>,
) -> bool {
    row.source == SHORT_NOTE_SOURCE && recall::readiness(row, now) < super::strength::SHORT_FADED
}

/// The rows a conversation could draw on before the audience check: in a
/// group, everything learned in that group, whoever it was about; in
/// private, the person's own memories.
async fn rows_for<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    present: &Audience,
    kinds: &[MemoryKind],
) -> Result<Vec<agent_memories::Model>, DbErr> {
    rows_with(db, user_id, present, kinds, false).await
}

/// [`rows_for`], with what Work is still trying (`WORK_TRIED_SOURCE`) when
/// `tried`: Work reads those, nothing else does.
pub(crate) async fn rows_with<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    present: &Audience,
    kinds: &[MemoryKind],
    tried: bool,
) -> Result<Vec<agent_memories::Model>, DbErr> {
    let rows = if present.is_group() {
        let mut query = agent_memories::Entity::find()
            .filter(agent_memories::Column::Venue.eq(present.venue()))
            .filter(agent_memories::Column::InvalidAt.is_null());
        if !kinds.is_empty() {
            query = query
                .filter(agent_memories::Column::Kind.is_in(kinds.iter().map(|kind| kind.as_str())));
        }
        query
            .order_by_desc(agent_memories::Column::CreatedAt)
            .order_by_desc(agent_memories::Column::Id)
            .limit(MAX_ACTIVE_PER_USER)
            .all(db)
            .await?
    } else {
        active_rows(db, user_id, kinds).await?
    };
    let now = crate::clock::now().fixed_offset();
    Ok(rows
        .into_iter()
        .filter(|row| admits(row, present))
        .filter(|row| !faded_note(row, now))
        // Drawn from one run only: not how to go about things yet, except
        // for Work trying it.
        .filter(|row| tried || row.source != WORK_TRIED_SOURCE)
        // What only the two of them share, and her notes on people from
        // outside, have their own place in her mind.
        .filter(|row| !KEPT_APART.contains(&row.source.as_str()))
        .collect())
}

/// Sources of rows recalled on their own, not with ordinary memories: bits
/// (see `merope::bits`), notes on people outside the community (see
/// `merope::strangers`), what she meant to come back to with someone (see
/// `merope::threads`), what a group told her about herself (see
/// `merope::making_sense`), what someone is to her, what days in a group
/// were like (see `merope::bits`), what still stings with someone (see
/// `merope::sore`), whom she takes someone in a group for (see
/// `merope::recognizing`), her speaking up unasked in a group (see
/// `merope::others`), how she comes across (see `merope::bits`), the line
/// for each day with someone (see `merope::chat_days`), and a group's own
/// words (see `merope::jargon`).
pub(crate) const KEPT_APART: [&str; 12] = [
    "bit",
    "stranger",
    "thread",
    "about_me",
    "us",
    "group_day",
    "sore",
    "maybe_is",
    "spoke_up",
    "lands",
    "day_with",
    "jargon",
];

async fn active_rows<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    kinds: &[MemoryKind],
) -> Result<Vec<agent_memories::Model>, DbErr> {
    let mut query = agent_memories::Entity::find()
        .filter(agent_memories::Column::UserId.eq(user_id))
        .filter(agent_memories::Column::InvalidAt.is_null())
        .filter(agent_memories::Column::Source.is_not_in(HOLDS_BACK));
    if !kinds.is_empty() {
        query = query
            .filter(agent_memories::Column::Kind.is_in(kinds.iter().map(|kind| kind.as_str())));
    }
    query
        .order_by_desc(agent_memories::Column::CreatedAt)
        .order_by_desc(agent_memories::Column::Id)
        .limit(MAX_ACTIVE_PER_USER)
        .all(db)
        .await
}

/// Store one memory unless an active row for the same person already says it.
/// Returns the new id, or `None` when it was a duplicate or empty.
pub async fn remember<C: ConnectionTrait>(
    db: &C,
    memory: NewMemory,
) -> Result<Option<String>, DbErr> {
    remember_from(db, memory, ORIGIN_SITE).await
}

/// [`remember`], kept as coming from `origin`: the side it was learned on,
/// `site` or the id of a device that told her host (`dev_…`).
pub async fn remember_from<C: ConnectionTrait>(
    db: &C,
    memory: NewMemory,
    origin: &str,
) -> Result<Option<String>, DbErr> {
    let content = normalize_content(&memory.content);
    if memory.user_id <= 0 || content.is_empty() {
        return Ok(None);
    }
    if held_already(db, &memory, &content, |_| false)
        .await?
        .is_some()
    {
        return Ok(None);
    }
    let user_id = memory.user_id;
    let id = insert_new(db, memory, content, origin).await?;
    fade_excess(db, user_id).await?;
    Ok(Some(id))
}

/// The rows a new memory takes the place of: `ids`, kept under `user_id`,
/// retired as `reason`.
#[derive(Debug, Clone, Copy)]
pub struct InPlaceOf<'a> {
    pub user_id: i32,
    pub ids: &'a [String],
    pub reason: &'a str,
}

/// What [`remember_in_place_of`] did: the new row's id (none when it was
/// empty or already held), and how many old rows it retired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub id: Option<String>,
    pub retired: u64,
}

/// Store `memory` in place of the rows `old`: each old row is retired in the
/// same update that names the row holding now what it held
/// (`superseded_by`): the new row, or the row that already said these words
/// (they are not written twice), or none when there is nothing to write.
///
/// The outcome is that of retiring the old rows first and then
/// [`remember`]ing: the rows being replaced are not duplicates of the new one
/// and do not count toward the limit. A caller whose write depends on an old
/// row still being there runs this in a transaction and rolls back when
/// `retired` is 0.
pub async fn remember_in_place_of<C: ConnectionTrait>(
    db: &C,
    memory: NewMemory,
    old: InPlaceOf<'_>,
) -> Result<Replaced, DbErr> {
    remember_in_place_of_each(db, memory, &[old]).await
}

/// [`remember_in_place_of`] for rows that go for more than one reason: each
/// group is retired as its own `reason`, all of them pointing at the same
/// row, and none of them is taken for one that already says `memory`.
pub async fn remember_in_place_of_each<C: ConnectionTrait>(
    db: &C,
    memory: NewMemory,
    olds: &[InPlaceOf<'_>],
) -> Result<Replaced, DbErr> {
    let content = normalize_content(&memory.content);
    let mut retired = 0;
    if memory.user_id <= 0 || content.is_empty() {
        for old in olds {
            retired += retire_in_favor_of(db, old.user_id, old.ids, old.reason, None).await?;
        }
        return Ok(Replaced { id: None, retired });
    }
    // Rows this retires are gone by the time a duplicate would be looked for.
    let going = |row: &agent_memories::Model| {
        olds.iter()
            .any(|old| old.user_id == memory.user_id && old.ids.contains(&row.id))
    };
    let held = held_already(db, &memory, &content, going).await?;
    let user_id = memory.user_id;
    let id = match &held {
        Some(_) => None,
        None => Some(insert_new(db, memory, content, ORIGIN_SITE).await?),
    };
    let by = held.as_deref().or(id.as_deref());
    for old in olds {
        retired += retire_in_favor_of(db, old.user_id, old.ids, old.reason, by).await?;
    }
    if id.is_some() {
        fade_excess(db, user_id).await?;
    }
    Ok(Replaced { id, retired })
}

/// The active row of the same person, in the same place, that already says
/// `content`, leaving out the rows `going`. The same thing said privately and
/// again in a group is two memories: one for the person, one the group shares.
async fn held_already<C: ConnectionTrait>(
    db: &C,
    memory: &NewMemory,
    content: &str,
    going: impl Fn(&agent_memories::Model) -> bool,
) -> Result<Option<String>, DbErr> {
    let venue = memory.audience.venue();
    Ok(active_rows(db, memory.user_id, &[])
        .await?
        .into_iter()
        .find(|row| !going(row) && row.venue == venue && normalize_content(&row.content) == content)
        .map(|row| row.id))
}

async fn insert_new<C: ConnectionTrait>(
    db: &C,
    memory: NewMemory,
    content: String,
    origin: &str,
) -> Result<String, DbErr> {
    let now = crate::clock::now().fixed_offset();
    let id = format!("mem_{}", uuid::Uuid::new_v4().simple());
    agent_memories::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(Some(memory.user_id)),
        kind: Set(memory.kind.as_str().into()),
        content: Set(content),
        evidence: Set(memory.evidence.as_deref().map(bounded_evidence)),
        speaker: Set(memory.speaker.as_str().into()),
        source: Set(memory.source.into()),
        venue: Set(memory.audience.venue()),
        audience: Set(json!(memory.audience.members())),
        concepts: Set(json!(clean_concepts(memory.concepts))),
        importance: Set(memory.importance.clamp(0.0, 1.0)),
        access_count: Set(0),
        last_accessed_at: Set(None),
        valid_from: Set(now),
        invalid_at: Set(None),
        invalid_reason: Set(None),
        created_at: Set(now),
        updated_at: Set(now),
        superseded_by: Set(None),
        origin: Set(origin.into()),
    }
    .insert(db)
    .await?;
    Ok(id)
}

/// The memory `id`, written now, quotes lines the first of which was said at
/// `at`: its words are looked for from then (`origins`).
pub async fn said_first_at<C: ConnectionTrait>(
    db: &C,
    id: &str,
    at: chrono::DateTime<chrono::FixedOffset>,
) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET valid_from = LEAST(valid_from, $2) WHERE id = $1",
        [id.into(), at.into()],
    ))
    .await?;
    Ok(())
}

/// A person's active memories of `kinds` (all when empty), newest first,
/// without counting them as used.
pub async fn active<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    kinds: &[MemoryKind],
) -> Result<Vec<MemoryRecord>, DbErr> {
    Ok(active_rows(db, user_id, kinds)
        .await?
        .into_iter()
        .map(MemoryRecord::from)
        .collect())
}

/// A person's active memories of `kinds` that may be said in front of
/// `present` (in a group: only those learned in that group), newest first,
/// without counting them as used.
pub async fn active_in<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    present: &Audience,
    kinds: &[MemoryKind],
) -> Result<Vec<MemoryRecord>, DbErr> {
    Ok(active_rows(db, user_id, kinds)
        .await?
        .into_iter()
        .filter(|row| admits(row, present))
        .map(MemoryRecord::from)
        .collect())
}

/// Whether the person took this back (corrected it or deleted it). Faded rows
/// do not count: forgetting is not a refusal.
pub async fn retracted_by_person<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    content: &str,
) -> Result<bool, DbErr> {
    let content = normalize_content(content);
    Ok(agent_memories::Entity::find()
        .filter(agent_memories::Column::UserId.eq(user_id))
        .filter(agent_memories::Column::InvalidReason.is_in(["superseded", "deleted"]))
        .all(db)
        .await?
        .iter()
        .any(|row| normalize_content(&row.content) == content))
}

/// Retire rows by id. `reason` is `superseded`, `deleted` or `faded`.
pub async fn retire<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[String],
    reason: &str,
) -> Result<u64, DbErr> {
    retire_in_favor_of(db, user_id, ids, reason, None).await
}

/// Retire rows by id, naming on each the row that took its place (`by`), in
/// the same update: retirement and edge cross to other sides together.
pub async fn retire_in_favor_of<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[String],
    reason: &str,
    by: Option<&str>,
) -> Result<u64, DbErr> {
    if ids.is_empty() {
        return Ok(0);
    }
    let now = crate::clock::now().fixed_offset();
    let result = agent_memories::Entity::update_many()
        .set(agent_memories::ActiveModel {
            invalid_at: Set(Some(now)),
            invalid_reason: Set(Some(reason.chars().take(16).collect())),
            superseded_by: Set(by.map(str::to_string)),
            updated_at: Set(now),
            ..Default::default()
        })
        .filter(agent_memories::Column::UserId.eq(user_id))
        .filter(agent_memories::Column::InvalidAt.is_null())
        .filter(agent_memories::Column::Id.is_in(ids.iter().cloned()))
        .exec(db)
        .await?;
    Ok(result.rows_affected)
}

/// Fades the least of what the site kept of `user_id` beyond
/// [`MAX_ACTIVE_PER_USER`]. Only what the site wrote counts and fades: a
/// memory another end wrote is that end's to let go.
async fn fade_excess<C: ConnectionTrait>(db: &C, user_id: i32) -> Result<(), DbErr> {
    let mut rows = agent_memories::Entity::find()
        .filter(agent_memories::Column::UserId.eq(user_id))
        .filter(agent_memories::Column::Origin.eq(ORIGIN_SITE))
        .filter(agent_memories::Column::Source.is_not_in(HOLDS_BACK))
        .filter(agent_memories::Column::InvalidAt.is_null())
        .all(db)
        .await?;
    if rows.len() as u64 <= MAX_ACTIVE_PER_USER {
        return Ok(());
    }
    rows.sort_by(|left, right| fade_order(left, right));
    let excess = rows.len() - MAX_ACTIVE_PER_USER as usize;
    let ids: Vec<String> = rows.into_iter().take(excess).map(|row| row.id).collect();
    retire(db, user_id, &ids, "faded").await?;
    Ok(())
}

/// First to fade: least important, then least ready to come to mind (see
/// `strength`): seldom recalled, and not lately.
fn fade_order(left: &agent_memories::Model, right: &agent_memories::Model) -> std::cmp::Ordering {
    let now = crate::clock::now().fixed_offset();
    left.importance
        .partial_cmp(&right.importance)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| readiness(left, now).total_cmp(&readiness(right, now)))
}

#[cfg(test)]
mod db_tests;
#[cfg(test)]
mod tests;
