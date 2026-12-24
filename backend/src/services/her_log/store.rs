//! Her log as the server keeps it: one append-only log per account and
//! audience, in `agent_log_rows`, with payloads sealed beside it, the
//! audience's ledger, and the nodes known to be someone else's in hers.
//!
//! The rules are the core's and only theirs: a batch from another side goes
//! through `myriad_nodes::wire::take` (the log's `admit` with the server as
//! the side that holds it, then each body's checks; a clock too far ahead
//! refuses it whole), then `merge` with the part of this log it touches;
//! what the merge adds is written, what it turns into stubs loses its
//! payload, and when the ledger grew, `log.reach` says which other rows it
//! takes away now (a retract's list, a merge's or a split's names). What a
//! side lacks, and which bodies go with those rows, is
//! `myriad_nodes::wire::send` for that side (`myriad_persona_log::holder`:
//! a partner's computer never gets a group's rows or anyone else's private
//! talk; a core older than ABI 2 gets nothing while a row it would refuse
//! is to go), which sends every forget and retract first. Nothing here
//! decides a row's shape, how two logs meet, or which body may travel.
//!
//! Every table is keyed by the account ([`Owner::user`]): node ids are
//! unique only per account and audience, so one account's rows, ledger and
//! keys are never read for another's. The server's side of an account goes
//! by its partner id ([`Owner::partner`]), and so does every side it
//! exchanges rows with (`partner::exchange`, in the core).
//!
//! The server keeps shared rows only (a local row never leaves its side),
//! so every row has its place in its audience: `(audience, origin, dseq)`.
//! A body it keeps is the canonical bytes the wire checked, so every side
//! that holds it holds the same bytes. The server is never a home of a
//! node taken back from sync: it takes no home page and writes no
//! `retract.home`, so every retract is a forget here.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::time::Instant;

use myriad_nodes::wire::{self, Batch, SendInput, TakeInput, Withheld};
use myriad_persona_log::{
    Entry, Holder, Holdings, MergeInput, Row, Vector,
    forget::{self, Kind, ReachInput},
    kinds::Rule,
    merge,
    row::{Audience, Author, LOG_VERSION, Replicate},
    vector,
};
use myriad_persona_sync::{Rev, canonical::canonical_bytes};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, QueryResult,
    Statement, TransactionTrait,
};
use serde::Serialize;
use serde_json::Value;

use super::{Error, NODE, Owner, keys};

pub(super) fn rows_of(results: Vec<QueryResult>) -> Result<Vec<Row>, Error> {
    results
        .into_iter()
        .map(|result| {
            let envelope: serde_json::Value = result.try_get("", "envelope")?;
            serde_json::from_value(envelope)
                .map_err(|_| Error::Refused("a kept row does not read as a row".into()))
        })
        .collect()
}

#[cfg(test)]
thread_local! {
    /// How often an audience's rows were read whole, in a test.
    pub(super) static READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The rows are read for every log.vector, as before a side that lacks
    /// none was told from its count, in a test.
    pub(super) static READ_ALWAYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Every row of `user`'s `audience`.
pub async fn rows<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<Vec<Row>, Error> {
    #[cfg(test)]
    READS.with(|reads| reads.set(reads.get() + 1));
    rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT envelope FROM agent_log_rows WHERE user_id = $1 AND audience = $2",
            [user.into(), audience.into()],
        ))
        .await?,
    )
}

/// Every row of one object in `user`'s `audience`.
pub(super) async fn rows_of_object<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    object: &str,
) -> Result<Vec<Row>, Error> {
    rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT envelope FROM agent_log_rows \
             WHERE user_id = $1 AND audience = $2 AND object = $3",
            [user.into(), audience.into(), object.into()],
        ))
        .await?,
    )
}

/// Which rows of `user`'s memories in `audience` have their body here, by row
/// id: none is opened.
pub(super) async fn memories_bodied<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<HashSet<String>, Error> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT p.row_id FROM agent_log_payloads p \
         JOIN agent_log_rows r ON r.user_id = p.user_id AND r.id = p.row_id \
         WHERE r.user_id = $1 AND r.audience = $2 AND r.object LIKE 'memory:%'",
        [user.into(), audience.into()],
    ))
    .await?
    .iter()
    .map(|row| Ok(row.try_get("", "row_id")?))
    .collect()
}

/// Every audience `user`'s log holds a row of, sorted.
pub async fn audiences<C: ConnectionTrait>(db: &C, user: i32) -> Result<Vec<String>, Error> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT DISTINCT audience FROM agent_log_rows WHERE user_id = $1 ORDER BY audience",
        [user.into()],
    ))
    .await?
    .into_iter()
    .map(|row| Ok(row.try_get("", "audience")?))
    .collect()
}

/// What the server holds of `user`'s `audience`: what `vector::holdings` says
/// of its rows, counted by the database from their places alone (an index
/// holds them), so none of them is read.
pub async fn holdings<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<Holdings, Error> {
    // A place is held once, so the nth of an origin's, in order, is n while
    // every one before it is held, and past it after the first gap.
    let mut held = Holdings {
        vector: Vector::new(),
        beyond: BTreeMap::new(),
    };
    for row in db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT origin, \
                    max(dseq) FILTER (WHERE dseq = n) AS through, \
                    array_agg(dseq ORDER BY dseq) FILTER (WHERE dseq > n) AS past \
             FROM (SELECT origin, dseq, \
                          row_number() OVER (PARTITION BY origin ORDER BY dseq) AS n \
                   FROM agent_log_rows \
                   WHERE user_id = $1 AND audience = $2 AND dseq > 0) AS places \
             GROUP BY origin",
            [user.into(), audience.into()],
        ))
        .await?
    {
        let origin: String = row.try_get("", "origin")?;
        let place = |n: i64| u64::try_from(n).unwrap_or_default();
        if let Some(through) = row.try_get::<Option<i64>>("", "through")? {
            held.vector.insert(origin.clone(), place(through));
        }
        if let Some(past) = row.try_get::<Option<Vec<i64>>>("", "past")? {
            held.beyond
                .insert(origin, past.into_iter().map(place).collect());
        }
    }
    Ok(held)
}

/// Whether a side holding `theirs` lacks nothing `held` counts: then
/// `vector::answer` gives it no row, and there is nothing of the rows to
/// read for it. Its rows are those past its count, by origin.
pub fn lacks_none(held: &Holdings, theirs: &Vector) -> bool {
    let last = |origin: &String| {
        (held.beyond.get(origin))
            .and_then(|past| past.last())
            .or_else(|| held.vector.get(origin))
            .copied()
            .unwrap_or_default()
    };
    (held.vector.keys())
        .chain(held.beyond.keys())
        .all(|origin| last(origin) <= theirs.get(origin).copied().unwrap_or_default())
}

/// The ledger of `user`'s `audience`, as the core gave it.
pub async fn ledger<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<Vec<Entry>, Error> {
    let Some(row) = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT entries FROM agent_log_ledgers WHERE user_id = $1 AND audience = $2",
            [user.into(), audience.into()],
        ))
        .await?
    else {
        return Ok(Vec::new());
    };
    let entries: Value = row.try_get("", "entries")?;
    serde_json::from_value(entries)
        .map_err(|_| Error::Refused("a kept ledger does not read as a ledger".into()))
}

async fn store_ledger<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    entries: &[Entry],
) -> Result<(), Error> {
    let entries = serde_json::to_value(entries)
        .map_err(|_| Error::Refused("a ledger does not write".into()))?;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_log_ledgers (user_id, audience, entries, updated_at) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (user_id, audience) DO UPDATE \
         SET entries = EXCLUDED.entries, updated_at = EXCLUDED.updated_at",
        [
            user.into(),
            audience.into(),
            entries.into(),
            crate::clock::now().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// The nodes of `user`'s `audience` known to be a person's or a group's in
/// her own (`nodes.wire_take` `elsewhere`, kept), sorted.
pub async fn elsewhere<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<Vec<String>, Error> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT node FROM agent_log_elsewhere WHERE user_id = $1 AND audience = $2 ORDER BY node",
        [user.into(), audience.into()],
    ))
    .await?
    .into_iter()
    .map(|row| Ok(row.try_get("", "node")?))
    .collect()
}

/// The audience of each of `objects` that `user`'s log holds rows of, in
/// any of its audiences: an object never changes audience within one
/// partner's audiences. Another account's rows are another partner's, and
/// their node ids say nothing about this one's.
async fn known<C: ConnectionTrait>(
    db: &C,
    user: i32,
    objects: &[String],
) -> Result<BTreeMap<String, String>, Error> {
    if objects.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut known = BTreeMap::new();
    for row in db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT DISTINCT object, audience FROM agent_log_rows \
             WHERE user_id = $1 AND object = ANY($2)",
            [user.into(), objects.to_vec().into()],
        ))
        .await?
    {
        known.insert(row.try_get("", "object")?, row.try_get("", "audience")?);
    }
    Ok(known)
}

/// For each of `origins`, the highest epoch of its her rows held in
/// `user`'s `audience`: a lower one arriving from it is refused
/// (`epoch_back`).
async fn epochs<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    origins: &[String],
) -> Result<BTreeMap<String, u64>, Error> {
    if origins.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut held = BTreeMap::new();
    for row in db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT origin, MAX((envelope->>'epoch')::BIGINT) AS epoch FROM agent_log_rows \
             WHERE user_id = $1 AND audience = $2 AND origin = ANY($3) \
               AND envelope->>'epoch' IS NOT NULL \
             GROUP BY origin",
            [user.into(), audience.into(), origins.to_vec().into()],
        ))
        .await?
    {
        let epoch: i64 = row.try_get("", "epoch")?;
        held.insert(row.try_get("", "origin")?, epoch as u64);
    }
    Ok(held)
}

/// The part of `user`'s `audience` a merge of `incoming` needs: rows
/// sharing an id or a place with it, and every row a forget or a retract
/// in it names. What a ledger entry reaches beyond those (a retract's
/// list, a node's other names) is taken away after, by `log.reach`.
async fn related<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    incoming: &[Row],
) -> Result<Vec<Row>, Error> {
    let ids: Vec<String> = incoming.iter().map(|row| row.id.clone()).collect();
    let origins: Vec<String> = incoming.iter().map(|row| row.origin.clone()).collect();
    let dseqs: Vec<i64> = incoming
        .iter()
        .filter_map(|row| row.dseq)
        .map(|dseq| dseq as i64)
        .collect();
    let mut objects = Vec::new();
    let mut subjects = Vec::new();
    for row in incoming
        .iter()
        .filter(|row| matches!(row.rule(), Rule::Forget | Rule::Retract))
    {
        match row
            .object
            .strip_prefix(myriad_persona_log::kinds::SUBJECT)
            .and_then(|rest| rest.strip_prefix(':'))
        {
            Some(subject) => subjects.push(subject.to_string()),
            None => objects.push(row.object.clone()),
        }
    }
    // A superset is fine: rows the batch does not touch merge as themselves.
    rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT envelope FROM agent_log_rows WHERE user_id = $1 AND (id = ANY($2) \
             OR (audience = $3 AND ((origin = ANY($4) AND dseq = ANY($5)) \
                 OR object = ANY($6) OR subject = ANY($7))))",
            [
                user.into(),
                ids.into(),
                audience.into(),
                origins.into(),
                dseqs.into(),
                objects.into(),
                subjects.into(),
            ],
        ))
        .await?,
    )
}

/// Merges of one account's audience happen one at a time.
async fn lock<C: ConnectionTrait>(db: &C, user: i32, audience: &str) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT pg_advisory_xact_lock(hashtextextended('myriad-her-log:' || $1 || ':' || $2, 0))",
        [user.to_string().into(), audience.into()],
    ))
    .await?;
    Ok(())
}

/// `user`'s `audience` locked, as a writer of it locks it, for one that
/// takes the server's clock (`agent_log_clock`) before its count: the clock
/// is taken after the audiences, never before one (her nodes,
/// `memory_nodes::write`).
pub(crate) async fn lock_audience<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<(), Error> {
    lock(db, user, audience).await
}

/// Her own audience and the owner's talk with her, both locked, by name
/// (`own:` first), before any row of either and before the server's clock:
/// what compares her records and her memories with her log, and what has her
/// forget, write in both, and each holds what the other waits for
/// (`persona_sync::lease::order`).
pub(crate) async fn lock_hers<C: ConnectionTrait>(db: &C, owner: &Owner) -> Result<(), Error> {
    let audiences: BTreeSet<String> = [Owner::OWN.to_string(), owner.personal()].into();
    for audience in &audiences {
        lock(db, owner.user, audience).await?;
    }
    Ok(())
}

/// One row not taken, and why: an admit reason (`envelope`, `local`,
/// `audience_changed`, `not_a_member`, `not_held`), `another_audience`
/// when it is not in the batch's audience, or a clash (`same_id_differs`,
/// `same_place`). A row refused for good is listed too, though its place
/// is kept ([`Taken::placed`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotTaken {
    pub id: String,
    pub reason: String,
}

/// What a batch did to the log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Taken {
    /// Rows that were new here.
    pub added: Vec<String>,
    /// Rows already here that are stubs now.
    pub stubbed: Vec<String>,
    /// Stubs here that a whole row filled (only a row moved to the
    /// partner's id does, on the server: it is never a home).
    pub filled: Vec<String>,
    /// Stubs held back under `local-owner` that took the envelope of the
    /// same row moved to the partner's id, still stubs (it came as one, or
    /// the ledger takes it away here).
    pub relabelled: Vec<String>,
    pub duplicates: u64,
    pub not_taken: Vec<NotTaken>,
    /// Of those, the rows refused for good (`log.admit`'s `placed`: a kind
    /// this core does not read, an object in another audience), kept as
    /// their place (`log.refused`), so their side's count goes on past them
    /// and they are not asked for again.
    pub placed: Vec<String>,
    /// Rows taken (or asked for again) without their body, and why
    /// (`myriad_nodes::wire::Why`).
    pub withheld: Vec<Withheld>,
    /// Of those, the rows whose body may yet come: to ask the sender for
    /// again, at most once per link session (`log.vector` `ask`).
    pub ask: Vec<String>,
    /// Nodes this batch showed to be a person's or a group's in her own
    /// audience: kept, and no body of theirs is kept or sent from now on.
    pub elsewhere: Vec<String>,
    /// Rows already here whose body came now (asked for again, or a stub
    /// filled): what waited for it may be taken in.
    #[serde(skip)]
    pub bodied: usize,
}

fn reason_name(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// Takes `batch` from `from` (a device id, `file`, or [`NODE`] for the
/// server's own rows) into `owner`'s log, as the server of that account
/// ([`Owner::server`]), at the server's time `now`. The other side goes by
/// the account's partner id: the site gives every device of the account
/// that id, and a device still on another refuses to sync in its own core.
/// `asked` is what the server asked `from` for again this link session:
/// those rows, when they come back, give only their body.
pub async fn take(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    from: &str,
    batch: Batch,
    asked: &BTreeSet<String>,
    now: i64,
) -> Result<Taken, Error> {
    let txn = db.begin().await?;
    let taken = take_in(&txn, root, owner, from, batch, asked, now).await?;
    txn.commit().await?;
    Ok(taken)
}

/// The rows of `user`'s `audience` among `ids` the server holds, as it
/// holds them.
async fn held<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    ids: Vec<String>,
) -> Result<Vec<Row>, Error> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT envelope FROM agent_log_rows \
             WHERE user_id = $1 AND audience = $2 AND id = ANY($3)",
            [user.into(), audience.into(), ids.into()],
        ))
        .await?,
    )
}

/// Seals `data` as the payload of `user`'s `row`, unless it has one already.
async fn keep_payload<C: ConnectionTrait>(
    txn: &C,
    root: &dyn keys::Root,
    user: i32,
    row: &Row,
    data: &[u8],
) -> Result<(), Error> {
    let sealed = keys::seal_payload(
        txn,
        root,
        user,
        &row.audience,
        &row.object,
        row.subject.as_deref(),
        &row.id,
        data,
    )
    .await?;
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_log_payloads (user_id, row_id, sealed, created_at) \
         VALUES ($1, $2, $3, $4) ON CONFLICT (user_id, row_id) DO NOTHING",
        [
            user.into(),
            row.id.clone().into(),
            sealed.into(),
            crate::clock::now().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Makes `row` (as it stands now: a stub, or whole again) what `user`'s
/// log holds of it, its lookup columns too: a stub filled by a row moved to
/// the partner's id names that id where it named `local-owner`. A stub
/// loses its payload.
pub(super) async fn restate<C: ConnectionTrait>(
    txn: &C,
    user: i32,
    row: &Row,
) -> Result<(), Error> {
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_log_rows \
         SET envelope = $3, forgotten = $4, audience = $5, object = $6, subject = $7, kind = $8 \
         WHERE user_id = $1 AND id = $2",
        [
            user.into(),
            row.id.clone().into(),
            row.to_value().into(),
            row.forgotten.into(),
            row.audience.clone().into(),
            row.object.clone().into(),
            row.subject.clone().into(),
            row.kind.clone().into(),
        ],
    ))
    .await?;
    if row.forgotten {
        txn.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_log_payloads WHERE user_id = $1 AND row_id = $2",
            [user.into(), row.id.clone().into()],
        ))
        .await?;
    }
    Ok(())
}

/// [`take`] inside the caller's transaction.
async fn take_in<C: ConnectionTrait>(
    txn: &C,
    root: &dyn keys::Root,
    owner: &Owner,
    from: &str,
    batch: Batch,
    asked: &BTreeSet<String>,
    now: i64,
) -> Result<Taken, Error> {
    let user = owner.user;
    // A page's more (`log.pages`) is the link's, read where the batch came.
    let Batch {
        audience,
        rows: incoming,
        payloads,
        mut withheld,
        more: _,
    } = batch;
    let audience = audience.as_str();
    Audience::parse(audience)?;
    lock(txn, user, audience).await?;
    let mut taken = Taken::default();
    let (incoming, astray): (Vec<Row>, Vec<Row>) = incoming
        .into_iter()
        .partition(|row| row.audience == audience);
    taken
        .not_taken
        .extend(astray.into_iter().map(|row| NotTaken {
            id: row.id,
            reason: "another_audience".into(),
        }));
    let ids: BTreeSet<&str> = incoming.iter().map(|row| row.id.as_str()).collect();
    withheld.retain(|one| ids.contains(one.id.as_str()));
    let again: Vec<String> = ids
        .iter()
        .filter(|id| asked.contains(**id))
        .map(|id| id.to_string())
        .collect();
    let objects: Vec<String> = incoming.iter().map(|row| row.object.clone()).collect();
    let origins: Vec<String> = incoming
        .iter()
        .map(|row| row.origin.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let before = ledger(txn, user, audience).await?;
    let again = held(txn, user, audience, again).await?;
    let wired = wire::take(TakeInput {
        batch: Batch {
            audience: audience.to_string(),
            rows: incoming,
            payloads,
            withheld,
            more: None,
        },
        holder: owner.server(),
        peer: owner.partner.clone(),
        now,
        known: known(txn, user, &objects).await?,
        // Who is in a group is not known here yet: not checked.
        members: BTreeMap::new(),
        ledger: Some(before.clone()),
        epochs: BTreeMap::from([(
            audience.to_string(),
            epochs(txn, user, audience, &origins).await?,
        )]),
        held: again.clone(),
        elsewhere: elsewhere(txn, user, audience).await?,
        // The person and group keys the server knows are not listed yet:
        // a sender's word that it kept a node's body back as a person's or
        // a group's holds only for a key in the batch's bodies or the
        // partner, so no ordinary node's body is taken away by it.
        people: Vec::new(),
    })?;
    let admitted = wired.admitted;
    if let Some(ahead) = admitted.clock_ahead {
        return Err(Error::ClockAhead {
            ahead_ms: ahead.ahead_ms,
            server_time: now,
        });
    }
    taken
        .not_taken
        .extend(admitted.refused.iter().map(|refusal| NotTaken {
            id: refusal.id.clone(),
            reason: reason_name(refusal.reason),
        }));
    taken.placed = admitted
        .refused
        .iter()
        .filter(|refusal| refusal.placed)
        .map(|refusal| refusal.id.clone())
        .collect();
    let accepted: BTreeSet<String> = admitted.accepted.iter().map(|row| row.id.clone()).collect();
    let related_rows = related(txn, user, audience, &admitted.accepted).await?;
    let merged = merge(MergeInput {
        log: related_rows,
        incoming: admitted.accepted,
        ledger: admitted.ledger.clone(),
        holder: Some(owner.server()),
    })?;
    taken
        .not_taken
        .extend(merged.conflicts.iter().map(|conflict| NotTaken {
            id: conflict.id.clone(),
            reason: reason_name(conflict.clash),
        }));
    let by_id: BTreeMap<&str, &Row> = merged
        .log
        .iter()
        .map(|row| (row.id.as_str(), row))
        .collect();
    let body = |row: &Row| {
        wired
            .bodies
            .get(&row.id)
            .filter(|_| row.payload.is_some() && !row.forgotten)
            .map(canonical_bytes)
    };
    let mut newest: Option<&Rev> = None;
    for id in &merged.added {
        let row = by_id[id.as_str()];
        insert(txn, user, row, from).await?;
        newest = newest.max(Some(&row.hlc));
        if let Some(data) = body(row) {
            keep_payload(txn, root, user, row, &data).await?;
        }
    }
    // A row asked for again comes back as the server holds it: only its
    // body is new.
    for row in again.iter().filter(|row| !accepted.contains(&row.id)) {
        if let Some(data) = body(row) {
            taken.bodied += 1;
            keep_payload(txn, root, user, row, &data).await?;
        }
    }
    for id in &merged.filled {
        let row = by_id[id.as_str()];
        restate(txn, user, row).await?;
        if let Some(data) = body(row) {
            taken.bodied += 1;
            keep_payload(txn, root, user, row, &data).await?;
        }
    }
    // Still stubs, under the moved envelope: no payload either way.
    for id in &merged.relabelled {
        restate(txn, user, by_id[id.as_str()]).await?;
    }
    let mut stubbed: BTreeSet<String> = BTreeSet::new();
    for id in &merged.stubbed {
        restate(txn, user, by_id[id.as_str()]).await?;
        stubbed.insert(id.clone());
    }
    stubbed.extend(apply_ledger(txn, user, audience, &before, &admitted.ledger).await?);
    let mut learnt = wired.elsewhere.clone();
    learnt.sort();
    learnt.dedup();
    if !learnt.is_empty() {
        for node in &learnt {
            txn.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO agent_log_elsewhere (user_id, audience, node, recorded_at) \
                 VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                [
                    user.into(),
                    audience.into(),
                    node.clone().into(),
                    crate::clock::now().into(),
                ],
            ))
            .await?;
        }
        // Any body of theirs kept before goes.
        txn.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_log_payloads p USING agent_log_rows r \
             WHERE p.user_id = r.user_id AND p.row_id = r.id \
               AND r.user_id = $1 AND r.audience = $2 AND r.object = ANY($3)",
            [user.into(), audience.into(), learnt.clone().into()],
        ))
        .await?;
    }
    if let Some(seen) = newest {
        observe(txn, seen).await?;
    }
    taken.added = merged.added;
    taken.stubbed = stubbed.into_iter().collect();
    taken.filled = merged.filled;
    taken.relabelled = merged.relabelled;
    taken.duplicates = merged.duplicates;
    taken.withheld = wired.withheld;
    taken.ask = wired.ask;
    taken.elsewhere = learnt;
    Ok(taken)
}

/// Keeps `after`, `user`'s ledger of `audience` once it grew from `before`,
/// and does what it takes away now: `log.reach` over the audience's whole
/// rows (beyond what a merge saw: a retract's list, a node's other names)
/// makes those stubs, and a forgotten object's key goes, and so does a
/// node's taken back from sync (the server is never its home). The rows it
/// made stubs, sorted.
async fn apply_ledger<C: ConnectionTrait>(
    txn: &C,
    user: i32,
    audience: &str,
    before: &[Entry],
    after: &[Entry],
) -> Result<Vec<String>, Error> {
    let grew: Vec<&Entry> = after
        .iter()
        .filter(|entry| !before.contains(entry))
        .collect();
    if grew.is_empty() && after.len() == before.len() {
        return Ok(Vec::new());
    }
    store_ledger(txn, user, audience, after).await?;
    let whole: Vec<Row> = rows(txn, user, audience)
        .await?
        .into_iter()
        .filter(|row| !row.forgotten)
        .collect();
    let reached = forget::reach(ReachInput {
        rows: whole.clone(),
        ledger: after.to_vec(),
    })?;
    let reached: BTreeSet<String> = reached.stubbed.into_iter().collect();
    let mut stubbed = Vec::new();
    for row in whole.iter().filter(|row| reached.contains(&row.id)) {
        restate(txn, user, &row.stub()).await?;
        stubbed.push(row.id.clone());
    }
    for entry in grew
        .iter()
        .filter(|entry| matches!(entry.kind, Kind::Forget | Kind::Retract))
    {
        keys::forget(txn, user, &entry.audience, &entry.target).await?;
    }
    stubbed.sort();
    Ok(stubbed)
}

async fn insert<C: ConnectionTrait>(db: &C, user: i32, row: &Row, from: &str) -> Result<(), Error> {
    let dseq = row
        .dseq
        .filter(|_| row.replicate == Replicate::Shared)
        .ok_or_else(|| Error::Refused("the server keeps shared rows only".into()))?;
    let dseq = i64::try_from(dseq)
        .map_err(|_| Error::Refused("a count past what a place is kept by".into()))?;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_log_rows (user_id, id, audience, origin, dseq, hlc, object, subject, \
         kind, forgotten, envelope, received_from, received_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
        [
            user.into(),
            row.id.clone().into(),
            row.audience.clone().into(),
            row.origin.clone().into(),
            dseq.into(),
            row.hlc.to_string().into(),
            row.object.clone().into(),
            row.subject.clone().into(),
            row.kind.clone().into(),
            row.forgotten.into(),
            row.to_value().into(),
            from.into(),
            crate::clock::now().into(),
        ],
    ))
    .await?;
    // A row of the site's own, or one a file brought: new here and lacking
    // on every end, which hear of it once this transaction commits
    // (`wrote`). Rows taken from an end are told where they are taken.
    if from == NODE || from == crate::services::persona_sync::import::FROM_FILE {
        super::wrote::signal(db, user, &row.audience).await?;
    }
    Ok(())
}

/// What a side that is `to` (one of `owner`'s), holding `theirs` of
/// `audience`, lacks, forgets and retracts first, in `log.rows` batches
/// (`myriad_nodes::wire::send`): nothing when it may not hold the audience
/// (`not_held`), nothing when its core is older than `peer_abi` 2 and a row
/// it would refuse is to go (`too_old`); then the rows it asks again for
/// (`ask`) with their bodies. A body goes only when the wire's checks pass;
/// the others go as rows, each batch saying why. `peer_abi` is what its
/// link said (2 when its `hello` listed `log2`, [`super::relay::peer_abi`]).
#[allow(clippy::too_many_arguments)]
pub async fn send<C: ConnectionTrait>(
    db: &C,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    theirs: &Vector,
    ask: Vec<String>,
    to: &Holder,
    peer_abi: u32,
) -> Result<wire::Sent, Error> {
    let sent = send_page(db, root, owner, audience, theirs, ask, to, peer_abi, None).await?;
    Ok(sent.0)
}

/// A page of what a side lacks (`log.pages`): at most `batches` batches,
/// leaving out the rows it holds past a gap (its `log.vector` `beyond`).
#[derive(Debug, Clone, Copy)]
pub struct Paging<'a> {
    pub batches: usize,
    pub beyond: &'a BTreeMap<String, Vec<u64>>,
}

/// What making a page took, for the log: counts and times, never what it
/// carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Took {
    /// The bodies opened for it.
    pub bodies: usize,
    /// Its rows, its ledger and what is elsewhere, read.
    pub read_ms: u64,
    pub bodies_ms: u64,
    /// The batches made of them.
    pub pack_ms: u64,
}

/// [`send`], a page at a time when `page` is given: only the bodies a page
/// can hold are opened, at most a full batch of rows for each of its
/// batches. With it, what the log it was made of holds: none read for a side
/// that may not hold the audience.
#[allow(clippy::too_many_arguments)]
pub async fn send_page<C: ConnectionTrait>(
    db: &C,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    theirs: &Vector,
    ask: Vec<String>,
    to: &Holder,
    peer_abi: u32,
    page: Option<Paging<'_>>,
) -> Result<(wire::Sent, Took, Option<Holdings>), Error> {
    let user = owner.user;
    let mut took = Took::default();
    let began = Instant::now();
    let (rows, held) = if to.holds(audience) {
        let rows = rows(db, user, audience).await?;
        let held = vector::holdings(&rows)?;
        (rows, Some(held))
    } else {
        (Vec::new(), None)
    };
    took.read_ms = began.elapsed().as_millis() as u64;
    // The bodies the batches may carry: what it lacks, what it asks for
    // again, and every node's created row (it says whose the node is, so a
    // node that is someone else's in hers stays off the wire).
    let held_past = |row: &Row| {
        page.is_some_and(|page| {
            row.dseq.is_some_and(|dseq| {
                page.beyond
                    .get(&row.origin)
                    .is_some_and(|past| past.contains(&dseq))
            })
        })
    };
    let lacking: BTreeSet<String> = vector::answer(&rows, theirs)?
        .into_iter()
        .filter(|row| !held_past(row))
        .take(page.map_or(usize::MAX, |page| page.batches * wire::BATCH_ROWS))
        .map(|row| row.id)
        .collect();
    let asked: BTreeSet<&str> = ask.iter().map(String::as_str).collect();
    let wanted: Vec<&Row> = rows
        .iter()
        .filter(|row| row.payload.is_some() && !row.forgotten)
        .filter(|row| {
            lacking.contains(&row.id)
                || asked.contains(row.id.as_str())
                || row.kind == "node.created"
        })
        .collect();
    let began = Instant::now();
    let bodies = bodies(db, root, user, audience, &wanted).await?;
    took.bodies = bodies.len();
    took.bodies_ms = began.elapsed().as_millis() as u64;
    let began = Instant::now();
    let ledger = ledger(db, user, audience).await?;
    let elsewhere = elsewhere(db, user, audience).await?;
    took.read_ms += began.elapsed().as_millis() as u64;
    let began = Instant::now();
    let sent = wire::send(SendInput {
        audience: audience.to_string(),
        rows,
        bodies,
        theirs: theirs.clone(),
        ask,
        beyond: page.map(|page| page.beyond.clone()).unwrap_or_default(),
        page: page.map(|page| page.batches),
        holder: to.clone(),
        here: owner.partner.clone(),
        peer_abi,
        ledger,
        elsewhere,
    })?;
    took.pack_ms = began.elapsed().as_millis() as u64;
    Ok((sent, took, held))
}

/// The payloads of `rows`, opened and read as JSON, by row id. One whose key
/// is gone, that does not open or that does not read, is left out: its row
/// goes without it (`no_body`).
pub(crate) async fn bodies<C: ConnectionTrait>(
    db: &C,
    root: &dyn keys::Root,
    user: i32,
    audience: &str,
    rows: &[&Row],
) -> Result<BTreeMap<String, Value>, Error> {
    let mut out = BTreeMap::new();
    if rows.is_empty() {
        return Ok(out);
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let mut sealed: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for result in db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT row_id, sealed FROM agent_log_payloads WHERE user_id = $1 AND row_id = ANY($2)",
            [user.into(), ids.into()],
        ))
        .await?
    {
        sealed.insert(result.try_get("", "row_id")?, result.try_get("", "sealed")?);
    }
    let kept: Vec<(&Row, keys::Kept)> = rows
        .iter()
        .filter_map(|row| {
            let sealed = sealed.get(&row.id)?;
            Some((
                *row,
                keys::Kept {
                    object: &row.object,
                    row_id: &row.id,
                    sealed,
                },
            ))
        })
        .collect();
    let (rows, kept): (Vec<&Row>, Vec<keys::Kept>) = kept.into_iter().unzip();
    let opened = keys::open_payloads(db, root, user, audience, &kept).await?;
    for (row, opened) in rows.into_iter().zip(opened) {
        let data = match opened {
            keys::Opened::Says(data) => data,
            keys::Opened::Gone => continue,
            // One body that does not open goes without it (`no_body`);
            // the rest still go.
            keys::Opened::Not => {
                tracing::warn!(row = %row.id, "[her-log] a kept body does not open; its row goes without it");
                continue;
            }
        };
        if let Ok(body) = serde_json::from_slice::<Value>(&data) {
            out.insert(row.id.clone(), body);
        }
    }
    Ok(out)
}

/// The server's clock after seeing `seen` (so its own rows sort after
/// what it took).
async fn observe<C: ConnectionTrait>(db: &C, seen: &Rev) -> Result<(), Error> {
    let now = super::now();
    let last = last_clock(db).await?;
    let next = myriad_persona_log::clock::observe(last.as_ref(), seen, now, 0, NODE)?;
    store_clock(db, &next).await
}

async fn last_clock<C: ConnectionTrait>(db: &C) -> Result<Option<Rev>, Error> {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT last FROM agent_log_clock WHERE node = $1 FOR UPDATE",
        [NODE.into()],
    ))
    .await?
    .map(|row| {
        let last: String = row.try_get("", "last")?;
        last.parse::<Rev>()
            .map_err(|_| Error::Refused("the server's kept clock does not read".into()))
    })
    .transpose()
}

async fn store_clock<C: ConnectionTrait>(db: &C, rev: &Rev) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_log_clock (node, last) VALUES ($1, $2) \
         ON CONFLICT (node) DO UPDATE SET last = EXCLUDED.last",
        [NODE.into(), rev.to_string().into()],
    ))
    .await?;
    Ok(())
}

/// The server's next revision: for a row it writes, or a grant it issues.
pub async fn next_rev<C: ConnectionTrait>(db: &C) -> Result<Rev, Error> {
    let now = super::now();
    #[cfg(test)]
    let now = crate::services::channel_group::g0_pins::log_now(now);
    let last = last_clock(db).await?;
    let next = myriad_persona_log::clock::next(last.as_ref(), now, 0, NODE)?;
    store_clock(db, &next).await?;
    Ok(next)
}

/// The server's next count in `user`'s `audience`, past every row of its
/// own there.
async fn next_dseq<C: ConnectionTrait>(db: &C, user: i32, audience: &str) -> Result<u64, Error> {
    next_dseqs(db, user, audience, 1).await
}

/// The first of the server's next `count` counts in `user`'s `audience`,
/// all taken.
async fn next_dseqs<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    count: u64,
) -> Result<u64, Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_log_counters (user_id, audience, dseq) \
             VALUES ($1, $2, COALESCE((SELECT MAX(dseq) FROM agent_log_rows \
                                       WHERE user_id = $1 AND audience = $2 AND origin = $3), 0) + $4) \
             ON CONFLICT (user_id, audience) DO UPDATE SET dseq = agent_log_counters.dseq + $4 \
             RETURNING dseq",
            [
                user.into(),
                audience.into(),
                NODE.into(),
                (count as i64).into(),
            ],
        ))
        .await?
        .ok_or_else(|| Error::Refused("no count".into()))?;
    Ok((row.try_get::<i64>("", "dseq")?.max(1) as u64).saturating_sub(count - 1))
}

/// The server's next count in `user`'s `audience`, for a row of its own
/// written elsewhere first (her nodes, `memory_nodes::logged`): under the
/// audience's lock, as the log's own rows take theirs.
pub(crate) async fn own_count<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
) -> Result<u64, Error> {
    lock(db, user, audience).await?;
    next_dseq(db, user, audience).await
}

/// Keeps `row`, one of the server's own written elsewhere first (her
/// nodes), in `owner`'s log as it is: its envelope already counted by
/// [`own_count`], `body` its payload's bytes (none for a forget or a
/// stub). A forget goes on the ledger as the server's own forgets do
/// ([`forget_on`]), and what the ledger takes away goes.
pub(crate) async fn keep_own<C: ConnectionTrait>(
    db: &C,
    root: &dyn keys::Root,
    owner: &Owner,
    row: &Row,
    body: Option<&[u8]>,
) -> Result<(), Error> {
    let user = owner.user;
    lock(db, user, &row.audience).await?;
    if row.kind != "forget" || row.forgotten {
        insert(db, user, row, NODE).await?;
        if let (Some(body), Some(_), false) = (body, &row.payload, row.forgotten) {
            keep_payload(db, root, user, row, body).await?;
        }
        return Ok(());
    }
    let before = ledger(db, user, &row.audience).await?;
    let recorded = forget::record(forget::RecordInput {
        rows: vec![row.clone()],
        ledger: before.clone(),
        holder: Some(owner.server()),
    })?;
    insert(db, user, row, NODE).await?;
    apply_ledger(db, user, &row.audience, &before, &recorded.ledger).await?;
    Ok(())
}

/// The owner, on the server, has her forget `target` (an object, or
/// `subject:<id>`) in `audience` of `owner`'s log: an owner's `forget` row
/// of the server's own. Like every row a side writes, it goes on the ledger
/// by `log.ledger` (with the server as the side, so a forget about the
/// partner under another id is refused), not through the check of rows
/// another side sends; then what the ledger takes away now goes. Every side
/// gets it before anything else it lacks.
pub async fn forget(
    db: &DatabaseConnection,
    owner: &Owner,
    audience: &str,
    target: &str,
) -> Result<Row, Error> {
    // The count, the clock, the row and the ledger in one transaction: a
    // forget that is not kept leaves no hole in the server's count.
    let txn = db.begin().await?;
    let row = forget_on(&txn, owner, audience, target).await?;
    txn.commit().await?;
    Ok(row)
}

/// [`forget`] inside the caller's transaction.
pub(super) async fn forget_on<C: ConnectionTrait>(
    txn: &C,
    owner: &Owner,
    audience: &str,
    target: &str,
) -> Result<Row, Error> {
    forget_all_on(txn, owner, audience, &[target.to_string()])
        .await?
        .pop()
        .ok_or_else(|| Error::Refused("no forget written".into()))
}

/// [`forget_on`] of each of `targets`, in order: what the ledger takes away
/// is read for them all at once, not for each.
pub(super) async fn forget_all_on<C: ConnectionTrait>(
    txn: &C,
    owner: &Owner,
    audience: &str,
    targets: &[String],
) -> Result<Vec<Row>, Error> {
    Audience::parse(audience)?;
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let user = owner.user;
    lock(txn, user, audience).await?;
    let mut clock = last_clock(txn).await?;
    let first = next_dseqs(txn, user, audience, targets.len() as u64).await?;
    let now = super::now();
    let mut rows = Vec::with_capacity(targets.len());
    for (target, dseq) in targets.iter().zip(first..) {
        let hlc = myriad_persona_log::clock::next(clock.as_ref(), now, 0, NODE)?;
        clock = Some(hlc.clone());
        let row = Row {
            version: LOG_VERSION,
            id: format!("site_{}", uuid::Uuid::new_v4().simple()),
            origin: NODE.to_string(),
            author: Author::Owner,
            epoch: None,
            dseq: Some(dseq),
            hlc,
            audience: audience.to_string(),
            subject: None,
            object: target.clone(),
            kind: "forget".to_string(),
            payload: None,
            replicate: Replicate::Shared,
            forgotten: false,
            to: None,
            takes: Vec::new(),
        };
        row.check()?;
        rows.push(row);
    }
    if let Some(clock) = &clock {
        store_clock(txn, clock).await?;
    }
    let before = ledger(txn, user, audience).await?;
    let recorded = forget::record(forget::RecordInput {
        rows: rows.clone(),
        ledger: before.clone(),
        holder: Some(owner.server()),
    })?;
    for row in &rows {
        insert(txn, user, row, NODE).await?;
    }
    apply_ledger(txn, user, audience, &before, &recorded.ledger).await?;
    Ok(rows)
}

/// Her row of the server's own, for something she did while her mind is
/// here (a line she said: `speech.said`): written with the server's epoch,
/// so only while the server holds the lease; refused when another side
/// does, as that side writes her rows. The payload is checked as the log
/// checks it and sealed beside the row, like any body the server keeps.
#[allow(clippy::too_many_arguments)]
pub async fn write_hers(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    subject: Option<&str>,
    object: &str,
    kind: &str,
    payload: &Value,
) -> Result<Row, Error> {
    let grant = super::lease::current(db).await?;
    if !grant.held_by(NODE) {
        return Err(Error::Refused("her mind is not on the server".into()));
    }
    write_row(
        db,
        root,
        owner,
        audience,
        subject,
        object,
        kind,
        payload,
        (Author::Her, Some(grant.epoch)),
    )
    .await
}

/// The owner's row of the server's own, for what the owner did here (a line
/// they said to her: `segment.line`): written wherever her mind is, as the
/// owner's rows are on every side. Checked and sealed as [`write_hers`].
#[allow(clippy::too_many_arguments)]
pub async fn write_owners(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    subject: Option<&str>,
    object: &str,
    kind: &str,
    payload: &Value,
) -> Result<Row, Error> {
    write_row(
        db,
        root,
        owner,
        audience,
        subject,
        object,
        kind,
        payload,
        (Author::Owner, None),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn write_row(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    subject: Option<&str>,
    object: &str,
    kind: &str,
    payload: &Value,
    (author, epoch): (Author, Option<u64>),
) -> Result<Row, Error> {
    let txn = db.begin().await?;
    let row = write_row_on(
        &txn,
        root,
        owner,
        audience,
        subject,
        object,
        kind,
        payload,
        (author, epoch),
    )
    .await?;
    txn.commit().await?;
    Ok(row)
}

/// [`write_row`] inside the caller's transaction.
#[allow(clippy::too_many_arguments)]
pub(super) async fn write_row_on(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    audience: &str,
    subject: Option<&str>,
    object: &str,
    kind: &str,
    payload: &Value,
    (author, epoch): (Author, Option<u64>),
) -> Result<Row, Error> {
    let id = format!("site_{}", uuid::Uuid::new_v4().simple());
    let address = Address {
        audience,
        subject,
        object,
        kind,
    };
    write_row_as(txn, root, owner, address, payload, (author, epoch), id).await
}

/// Where a row goes and what it is.
pub(super) struct Address<'a> {
    pub audience: &'a str,
    pub subject: Option<&'a str>,
    pub object: &'a str,
    pub kind: &'a str,
}

/// [`write_row_on`] under an id the caller gave: one the site already
/// names the thing by (a card's version), so an answer to it from another
/// side finds it here by that name.
pub(super) async fn write_row_as(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    Address {
        audience,
        subject,
        object,
        kind,
    }: Address<'_>,
    payload: &Value,
    (author, epoch): (Author, Option<u64>),
    id: String,
) -> Result<Row, Error> {
    Audience::parse(audience)?;
    myriad_persona_log::payloads::check(kind, payload)?;
    let user = owner.user;
    lock(txn, user, audience).await?;
    let hlc = next_rev(txn).await?;
    let dseq = next_dseq(txn, user, audience).await?;
    let row = Row {
        version: LOG_VERSION,
        id: id.clone(),
        origin: NODE.to_string(),
        author,
        epoch,
        dseq: Some(dseq),
        hlc,
        audience: audience.to_string(),
        subject: subject.map(str::to_string),
        object: object.to_string(),
        kind: kind.to_string(),
        payload: Some(myriad_persona_log::row::Payload {
            reference: format!("blob:{id}"),
            key: None,
        }),
        replicate: Replicate::Shared,
        forgotten: false,
        to: None,
        takes: Vec::new(),
    };
    row.check()?;
    insert(txn, user, &row, NODE).await?;
    keep_payload(txn, root, user, &row, &canonical_bytes(payload)).await?;
    Ok(row)
}

/// The owner's account for her log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub user_id: i32,
    /// Where it is kept; empty until the region is decided (problem 13).
    pub region: Option<String>,
    pub started_at: chrono::DateTime<chrono::FixedOffset>,
    pub stopped_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl Account {
    pub fn on(&self) -> bool {
        self.stopped_at.is_none()
    }
}

pub async fn account<C: ConnectionTrait>(db: &C, owner: i32) -> Result<Option<Account>, Error> {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT user_id, region, started_at, stopped_at FROM agent_log_accounts \
         WHERE user_id = $1",
        [owner.into()],
    ))
    .await?
    .map(|row| {
        Ok(Account {
            user_id: row.try_get("", "user_id")?,
            region: row.try_get("", "region")?,
            started_at: row.try_get("", "started_at")?,
            stopped_at: row.try_get("", "stopped_at")?,
        })
    })
    .transpose()
}

/// The owner turned syncing her log on: the account is made (its region
/// empty) or started again.
pub async fn start<C: ConnectionTrait>(db: &C, owner: i32) -> Result<Account, Error> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_log_accounts (user_id, region, started_at) VALUES ($1, NULL, $2) \
         ON CONFLICT (user_id) DO UPDATE SET stopped_at = NULL",
        [owner.into(), crate::clock::now().into()],
    ))
    .await?;
    account(db, owner)
        .await?
        .ok_or_else(|| Error::Refused("no account".into()))
}

/// The owner turned it off: the retention period counts from now.
pub async fn stop<C: ConnectionTrait>(db: &C, owner: i32) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_log_accounts SET stopped_at = $2 \
         WHERE user_id = $1 AND stopped_at IS NULL",
        [owner.into(), crate::clock::now().into()],
    ))
    .await?;
    Ok(())
}
