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
//! here.
//!
//! Neither end's word stands over the other's. What was done here and her
//! log has not been told yet (its words changed, retired, put back, deleted)
//! is not lost to a row that comes first: it stays, and the next comparison
//! writes it. Only words written elsewhere after they were changed here take
//! their place, as they would have in the log. Comparing and taking in wait
//! for each other ([`state::one_at_a_time`]), and each memory is read again
//! once it is its turn. Its vector is made here as any memory's is, when recall first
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
    /// When the site last changed it.
    changed_at: i64,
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
    memories_of(db, owner, None).await
}

/// [`memories`], or the one of them `id`.
async fn memories_of<C: ConnectionTrait>(
    db: &C,
    owner: &Owner,
    id: Option<&str>,
) -> Result<Vec<Memory>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.id, m.kind, m.content, m.venue, m.audience, m.concepts, m.invalid_at, \
             m.invalid_reason, m.superseded_by, m.created_at, m.updated_at, m.speaker, m.source, \
             m.evidence, m.refs, m.happened, c.cues AS when_for \
             FROM agent_memories m LEFT JOIN agent_memory_cues c ON c.memory_id = m.id \
             WHERE ((m.user_id = $1 AND m.venue NOT LIKE 'group:%' AND m.venue <> $2) OR m.venue = $2) \
               AND ($3::text IS NULL OR m.id = $3) \
             ORDER BY m.created_at, m.id",
            [owner.user.into(), OWN_VENUE.into(), id.into()],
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
        let updated_at: chrono::DateTime<chrono::FixedOffset> = row.try_get("", "updated_at")?;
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
            changed_at: updated_at.timestamp_millis(),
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
        let mut digest = memory.digest();
        let had = known.get(&object);
        let skipped = format!("skipped:{}", memory.words());
        if had == Some(&digest) || had == Some(&skipped) {
            continue;
        }
        // Another end's newer words are in her log and not here yet: what
        // else the site has of it does not go out as newer than they are,
        // only whether it is in use.
        let held_back = words_to_come(txn, root, owner, memory).await?;
        if held_back {
            let words = match had.and_then(|had| in_log(had)) {
                Some((_, words)) => words,
                // Never compared with the log, and not in use here: said too.
                None if memory.retired.is_some() => NEVER_COMPARED,
                None => continue,
            };
            digest = in_use(memory.retired.is_some(), words);
            if had == Some(&digest) {
                continue;
            }
        }
        // Words the log was never given (they did not check) are not known.
        let words_known = held_back
            || had.is_some_and(|had| {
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
    /// The row its words are of.
    row: String,
    write: MemoryWrite,
    retired: Option<MemoryRetire>,
}

/// `rows` of one memory, in log order, with their `bodies`: its newest words
/// that are here, in use or not as its newest rows say. None while there are
/// no words, or the body of what retired it last has not come.
fn fold(rows: &[&Row], bodies: &BTreeMap<String, Value>) -> Option<Folded> {
    let mut folded: Option<Folded> = None;
    let mut to_come = false;
    for row in rows {
        let body = bodies.get(&row.id);
        match (row.kind.as_str(), body) {
            ("memory.write", Some(body)) => {
                folded = Some(Folded {
                    row: row.id.clone(),
                    write: serde_json::from_value(body.clone()).ok()?,
                    retired: None,
                });
                to_come = false;
            }
            // Its words are still to come, or never will (some are held back
            // for good where they were written): it is in use again all the
            // same, and what comes after says whether it stays so.
            ("memory.write", None) => {
                if let Some(folded) = &mut folded {
                    folded.retired = None;
                }
                to_come = false;
            }
            ("memory.retire", body) => {
                if let Some(folded) = &mut folded {
                    folded.retired =
                        body.and_then(|body| serde_json::from_value(body.clone()).ok());
                    to_come = body.is_none();
                }
            }
            ("memory.restore", _) => {
                if let Some(folded) = &mut folded {
                    folded.retired = None;
                    to_come = false;
                }
            }
            _ => {}
        }
    }
    folded.filter(|_| !to_come)
}

/// When the other ends that wrote a memory would have it come to mind: of
/// each end, what its newest write in `rows` (in log order) says, and whether
/// the words of every one of them have come.
fn cues_elsewhere(rows: &[&Row], bodies: &BTreeMap<String, Value>) -> (Vec<Vec<String>>, bool) {
    let newest: BTreeMap<&str, &Row> = rows
        .iter()
        .filter(|row| row.origin != NODE && row.kind == "memory.write")
        .map(|row| (row.origin.as_str(), *row))
        .collect();
    let cues: Vec<Vec<String>> = newest
        .values()
        .filter_map(|row| {
            let write: MemoryWrite = serde_json::from_value(bodies.get(&row.id)?.clone()).ok()?;
            Some(write.when)
        })
        .collect();
    let whole = cues.len() == newest.len();
    (cues, whole)
}

/// What other ends wrote of one memory, as the site took it in
/// ([`state::held`]): `<their newest row>|<their newest write>|<every row of
/// theirs left, and every write forgotten>`, each a digest, so it is of one
/// length whatever their ids are. One taken in before 2026-12-20 has their newest row's id alone.
struct Theirs {
    newest: String,
    write: String,
    rows: String,
}

impl Theirs {
    /// Of `rows`, of one memory in log order: none when not one row is left,
    /// whoever wrote it.
    fn of(rows: &[Row]) -> Option<Self> {
        if rows.iter().all(|row| row.forgotten) {
            return None;
        }
        let theirs: Vec<&Row> = rows
            .iter()
            .filter(|row| !row.forgotten && row.origin != NODE)
            .collect();
        let ids: Vec<&str> = theirs.iter().map(|row| row.id.as_str()).collect();
        // Words forgotten since, whoever wrote them.
        let gone: Vec<&str> = rows
            .iter()
            .filter(|row| row.forgotten && row.kind == "memory.write")
            .map(|row| row.id.as_str())
            .collect();
        Some(Self {
            newest: theirs.last().map(|row| mark(&row.id)).unwrap_or_default(),
            write: theirs
                .iter()
                .rfind(|row| row.kind == "memory.write")
                .map(|row| mark(&row.id))
                .unwrap_or_default(),
            rows: myriad_persona_sync::digest(&json!([ids, gone])),
        })
    }

    /// The mark of them all taken in.
    fn whole(&self) -> String {
        format!("{}|{}|{}", self.newest, self.write, self.rows)
    }

    /// Whether `took` was marked with their newest row of now.
    fn newest_taken(&self, took: &str) -> bool {
        match took.split_once('|') {
            Some((newest, _)) => newest == self.newest,
            None => mark(took) == self.newest,
        }
    }

    /// The mark while the body of a write of theirs among `rows` has yet to
    /// come: what is here of them is taken in, up to their newest words whose
    /// body is (`bodies`).
    fn but_some(&self, rows: &[&Row], bodies: &BTreeMap<String, Value>) -> String {
        let here: Vec<&str> = rows
            .iter()
            .filter(|row| {
                row.origin != NODE && row.kind == "memory.write" && bodies.contains_key(&row.id)
            })
            .map(|row| row.id.as_str())
            .collect();
        let write = here.last().map(|id| mark(id)).unwrap_or_default();
        let here = myriad_persona_sync::digest(&json!([here, self.rows]));
        format!("{}|{write}|but:{here}", self.newest)
    }
}

/// A row as [`Theirs`] marks it.
fn mark(id: &str) -> String {
    myriad_persona_sync::digest(&json!(id))
}

/// Whether there may be something to take in of a memory with `rows`, whose
/// digest and mark are `had`.
fn comes(rows: &[Row], digest: Option<&String>, took: Option<&String>) -> bool {
    // All its rows forgotten (a forget is a row of its own, not one of
    // these): it goes, whoever wrote it and whatever was taken in of it
    // before, once, while the log still has a digest of it.
    if rows.iter().all(|row| row.forgotten) {
        return digest.is_some();
    }
    // Nothing of another end's is left, or there never was: only what was
    // taken in of them before is looked at again, once, and what the site has
    // of words forgotten since.
    let theirs = rows.iter().any(|row| !row.forgotten && row.origin != NODE);
    let gone = digest.is_some()
        && rows
            .iter()
            .any(|row| row.forgotten && row.kind == "memory.write");
    (theirs || gone || took.is_some())
        && Theirs::of(rows).is_some_and(|theirs| took != Some(&theirs.whole()))
}

/// The write whose words the site was last in step with her log by.
enum Base<'a> {
    Of(&'a Row),
    /// It was forgotten since: what the site still has of it is no one's word
    /// any more, and not a change made here. One of the site's own counts as
    /// this again when another row comes after that was taken in: before
    /// anything forgets a memory's row on its own, which nothing does yet,
    /// the mark has to keep that it was.
    Forgotten,
    Unknown,
}

impl Base<'_> {
    fn is(&self, row: &str) -> bool {
        matches!(self, Base::Of(base) if base.id == row)
    }
}

/// Of `rows`, of one memory in log order, the write the site's `memory` was
/// last in step with her log by: the site's own newest, or the other ends'
/// newest when it was taken in (`took`), whichever is newer. One forgotten
/// counts until that was taken in too.
fn in_step<'a>(
    rows: &'a [Row],
    took: Option<&str>,
    memory: &Memory,
    bodies: &BTreeMap<String, Value>,
) -> Base<'a> {
    let whole: Vec<&Row> = rows.iter().filter(|row| !row.forgotten).collect();
    let settled = Theirs::of(rows).is_some_and(|theirs| {
        took.is_some_and(|took| took == theirs.whole() || took == theirs.but_some(&whole, bodies))
    });
    let write = |row: &Row| row.kind == "memory.write" && !(settled && row.forgotten);
    let taken = match took.map(|took| (took, took.split('|').nth(1))) {
        Some((_, Some(taken))) => rows.iter().position(|row| mark(&row.id) == taken),
        // Their newest row alone, so one written before it may have come only
        // after: the newest that says what is here.
        Some((row, None)) => rows.iter().position(|one| one.id == row).and_then(|at| {
            let until = &rows[..=at];
            until
                .iter()
                .rposition(|row| {
                    write(row) && bodies.get(&row.id).is_some_and(|body| says(body, memory))
                })
                .or_else(|| until.iter().rposition(|row| write(row) && row.forgotten))
        }),
        None => None,
    };
    let own = rows
        .iter()
        .rposition(|row| write(row) && row.origin == NODE);
    match taken.max(own).map(|at| &rows[at]) {
        None => Base::Unknown,
        Some(row) if row.forgotten => Base::Forgotten,
        Some(row) => Base::Of(row),
    }
}

/// Whether a write's `body` says what `memory` does.
fn says(body: &Value, memory: &Memory) -> bool {
    serde_json::from_value::<MemoryWrite>(body.clone()).is_ok_and(|write| {
        write.text.trim() == memory.text
            && write.kind.chars().take(16).collect::<String>() == memory.kind
    })
}

/// What a digest says her log has: whether the memory is retired, and the
/// digest of its words. None when the log was never given it.
fn in_log(digest: &str) -> Option<(bool, &str)> {
    match digest.split_once(':')? {
        ("memory", words) => Some((false, words)),
        ("retired", words) => Some((true, words)),
        _ => None,
    }
}

/// The digest of a memory with the words `words` ([`in_log`]).
fn in_use(retired: bool, words: &str) -> String {
    format!("{}:{words}", if retired { "retired" } else { "memory" })
}

/// When a row was written, by its clock.
fn written_ms(row: &Row) -> i64 {
    i64::try_from(row.hlc.wall_ms).unwrap_or(i64::MAX)
}

/// Whether `memory`, as the site has it, has words of the site's own her log
/// was not given: its text or kind is not that of the write it was last in
/// step with (`base`), or when that is not known, of any in `bodies`. Of one
/// forgotten since nothing can be told, and what may be its words is not
/// taken for the site's own.
fn changed_here(memory: &Memory, base: &Base, bodies: &BTreeMap<String, Value>) -> bool {
    match base {
        Base::Forgotten => return false,
        Base::Of(row) => {
            if let Some(body) = bodies.get(&row.id) {
                return !says(body, memory);
            }
        }
        Base::Unknown => {}
    }
    !bodies.values().any(|body| says(body, memory))
}

/// The words of a digest when the log was told a memory is not in use, and
/// never compared with what the site has of its words.
const NEVER_COMPARED: &str = "-";

/// Whether the words of the site's own that `memory` has ([`changed_here`])
/// are newer than those `row` wrote. Of one never compared with her log
/// (`had`, its digest) and retired here, or since put back, when it was last
/// changed says when that was, not when its words were written: they are not
/// taken for newer.
fn newer_here(
    memory: &Memory,
    had: Option<&str>,
    base: &Base,
    bodies: &BTreeMap<String, Value>,
    row: &Row,
) -> bool {
    let never = match had {
        None => memory.retired.is_some(),
        Some(had) => in_log(had).is_some_and(|(_, words)| words == NEVER_COMPARED),
    };
    !never && changed_here(memory, base, bodies) && memory.changed_at > written_ms(row)
}

/// Whether another end's words for `memory` are in her log, newer than what
/// the site has, and not taken in yet (their body is still to come, or they
/// came this moment). Not when its words were changed here after that. Also
/// when the words the site has of it were forgotten in her log since: they
/// are not written there again.
async fn words_to_come(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    memory: &Memory,
) -> Result<bool, Error> {
    let object = memory.object();
    let rows = rows_of(txn, owner, &memory.audience, &object).await?;
    let theirs = |row: &&Row| !row.forgotten && row.kind == "memory.write" && row.origin != NODE;
    let newest = rows.iter().rfind(theirs);
    let left = rows.iter().any(|row| !row.forgotten);
    if newest.is_none() && !(left && rows.iter().any(|row| row.forgotten)) {
        return Ok(false);
    }
    let (had, took) = state::held(txn, owner.user, &object).await?;
    let whole: Vec<&Row> = rows.iter().filter(|row| !row.forgotten).collect();
    let bodies = store::bodies(txn, root, owner.user, &memory.audience, &whole).await?;
    let base = in_step(&rows, took.as_deref(), memory, &bodies);
    if matches!(base, Base::Forgotten) {
        // What the site has may be the words that were forgotten.
        return Ok(true);
    }
    let Some(newest) = newest else {
        return Ok(false);
    };
    if let Base::Of(base) = base
        && (&base.hlc, &base.id) >= (&newest.hlc, &newest.id)
    {
        return Ok(false);
    }
    Ok(!newer_here(memory, had.as_deref(), &base, &bodies, newest))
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
            if comes(&rows, known.get(&object), took.get(&object))
                && take_in_one(db, root, owner, &audience, &object).await?
            {
                taken += 1;
            }
        }
    }
    Ok(taken)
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
    let id = object.trim_start_matches("memory:");
    let txn = db.begin().await?;
    state::one_at_a_time(&txn, owner.user).await?;
    let rows = rows_of(&txn, owner, audience, object).await?;
    let (had, took) = state::held(&txn, owner.user, object).await?;
    if !comes(&rows, had.as_ref(), took.as_ref()) {
        return Ok(false);
    }
    let Some(theirs) = Theirs::of(&rows) else {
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
        state::drop_known(&txn, owner.user, object).await?;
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
        return Ok(true);
    };
    let whole: Vec<&Row> = rows.iter().filter(|row| !row.forgotten).collect();
    let said = had.as_deref().and_then(in_log);
    let kept = kept_here(&txn, owner, audience, id).await?;
    let again = took
        .as_deref()
        .is_some_and(|took| theirs.newest_taken(took));
    if !kept
        && (again
            || matches!(said, Some((false, _)))
            || whole.last().is_some_and(|row| row.origin == NODE))
    {
        // Deleted here, whether her log was told it or not: it does not come
        // back with what was written before that.
        state::taken_beside(&txn, owner.user, object, &theirs.whole()).await?;
        txn.commit().await?;
        return Ok(false);
    }
    let bodies = store::bodies(&txn, root, owner.user, audience, &whole).await?;
    let Some(folded) = fold(&whole, &bodies) else {
        // Its words, or what retired it, have not come yet: taken when they do.
        return Ok(false);
    };
    let (mut elsewhere, all_here) = cues_elsewhere(&whole, &bodies);
    let mark = if all_here {
        theirs.whole()
    } else {
        theirs.but_some(&whole, &bodies)
    };
    if took.as_deref() == Some(&mark) {
        return Ok(false);
    }
    if !kept
        && said.is_some()
        && whole
            .iter()
            .rfind(|row| row.kind == "memory.write")
            .is_some_and(|row| row.id != folded.row)
    {
        // Deleted here, and written again there with words that have not
        // come: those before them are not brought back in their place.
        return Ok(false);
    }
    if !kept && said.is_some() && folded.retired.is_some() {
        // Deleted here, and written again there only as retired: nothing of
        // it is in use anywhere.
        state::taken_beside(&txn, owner.user, object, &mark).await?;
        txn.commit().await?;
        return Ok(false);
    }
    let here = if kept {
        memories_of(&txn, owner, Some(id)).await?.pop()
    } else {
        None
    };
    // The words here stay when her log has no newer ones: those it has the
    // site was in step with already, or they were changed here after that.
    let base = here.as_ref().map_or(Base::Unknown, |here| {
        in_step(&rows, took.as_deref(), here, &bodies)
    });
    let in_step = base.is(&folded.row);
    let stands = here.as_ref().filter(|here| {
        let written = whole.iter().find(|row| row.id == folded.row);
        in_step || written.is_some_and(|row| newer_here(here, had.as_deref(), &base, &bodies, row))
    });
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
        audience: audience.to_string(),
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
        changed_at: 0,
    };
    // Retired or put back here, and her log not told yet: that stands, and
    // the next comparison writes it. Its digest is of what the log has. One
    // the log has nothing of from here is taken as it comes, unless it is
    // retired here.
    let unsaid = here.as_ref().is_some_and(|here| {
        here.retired.is_some() != said.is_some_and(|(retired, _)| retired)
            && (said.is_some() || here.retired.is_some())
    });
    let retired = match &here {
        Some(here) if unsaid => &here.retired,
        _ => &memory.retired,
    };
    let (invalid_at, why, by) = match retired.clone() {
        Some((ms, why, by)) => (Some(at(ms)), Some(why), by),
        None => (None, None, None),
    };
    if let Some(here) = stands {
        if !unsaid {
            txn.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE agent_memories SET invalid_at = $2, invalid_reason = $3, \
                 superseded_by = $4 WHERE id = $1",
                [id.into(), invalid_at.into(), why.into(), by.into()],
            ))
            .await?;
        }
        for when in &elsewhere {
            unified::merge_cues(&txn, id, when).await?;
        }
        memory.speaker = here.speaker;
        memory.source = here.source.clone();
        memory.when = myriad_merope::cues::clean(&folded.write.when);
        let words = match said {
            Some((_, words)) if in_step => words.to_string(),
            _ => memory.words(),
        };
        let digest = in_use(memory.retired.is_some(), &words);
        state::taken_in(&txn, owner.user, object, &digest, &mark).await?;
        txn.commit().await?;
        // While their words are still to come, only whether it is in use may
        // have been.
        return Ok(all_here || (!unsaid && here.retired.is_some() != memory.retired.is_some()));
    }
    let concepts: Vec<Value> = memory
        .cues
        .iter()
        .map(|cue| json!({ "name": cue, "aliases": [] }))
        .collect();
    let origin = whole
        .iter()
        .rfind(|row| row.origin != NODE)
        .map_or(NODE, |row| row.origin.as_str());
    // What else came with words forgotten since goes with them.
    let forgot = matches!(base, Base::Forgotten);
    // A row already here keeps its own speaker and source, and the
    // path that wrote it first (`written_by`, by which a path's own
    // rows are found again): what is kept, as it comes back, is what
    // its digest is made of.
    let kept = txn
        .query_one_raw(Statement::from_sql_and_values(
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
         evidence = CASE WHEN $20 THEN EXCLUDED.evidence \
           ELSE COALESCE(EXCLUDED.evidence, agent_memories.evidence) END, \
         refs = CASE WHEN $20 THEN EXCLUDED.refs \
           ELSE COALESCE(EXCLUDED.refs, agent_memories.refs) END, \
         happened = CASE WHEN $20 THEN EXCLUDED.happened \
           ELSE COALESCE(EXCLUDED.happened, agent_memories.happened) END \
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
                origin.chars().take(64).collect::<String>().into(),
                speaker.into(),
                source.into(),
                evidence.into(),
                provenance::refs_kept(&memory.refs).into(),
                provenance::happened_kept(memory.happened.as_ref()).into(),
                provenance::written_by::LOG.into(),
                forgot.into(),
            ],
        ))
        .await?;
    // When it comes to mind, as that end's extraction gave it, put
    // together with what the site has for it: neither end's stands
    // over the other's. Its digest is of what that end wrote, so
    // when what is kept now says more (those, or why it is kept,
    // what it rests on and when it happened where that end said
    // none), the next comparison writes it and that end has it too. Never
    // for a row under the same id that is not this one (another person's, a
    // group's).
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
        if forgot {
            for table in ["agent_memory_cues", "agent_memory_embeddings"] {
                txn.execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    format!("DELETE FROM {table} WHERE memory_id = $1"),
                    [id.into()],
                ))
                .await?;
            }
        }
        // Its words may be the site's own, put back in use elsewhere.
        elsewhere.push(folded.write.when.clone());
        for when in &elsewhere {
            unified::merge_cues(&txn, id, when).await?;
        }
        memory.when = myriad_merope::cues::clean(&folded.write.when);
    }
    state::taken_in(&txn, owner.user, object, &memory.digest(), &mark).await?;
    txn.commit().await?;
    Ok(true)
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
