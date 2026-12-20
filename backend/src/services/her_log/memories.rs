//! Her memories as rows of her log (protocol 2, b2). Same as her records
//! ([`super::state`]): the rows are written by comparing. Each of the site
//! owner's memories that her log keeps (said in their private talk, or her
//! own; never a group's) is compared with the digest the log last has of
//! `memory:<id>` (`agent_her_state_rows`):
//!
//! - new, or its words changed: `memory.write`, with what it took the place
//!   of (`replaces`), the words it is found by as the site made them
//!   (`cues`, its concepts), who it came from (`speaker`), the site's word
//!   for where it learned it (`source`), when it would come to mind
//!   (`when`, its `agent_memory_cues`), why it is kept (`evidence`, when
//!   the core's check lets it leave), the lines it rests on (`refs`) and
//!   when what it tells of happened
//!   (`happened`, as another end gave it: `unified::provenance`);
//! - retired since: `memory.retire`, why (`superseded`, `deleted`, `faded`,
//!   as the site says it) and the memory that holds it now (`by`);
//! - in use again: `memory.restore`;
//! - gone from the site's table altogether: retired as `deleted`.
//!
//! Only while the site holds the pen: her memories are hers, and while her
//! mind is on another end that end writes them. Comparing again writes
//! nothing new.
//!
//! The other way ([`take_in`]): a memory whose newest row another end
//! wrote is folded from its rows (the last write, then whether a retire or
//! a restore came after) into the site's table under its own id, from that
//! end (`origin`), its cues as its concepts, who it came from as its
//! speaker, when it would come to mind as its `agent_memory_cues` (no
//! model asked again), and its evidence, what it rests on and when it
//! happened as that end wrote them (one already here keeps its own where
//! that end wrote none). Where that end learned it is kept under the same
//! word when the site has written memories under it itself, or when the
//! word says it is no one's word to her (`myriad_nodes::tags::
//! THIRD_PARTY_SOURCES`), else as one another end kept
//! (`unified::SYNC_SOURCE`); one already here keeps its
//! own speaker and source. Its digest, of what the site keeps, is kept, so
//! the next comparison does not write it back. One whose rows are all forgotten
//! goes, and with it what rests on it on her nodes, as when it is forgotten
//! here. Its vector is made here as any memory's is, when recall first
//! comes to it.

use std::collections::BTreeMap;

use myriad_persona_log::{
    Row,
    payloads::{
        Happened, MAX_MEMORY_SOURCE, MemoryRestore, MemoryRetire, MemorySpeaker, MemoryWrite,
    },
};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, Statement,
    TransactionTrait,
};
use serde_json::{Value, json};

use super::{Error, NODE, Owner, keys, state, store};
use crate::services::agent::memory::unified::{
    self, HOLDS_BACK, NO_ONE, ORIGIN_SITE, OWN_VENUE, SYNC_SOURCE,
    provenance::{self, when_of},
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
}

/// One memory as the site has it.
struct Memory {
    id: String,
    audience: String,
    kind: String,
    text: String,
    cues: Vec<String>,
    speaker: Option<MemorySpeaker>,
    /// The site's word for where it learned it, as it goes out.
    source: Option<String>,
    when: Vec<String>,
    /// Why it is kept, as it goes out: none when the log would not take it.
    evidence: Option<String>,
    refs: Vec<String>,
    happened: Option<Happened>,
    retired: Option<(i64, String, Option<String>)>,
    written_at: i64,
}

impl Memory {
    fn object(&self) -> String {
        object(&self.id)
    }

    /// Its words, as a digest. Who it came from, where it was learned and
    /// when it comes to mind count only once it has them: one without keeps
    /// the digest it had before they went out.
    fn words(&self) -> String {
        let mut words = json!({
            "kind": self.kind,
            "text": self.text,
            "cues": self.cues,
        });
        if let Some(speaker) = self.speaker {
            words["speaker"] = json!(speaker);
        }
        if let Some(source) = &self.source {
            words["source"] = json!(source);
        }
        if !self.when.is_empty() {
            words["when"] = json!(self.when);
        }
        if let Some(evidence) = &self.evidence {
            words["evidence"] = json!(evidence);
        }
        if !self.refs.is_empty() {
            words["refs"] = json!(self.refs);
        }
        if let Some(happened) = &self.happened {
            words["happened"] = json!(happened);
        }
        myriad_persona_sync::digest(&words)
    }

    /// What the log should have of it: its words, and whether it is in use.
    fn digest(&self) -> String {
        let words = self.words();
        match self.retired {
            None => format!("memory:{words}"),
            Some(_) => format!("retired:{words}"),
        }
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

/// The site's speaker for one another end wrote: as that end says, else
/// hers for her own and the person's in their talk.
fn speaker_here(speaker: Option<MemorySpeaker>, own: bool) -> &'static str {
    match speaker {
        Some(MemorySpeaker::Her) => "agent",
        Some(MemorySpeaker::Partner) => "user",
        None if own => "agent",
        None => "user",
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

/// Why a memory is kept, as the site keeps one another end wrote: none
/// when blank or longer than it takes (the core's bounds).
fn evidence_in(evidence: Option<String>) -> Option<String> {
    evidence.filter(|evidence| myriad_persona_sync::memory::evidence_holds(evidence))
}

/// Why a memory is kept, as it goes out: as it is kept, and none when the
/// core's check of what may leave (a local path, a key anywhere in it,
/// `myriad_nodes::evidence::may_leave`) does not pass; the memory goes out
/// without it. Its digest is of what goes out, so it is not written again
/// each comparison.
fn evidence_out(evidence: Option<String>) -> Option<String> {
    evidence_in(evidence).filter(|evidence| myriad_nodes::evidence::may_leave(evidence))
}

/// What a row keeps beside its words, as it goes out: its evidence, what it
/// rests on and when it happened.
fn beside(
    row: &sea_orm::QueryResult,
) -> Result<(Option<String>, Vec<String>, Option<Happened>), Error> {
    Ok((
        evidence_out(row.try_get("", "evidence")?),
        provenance::refs_of(row.try_get::<Option<Value>>("", "refs")?.as_ref()),
        provenance::happened_of(row.try_get::<Option<Value>>("", "happened")?.as_ref()),
    ))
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

/// The site owner's memories her log keeps.
async fn memories<C: ConnectionTrait>(db: &C, owner: &Owner) -> Result<Vec<Memory>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.id, m.kind, m.content, m.venue, m.audience, m.concepts, m.invalid_at, \
             m.invalid_reason, m.superseded_by, m.created_at, m.speaker, m.source, m.evidence, \
             m.refs, m.happened, c.cues AS when_for \
             FROM agent_memories m LEFT JOIN agent_memory_cues c ON c.memory_id = m.id \
             WHERE (m.user_id = $1 AND m.venue NOT LIKE 'group:%' AND m.venue <> $2) OR m.venue = $2 \
             ORDER BY m.created_at, m.id",
            [owner.user.into(), OWN_VENUE.into()],
        ))
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let venue: String = row.try_get("", "venue")?;
        // Her own are kept with no account (`unified::own`); a private one
        // only the owner was in: another account's talk never goes in. What
        // they asked her not to keep is heard by no one, and is theirs.
        let members: Value = row.try_get("", "audience")?;
        if venue != OWN_VENUE
            && members.as_array().into_iter().flatten().any(|member| {
                ![owner.user, NO_ONE]
                    .map(i64::from)
                    .contains(&member.as_i64().unwrap_or(-1))
            })
        {
            continue;
        }
        let concepts: Value = row.try_get("", "concepts")?;
        let invalid_at: Option<chrono::DateTime<chrono::FixedOffset>> =
            row.try_get("", "invalid_at")?;
        let created_at: chrono::DateTime<chrono::FixedOffset> = row.try_get("", "created_at")?;
        let reason: Option<String> = row.try_get("", "invalid_reason")?;
        let by: Option<String> = row.try_get("", "superseded_by")?;
        let content: String = row.try_get("", "content")?;
        let speaker: Option<String> = row.try_get("", "speaker")?;
        let source: Option<String> = row.try_get("", "source")?;
        let when_for: Option<String> = row.try_get("", "when_for")?;
        let (evidence, refs, happened) = beside(&row)?;
        out.push(Memory {
            id: row.try_get("", "id")?,
            audience: if venue == OWN_VENUE {
                Owner::OWN.to_string()
            } else {
                owner.personal()
            },
            kind: row.try_get("", "kind")?,
            text: content.trim().to_string(),
            cues: cues_of(&concepts),
            speaker: speaker.as_deref().and_then(speaker_of),
            source: source.as_deref().and_then(source_out),
            when: when_of(when_for.as_deref()),
            evidence,
            refs,
            happened,
            retired: invalid_at.map(|at| {
                (
                    at.timestamp_millis(),
                    reason
                        .filter(|why| !why.is_empty())
                        .unwrap_or_else(|| "faded".into()),
                    by,
                )
            }),
            written_at: created_at.timestamp_millis(),
        });
    }
    Ok(out)
}

/// Compares her memories with her log in `txn` and writes what differs, as
/// her rows (`epoch`, the server's). `known` is what the log last has of
/// each object, by digest.
pub(super) async fn compare(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    epoch: u64,
    known: &BTreeMap<String, String>,
    now: i64,
) -> Result<Compared, Error> {
    let memories = memories(txn, owner).await?;
    let mut replaced: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for memory in &memories {
        if let Some((_, _, Some(by))) = &memory.retired {
            replaced
                .entry(by.as_str())
                .or_default()
                .push(object(&memory.id));
        }
    }
    let her = (myriad_persona_log::Author::Her, Some(epoch));
    let mut compared = Compared::default();
    let mut here = std::collections::BTreeSet::new();
    for memory in &memories {
        let object = memory.object();
        here.insert(object.clone());
        // What they asked her not to keep, and to be left alone, stay here:
        // an end that does not know them as that would tell them as any
        // fact.
        if memory
            .source
            .as_deref()
            .is_some_and(|source| HOLDS_BACK.contains(&source))
        {
            continue;
        }
        let digest = memory.digest();
        let had = known.get(&object);
        let skipped = format!("skipped:{}", memory.words());
        if had == Some(&digest) || had == Some(&skipped) {
            continue;
        }
        // Words the log was never given (they did not check) are not known.
        let words_known = had.is_some_and(|had| {
            !had.starts_with("skipped:")
                && had.split_once(':').map(|(_, words)| words)
                    == digest.split_once(':').map(|(_, w)| w)
        });
        let mut rows: Vec<(&'static str, Value)> = Vec::new();
        if !words_known {
            rows.push((
                "memory.write",
                serde_json::to_value(MemoryWrite {
                    at: memory.written_at,
                    text: memory.text.clone(),
                    kind: memory.kind.clone(),
                    replaces: replaced
                        .get(memory.id.as_str())
                        .cloned()
                        .unwrap_or_default(),
                    cues: memory.cues.clone(),
                    speaker: memory.speaker,
                    source: memory.source.clone(),
                    when: memory.when.clone(),
                    evidence: memory.evidence.clone(),
                    refs: memory.refs.clone(),
                    happened: memory.happened.clone(),
                })
                .unwrap_or_default(),
            ));
        }
        let was_retired = had.is_some_and(|had| had.starts_with("retired:"));
        match &memory.retired {
            // Retired since, or written again while retired.
            Some((at, why, by)) if !was_retired || !words_known => rows.push((
                "memory.retire",
                serde_json::to_value(MemoryRetire {
                    at: *at,
                    why: why.clone(),
                    by: by.as_deref().map(self::object),
                })
                .unwrap_or_default(),
            )),
            None if was_retired => rows.push((
                "memory.restore",
                serde_json::to_value(MemoryRestore { at: now }).unwrap_or_default(),
            )),
            _ => {}
        }
        if rows
            .iter()
            .any(|(kind, payload)| myriad_persona_log::payloads::check(kind, payload).is_err())
        {
            // Kept as looked at: counted once, until its words change.
            state::keep(txn, owner.user, &object, &skipped).await?;
            compared.skipped += 1;
            continue;
        }
        for (kind, payload) in &rows {
            store::write_row_on(
                txn,
                root,
                owner,
                &memory.audience,
                None,
                &object,
                kind,
                payload,
                her,
            )
            .await?;
            match *kind {
                "memory.write" => compared.written += 1,
                "memory.retire" => compared.retired += 1,
                _ => compared.restored += 1,
            }
        }
        state::keep(txn, owner.user, &object, &digest).await?;
    }
    // Gone from the site's table: retired as the owner's taking it back.
    for (object, digest) in known {
        if !object.starts_with("memory:")
            || here.contains(object)
            || digest.starts_with("retired:")
            || digest.starts_with("skipped:")
        {
            continue;
        }
        let audience = audience_in_log(txn, owner.user, object)
            .await?
            .unwrap_or_else(|| owner.personal());
        let payload = serde_json::to_value(MemoryRetire {
            at: now,
            why: "deleted".into(),
            by: None,
        })
        .unwrap_or_default();
        store::write_row_on(
            txn,
            root,
            owner,
            &audience,
            None,
            object,
            "memory.retire",
            &payload,
            her,
        )
        .await?;
        let words = digest.split_once(':').map_or("", |(_, words)| words);
        state::keep(txn, owner.user, object, &format!("retired:{words}")).await?;
        compared.retired += 1;
    }
    Ok(compared)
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

/// A memory as its rows from another end leave it.
struct Folded {
    write: MemoryWrite,
    retired: Option<MemoryRetire>,
}

/// `rows` of one memory, in log order, with their `bodies`: none while the
/// body of its last write has not come.
fn fold(rows: &[&Row], bodies: &BTreeMap<String, Value>) -> Option<Folded> {
    let mut folded: Option<Folded> = None;
    for row in rows {
        let body = bodies.get(&row.id);
        match (row.kind.as_str(), body) {
            ("memory.write", Some(body)) => {
                folded = Some(Folded {
                    write: serde_json::from_value(body.clone()).ok()?,
                    retired: None,
                });
            }
            ("memory.write", None) => return None,
            ("memory.retire", Some(body)) => {
                if let Some(folded) = &mut folded {
                    folded.retired = serde_json::from_value(body.clone()).ok();
                }
            }
            ("memory.restore", _) => {
                if let Some(folded) = &mut folded {
                    folded.retired = None;
                }
            }
            _ => {}
        }
    }
    folded
}

/// When the other ends that wrote a memory would have it come to mind: of
/// each end, what its newest write in `rows` (in log order) says. None while
/// the body of one has not come.
fn cues_elsewhere(rows: &[&Row], bodies: &BTreeMap<String, Value>) -> Option<Vec<Vec<String>>> {
    let newest: BTreeMap<&str, &Row> = rows
        .iter()
        .filter(|row| row.origin != NODE && row.kind == "memory.write")
        .map(|row| (row.origin.as_str(), *row))
        .collect();
    newest
        .values()
        .map(|row| {
            let write: MemoryWrite = serde_json::from_value(bodies.get(&row.id)?.clone()).ok()?;
            Some(write.when)
        })
        .collect()
}

/// Whether the site keeps the memory `id` of `audience`, held as it is until
/// the transaction ends. No key of it changes, so whoever is giving it cues
/// meanwhile (`unified::keep_cues`, which holds its key) is not stopped.
async fn kept_here<C: ConnectionTrait>(
    db: &C,
    owner: &Owner,
    audience: &str,
    id: &str,
) -> Result<bool, Error> {
    let own = audience == Owner::OWN;
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS here FROM agent_memories \
             WHERE id = $1 AND user_id IS NOT DISTINCT FROM $2 AND venue = $3 FOR NO KEY UPDATE",
            [
                id.into(),
                (!own).then_some(owner.user).into(),
                if own { OWN_VENUE } else { "private" }.into(),
            ],
        ))
        .await?;
    Ok(row.is_some())
}

/// A memory the site's own words stand for, while another end wrote it too
/// and `theirs`, its newest row, came only after: when it would come to mind
/// there is put together with what the site has, for neither end's stands
/// over the other's, and the next comparison writes the two together.
/// Whether one was taken in.
async fn take_in_beside(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    object: &str,
    rows: &[Row],
    theirs: &Row,
) -> Result<bool, Error> {
    let whole: Vec<&Row> = rows.iter().filter(|row| !row.forgotten).collect();
    let id = object.trim_start_matches("memory:");
    let txn = db.begin().await?;
    let bodies = store::bodies(&txn, root, owner.user, audience, &whole).await?;
    let Some(elsewhere) = cues_elsewhere(&whole, &bodies) else {
        // Its words have not come yet: taken when they do.
        return Ok(false);
    };
    let here = kept_here(&txn, owner, audience, id).await?;
    if here {
        for when in &elsewhere {
            unified::merge_cues(&txn, id, when).await?;
        }
    }
    state::taken_beside(&txn, owner.user, object, &theirs.id).await?;
    txn.commit().await?;
    Ok(here)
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
    let took = state::took(db, owner.user).await?;
    let known = state::known(db, owner.user).await?;
    let mut taken = 0;
    for audience in [owner.personal(), Owner::OWN.to_string()] {
        let mut objects: BTreeMap<String, Vec<Row>> = BTreeMap::new();
        for row in store::rows(db, owner.user, &audience).await? {
            if row.object.starts_with("memory:") && row.kind.starts_with("memory.") {
                objects.entry(row.object.clone()).or_default().push(row);
            }
        }
        for (object, mut rows) in objects {
            myriad_persona_log::row::sort(&mut rows);
            let Some(mut newest) = rows.last() else {
                continue;
            };
            // All its rows forgotten (a forget is a row of its own, not one of
            // these): it goes, whoever wrote it and whatever was taken in of it
            // before, once, while the log still has a digest of it.
            let forgotten = rows.iter().all(|row| row.forgotten);
            if forgotten && !known.contains_key(&object) {
                continue;
            }
            if !forgotten && newest.origin == NODE {
                // What another end wrote before it may come only after.
                let live = |row: &&Row| !row.forgotten;
                let Some(theirs) = rows.iter().filter(live).rfind(|row| row.origin != NODE) else {
                    continue;
                };
                if took.get(&object) == Some(&theirs.id) {
                    continue;
                }
                let words = |row: &&Row| row.kind == "memory.write";
                let said = rows.iter().filter(live).rfind(words);
                let id = object.trim_start_matches("memory:");
                // One the site let go of does not come back with them.
                if said.is_none_or(|said| said.origin == NODE)
                    || !kept_here(db, owner, &audience, id).await?
                {
                    if take_in_beside(db, root, owner, &audience, &object, &rows, theirs).await? {
                        taken += 1;
                    }
                    continue;
                }
                // The site only retired it, or put it back, after that end
                // wrote it: those are its words, with the site's last word
                // on whether it is in use (`fold`).
                newest = theirs;
            }
            if !forgotten && took.get(&object) == Some(&newest.id) {
                continue;
            }
            let id = object.trim_start_matches("memory:");
            let txn = db.begin().await?;
            if forgotten {
                // The words it came from go with it, as when it is forgotten
                // here: the lines it quotes and her answers, the same words
                // in her chat diary and queued work (`memory::origins`).
                let took = crate::services::agent::memory::origins::forget_taken_in(
                    &txn, owner.user, OWN_VENUE, id,
                )
                .await?;
                // What rests on it goes with it, as when it is forgotten here
                // (`memory::manage`): what lines of hers that went taught her,
                // the entries naming it or those lines, and the versions of
                // her views, of what is open and of how their life stands
                // (「现在」) resting on it become stubs. In this transaction:
                // if that fails, nothing here goes and the next batch tries
                // again (the caller logs why).
                use crate::services::agent::memory::manage;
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
                state::drop_known(&txn, owner.user, &object).await?;
                // Kept as forgotten here too, so no copy elsewhere brings it
                // back (`memory::forgotten`).
                crate::services::agent::memory::forgotten::keep(
                    &txn,
                    owner.user,
                    crate::services::agent::memory::forgotten::MEMORY,
                    &[id.to_string()],
                )
                .await?;
                txn.commit().await?;
                manage::after_kept(&cascade, Some(owner.user));
                // In her log too: every line that went.
                crate::services::her_log::talk::forget_lines(db, &cascade.lines).await;
                taken += 1;
                continue;
            }
            let whole: Vec<&Row> = rows.iter().filter(|row| !row.forgotten).collect();
            let bodies = store::bodies(&txn, root, owner.user, &audience, &whole).await?;
            let Some(folded) = fold(&whole, &bodies) else {
                // Its words have not come yet: taken when they do.
                continue;
            };
            let own = audience == Owner::OWN;
            let source = match folded.write.source.as_deref() {
                Some(word) if site_source(&txn, word).await? => word.to_string(),
                _ => SYNC_SOURCE.to_string(),
            };
            let speaker = speaker_here(folded.write.speaker, own);
            // What they asked of her, that holds her back, is heard by no one,
            // here too.
            let heard_by = if own {
                json!([])
            } else if HOLDS_BACK.contains(&source.as_str()) {
                json!([NO_ONE])
            } else {
                json!([owner.user])
            };
            // Kept as it came; what goes out of it again is checked as it goes.
            let evidence = evidence_in(folded.write.evidence.clone());
            let mut memory = Memory {
                id: id.to_string(),
                audience: audience.clone(),
                kind: folded.write.kind.chars().take(16).collect(),
                text: folded.write.text.trim().to_string(),
                cues: folded.write.cues.clone(),
                speaker: speaker_of(speaker),
                source: source_out(&source),
                when: Vec::new(),
                evidence: evidence_out(evidence.clone()),
                refs: provenance::refs_of(Some(&json!(folded.write.refs))),
                happened: folded
                    .write
                    .happened
                    .clone()
                    .filter(|happened| happened.check().is_ok()),
                retired: folded.retired.as_ref().map(|retired| {
                    (
                        retired.at,
                        retired.why.chars().take(16).collect(),
                        retired
                            .by
                            .as_deref()
                            .map(|by| by.trim_start_matches("memory:").to_string()),
                    )
                }),
                written_at: folded.write.at,
            };
            let concepts: Vec<Value> = memory
                .cues
                .iter()
                .map(|cue| json!({ "name": cue, "aliases": [] }))
                .collect();
            let (invalid_at, why, by) = match &memory.retired {
                Some((ms, why, by)) => (Some(at(*ms)), Some(why.clone()), by.clone()),
                None => (None, None, None),
            };
            // A row already here keeps its own speaker and source, and the
            // path that wrote it first (`written_by`, by which a path's own
            // rows are found again): what is kept, as it comes back, is what
            // its digest is made of.
            let kept = txn.query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
                 concepts, valid_from, invalid_at, invalid_reason, superseded_by, created_at, \
                 updated_at, origin, speaker, evidence, refs, happened, written_by) \
                 VALUES ($1, $2, $3, $4, $15, $5, $6, $7, $8, $9, $10, $11, $8, $12, $13, $14, \
                 $16, $17, $18, $19) \
                 ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, content = EXCLUDED.content, \
                 concepts = EXCLUDED.concepts, invalid_at = EXCLUDED.invalid_at, \
                 invalid_reason = EXCLUDED.invalid_reason, superseded_by = EXCLUDED.superseded_by, \
                 updated_at = EXCLUDED.updated_at, \
                 evidence = COALESCE(EXCLUDED.evidence, agent_memories.evidence), \
                 refs = COALESCE(EXCLUDED.refs, agent_memories.refs), \
                 happened = COALESCE(EXCLUDED.happened, agent_memories.happened) \
                 WHERE agent_memories.user_id IS NOT DISTINCT FROM EXCLUDED.user_id \
                   AND agent_memories.venue = EXCLUDED.venue \
                 RETURNING speaker, source, evidence, refs, happened",
                [
                    id.into(),
                    // Her own are kept with no account, as `unified::own` writes them.
                    (!own).then_some(owner.user).into(),
                    memory.kind.clone().into(),
                    memory.text.clone().into(),
                    if own { OWN_VENUE } else { "private" }.into(),
                    heard_by.into(),
                    Value::from(concepts).into(),
                    at(memory.written_at).into(),
                    invalid_at.into(),
                    why.into(),
                    by.into(),
                    crate::clock::now().fixed_offset().into(),
                    newest.origin.chars().take(64).collect::<String>().into(),
                    speaker.into(),
                    source.into(),
                    evidence.into(),
                    provenance::refs_kept(&memory.refs).into(),
                    provenance::happened_kept(memory.happened.as_ref()).into(),
                    provenance::written_by::LOG.into(),
                ],
            ))
            .await?;
            // When it comes to mind, as that end's extraction gave it, put
            // together with what the site has for it: neither end's stands
            // over the other's. Its digest is of what that end wrote, so
            // when what is kept now says more (those, or why it is kept,
            // what it rests on and when it happened where that end said
            // none), the next comparison writes it and that end has it too. Never for a row under the same id
            // that is not this one (another person's, a group's).
            if let Some(kept) = kept {
                let speaker: Option<String> = kept.try_get("", "speaker")?;
                let source: Option<String> = kept.try_get("", "source")?;
                memory.speaker = speaker.as_deref().and_then(speaker_of);
                memory.source = source.as_deref().and_then(source_out);
                (memory.evidence, memory.refs, memory.happened) = beside(&kept)?;
                if folded.write.evidence.is_none() {
                    memory.evidence = None;
                }
                if folded.write.refs.is_empty() {
                    memory.refs = Vec::new();
                }
                if folded.write.happened.is_none() {
                    memory.happened = None;
                }
                let mut elsewhere = cues_elsewhere(&whole, &bodies).unwrap_or_default();
                // Its words may be the site's own, put back in use elsewhere.
                elsewhere.push(folded.write.when.clone());
                for when in &elsewhere {
                    unified::merge_cues(&txn, id, when).await?;
                }
                memory.when = myriad_merope::cues::clean(&folded.write.when);
            }
            state::taken_in(&txn, owner.user, &object, &memory.digest(), &newest.id).await?;
            txn.commit().await?;
            taken += 1;
        }
    }
    Ok(taken)
}

#[cfg(test)]
#[path = "memories_asked_tests.rs"]
mod asked_tests;

#[cfg(test)]
#[path = "memories_carried_tests.rs"]
pub(super) mod carried_tests;

#[cfg(test)]
#[path = "memories_forget_tests.rs"]
mod forget_tests;
