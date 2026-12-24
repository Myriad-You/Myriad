//! Her memories as rows of her log (protocol 2, b2). Same as her records
//! ([`super::state`]): the rows are written by comparing, each of the site
//! owner's memories that her log keeps (said in their private talk, or her
//! own; never a group's) with what the log last has of `memory:<id>`
//! (`agent_her_state_rows`): `memory.write` when it is new or changed,
//! `memory.retire` and `memory.restore` as it is in use or not, and one gone
//! from the site's table altogether retired as `deleted`.
//!
//! **What is written and what is taken in is the core's to say, and only
//! its** (`myriad_memory::ends`, the same for every end; the rules are in
//! `core/docs/SHARED_CORE.md`). This reads a memory and its rows, opens
//! their bodies, asks, and writes the answer: every field of it as it comes,
//! put together with nothing here. What stays the site's own to say:
//!
//! - which memories go in ([`in_her_log`]), and what of one is no word for
//!   another end: a source the core does not take, the row it went into
//!   (`by`) when that is not among them;
//! - who said a memory another end wrote without saying ([`speaker_here`]),
//!   and which words for where one was learned the site has a meaning for
//!   ([`site_source`]); one it has none for is `unified::SYNC_SOURCE`;
//! - what goes with a memory forgotten on another end, as when it is
//!   forgotten here (`memory::manage`), and that it was
//!   (`memory::forgotten`: a memory forgotten here does not come back).
//!
//! She is never a copy here: one gone from the site's table is gone, however
//! she went (`follows` is always false), so a log with all of her in it does
//! not bring her back once she is cleared.
//!
//! Only while the site holds the pen is anything written: her memories are
//! hers, and while her mind is on another end that end writes them.
//! Comparing and taking in wait for each other, and for a merge or an import
//! that lands ([`state::one_at_a_time`]); each memory is read again once it
//! is its turn. The vector of one read differently now goes, and is made
//! again as any memory's is, when recall first comes to it.

use std::collections::{BTreeMap, BTreeSet};

use myriad_memory::ends;
use myriad_persona_log::{
    Row,
    payloads::{MAX_MEMORY_SOURCE, MemorySpeaker},
};
use sea_orm::{
    ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseBackend, DatabaseConnection,
    DatabaseTransaction, EntityTrait, QueryFilter, Statement, TransactionTrait,
};
use serde_json::{Value, json};

use super::{Error, NODE, Owner, keys, state, store};
use crate::models::entities::agent_memories;
use crate::services::agent::memory::{
    forgotten,
    unified::{
        self, HOLDS_BACK, NO_ONE, ORIGIN_SITE, OWN_VENUE, SYNC_SOURCE,
        provenance::{self, when_of},
    },
};

/// What a comparison of her memories wrote.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Compared {
    pub written: usize,
    pub retired: usize,
    pub restored: usize,
    /// Memories whose words the log does not take (an empty text…): left
    /// out, as on any other side.
    pub skipped: usize,
    /// Memories the core said to take in again as soon as this comparison
    /// is kept (`lookAgain`: what her log has stands over something here),
    /// not at the next batch (`super::again`).
    pub to_look_at: usize,
}

impl Compared {
    pub(super) fn add(&mut self, more: Compared) {
        self.written += more.written;
        self.retired += more.retired;
        self.restored += more.restored;
        self.skipped += more.skipped;
        self.to_look_at += more.to_look_at;
    }
}

/// How much of her memories one transaction compares.
pub(super) struct Share<'a> {
    /// Looked at already, by object: not again in this comparison.
    pub done: &'a mut BTreeSet<String>,
    /// How many more may be looked up in her log or written.
    pub room: usize,
    /// Whether some are left for the next transaction.
    pub left: bool,
}

/// One memory as the site has it.
struct Memory {
    id: String,
    audience: String,
    created_at: i64,
    /// As the core is given it.
    local: ends::Local,
}

impl From<ends::EndsError> for Error {
    fn from(error: ends::EndsError) -> Self {
        Self::Refused(error.to_string())
    }
}

/// The words a memory is found by: each of its concepts' names, the
/// canonical one first, once each.
fn cues_of(concepts: &Value) -> Vec<String> {
    let mut cues: Vec<String> = Vec::new();
    for concept in concepts.as_array().into_iter().flatten() {
        let names = std::iter::once(&concept["name"])
            .chain(concept["aliases"].as_array().into_iter().flatten());
        for name in names.filter_map(Value::as_str).map(str::trim) {
            if !name.is_empty() && !cues.iter().any(|cue| cue == name) {
                cues.push(name.to_string());
            }
        }
    }
    cues
}

/// `cues` as the site keeps the words a memory is found by.
fn concepts_of(cues: &[String]) -> Value {
    cues.iter()
        .map(|cue| json!({ "name": cue, "aliases": [] }))
        .collect()
}

fn object(id: &str) -> String {
    format!("memory:{id}")
}

/// Who a memory came from, as the core says it: the site's `agent` is
/// hers, `user` the person's; an import says neither.
fn speaker_of(speaker: &str) -> Option<MemorySpeaker> {
    match speaker {
        "agent" => Some(MemorySpeaker::Her),
        "user" => Some(MemorySpeaker::Partner),
        _ => None,
    }
}

/// The site's speaker for a new one `origin` wrote first: as her log says,
/// else hers for her own and the person's in their talk. Of one the site
/// itself wrote without saying, that nobody said (`import`): a guess would
/// go out as the site's word.
fn speaker_here(speaker: Option<MemorySpeaker>, own: bool, origin: &str) -> &'static str {
    match speaker {
        Some(speaker) => speaker_word(speaker),
        None if origin == NODE => "import",
        None if own => "agent",
        None => "user",
    }
}

fn speaker_word(speaker: MemorySpeaker) -> &'static str {
    match speaker {
        MemorySpeaker::Her => "agent",
        MemorySpeaker::Partner => "user",
    }
}

/// Where the site learned a memory, as it goes out: none for one another
/// end kept ([`SYNC_SOURCE`]: that end's word did not stay) or for a word
/// the core does not take.
fn source_out(source: &str) -> Option<String> {
    (source != SYNC_SOURCE
        && !source.is_empty()
        && source.len() <= MAX_MEMORY_SOURCE
        && source
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then(|| source.to_string())
}

/// Whether the site has a meaning of its own for `source`: it has written
/// memories under that word itself, or the word says it is no one's word to
/// her wherever it was written.
async fn site_source<C: ConnectionTrait>(db: &C, source: &str) -> Result<bool, Error> {
    if source == SYNC_SOURCE {
        return Ok(false);
    }
    // Asked of her wherever she is: never taken for a fact.
    if HOLDS_BACK.contains(&source) {
        return Ok(true);
    }
    // Brought in, looked up, passed on or seen on a screen, wherever: as
    // `sync` it would be the person's own words, or hers
    // (`myriad_nodes::tags::said_by_of`).
    if myriad_nodes::tags::THIRD_PARTY_SOURCES.contains(&source) {
        return Ok(true);
    }
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT EXISTS (SELECT 1 FROM agent_memories WHERE source = $1 AND origin = $2) AS known",
            [source.into(), ORIGIN_SITE.into()],
        ))
        .await?;
    Ok(row
        .map(|row| row.try_get::<bool>("", "known"))
        .transpose()?
        .unwrap_or(false))
}

/// Whether the row `row` (of `agent_memories`) is one of the site owner's
/// memories her log keeps, `$1` being the owner and `$2` [`OWN_VENUE`]: her
/// own, kept with no account (`unified::own`; under the owner's when a merge
/// brought it before 2026-12-22), or a private one only the owner was in:
/// another account's talk never goes in. What they asked her not to keep is
/// heard by no one, and is theirs.
fn in_her_log(row: &str) -> String {
    format!(
        "({row}.venue = $2 OR ({row}.user_id = $1 AND {row}.venue NOT LIKE 'group:%' \
          AND {row}.audience <@ jsonb_build_array($1::int, {NO_ONE})))"
    )
}

/// The site owner's memories her log keeps.
async fn memories<C: ConnectionTrait>(db: &C, owner: &Owner) -> Result<Vec<Memory>, Error> {
    memories_of(db, owner, None).await
}

/// [`memories`], or the one of them `id`. What took one's place is named as
/// it is kept, when that is not here (not come yet, or forgotten here: an end
/// that reads no name reads it as surely taken back, `memory_nodes::known`),
/// or is one her log keeps too; not when it is here and not hers to tell
/// (another account's, a group's).
async fn memories_of<C: ConnectionTrait>(
    db: &C,
    owner: &Owner,
    id: Option<&str>,
) -> Result<Vec<Memory>, Error> {
    type At = chrono::DateTime<chrono::FixedOffset>;
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            format!(
                "SELECT m.id, m.kind, m.content, m.venue, m.concepts, m.invalid_at, \
                 m.invalid_reason, m.created_at, m.updated_at, m.words_at, m.speaker, m.source, \
                 m.evidence, m.refs, m.happened, c.cues AS when_for, \
                 CASE WHEN EXISTS (SELECT 1 FROM agent_memories b WHERE b.id = m.superseded_by) \
                   AND NOT EXISTS (SELECT 1 FROM agent_memories b \
                                   WHERE b.id = m.superseded_by AND {}) \
                 THEN NULL ELSE m.superseded_by END AS superseded_by \
                 FROM agent_memories m LEFT JOIN agent_memory_cues c ON c.memory_id = m.id \
                 WHERE {} AND ($3::text IS NULL OR m.id = $3) \
                 ORDER BY m.created_at, m.id",
                in_her_log("b"),
                in_her_log("m"),
            ),
            [owner.user.into(), OWN_VENUE.into(), id.into()],
        ))
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let venue: String = row.try_get("", "venue")?;
        let concepts: Value = row.try_get("", "concepts")?;
        let source: String = row.try_get("", "source")?;
        let speaker: String = row.try_get("", "speaker")?;
        let when_for: Option<String> = row.try_get("", "when_for")?;
        let invalid_at: Option<At> = row.try_get("", "invalid_at")?;
        let reason: Option<String> = row.try_get("", "invalid_reason")?;
        let by: Option<String> = row.try_get("", "superseded_by")?;
        let words_at: Option<At> = row.try_get("", "words_at")?;
        out.push(Memory {
            id: row.try_get("", "id")?,
            audience: if venue == OWN_VENUE {
                Owner::OWN.to_string()
            } else {
                owner.personal()
            },
            created_at: row.try_get::<At>("", "created_at")?.timestamp_millis(),
            local: ends::Local {
                text: row.try_get("", "content")?,
                kind: row.try_get("", "kind")?,
                cues: cues_of(&concepts),
                when: when_of(when_for.as_deref()),
                // As it is kept, though it may not leave: the core sees to
                // that as it goes out, and what is here stays.
                evidence: row.try_get("", "evidence")?,
                refs: provenance::refs_of(row.try_get::<Option<Value>>("", "refs")?.as_ref()),
                happened: provenance::happened_of(
                    row.try_get::<Option<Value>>("", "happened")?.as_ref(),
                ),
                retired: invalid_at.map(|at| ends::Retired {
                    at: at.timestamp_millis(),
                    why: reason
                        .filter(|why| !why.trim().is_empty())
                        .unwrap_or_else(|| "faded".into()),
                    by: by.as_deref().map(object),
                }),
                words_at: words_at.map(|at| at.timestamp_millis()),
                changed_at: row.try_get::<At>("", "updated_at")?.timestamp_millis(),
                speaker: speaker_of(&speaker),
                source: source_out(&source),
                // What they asked her not to keep, and to be left alone, stay
                // here: an end that does not know them as that would tell
                // them as any fact.
                words_stay: HOLDS_BACK.contains(&source.as_str()),
            },
        });
    }
    Ok(out)
}

/// The rows of one memory in her log, as the core reads them: `bodies` by
/// row id, none for one that has not come.
fn as_rows(rows: &[Row], bodies: &mut BTreeMap<String, Value>) -> Vec<ends::LogRow> {
    rows.iter()
        .map(|row| ends::LogRow {
            id: row.id.clone(),
            hlc: row.hlc.to_string(),
            origin: row.origin.clone(),
            dseq: row.dseq,
            kind: row.kind.clone(),
            forgotten: row.forgotten,
            body: bodies.remove(&row.id),
        })
        .collect()
}

/// `rows`, of memories in `audience`, with the bodies of those that are here.
async fn opened<C: ConnectionTrait>(
    db: &C,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    rows: &[&Row],
) -> Result<BTreeMap<String, Value>, Error> {
    let left: Vec<&Row> = rows.iter().copied().filter(|row| !row.forgotten).collect();
    store::bodies(db, root, owner.user, audience, &left).await
}

/// Compares her memories with her log in `txn` and writes what the core says
/// to, as her rows (`epoch`, the server's). `known` is what the log last has
/// of each object, by digest. No more than `share` has room for, those gone
/// from here last.
pub(super) async fn compare(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    epoch: u64,
    known: &BTreeMap<String, String>,
    now: i64,
    share: &mut Share<'_>,
) -> Result<Compared, Error> {
    let memories = memories(txn, owner).await?;
    // Not before what was just read was changed.
    let now = now.max(crate::clock::now().timestamp_millis());
    let marks = state::took(txn, owner.user).await?;
    let state_of = |object: &str| {
        known.get(object).map(|digest| ends::State {
            digest: digest.clone(),
            mark: marks.get(object).cloned(),
        })
    };
    let mut replaced: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for memory in &memories {
        if let Some(by) = memory
            .local
            .retired
            .as_ref()
            .and_then(|gone| gone.by.as_deref())
        {
            replaced.entry(by).or_default().push(object(&memory.id));
        }
    }
    let mut compared = Compared::default();
    let mut here = BTreeSet::new();
    for memory in &memories {
        let object = object(&memory.id);
        let mut asked = ends::Compare {
            here: NODE.into(),
            local: Some(memory.local.clone()),
            state: state_of(&object),
            rows: None,
            replaces: replaced.get(object.as_str()).cloned().unwrap_or_default(),
            created_at: memory.created_at,
            now,
            legacy_digest: None,
        };
        let mut answer = ends::compare(asked.clone())?;
        if answer == ends::Compared::Nothing || share.done.contains(&object) {
            here.insert(object);
            continue;
        }
        if share.room == 0 {
            share.left = true;
            return Ok(compared);
        }
        share.room -= 1;
        share.done.insert(object.clone());
        if answer == ends::Compared::NeedRows {
            let rows = rows_of(txn, owner, &memory.audience, &object).await?;
            let each: Vec<&Row> = rows.iter().collect();
            let mut bodies = opened(txn, root, owner, &memory.audience, &each).await?;
            asked.rows = Some(as_rows(&rows, &mut bodies));
            answer = ends::compare(asked)?;
        }
        if let ends::Compared::Write {
            words_at: Some(at), ..
        } = &answer
        {
            keep_words_at(txn, memory, *at).await?;
        }
        said(
            txn,
            root,
            owner,
            (&memory.audience, &object),
            epoch,
            answer,
            &mut compared,
        )
        .await?;
        here.insert(object);
    }
    // Gone from the site's table.
    for object in known.keys() {
        if !object.starts_with("memory:") || here.contains(object) || share.done.contains(object) {
            continue;
        }
        let answer = ends::compare(ends::Compare {
            here: NODE.into(),
            local: None,
            state: state_of(object),
            rows: None,
            replaces: Vec::new(),
            created_at: now,
            now,
            legacy_digest: None,
        })?;
        if answer == ends::Compared::Nothing {
            continue;
        }
        if share.room == 0 {
            share.left = true;
            return Ok(compared);
        }
        share.room -= 1;
        share.done.insert(object.clone());
        let audience = audience_in_log(txn, owner.user, object)
            .await?
            .unwrap_or_else(|| owner.personal());
        said(
            txn,
            root,
            owner,
            (&audience, object),
            epoch,
            answer,
            &mut compared,
        )
        .await?;
    }
    Ok(compared)
}

/// Writes what the core says of one memory (`audience`, `object`) to her
/// log, and what the log has of it then.
async fn said(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    (audience, object): (&str, &str),
    epoch: u64,
    answer: ends::Compared,
    compared: &mut Compared,
) -> Result<(), Error> {
    let state = match answer {
        ends::Compared::Nothing | ends::Compared::NeedRows => return Ok(()),
        // Kept as looked at: counted once, until its words change.
        ends::Compared::Skip { state } => {
            compared.skipped += 1;
            state
        }
        ends::Compared::Write {
            rows,
            state,
            look_again,
            ..
        } => {
            if look_again {
                compared.to_look_at += 1;
            }
            for row in &rows {
                store::write_row_on(
                    txn,
                    root,
                    owner,
                    audience,
                    None,
                    object,
                    &row.kind,
                    &row.payload,
                    (myriad_persona_log::Author::Her, Some(epoch)),
                )
                .await?;
                match row.kind.as_str() {
                    "memory.write" => compared.written += 1,
                    "memory.retire" => compared.retired += 1,
                    _ => compared.restored += 1,
                }
            }
            state
        }
    };
    state::taken_in(
        txn,
        owner.user,
        object,
        &state.digest,
        state.mark.as_deref(),
    )
    .await
}

/// `memory`'s words changed at `at` (milliseconds), as it was said to her
/// log: kept with it and nothing else of it, unless its words changed since
/// it was read. One another transaction holds is left as it is: her log says
/// when, and comparing holds both of her log's audiences by now
/// (`state::sync`, [`store::lock_hers`]), which that one may wait for.
async fn keep_words_at(
    txn: &DatabaseTransaction,
    memory: &Memory,
    at_ms: i64,
) -> Result<(), Error> {
    if memory.local.words_at == Some(at_ms) {
        // Kept finer than a log's.
        return Ok(());
    }
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET words_at = $2 WHERE id = ( \
           SELECT id FROM agent_memories WHERE id = $1 \
             AND floor(extract(epoch FROM words_at) * 1000)::bigint IS NOT DISTINCT FROM $3 \
           FOR NO KEY UPDATE SKIP LOCKED)",
        [
            memory.id.clone().into(),
            at(at_ms).into(),
            memory.local.words_at.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// The audience her log holds `object`'s rows in.
async fn audience_in_log<C: ConnectionTrait>(
    db: &C,
    user: i32,
    object: &str,
) -> Result<Option<String>, Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT audience FROM agent_log_rows WHERE user_id = $1 AND object = $2 LIMIT 1",
            [user.into(), object.into()],
        ))
        .await?;
    Ok(row.map(|row| row.try_get("", "audience")).transpose()?)
}

/// Memories the site owner's log holds rows of that she is made to forget
/// here ([`forget_on`]), so their digests go once the memories have
/// ([`Forgotten::let_go`]).
#[derive(Debug, Default)]
pub struct Forgotten {
    user: i32,
    objects: Vec<String>,
}

impl Forgotten {
    /// How many memories were forgotten in her log.
    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// The log no longer has these memories: comparing writes nothing for
    /// them (no `memory.retire` of one gone from the table). In the same
    /// transaction, after the memories' rows went.
    pub async fn let_go(self, txn: &DatabaseTransaction) -> Result<(), Error> {
        for object in &self.objects {
            state::drop_known(txn, self.user, object).await?;
        }
        Ok(())
    }
}

/// Before a forgetting (`memory::manage::finish`) changes anything her log
/// may wait for, and before the server's clock: every audience of the site
/// owner's log it may write a forget in, by name. Both of theirs, as
/// comparing takes them ([`store::lock_hers`]), and those of what she said
/// in the lines that go (`said`, her log's records beside them: a group's,
/// another person's private talk), which it forgets after the memories,
/// holding the clock by then. After the node locks, while her log is on and
/// they sync it.
pub async fn before_forgetting(
    txn: &DatabaseTransaction,
    site_owner: Option<i32>,
    said: &[String],
) -> Result<(), Error> {
    let Some(user) = site_owner.filter(|_| super::currently_enabled()) else {
        return Ok(());
    };
    if !store::account(txn, user)
        .await?
        .is_some_and(|account| account.on())
    {
        return Ok(());
    }
    let owner = super::owner(txn, user).await?;
    let mut audiences: BTreeSet<String> = [Owner::OWN.to_string(), owner.personal()].into();
    if !said.is_empty() {
        for row in txn
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT DISTINCT audience FROM agent_log_rows \
                 WHERE user_id = $1 AND object = ANY($2) AND NOT forgotten",
                [user.into(), said.to_vec().into()],
            ))
            .await?
        {
            audiences.insert(row.try_get("", "audience")?);
        }
    }
    for audience in &audiences {
        store::lock_audience(txn, user, audience).await?;
    }
    Ok(())
}

/// The owner has her forget memories `ids` (`memory::manage::forget_any`):
/// each one her log holds a row of that is not forgotten yet is forgotten
/// there too, an owner's `forget` of `memory:<id>` ([`store::forget_on`]),
/// so every end lets it go and the words of every version of it go from the
/// log. Only for the site owner (`site_owner`) while her log is on and they
/// sync it; no pen needed. In the caller's transaction, before the
/// memories' rows go: a rollback takes the forgets with it. A memory only
/// retired, or gone from the table another way (she moved off the site,
/// a reset, a purge), is no forget: comparing retires it.
pub async fn forget_on(
    txn: &DatabaseTransaction,
    site_owner: Option<i32>,
    ids: &[String],
) -> Result<Forgotten, Error> {
    match site_owner {
        Some(user) if super::currently_enabled() => forget_in(txn, user, ids).await,
        _ => Ok(Forgotten::default()),
    }
}

/// [`forget_on`], her log on: in `user`'s log, while they sync it.
pub(super) async fn forget_in(
    txn: &DatabaseTransaction,
    user: i32,
    ids: &[String],
) -> Result<Forgotten, Error> {
    if ids.is_empty()
        || !store::account(txn, user)
            .await?
            .is_some_and(|account| account.on())
    {
        return Ok(Forgotten::default());
    }
    let owner = super::owner(txn, user).await?;
    let mut forgotten = Forgotten {
        user,
        objects: Vec::new(),
    };
    let mut held_in: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for id in ids {
        let object = object(id);
        let held = txn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT audience FROM agent_log_rows \
                 WHERE user_id = $1 AND object = $2 AND NOT forgotten LIMIT 1",
                [user.into(), object.clone().into()],
            ))
            .await?;
        let Some(held) = held else {
            continue;
        };
        let audience: String = held.try_get("", "audience")?;
        held_in.entry(audience).or_default().push(object);
    }
    for (audience, objects) in held_in {
        store::forget_all_on(txn, &owner, &audience, &objects).await?;
        forgotten.objects.extend(objects);
    }
    Ok(forgotten)
}

/// The rows of one memory in her log, in log order.
async fn rows_of<C: ConnectionTrait>(
    db: &C,
    owner: &Owner,
    audience: &str,
    object: &str,
) -> Result<Vec<Row>, Error> {
    let mut rows = store::rows_of_object(db, owner.user, audience, object).await?;
    rows.retain(|row| row.kind.starts_with("memory."));
    myriad_persona_log::row::sort(&mut rows);
    Ok(rows)
}

/// Whether there is a memory `id` in the site's table, whoever's, held as it
/// is until the transaction ends. Whoever is giving it cues
/// (`unified::keep_cues`, which holds its key) is waited for, and waits:
/// what is written of them is all of them.
async fn held_here<C: ConnectionTrait>(db: &C, id: &str) -> Result<bool, Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS here FROM agent_memories WHERE id = $1 FOR UPDATE",
            [id.into()],
        ))
        .await?;
    Ok(row.is_some())
}

fn at(ms: i64) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(crate::clock::now)
        .fixed_offset()
}

/// Her memories another end wrote, into the site's table ([module docs](self)).
/// How many were taken in or went.
pub async fn take_in(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
) -> Result<usize, Error> {
    let marks = state::took(db, owner.user).await?;
    let known = state::known(db, owner.user).await?;
    let here = ids_here(db, owner).await?;
    let (mut taken, mut failed) = (0, 0);
    for audience in [owner.personal(), Owner::OWN.to_string()] {
        let mut objects: BTreeMap<String, Vec<Row>> = BTreeMap::new();
        for row in store::rows(db, owner.user, &audience).await? {
            if row.object.starts_with("memory:") && row.kind.starts_with("memory.") {
                objects.entry(row.object.clone()).or_default().push(row);
            }
        }
        let bodied = store::memories_bodied(db, owner.user, &audience).await?;
        // One the site keeps and has taken in everything of: nothing is read.
        objects.retain(|object, rows| {
            !here.contains(object)
                || ends::seen(ends::SeenIn {
                    here: NODE.into(),
                    rows: rows
                        .iter()
                        .map(|row| ends::SeenRow {
                            id: row.id.clone(),
                            origin: row.origin.clone(),
                            kind: row.kind.clone(),
                            forgotten: row.forgotten,
                            bodied: bodied.contains(&row.id),
                        })
                        .collect(),
                })
                .as_str()
                    != marks
                        .get(object)
                        .and_then(|mark| mark.split('|').nth(1))
                        .unwrap_or_default()
        });
        settle_gone(
            db,
            root,
            owner,
            &audience,
            &here,
            &known,
            &marks,
            &mut objects,
        )
        .await?;
        for object in objects.keys() {
            // One that fails is left for the next time; the rest go on.
            match take_in_one(db, root, owner, &audience, object).await {
                Ok(true) => taken += 1,
                Ok(false) => {}
                Err(error) => {
                    failed += 1;
                    tracing::warn!(%error, "[her-log] one of her memories was not taken in");
                }
            }
        }
    }
    if failed > 0 {
        return Err(Error::Refused(format!(
            "{failed} of her memories were not taken in"
        )));
    }
    Ok(taken)
}

/// Leaves out of `objects` (of `audience`) each the site keeps no memory of
/// and the core has nothing to write for: asked of them all at once, before
/// each would be asked again in its turn.
#[allow(clippy::too_many_arguments)]
async fn settle_gone(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    here: &BTreeSet<String>,
    known: &BTreeMap<String, String>,
    marks: &BTreeMap<String, String>,
    objects: &mut BTreeMap<String, Vec<Row>>,
) -> Result<(), Error> {
    let gone: Vec<String> = objects
        .keys()
        .filter(|object| !here.contains(*object))
        .cloned()
        .collect();
    let ids: Vec<String> = gone
        .iter()
        .map(|object| id_of(object).to_string())
        .collect();
    let forgotten = forgotten::among(db, owner.user, forgotten::MEMORY, &ids).await?;
    // One forgotten here is not opened: it stays forgotten whatever they say.
    let rows: Vec<&Row> = gone
        .iter()
        .filter(|object| !forgotten.contains(id_of(object)))
        .flat_map(|object| &objects[object])
        .collect();
    let mut bodies = opened(db, root, owner, audience, &rows).await?;
    let now = crate::clock::now().timestamp_millis();
    for object in gone {
        let answer = ends::take_in(ends::TakeIn {
            here: NODE.into(),
            rows: as_rows(&objects[&object], &mut bodies),
            local: None,
            state: known.get(&object).map(|digest| ends::State {
                digest: digest.clone(),
                mark: marks.get(&object).cloned(),
            }),
            follows: false,
            forgotten_here: forgotten.contains(id_of(&object)),
            sources: Vec::new(),
            now,
        })?;
        if answer == ends::Taken::Nothing {
            objects.remove(&object);
        }
    }
    Ok(())
}

/// The id of a memory by its object in her log.
fn id_of(object: &str) -> &str {
    object.strip_prefix("memory:").unwrap_or(object)
}

/// The objects of the memories the site keeps that her log keeps too.
async fn ids_here<C: ConnectionTrait>(db: &C, owner: &Owner) -> Result<BTreeSet<String>, Error> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        format!(
            "SELECT m.id FROM agent_memories m WHERE {}",
            in_her_log("m")
        ),
        [owner.user.into(), OWN_VENUE.into()],
    ))
    .await?
    .iter()
    .map(|row| Ok(object(&row.try_get::<String>("", "id")?)))
    .collect()
}

/// How far [`replaced_by_one_forgotten`] follows what took a memory's place:
/// as far as her nodes follow a line of corrections (`memory_nodes::known`).
const BY_STEPS: usize = 64;

/// Whether `by` (`memory:<id>`), what took the place of a memory new here,
/// or what took its place, and so on as her log in `audience` says, was
/// forgotten here. At each step: one here ends it; one forgotten here (its
/// mark), or whose every row her log has is forgotten, is forgotten; then
/// the last of its retirings and restorings her log has (not forgotten): a
/// retiring that names what took its place goes on to that one, anything
/// else (a restoring, a retiring that names none, none) ends it. A line
/// that comes round to itself ends too.
async fn replaced_by_one_forgotten(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    by: &str,
) -> Result<bool, Error> {
    let mut by = by.to_string();
    let mut seen = BTreeSet::new();
    for _ in 0..BY_STEPS {
        if !seen.insert(by.clone()) {
            return Ok(false);
        }
        let id = id_of(&by).to_string();
        // One here first: a mark of being forgotten under its id is of an
        // earlier one, not of this.
        let here = txn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT 1 AS here FROM agent_memories WHERE id = $1",
                [id.clone().into()],
            ))
            .await?;
        if here.is_some() {
            return Ok(false);
        }
        let gone = forgotten::among(
            txn,
            owner.user,
            forgotten::MEMORY,
            std::slice::from_ref(&id),
        )
        .await?;
        let rows = rows_of(txn, owner, audience, &by).await?;
        if !gone.is_empty() || (!rows.is_empty() && rows.iter().all(|row| row.forgotten)) {
            return Ok(true);
        }
        let Some(last) = rows.iter().rev().find(|row| {
            !row.forgotten && matches!(row.kind.as_str(), "memory.retire" | "memory.restore")
        }) else {
            return Ok(false);
        };
        if last.kind != "memory.retire" {
            return Ok(false);
        }
        let bodies = opened(txn, root, owner, audience, &[last]).await?;
        let Some(next) = bodies
            .get(&last.id)
            .and_then(|body| body["by"].as_str())
            .filter(|next| next.starts_with("memory:"))
        else {
            return Ok(false);
        };
        by = next.to_string();
    }
    Ok(false)
}

/// Takes in one memory, in a transaction of its own, reading its rows and
/// what the site has of it again once it is its turn. Whether it was taken
/// in or went.
async fn take_in_one(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    object: &str,
) -> Result<bool, Error> {
    let id = id_of(object);
    let txn = db.begin().await?;
    state::one_at_a_time(&txn, owner.user).await?;
    let rows = rows_of(&txn, owner, audience, object).await?;
    // One that may be about to go is not held: forgetting takes the lock on
    // queued memory work first, then its row.
    let held = rows.iter().any(|row| !row.forgotten) && held_here(&txn, id).await?;
    let memory = memories_of(&txn, owner, Some(id))
        .await?
        .pop()
        .filter(|memory| memory.audience == audience);
    if held && memory.is_none() {
        // Under the same id, but not this one (another person's, a group's):
        // nothing is kept of it, or the next comparison would say it is gone.
        return Ok(false);
    }
    // After its row: a forgetting under way was waited for.
    let forgotten_here =
        forgotten::among(&txn, owner.user, forgotten::MEMORY, &[id.to_string()]).await?;
    let (digest, mark) = state::held(&txn, owner.user, object).await?;
    let each: Vec<&Row> = rows.iter().collect();
    let mut bodies = opened(&txn, root, owner, audience, &each).await?;
    let mut sources = Vec::new();
    for source in bodies
        .values()
        .filter_map(|body| body["source"].as_str())
        .collect::<BTreeSet<_>>()
    {
        if site_source(&txn, source).await? {
            sources.push(source.to_string());
        }
    }
    let mut asked = ends::TakeIn {
        here: NODE.into(),
        rows: as_rows(&rows, &mut bodies),
        local: memory.as_ref().map(|memory| memory.local.clone()),
        state: digest.map(|digest| ends::State { digest, mark }),
        follows: false,
        forgotten_here: !forgotten_here.is_empty(),
        sources,
        now: crate::clock::now().timestamp_millis(),
    };
    let mut answer = ends::take_in(asked.clone())?;
    // A version, new here, of one forgotten here (what took its place, or
    // what took that one's, was): forgotten here too, as it would have gone
    // with it had it been here first.
    if let ends::Taken::Keep {
        new: true,
        memory: as_said,
        ..
    } = &answer
        && let Some(by) = as_said.retired.as_ref().and_then(|gone| gone.by.clone())
        && replaced_by_one_forgotten(&txn, root, owner, audience, &by).await?
    {
        forgotten::keep(&txn, owner.user, forgotten::MEMORY, &[id.to_string()]).await?;
        asked.forgotten_here = true;
        answer = ends::take_in(asked)?;
        if matches!(answer, ends::Taken::Nothing | ends::Taken::Keep { .. }) {
            txn.commit().await?;
            return Ok(false);
        }
    }
    let (state, kept) = match answer {
        ends::Taken::Nothing => return Ok(false),
        ends::Taken::Forget => {
            forget_taken_in(db, txn, owner, object).await?;
            return Ok(true);
        }
        ends::Taken::Mark { state, words_at } => {
            if let (Some(memory), Some(at)) = (&memory, words_at) {
                keep_words_at(&txn, memory, at).await?;
            }
            (state, false)
        }
        ends::Taken::Keep {
            memory: as_said,
            words_from,
            words_changed,
            drop_derived,
            speaker,
            source,
            origin,
            at,
            state,
            ..
        } => {
            match &memory {
                Some(memory) => {
                    write_over(
                        &txn,
                        memory,
                        &as_said,
                        words_from,
                        words_changed,
                        drop_derived,
                        speaker,
                    )
                    .await?;
                }
                None => {
                    let origin = origin.unwrap_or_else(|| NODE.into());
                    let told = Told {
                        speaker,
                        source,
                        origin: &origin,
                        at: at.unwrap_or(as_said.words_at),
                    };
                    if !write_new(&txn, owner, audience, id, &as_said, told).await? {
                        return Ok(false);
                    }
                }
            }
            (state, true)
        }
    };
    state::taken_in(
        &txn,
        owner.user,
        object,
        &state.digest,
        state.mark.as_deref(),
    )
    .await?;
    txn.commit().await?;
    Ok(kept)
}

/// The memory `object`, forgotten on another end, goes from here with what
/// goes with one forgotten here, and is kept as forgotten.
async fn forget_taken_in(
    db: &DatabaseConnection,
    txn: DatabaseTransaction,
    owner: &Owner,
    object: &str,
) -> Result<(), Error> {
    use crate::services::agent::memory::{manage, origins};
    let id = id_of(object);
    // The words it came from go with it, as when it is forgotten here: the
    // lines it quotes and her answers, the same words in her chat diary and
    // queued work (`memory::origins`).
    let took = origins::forget_taken_in(&txn, owner.user, OWN_VENUE, id).await?;
    // What rests on it goes with it, as when it is forgotten here
    // (`memory::manage`): what lines of hers that went taught her, the
    // entries naming it or those lines, and the versions of her views, of
    // what is open and of how their life stands (「现在」) resting on it become
    // stubs. In this transaction: if that fails, nothing here goes and the
    // next batch tries again (the caller logs why).
    let memory = [id.to_string()];
    let mut cascade = manage::gather(&txn, &[], took.lines).await?;
    cascade.diary.extend(took.diary);
    manage::finish(&txn, Some(owner.user), &cascade, &memory).await?;
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "DELETE FROM agent_memories WHERE id = $2 AND venue NOT LIKE 'group:%' \
         AND (user_id = $1 OR (user_id IS NULL AND venue = $3))",
        [owner.user.into(), id.into(), OWN_VENUE.into()],
    ))
    .await?;
    state::drop_known(&txn, owner.user, object).await?;
    // Kept as forgotten here too, so no copy elsewhere brings it back
    // (`memory::forgotten`).
    forgotten::keep(&txn, owner.user, forgotten::MEMORY, &memory).await?;
    txn.commit().await?;
    manage::after_kept(&cascade, Some(owner.user));
    // In her log too: every line that went.
    super::talk::forget_lines(db, &cascade.lines).await;
    Ok(())
}

/// Writes `memory`, which the site keeps, as it is to be kept (`said`). What
/// stays as it was is not written: its words here have other names beside
/// them that no log carries, its times are finer than a log's.
async fn write_over(
    txn: &DatabaseTransaction,
    memory: &Memory,
    said: &ends::Kept,
    words_from: ends::Side,
    words_changed: bool,
    drop_derived: bool,
    speaker: Option<MemorySpeaker>,
) -> Result<(), Error> {
    let was = &memory.local;
    let mut row = agent_memories::ActiveModel::default();
    if words_from == ends::Side::There {
        row.content = Set(said.text.clone());
        row.kind = Set(said.kind.clone());
        row.concepts = Set(concepts_of(&said.cues));
    }
    if words_changed {
        row.updated_at = Set(crate::clock::now().fixed_offset());
    }
    if was.words_at != Some(said.words_at) {
        row.words_at = Set(Some(at(said.words_at)));
    }
    if was.evidence != said.evidence {
        row.evidence = Set(said.evidence.clone());
    }
    if was.refs != said.refs {
        row.refs = Set(provenance::refs_kept(&said.refs));
    }
    if was.happened != said.happened {
        row.happened = Set(provenance::happened_kept(said.happened.as_ref()));
    }
    if was.retired != said.retired {
        let gone = said.retired.as_ref();
        row.invalid_at = Set(gone.map(|gone| at(gone.at)));
        row.invalid_reason = Set(gone.map(|gone| gone.why.clone()));
        row.superseded_by = Set(gone
            .and_then(|gone| gone.by.as_deref())
            .map(|by| id_of(by).to_string()));
    }
    if let Some(speaker) = speaker {
        row.speaker = Set(speaker_word(speaker).into());
    }
    if sea_orm::ActiveModelTrait::is_changed(&row) {
        agent_memories::Entity::update_many()
            .set(row)
            .filter(agent_memories::Column::Id.eq(memory.id.clone()))
            .exec(txn)
            .await?;
    }
    if drop_derived || was.when != said.when {
        unified::put_cues(txn, &memory.id, &said.when).await?;
    }
    if drop_derived || words_changed {
        unified::drop_vector(txn, &memory.id).await?;
    }
    Ok(())
}

/// What her log says of a new memory beside what it is.
struct Told<'a> {
    speaker: Option<MemorySpeaker>,
    source: Option<String>,
    /// The end that wrote it first.
    origin: &'a str,
    at: i64,
}

/// Writes a memory the site keeps none of yet. Whether it was: not when
/// there is one under its id by now.
async fn write_new(
    txn: &DatabaseTransaction,
    owner: &Owner,
    audience: &str,
    id: &str,
    said: &ends::Kept,
    told: Told<'_>,
) -> Result<bool, Error> {
    let own = audience == Owner::OWN;
    let source = told.source.unwrap_or_else(|| SYNC_SOURCE.to_string());
    // What they asked of her, that holds her back, is heard by no one, here
    // too.
    let heard_by = if own {
        json!([])
    } else if HOLDS_BACK.contains(&source.as_str()) {
        json!([NO_ONE])
    } else {
        json!([owner.user])
    };
    let gone = said.retired.as_ref();
    let written = txn
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, invalid_at, invalid_reason, superseded_by, created_at, \
             updated_at, origin, speaker, evidence, refs, happened, written_by, words_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $9, $13, $14, $15, $16, \
             $17, $18, $19, $20) ON CONFLICT (id) DO NOTHING",
            [
                id.into(),
                // Her own are kept with no account, as `unified::own` writes them.
                (!own).then_some(owner.user).into(),
                said.kind.clone().into(),
                said.text.clone().into(),
                source.into(),
                if own { OWN_VENUE } else { "private" }.into(),
                heard_by.into(),
                concepts_of(&said.cues).into(),
                at(told.at).into(),
                gone.map(|gone| at(gone.at)).into(),
                gone.map(|gone| gone.why.clone()).into(),
                gone.and_then(|gone| gone.by.as_deref())
                    .map(|by| id_of(by).to_string())
                    .into(),
                crate::clock::now().fixed_offset().into(),
                told.origin.chars().take(64).collect::<String>().into(),
                speaker_here(told.speaker, own, told.origin).into(),
                said.evidence.clone().into(),
                provenance::refs_kept(&said.refs).into(),
                provenance::happened_kept(said.happened.as_ref()).into(),
                provenance::written_by::LOG.into(),
                at(said.words_at).into(),
            ],
        ))
        .await?
        .rows_affected();
    if written == 0 {
        return Ok(false);
    }
    unified::put_cues(txn, id, &said.when).await?;
    Ok(true)
}

#[cfg(test)]
#[path = "memories_asked_tests.rs"]
mod asked_tests;

#[cfg(test)]
#[path = "memories_carried_tests.rs"]
pub(super) mod carried_tests;

#[cfg(test)]
#[path = "memories_ends_tests.rs"]
pub(super) mod ends_tests;

#[cfg(test)]
#[path = "memories_forget_tests.rs"]
mod forget_tests;

#[cfg(test)]
#[path = "memories_race_tests.rs"]
mod race_tests;
