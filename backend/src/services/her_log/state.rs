//! Her records as rows of her log (b1 of protocol 2): her persona, what she
//! wears, her mood's anchor and each change of it, her state toward the
//! owner, what she means to do, what she said first, her life (pace, what she is doing, her vitals,
//! her serials, the game of soup), her stickers, her diary and what stays on
//! her mind, so another end her mind moves to has her whole.
//!
//! The rows are written by comparing, not at each place a record changes
//! ([`sync`]): every record of these kinds as the site has it now
//! (`persona_sync::snapshot::of_kind`, the same entities a move carries) is
//! compared with what her log last has of it (`agent_her_state_rows`, one
//! digest an object), and one that differs is written again: a persona field
//! as `persona.field`, any other record as `state.write`. One the log has and
//! the site no longer does is written as gone: a record as `state.write`
//! deleted (live again under its id when it comes back), a persona field as
//! `persona.field` null. One the site keeps only one of (her pace, her
//! anchor…) never goes. Never a `forget` of the object: that would take every
//! row it ever has, a record of the same id coming back too. The first
//! comparison is the backfill. A row's clock is the comparison's, not the
//! change's: it says when the site wrote it to her log, not when the record
//! changed.
//!
//! Her rows only while the site holds the pen; otherwise only the owner
//! changes her here (her persona and her wardrobe, on the settings page), as
//! the owner's rows.
//!
//! The other way ([`take_in`]): the newest row of an object another end
//! wrote is written into the site's tables as a merge lands what it takes
//! (`persona_sync::merge::land_records`), and its digest kept, so the next
//! comparison does not write it back; one whose pictures or rig are not here
//! yet waits for them (`assets`). A record gone on another end (its
//! newest row deleted), or one the owner had her forget (every row of it
//! forgotten), goes from the site's tables. One written as gone by an end
//! whose word that is not (`gone`: a temporary host, one that did not hold
//! her) does not: the newest row before it stands, and her log has it live
//! again as the site writes it next.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use myriad_persona_log::{
    Author, Row,
    payloads::{
        PersonaField, STATE_KINDS, StateAudience, StateWrite, state_audience, state_object,
    },
};
use myriad_persona_sync::{EntityVersion, FORMAT_VERSION, Kind, State, persona::PersonaBody};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, Statement, TransactionTrait,
};
use serde_json::Value;

use super::gone::{self, Refused};
use super::{Error, NODE, Owner, keys, store};
#[cfg(test)]
use crate::services::persona_sync::lease::order;
use crate::services::persona_sync::{assets, snapshot};

/// The kinds whose records are her log's rows here, in the order they are
/// compared. Her memories are compared on their own ([`super::memories`]),
/// her nodes go in as they are written; her talk is D6.
pub const KINDS: [Kind; 19] = [
    Kind::Persona,
    Kind::Outfit,
    Kind::AffectAnchor,
    Kind::AffectEvent,
    Kind::OwnerState,
    Kind::Intention,
    Kind::ProactiveLine,
    Kind::Pace,
    Kind::Present,
    Kind::VitalsDay,
    Kind::SerialFollowing,
    Kind::SerialPast,
    Kind::SerialShelf,
    Kind::SerialWork,
    Kind::SoupGame,
    Kind::Sticker,
    Kind::Undertone,
    Kind::Diary,
    Kind::OnMind,
];

/// What the owner changes of her on the site's settings page: compared (as
/// the owner's rows) when her mind is elsewhere too.
const THE_OWNERS: [Kind; 2] = [Kind::Persona, Kind::Outfit];

/// No limit on how many records of a kind are compared (the most a query
/// takes).
const EVERY: usize = i64::MAX as usize;

/// More records than this going in one taking in is logged (counts only).
const MANY_GONE: usize = 20;

/// How many records and memories one transaction of a comparison writes at
/// most, or looks up in her log: it holds both of her log's audiences, and
/// what is said to her meanwhile waits for them a second at most
/// (`lock_timeout`) before it stays on the site only. An upgrade that has
/// every one written again would hold them far longer.
pub(super) const AT_ONCE: usize = 50;

/// A comparison above this is logged: it runs at the end of each turn.
const SLOW: Duration = Duration::from_millis(100);

/// What one comparison wrote.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Synced {
    /// Records written again (changed or new).
    pub written: usize,
    /// Records written as gone.
    pub gone: usize,
    /// Rows of her nodes put into the log that were not in it yet
    /// (`memory_nodes::logged`).
    pub nodes: usize,
    /// What the comparison of her memories wrote ([`super::memories`]).
    pub memories: super::memories::Compared,
    pub took: Duration,
}

/// One record as a row: its object, audience, kind and payload, and the
/// digest that says whether the log has it already.
struct Record {
    object: String,
    audience: String,
    kind: &'static str,
    payload: Value,
    digest: String,
}

/// How long [`soon`] waits, so what a turn changes after her line (her mood,
/// her diary) is in the one comparison.
const SETTLE: Duration = Duration::from_secs(5);

/// One comparison waiting in [`soon`].
static WAITING: AtomicBool = AtomicBool::new(false);

/// [`sync_now`] a moment from now, once however many ask meanwhile: after
/// each line she says (a reply, or one she says first).
pub fn soon(db: &DatabaseConnection) {
    if !super::enabled() || WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let db = db.clone();
    tokio::spawn(async move {
        tokio::time::sleep(SETTLE).await;
        WAITING.store(false, Ordering::SeqCst);
        sync_now(&db).await;
    });
}

/// Compares her records here with her log and writes what differs, when
/// the log is on and the owner syncs it. Never fails what called it: a
/// comparison that does not run now runs the next time.
pub async fn sync_now(db: &DatabaseConnection) {
    let Some(site_owner) = owner_now(db).await else {
        return;
    };
    said_of(sync(db, keys::root(), site_owner).await);
}

/// [`each_minute`] for the site owner, when the log is on. Never fails what
/// called it, as [`sync_now`].
pub(super) async fn each_minute_now(db: &DatabaseConnection) {
    let Some(site_owner) = owner_now(db).await else {
        return;
    };
    said_of(each_minute(db, keys::root(), site_owner).await);
}

/// The site owner, when the log is on.
async fn owner_now(db: &DatabaseConnection) -> Option<i32> {
    if !super::enabled() {
        return None;
    }
    crate::services::site_owner::site_owner_user_id(db)
        .await
        .ok()
}

fn said_of(synced: Result<Synced, Error>) {
    match synced {
        Ok(synced) if synced.took > SLOW => tracing::info!(
            took_ms = synced.took.as_millis() as u64,
            written = synced.written,
            gone = synced.gone,
            "[her-log] comparing her records with her log took long"
        ),
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, "[her-log] her records were not compared with her log")
        }
    }
}

/// What is done every minute: [`sync`] while her mind is here. While it is
/// elsewhere, or she still catches up, nothing here is compared; what is to
/// be taken in again (`again`) is, or it would wait for another batch.
pub(super) async fn each_minute(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
) -> Result<Synced, Error> {
    if super::pen::here() {
        return sync(db, root, site_owner).await;
    }
    if on(db, site_owner).await? {
        take_in_again(db, root, &super::owner(db, site_owner).await?).await;
    }
    Ok(Synced::default())
}

/// [`sync_now`] for the site owner `site_owner`.
pub async fn sync(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
) -> Result<Synced, Error> {
    let started = Instant::now();
    if !on(db, site_owner).await? {
        return Ok(Synced::default());
    }
    let owner = super::owner(db, site_owner).await?;
    let mut synced = Synced::default();
    // Each looked at once, however many transactions it takes.
    let mut done = BTreeSet::new();
    let pictures = assets::Pictures::new(db, owner.user);
    while compare_some(db, root, &owner, &pictures, &mut done, &mut synced).await? {}
    // Outside the comparison's transaction and its locks.
    take_in_again(db, root, &owner).await;
    // Her nodes too: what was written while the log was off, or before.
    match crate::services::agent::merope::memory_nodes::logged::catch_up_all(db, root, &owner).await
    {
        Ok(put) => synced.nodes = put,
        Err(error) => tracing::warn!(%error, "[her-log] her nodes did not all reach her log"),
    }
    synced.took = started.elapsed();
    Ok(synced)
}

/// Her records and memories taken in again now when anything asked it
/// (`again`): the relay takes in only when a batch comes.
async fn take_in_again(db: &DatabaseConnection, root: &dyn keys::Root, owner: &Owner) {
    let Some(taking) = super::again::take() else {
        return;
    };
    let records = take_in(db, root, owner.user).await;
    if let Err(error) = &records {
        tracing::warn!(%error, "[her-log] her records were not taken in again");
    }
    let memories = super::memories::take_in(db, root, owner).await;
    if let Err(error) = &memories {
        tracing::warn!(%error, "[her-log] her memories were not all taken in again");
    }
    if records.is_ok() && memories.is_ok() {
        taking.went();
    } else {
        taking.failed();
    }
}

/// [`sync`] from within a taking in, which it may do itself: boxed, or its
/// future would hold itself.
fn sync_within<'a>(
    db: &'a DatabaseConnection,
    root: &'a dyn keys::Root,
    site_owner: i32,
) -> std::pin::Pin<Box<dyn Future<Output = Result<Synced, Error>> + Send + 'a>> {
    Box::pin(sync(db, root, site_owner))
}

/// Whether the log of `user`'s is on and synced.
async fn on(db: &DatabaseConnection, user: i32) -> Result<bool, Error> {
    let account = store::account(db, user).await?;
    Ok(account.is_some_and(|account| account.on()))
}

/// Compares what is not `done` yet, [`AT_ONCE`] at most, in a transaction of
/// its own, and adds what it wrote to `synced`. Whether more is left.
async fn compare_some(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    owner: &Owner,
    pictures: &assets::Pictures,
    done: &mut BTreeSet<String>,
    synced: &mut Synced,
) -> Result<bool, Error> {
    // Turned off since the last one.
    if !on(db, owner.user).await? {
        return Ok(false);
    }
    let grant = super::lease::current(db).await?;
    let author = if grant.held_by(NODE) {
        (Author::Her, Some(grant.epoch))
    } else {
        (Author::Owner, None)
    };
    let kinds: Vec<Kind> = KINDS
        .into_iter()
        .filter(|kind| author.0 == Author::Her || THE_OWNERS.contains(kind))
        .collect();
    let now = crate::clock::now().timestamp_millis();
    let mut records = records_on(db, pictures, owner, &kinds, now).await?;

    let txn = db.begin().await?;
    one_at_a_time(&txn, owner.user).await?;
    // Both of her log's audiences, before anything here is written: a
    // forgetting takes them before it deletes the rows written here (her
    // memories, what was last said of them), so this never holds one of
    // those as it waits for the log.
    store::lock_hers(&txn, owner).await?;
    let known = known(&txn, owner.user).await?;
    // Gone from here, and her log not told: one gone here already as her
    // log has it says nothing (`take_in`).
    let went = |records: &BTreeMap<String, Record>, object: &str, digest: &str| {
        !records.contains_key(object)
            && !digest.is_empty()
            && kind_of(object).is_some_and(|kind| kinds.contains(&kind))
    };
    if records
        .values()
        .any(|record| known.get(&record.object) != Some(&record.digest))
        || known
            .iter()
            .any(|(object, digest)| went(&records, object, digest))
    {
        // Something to write, read before the locks: taken in, merged or
        // forgotten while this waited, it would be written as it was. Read
        // again, and nothing changes it now but a change made here, which
        // the next comparison writes.
        records = records_on(&txn, pictures, owner, &kinds, now).await?;
    }
    let mut room = AT_ONCE;
    for record in records.values() {
        if known.get(&record.object) == Some(&record.digest) || done.contains(&record.object) {
            continue;
        }
        if room == 0 {
            txn.commit().await?;
            return Ok(true);
        }
        room -= 1;
        store::write_row_on(
            &txn,
            root,
            owner,
            &record.audience,
            None,
            &record.object,
            record.kind,
            &record.payload,
            author,
        )
        .await?;
        keep(&txn, owner.user, &record.object, &record.digest).await?;
        done.insert(record.object.clone());
        synced.written += 1;
    }
    for (object, digest) in &known {
        let Some(kind) = kind_of(object).filter(|_| went(&records, object, digest)) else {
            continue;
        };
        if room == 0 {
            txn.commit().await?;
            return Ok(true);
        }
        if !gone(&txn, root, owner, object, kind, now, author).await? {
            continue;
        }
        room -= 1;
        drop_known(&txn, owner.user, object).await?;
        synced.gone += 1;
    }
    // Her memories, while she thinks here.
    let (mut left, mut look_again) = (false, false);
    if let (Author::Her, Some(epoch)) = author {
        let mut share = super::memories::Share {
            done,
            room,
            left: false,
        };
        let wrote =
            super::memories::compare(&txn, root, owner, epoch, &known, now, &mut share).await?;
        left = share.left;
        look_again = wrote.to_look_at > 0;
        synced.memories.add(wrote);
    }
    txn.commit().await?;
    // Asked as soon as it is kept: her log is not to say so again, though a
    // later transaction of this comparison fails.
    if look_again {
        super::again::ask();
    }
    Ok(left)
}

/// Every record of `kinds` as the site has it now, as rows, by object, read
/// on `db` (a transaction too).
async fn records_on<C: ConnectionTrait>(
    db: &C,
    pictures: &assets::Pictures,
    owner: &Owner,
    kinds: &[Kind],
    now: i64,
) -> Result<BTreeMap<String, Record>, Error> {
    let mut records = BTreeMap::new();
    for kind in kinds.iter().copied() {
        for entity in snapshot::of_kind(db, pictures, owner.user, kind, None, EVERY).await? {
            for record in records_of(owner, &entity, now) {
                records.insert(record.object.clone(), record);
            }
        }
    }
    Ok(records)
}

/// The rows a record is: one a persona field, one any other record.
fn records_of(owner: &Owner, entity: &EntityVersion, now: i64) -> Vec<Record> {
    if entity.kind == Kind::Persona {
        let Ok(persona) = entity.body_as::<PersonaBody>() else {
            return Vec::new();
        };
        return persona
            .fields
            .iter()
            .map(|(field, value)| Record {
                object: format!("persona:{field}"),
                audience: Owner::OWN.to_string(),
                kind: "persona.field",
                payload: serde_json::to_value(PersonaField {
                    at: now,
                    field: field.clone(),
                    value: value.value.clone(),
                })
                .unwrap_or_default(),
                digest: myriad_persona_sync::digest(&value.value),
            })
            .collect();
    }
    let kind = entity.kind.as_str();
    let Some(audience) = audience_of(owner, entity.kind, &entity.id) else {
        return Vec::new();
    };
    let write = StateWrite {
        at: now,
        format: FORMAT_VERSION,
        kind: kind.to_string(),
        id: entity.id.clone(),
        state: entity.state,
        body: entity.body.clone(),
    };
    vec![Record {
        object: state_object(kind, &entity.id),
        audience,
        kind: "state.write",
        payload: serde_json::to_value(write).unwrap_or_default(),
        digest: format!("{}:{:?}", entity.digest, entity.state),
    }]
}

/// Whom a record's rows are for, of `kind` under `id`. The site's diary is
/// of its talk with the owner only (every entry is about them), so it is
/// theirs. What stays on her mind is hers (`own`) or between her and the
/// owner (`owner`) by its id, gone or not (`payloads::state_fits`).
fn audience_of(owner: &Owner, kind: Kind, id: &str) -> Option<String> {
    if kind == Kind::OnMind {
        return Some(match id {
            myriad_persona_sync::entity::ON_MIND_OWNER_ID => owner.personal(),
            _ => Owner::OWN.to_string(),
        });
    }
    Some(match state_audience(kind.as_str())? {
        StateAudience::Own => Owner::OWN.to_string(),
        StateAudience::Partner | StateAudience::Either => owner.personal(),
    })
}

/// The kind an object written here is of.
fn kind_of(object: &str) -> Option<Kind> {
    if object.starts_with("persona:") {
        return Some(Kind::Persona);
    }
    let rest = object.strip_prefix("state:")?;
    let (kind, _) = rest.split_once(':')?;
    STATE_KINDS
        .contains(&kind)
        .then(|| Kind::parse(kind))
        .flatten()
}

/// A record gone from the site, written as gone: whether it was. A persona
/// field as null, any other record as deleted when its kind can go (the
/// core says: one the site keeps only one of never does).
async fn gone(
    txn: &DatabaseTransaction,
    root: &dyn keys::Root,
    owner: &Owner,
    object: &str,
    kind: Kind,
    now: i64,
    author: (Author, Option<u64>),
) -> Result<bool, Error> {
    if let Some(field) = object.strip_prefix("persona:") {
        let payload = serde_json::to_value(PersonaField {
            at: now,
            field: field.to_string(),
            value: Value::Null,
        })
        .unwrap_or_default();
        store::write_row_on(
            txn,
            root,
            owner,
            Owner::OWN,
            None,
            object,
            "persona.field",
            &payload,
            author,
        )
        .await?;
        return Ok(true);
    }
    let id = object
        .rsplit_once(':')
        .map(|(_, id)| id)
        .unwrap_or_default();
    let Some(audience) = audience_of(owner, kind, id) else {
        return Ok(false);
    };
    let payload = serde_json::to_value(StateWrite {
        at: now,
        format: FORMAT_VERSION,
        kind: kind.as_str().to_string(),
        id: id.to_string(),
        state: State::Deleted,
        body: Value::Null,
    })
    .unwrap_or_default();
    if myriad_persona_log::payloads::check("state.write", &payload).is_err() {
        return Ok(false);
    }
    store::write_row_on(
        txn,
        root,
        owner,
        &audience,
        None,
        object,
        "state.write",
        &payload,
        author,
    )
    .await?;
    Ok(true)
}

/// What her log last has of each object written here, by its digest.
pub(super) async fn known<C: ConnectionTrait>(
    db: &C,
    user: i32,
) -> Result<BTreeMap<String, String>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            "SELECT object, digest FROM agent_her_state_rows WHERE user_id = $1",
            vec![user.into()],
        ))
        .await?;
    let mut out = BTreeMap::new();
    for row in rows {
        out.insert(
            row.try_get::<String>("", "object")?,
            row.try_get::<String>("", "digest")?,
        );
    }
    Ok(out)
}

/// Comparing and taking in one of her memories ([`super::memories`]) wait for
/// each other, until the transaction ends: what one reads of a memory and of
/// its digest, the other does not change meanwhile. So do a merge that lands
/// here and an import (`persona_sync`), which write her memories too. Before
/// queued memory work and every row (`persona_sync::lease::order`): taking in
/// a memory forgotten elsewhere takes that lock with this one held.
pub(crate) async fn one_at_a_time<C: ConnectionTrait>(db: &C, user: i32) -> Result<(), DbErr> {
    #[cfg(test)]
    order::check(db, order::Lock::HerRecords(user)).await?;
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        "SELECT pg_advisory_xact_lock(hashtextextended('myriad-her-records:' || $1, 0))",
        vec![user.to_string().into()],
    ))
    .await?;
    Ok(())
}

/// What the log last has of `object`, by digest, and what was last taken in
/// of it from another end.
pub(super) async fn held<C: ConnectionTrait>(
    db: &C,
    user: i32,
    object: &str,
) -> Result<(Option<String>, Option<String>), Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            "SELECT digest, took FROM agent_her_state_rows WHERE user_id = $1 AND object = $2",
            vec![user.into(), object.into()],
        ))
        .await?;
    Ok(match row {
        Some(row) => (Some(row.try_get("", "digest")?), row.try_get("", "took")?),
        None => (None, None),
    })
}

/// The log has `object` at `digest` now (written here, or taken in).
pub(super) async fn keep<C: ConnectionTrait>(
    db: &C,
    user: i32,
    object: &str,
    digest: &str,
) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO agent_her_state_rows (user_id, object, digest) VALUES ($1, $2, $3) \
         ON CONFLICT (user_id, object) DO UPDATE SET digest = EXCLUDED.digest",
        vec![user.into(), object.into(), digest.into()],
    ))
    .await?;
    Ok(())
}

/// The log has `object` at `digest` now, taken in from `row` another end wrote
/// (of a memory, the core's mark of every row it was taken in with, none yet
/// when it was only written here: [`super::memories`]).
pub(super) async fn taken_in<C: ConnectionTrait>(
    db: &C,
    user: i32,
    object: &str,
    digest: &str,
    row: Option<&str>,
) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO agent_her_state_rows (user_id, object, digest, took) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (user_id, object) DO UPDATE SET digest = EXCLUDED.digest, took = EXCLUDED.took",
        vec![
            user.into(),
            object.into(),
            digest.into(),
            row.map(str::to_string).into(),
        ],
    ))
    .await?;
    Ok(())
}

/// The memories `ids` were written here from another side's whole
/// (`persona_sync`: a merge, an import): what was taken in of them is looked
/// at again. What came may be without what the site's own rows say, or older
/// than another end's. What the log was last told stays.
pub(crate) async fn look_again<C: ConnectionTrait>(
    db: &C,
    user: i32,
    ids: &[String],
) -> Result<(), DbErr> {
    let objects: Vec<String> = ids.iter().map(|id| format!("memory:{id}")).collect();
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        "UPDATE agent_her_state_rows SET took = NULL \
         WHERE user_id = $1 AND object = ANY($2) AND took IS NOT NULL",
        vec![user.into(), objects.into()],
    ))
    .await?;
    Ok(())
}

/// The row from another end last taken in of each object (of a memory, the
/// mark of every one of them: [`super::memories`]).
pub(super) async fn took<C: ConnectionTrait>(
    db: &C,
    user: i32,
) -> Result<BTreeMap<String, String>, Error> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            "SELECT object, took FROM agent_her_state_rows WHERE user_id = $1 AND took IS NOT NULL",
            vec![user.into()],
        ))
        .await?;
    let mut out = BTreeMap::new();
    for row in rows {
        out.insert(
            row.try_get::<String>("", "object")?,
            row.try_get::<String>("", "took")?,
        );
    }
    Ok(out)
}

/// The owner has her forget her records `objects` (`state:<kind>:<id>`)
/// with what they came from: her chat diary's notes of a line forgotten
/// (`memory::origins`). Each her log holds a row of that is not forgotten
/// yet is forgotten there too, an owner's `forget` of the object
/// ([`store::forget_all_on`]), so every end lets it go and its words, and
/// its key, go from the log; and comparing no longer knows it, so it is
/// never written again as gone. The one exception to writing a record gone
/// as deleted ([module docs](self)): what she was made to forget is not
/// gone, it was never there. Only while her log is on and `user` syncs it;
/// no pen needed. In the caller's transaction, once the node locks are
/// taken (`memory::manage::finish`): a node's lock goes before the log's.
pub async fn forget_on<C: ConnectionTrait>(
    db: &C,
    user: i32,
    objects: &[String],
) -> Result<(), Error> {
    if objects.is_empty()
        || !super::currently_enabled()
        || !store::account(db, user)
            .await?
            .is_some_and(|account| account.on())
    {
        return Ok(());
    }
    let owner = super::owner(db, user).await?;
    let mut held_in: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for object in objects {
        let held = db
            .query_one_raw(Statement::from_sql_and_values(
                db.get_database_backend(),
                "SELECT audience FROM agent_log_rows \
                 WHERE user_id = $1 AND object = $2 AND NOT forgotten LIMIT 1",
                vec![user.into(), object.clone().into()],
            ))
            .await?;
        if let Some(held) = held {
            let audience: String = held.try_get("", "audience")?;
            held_in.entry(audience).or_default().push(object.clone());
        }
        drop_known(db, user, object).await?;
    }
    for (audience, objects) in held_in {
        store::forget_all_on(db, &owner, &audience, &objects).await?;
    }
    Ok(())
}

pub(super) async fn drop_known<C: ConnectionTrait>(
    db: &C,
    user: i32,
    object: &str,
) -> Result<(), Error> {
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        "DELETE FROM agent_her_state_rows WHERE user_id = $1 AND object = $2",
        vec![user.into(), object.into()],
    ))
    .await?;
    Ok(())
}

/// Her records another end wrote, taken into the site's tables: for each
/// object of these kinds, its newest row when another end wrote it and the
/// site does not have it yet (one deleted goes from the site's tables, when
/// its writer may say so: `gone`), and each record whose rows are all
/// forgotten (the owner had her forget it). How many records were taken in or
/// went.
pub async fn take_in(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
) -> Result<usize, Error> {
    for _ in 0..TAKE_IN_TRIES {
        if let Some(taken) = take_in_once(db, root, site_owner).await? {
            return Ok(taken);
        }
    }
    // Compared each time meanwhile: taken in at the next look, batch or
    // none.
    super::again::ask();
    Ok(0)
}

/// How many times [`take_in`] reads her records again from the start when a
/// comparison wrote what it had read while it waited for their lock.
const TAKE_IN_TRIES: usize = 3;

/// [`take_in`], once: `None` when what it read of them before their lock had
/// changed once it held it, and nothing was written.
async fn take_in_once(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
) -> Result<Option<usize>, Error> {
    let owner = super::owner(db, site_owner).await?;
    let known = known(db, site_owner).await?;
    let took = took(db, site_owner).await?;
    let mut came: Vec<(String, Row, Value)> = Vec::new();
    let mut forgotten: Vec<String> = Vec::new();
    let mut refused: BTreeMap<String, Refused> = BTreeMap::new();
    // Gone in her log by a row not taken, and not here: nothing is kept.
    let mut absent: Vec<(String, String)> = Vec::new();
    let pictures = assets::Pictures::new(db, site_owner);
    for audience in [Owner::OWN.to_string(), owner.personal()] {
        let mut by_object: BTreeMap<String, Vec<Row>> = BTreeMap::new();
        for row in store::rows(db, site_owner, &audience).await? {
            if matches!(row.kind.as_str(), "state.write" | "persona.field")
                && kind_of(&row.object).is_some()
            {
                by_object.entry(row.object.clone()).or_default().push(row);
            }
        }
        // The rows of each object that are left, the newest last.
        let mut left: Vec<Vec<Row>> = Vec::new();
        for (object, mut rows) in by_object {
            rows.retain(|row| !row.forgotten);
            if rows.is_empty() {
                if known.contains_key(&object) {
                    forgotten.push(object);
                }
                continue;
            }
            rows.sort_by(|a, b| a.hlc.cmp(&b.hlc).then_with(|| a.id.cmp(&b.id)));
            left.push(rows);
        }
        while !left.is_empty() {
            // Taken in already (once a row), or the site's own is newest.
            left.retain(|rows| {
                rows.last()
                    .is_some_and(|row| row.origin != NODE && took.get(&row.object) != Some(&row.id))
            });
            let newest: Vec<&Row> = left.iter().filter_map(|rows| rows.last()).collect();
            let mut bodies = store::bodies(db, root, site_owner, &audience, &newest).await?;
            let going: Vec<&Row> = newest
                .into_iter()
                .filter(|row| bodies.get(&row.id).is_some_and(says_gone))
                .collect();
            let mut not_taken: BTreeSet<String> = BTreeSet::new();
            if !going.is_empty() {
                let holders = gone::holders(db, &going).await?;
                let refuses: Vec<(&Row, Kind, Refused)> = going
                    .into_iter()
                    .filter_map(|row| {
                        let kind = kind_of(&row.object)?;
                        Some((row, kind, holders.refuses(row, kind)?))
                    })
                    .collect();
                let kinds: BTreeSet<Kind> = refuses.iter().map(|(_, kind, _)| *kind).collect();
                let kinds: Vec<Kind> = kinds.into_iter().collect();
                let here = records_on(db, &pictures, &owner, &kinds, 0).await?;
                for (row, _, why) in refuses {
                    if here.contains_key(&row.object) {
                        not_taken.insert(row.id.clone());
                        refused.entry(row.object.clone()).or_insert(why);
                    } else {
                        bodies.remove(&row.id);
                        absent.push((row.object.clone(), row.id.clone()));
                    }
                }
            }
            let mut again = Vec::new();
            for mut rows in left {
                let Some(row) = rows.pop() else { continue };
                // Not taken as gone: the row before it stands.
                if not_taken.contains(&row.id) {
                    again.push(rows);
                } else if let Some(body) = bodies.remove(&row.id) {
                    came.push((row.object.clone(), row, body));
                }
                // A body still to come is taken in when it comes.
            }
            left = again;
        }
    }

    // What came, as entities, past what the site has already.
    let mut fields: BTreeMap<String, myriad_persona_sync::persona::PersonaField> = BTreeMap::new();
    let mut entities: BTreeMap<(Kind, String), EntityVersion> = BTreeMap::new();
    let mut objects: BTreeMap<String, String> = BTreeMap::new();
    // What a record not taken as gone stands as, here already.
    let mut stands: BTreeMap<String, String> = BTreeMap::new();
    for (object, row, body) in came {
        if row.kind == "persona.field" {
            let Ok(field) = serde_json::from_value::<PersonaField>(body) else {
                continue;
            };
            if known.get(&object) == Some(&myriad_persona_sync::digest(&field.value)) {
                stands.insert(object, row.id);
                continue;
            }
            fields.insert(
                field.field,
                myriad_persona_sync::persona::PersonaField {
                    value: field.value,
                    rev: row.hlc.clone(),
                    origin: row.origin.clone(),
                },
            );
            objects.insert(object, row.id.clone());
            continue;
        }
        let Ok(write) = serde_json::from_value::<StateWrite>(body) else {
            continue;
        };
        let Some(kind) = Kind::parse(&write.kind) else {
            continue;
        };
        let Ok(entity) = EntityVersion::new(
            kind,
            write.id.clone(),
            row.hlc.clone(),
            row.origin.clone(),
            write.state,
            &write.body,
        ) else {
            tracing::warn!(%object, "[her-log] a record from another end does not read; left out");
            continue;
        };
        if known.get(&object) == Some(&format!("{}:{:?}", entity.digest, entity.state)) {
            stands.insert(object, row.id);
            continue;
        }
        // An earlier row that says it is gone was one to take: not kept.
        if entity.state == State::Deleted {
            refused.remove(&object);
        }
        entities.insert((kind, write.id), entity);
        objects.insert(object, row.id.clone());
    }
    // A record whose pictures or rig are not here yet waits for them, and is
    // taken in when the last comes (`assets::put`).
    let mut urls: BTreeMap<String, String> = BTreeMap::new();
    let mut rigs: BTreeSet<String> = BTreeSet::new();
    let mut waiting = Vec::new();
    for (key, entity) in &entities {
        let here = super::assets::here(db, site_owner, std::slice::from_ref(entity)).await?;
        if here.missing {
            waiting.push(key.clone());
            continue;
        }
        urls.extend(here.urls);
        rigs.extend(here.rigs);
    }
    for (kind, id) in waiting {
        entities.remove(&(kind, id.clone()));
        objects.remove(&state_object(kind.as_str(), &id));
    }
    // Not taken as gone, and not waiting to be written again already.
    let newly: Vec<&String> = refused
        .keys()
        .filter(|object| known.get(*object).is_none_or(|digest| !digest.is_empty()))
        .collect();
    // Settled as they are: not looked at again.
    for (object, row) in &absent {
        taken_in(db, site_owner, object, "", Some(row)).await?;
    }
    if objects.is_empty() && forgotten.is_empty() && newly.is_empty() {
        return Ok(Some(0));
    }

    let mut touched: BTreeSet<Kind> = entities.keys().map(|(kind, _)| *kind).collect();
    if !fields.is_empty() {
        touched.insert(Kind::Persona);
    }
    // Her looks are written whole: her persona, her wardrobe and which set
    // each end wears go in together.
    let mut planned = touched.clone();
    if touched.contains(&Kind::Persona) || touched.contains(&Kind::Outfit) {
        planned.extend([Kind::Persona, Kind::Outfit, Kind::Wearing]);
    }
    let mut plan: Vec<EntityVersion> = Vec::new();
    let mut writes = Vec::new();
    let mut removes = Vec::new();
    // Records gone on another end, other than outfits (a merge settles where
    // those go): they go from the site's tables as a forgotten one does.
    let mut went: Vec<String> = Vec::new();
    for kind in planned.iter().copied() {
        let mut have: BTreeMap<String, EntityVersion> =
            snapshot::of_kind(db, &pictures, site_owner, kind, None, EVERY)
                .await?
                .into_iter()
                .map(|entity| (entity.id.clone(), entity))
                .collect();
        if kind == Kind::Persona && !fields.is_empty() {
            let Some(mut persona) = have.remove(myriad_persona_sync::entity::PERSONA_ID) else {
                tracing::warn!("[her-log] her persona came from another end and the site has none");
                continue;
            };
            let mut body: PersonaBody = persona
                .body_as()
                .map_err(|error| Error::Refused(error.to_string()))?;
            body.fields.extend(fields.clone());
            persona = EntityVersion::new(
                Kind::Persona,
                persona.id.clone(),
                persona.rev.clone(),
                persona.origin.clone(),
                State::Live,
                &body,
            )
            .map_err(|error| Error::Refused(error.to_string()))?;
            writes.push(write_of(Kind::Persona, &persona.id, true));
            plan.push(persona);
        }
        for ((of, id), entity) in &entities {
            if *of != kind {
                continue;
            }
            let replaces = have.remove(id).is_some();
            if entity.state == State::Deleted {
                if replaces && kind == Kind::Outfit {
                    removes.push(write_of(kind, id, true));
                } else if replaces {
                    went.push(state_object(kind.as_str(), id));
                }
                continue;
            }
            writes.push(write_of(kind, id, replaces));
            plan.push(entity.clone());
        }
        plan.extend(have.into_values());
    }

    let outfits = removes.len();
    let txn = db.begin().await?;
    // As comparing does, before her records and what was last said of them:
    // the two write the same rows, each in an order of its own.
    one_at_a_time(&txn, site_owner).await?;
    // What was known and taken of them was read before the lock: a comparison
    // that held it meanwhile may have written a newer one of the site's own
    // (and what it last said of it), which an older one from another end is
    // not to be written over. Read again; changed, all of it is read again.
    let (known_now, took_now) = (
        self::known(&txn, site_owner).await?,
        self::took(&txn, site_owner).await?,
    );
    let mut looked = objects.keys().chain(&forgotten).chain(refused.keys());
    if looked.any(|object| {
        known_now.get(object) != known.get(object) || took_now.get(object) != took.get(object)
    }) {
        txn.rollback().await?;
        return Ok(None);
    }
    let rig = crate::services::persona_sync::merge::land_records(
        &txn, site_owner, plan, writes, removes, &urls, &rigs,
    )
    .await
    .map_err(|error| Error::Refused(format!("{error:?}")))?;
    for object in &went {
        remove_here(&txn, site_owner, object).await?;
    }
    for object in &forgotten {
        remove_here(&txn, site_owner, object).await?;
        drop_known(&txn, site_owner, object).await?;
    }
    // What the site has of them now is what the log has: the next comparison
    // writes none of it back.
    let now = records_on(
        &txn,
        &pictures,
        &owner,
        &touched.into_iter().collect::<Vec<_>>(),
        0,
    )
    .await?;
    // One gone here as her log has it keeps no digest, so the next comparison
    // writes nothing of it.
    for (object, row) in &objects {
        let digest = now.get(object).map(|record| record.digest.as_str());
        taken_in(&txn, site_owner, object, digest.unwrap_or(""), Some(row)).await?;
    }
    // One not taken as gone keeps no digest either: the site has it and her
    // log has it gone, so the next comparison writes it live.
    for object in refused.keys() {
        match objects.get(object).or_else(|| stands.get(object)) {
            Some(row) => taken_in(&txn, site_owner, object, "", Some(row)).await?,
            None => keep(&txn, site_owner, object, "").await?,
        }
    }
    txn.commit().await?;
    let going = went.len() + outfits;
    if going > MANY_GONE {
        tracing::warn!(
            gone = going,
            kinds = %gone::by_kind(went.iter().map(String::as_str)),
            outfits,
            "[her-log] many of her records went here as another end wrote them gone"
        );
    }
    if !newly.is_empty() {
        let because = |why: Refused| {
            newly
                .iter()
                .filter(|o| refused.get(**o) == Some(&why))
                .count()
        };
        tracing::warn!(
            records = newly.len(),
            kinds = %gone::by_kind(newly.iter().map(|object| object.as_str())),
            not_holder = because(Refused::NotHolder),
            after_handover = because(Refused::AfterHandover),
            concurrent = because(Refused::Concurrent),
            not_theirs = because(Refused::NotTheirs),
            "[her-log] records written as gone by an end whose word it is not were kept"
        );
        // Her log has them live again, before another end takes them as gone:
        // at once while she is here, else as she is back (or caught up).
        if super::pen::here()
            && let Err(error) = sync_within(db, root, site_owner).await
        {
            tracing::warn!(%error, "[her-log] records kept were not written live again yet");
        }
    }
    // Memories taken back on another end came with its times: her nodes
    // are swept again before they are next read.
    crate::services::agent::merope::memory_nodes::forget::sweep_again(site_owner);
    if let Some(Some(rig)) = rig {
        crate::services::merope_rig::mirror_active_asset(Some(rig)).await;
    }
    Ok(Some(objects.len() + forgotten.len()))
}

/// Whether a row's body says its record is gone (a persona field, null, is a
/// field with no value).
fn says_gone(body: &Value) -> bool {
    body.get("state").and_then(Value::as_str) == Some("deleted")
}

fn write_of(kind: Kind, id: &str, replaces: bool) -> myriad_persona_sync::merge::Write {
    myriad_persona_sync::merge::Write {
        kind,
        id: id.to_string(),
        replaces,
        from: Some(myriad_persona_sync::merge::Side::Other),
    }
}

/// A record gone or forgotten on another end goes from the site's tables.
/// Her persona, her looks and the records she has one of (her anchor, her
/// pace, what she is doing) never go that way, only written again.
async fn remove_here<C: ConnectionTrait>(db: &C, user: i32, object: &str) -> Result<(), Error> {
    use crate::services::agent::merope::api::sync as her;
    let Some((kind, id)) = object
        .strip_prefix("state:")
        .and_then(|rest| rest.split_once(':'))
    else {
        return Ok(());
    };
    let (sql, values): (&str, Vec<sea_orm::Value>) = match kind {
        "affect_event" => (
            "DELETE FROM agent_affect_events WHERE user_id = $1 AND id = $2",
            vec![user.into(), id.into()],
        ),
        // The books she follows are one list (`reading`; a single one,
        // `following`, before it).
        "serial_following" => {
            db.execute_raw(Statement::from_sql_and_values(
                db.get_database_backend(),
                "DELETE FROM runtime_registry WHERE namespace = $1 AND record_id = 'following' \
                 AND payload->>'id' = $2",
                vec![her::SERIAL_NAMESPACE.into(), id.into()],
            ))
            .await?;
            (
                "UPDATE runtime_registry SET payload = COALESCE((SELECT jsonb_agg(book) \
                 FROM jsonb_array_elements(payload) AS book WHERE book->>'id' IS DISTINCT FROM $2), \
                 '[]'::jsonb) WHERE namespace = $1 AND record_id = 'reading' \
                 AND jsonb_typeof(payload) = 'array'",
                vec![her::SERIAL_NAMESPACE.into(), id.into()],
            )
        }
        "diary" => (
            "DELETE FROM agent_diary WHERE user_id = $1 AND id = $2",
            vec![user.into(), id.into()],
        ),
        "intention" => (
            "DELETE FROM agent_intentions WHERE user_id = $1 AND id = $2",
            vec![user.into(), id.into()],
        ),
        "sticker" => (
            "DELETE FROM merope_stickers WHERE venue IS NULL AND id = $1",
            vec![id.into()],
        ),
        "proactive_line" => match id.strip_prefix("say_") {
            Some(say) => (
                "DELETE FROM agent_proactive_messages WHERE user_id = $1 AND say_id = $2",
                vec![user.into(), say.into()],
            ),
            None => match id.strip_prefix("pro_").and_then(|n| n.parse::<i64>().ok()) {
                Some(number) => (
                    "DELETE FROM agent_proactive_messages WHERE user_id = $1 AND id = $2",
                    vec![user.into(), number.into()],
                ),
                None => return Ok(()),
            },
        },
        "vitals_day" => (
            "DELETE FROM runtime_registry WHERE namespace = $1 AND record_id = $2",
            vec![
                her::VITALS_NAMESPACE.into(),
                format!("day:{}", id.split('@').next().unwrap_or_default()).into(),
            ],
        ),
        "serial_work" => (
            "DELETE FROM runtime_registry WHERE namespace = $1 AND record_id = $2",
            vec![her::SERIAL_NAMESPACE.into(), format!("work:{id}").into()],
        ),
        // The one the site keeps, when it is the one gone: about the owner
        // (`owner`), or her own (`own`). One that came in its place stays.
        "on_mind" => (
            "DELETE FROM runtime_registry WHERE namespace = $1 AND record_id = $2 \
             AND CASE WHEN $3 THEN payload->>'about' = $4 \
               ELSE jsonb_typeof(payload->'about') IS DISTINCT FROM 'number' END",
            vec![
                her::ON_MIND_NAMESPACE.into(),
                her::ON_MIND_RECORD.into(),
                (id == myriad_persona_sync::entity::ON_MIND_OWNER_ID).into(),
                user.to_string().into(),
            ],
        ),
        _ => return Ok(()),
    };
    db.execute_raw(Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        values,
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "state_on_mind_tests.rs"]
mod on_mind_tests;
