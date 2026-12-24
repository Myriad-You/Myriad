//! The site admin's view of all of her memory, sorted by whose it is.
//!
//! Memory belongs to one of three places, and they never mix:
//! - hers: what she lived on her own (experiences, views, her days); it names
//!   no one;
//! - a person's: what she learned about one person in private with them,
//!   what only the two of them share, what she noticed them playing;
//! - a group's: what a group heard, that group's bits, her notes on people
//!   there from outside the community.
//!
//! Each row also has a finer category from where it came. The admin may read
//! and edit any of it, and have her forget any of it: forgetting deletes the
//! memory, every earlier version of it, what was derived from them and what
//! they came from ([`super::origins`]), so nothing of what it said is kept
//! and nothing teaches it to her again ([`forget_any`]).

use sea_orm::{
    ColumnTrait, ConnectionTrait, DbErr, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait, sea_query::Expr,
};

use crate::models::entities::{agent_memories, agent_messages, agent_sessions};
use crate::services::agent::merope::memory_nodes::{forget as nodes, forget_locks};

use super::unified::{MemoryKind, OWN_EXPERIENCE, OWN_VENUE, OWN_VIEW, normalize_content};

/// Whose memory a row is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whose {
    Hers,
    Person(i32),
    /// A group, as sessions know it (`telegram:-100123`).
    Group(String),
}

pub fn whose(row: &agent_memories::Model) -> Whose {
    if let Some(group) = row.venue.strip_prefix("group:") {
        return Whose::Group(group.to_string());
    }
    match row.user_id {
        Some(user_id) if row.venue != OWN_VENUE => Whose::Person(user_id),
        _ => Whose::Hers,
    }
}

/// Where a row came from, finer than whose it is.
pub fn category(row: &agent_memories::Model) -> &'static str {
    let source = row.source.as_str();
    match whose(row) {
        Whose::Hers => match source {
            s if s == OWN_EXPERIENCE => "experience",
            s if s == OWN_VIEW => "view",
            "narrative" => "day",
            "self" => "self",
            "corrected" => "corrected",
            "question" => "question",
            _ => "other",
        },
        Whose::Person(_) => match source {
            "chat" | super::unified::ASKED_SOURCE | super::unified::LEFT_ALONE_SOURCE => "chat",
            "chat_note" => "note",
            "event" => "event",
            "lookup" => "lookup",
            "import" => "import",
            "presence" => "playing",
            "game" => "game",
            "bit" => "bit",
            "thread" => "thread",
            "work" if row.kind == MemoryKind::Done.as_str() => "done",
            "work" => "work",
            s if s == super::unified::WORK_TRIED_SOURCE => "tried",
            _ => "other",
        },
        Whose::Group(_) => match source {
            "bit" => "bit",
            "stranger" => "stranger",
            _ => "learned",
        },
    }
}

/// Every active memory, newest first.
pub async fn list_all<C: ConnectionTrait>(
    db: &C,
    limit: u64,
) -> Result<Vec<agent_memories::Model>, DbErr> {
    agent_memories::Entity::find()
        .filter(agent_memories::Column::InvalidAt.is_null())
        .order_by_desc(agent_memories::Column::CreatedAt)
        .limit(limit)
        .all(db)
        .await
}

/// When the words of a row changed, as it is given `$1` to say, `$2` being
/// now: later than whatever was kept before, though the clock is slow, so
/// the change never reads as older than the words it was made of. One saved
/// as it was has changed nothing.
const CHANGED_AT: &str = "CASE WHEN btrim(content, E' \\t\\r\\n') = $1 THEN words_at \
    ELSE GREATEST($2::timestamptz, words_at + interval '1 millisecond') END";

/// Edit any active memory. Returns whether a row changed.
pub async fn update_any<C: ConnectionTrait>(
    db: &C,
    id: &str,
    content: &str,
) -> Result<bool, DbErr> {
    let content = normalize_content(content);
    if content.is_empty() {
        return Ok(false);
    }
    let now = crate::clock::now().fixed_offset();
    let result = agent_memories::Entity::update_many()
        .set(agent_memories::ActiveModel {
            content: Set(content.clone()),
            updated_at: Set(now),
            ..Default::default()
        })
        .col_expr(
            agent_memories::Column::WordsAt,
            Expr::cust_with_values(CHANGED_AT, [sea_orm::Value::from(content), now.into()]),
        )
        .filter(agent_memories::Column::InvalidAt.is_null())
        .filter(agent_memories::Column::Id.eq(id))
        // Until when they are to be left alone is in what it rests on, not
        // in its words: changed there, nothing would be.
        .filter(agent_memories::Column::Source.ne(super::unified::LEFT_ALONE_SOURCE))
        .exec(db)
        .await?;
    Ok(result.rows_affected == 1)
}

/// Has her forget any active memory, truly: the row, every earlier version
/// of it (what it replaced, and what those replaced, along the replacement
/// edges, the short notes a lasting memory was kept from among them), what
/// was derived from them (their meaning vectors and cues, by the foreign
/// keys) and the words they came from ([`super::origins::forget`]) are
/// deleted in one transaction. Nothing of what they said is kept, not even
/// to stop it being learned again: what would teach it again goes instead.
/// The lines it came from that are in her log (the owner's private talk
/// while it syncs) are forgotten there too, so on every end
/// ([`crate::services::her_log::talk::forget_lines`]), and so is the memory,
/// every version of it ([`crate::services::her_log::memories::forget_on`]).
/// Returns whether there was such a memory.
///
/// The database frees the deleted rows' space at its next vacuum; its write-
/// ahead log and the deployment's backups are outside what this reaches.
pub async fn forget_any(db: &sea_orm::DatabaseConnection, id: &str) -> Result<bool, DbErr> {
    forget_all(db, &[id.to_string()]).await
}

/// [`forget_any`], of each of `ids` at once: gone for one of them, what they
/// quote in the same words is not looked for in another line for the next.
/// What lines of hers that went with them taught her goes in the same
/// forgetting ([`gather`]). Returns whether there was such a memory.
pub async fn forget_all(db: &sea_orm::DatabaseConnection, ids: &[String]) -> Result<bool, DbErr> {
    let Some(lines) = forget_memories(db, ids).await? else {
        return Ok(false);
    };
    crate::services::her_log::talk::forget_lines(db, &lines).await;
    Ok(true)
}

/// [`forget_any`] here only, of each of `ids` at once: the lines they took,
/// or none when there was no such memory.
async fn forget_memories(
    db: &sea_orm::DatabaseConnection,
    ids: &[String],
) -> Result<Option<Vec<super::origins::Gone>>, DbErr> {
    let site_owner = crate::services::principal::site_owner_id(db).await?;
    let txn = db.begin().await?;
    // Before any row: queued memory work takes this lock, then writes rows.
    crate::services::agent::merope::store::memory_jobs::lock(&txn)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    let cascade = gather(&txn, ids, Vec::new()).await?;
    if cascade.doomed.is_empty() {
        txn.commit().await?;
        return Ok(None);
    }
    finish(&txn, site_owner, &cascade, &[]).await?;
    txn.commit().await?;
    after_kept(&cascade, None);
    Ok(Some(cascade.lines))
}

/// Once a forgetting is kept: how talk with each person it took something
/// of left her goes again (`merope::inner`), as it went in the forgetting,
/// for a reflection begun before it was kept could still read what went.
pub(crate) fn after_kept(cascade: &Cascade, user_id: Option<i32>) {
    let mut people: std::collections::BTreeSet<i32> = (cascade.rows.iter())
        .filter_map(|row| row.user_id.filter(|id| *id > 0))
        .collect();
    people.extend(user_id);
    for person in people {
        crate::services::agent::merope::inner::forget_of(person);
    }
}

/// What one forgetting takes, gathered on its transaction ([`gather`]) and
/// then let go of there ([`finish`]): nothing of it is left for after the
/// transaction, so nothing of it can be left behind.
#[derive(Default)]
pub(crate) struct Cascade {
    /// The memories, with their earlier versions.
    doomed: Vec<String>,
    rows: Vec<agent_memories::Model>,
    /// The lines that went.
    pub(crate) lines: Vec<super::origins::Gone>,
    /// The notes of her chat diary that went with them (whose,
    /// `agent_diary.id`), forgotten in her log after the node locks.
    pub(crate) diary: Vec<(i32, String)>,
}

/// On `txn`, holding the memory-work lock: the memories `ids` (those still
/// held) with their earlier versions and the words they came from
/// ([`super::origins::forget`]), and what lines of hers that went (with
/// them, or in `lines`, gone already) taught her, with theirs, and so on,
/// at most [`TAKEN_ALONG_STEPS`] times. One found only by a line's words
/// ([`super::origins::Gone::alike`]) goes but takes no line: another of
/// hers saying the same may answer something else.
pub(crate) async fn gather<C: ConnectionTrait>(
    txn: &C,
    ids: &[String],
    lines: Vec<super::origins::Gone>,
) -> Result<Cascade, DbErr> {
    let (mut told, mut alike) = super::origins::Gone::taught_by(&lines);
    told.extend(ids.iter().cloned());
    let mut cascade = Cascade {
        lines,
        ..Cascade::default()
    };
    for _ in 0..TAKEN_ALONG_STEPS {
        let told_rows = versions(txn, &told, &cascade.doomed).await?;
        cascade.doomed.extend(told_rows.iter().map(|row| row.id.clone()));
        let alike_rows = versions(txn, &alike, &cascade.doomed).await?;
        cascade.doomed.extend(alike_rows.iter().map(|row| row.id.clone()));
        if told_rows.is_empty() && alike_rows.is_empty() {
            break;
        }
        let took = super::origins::forget(txn, &told_rows).await?;
        (told, alike) = super::origins::Gone::taught_by(&took.lines);
        cascade.rows.extend(told_rows.into_iter().chain(alike_rows));
        cascade.lines.extend(took.lines);
        cascade.diary.extend(took.diary);
    }
    Ok(cascade)
}

/// Of `ids`, those still held and not in `seen`, with their earlier
/// versions (what they replaced, and what those replaced).
async fn versions<C: ConnectionTrait>(
    txn: &C,
    ids: &[String],
    seen: &[String],
) -> Result<Vec<agent_memories::Model>, DbErr> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut doomed: Vec<String> = agent_memories::Entity::find()
        .filter(agent_memories::Column::Id.is_in(ids.iter().cloned()))
        .filter(agent_memories::Column::Id.is_not_in(seen.iter().cloned()))
        .filter(agent_memories::Column::InvalidAt.is_null())
        .all(txn)
        .await?
        .into_iter()
        .map(|row| row.id)
        .collect();
    if doomed.is_empty() {
        return Ok(Vec::new());
    }
    let mut frontier = doomed.clone();
    for _ in 0..LINEAGE_STEPS {
        if frontier.is_empty() {
            break;
        }
        frontier = agent_memories::Entity::find()
            .filter(agent_memories::Column::SupersededBy.is_in(frontier))
            .filter(agent_memories::Column::Id.is_not_in(doomed.clone()))
            .filter(agent_memories::Column::Id.is_not_in(seen.iter().cloned()))
            .all(txn)
            .await?
            .into_iter()
            .map(|earlier| earlier.id)
            .collect();
        doomed.extend(frontier.iter().cloned());
    }
    agent_memories::Entity::find()
        .filter(agent_memories::Column::Id.is_in(doomed))
        .all(txn)
        .await
}

/// Lets go of what `cascade` gathered, on `txn`: under the locks of where
/// it, and `also` (memories gone another way in it), may be named; in her
/// log (a forget, never a retire, so every end lets every version go; and
/// every line, with what else her log holds of what she said in it), on her
/// nodes (its entries, the spans of those lines, a topic left empty:
/// `merope::memory_nodes::forget`), kept as forgotten so no copy elsewhere
/// brings them back (under the person, or hers under the site owner), and
/// its memories deleted, as is how the talk just left her with each person
/// whose they are (`merope::inner`).
pub(crate) async fn finish(
    txn: &sea_orm::DatabaseTransaction,
    site_owner: Option<i32>,
    cascade: &Cascade,
    also: &[String],
) -> Result<(), DbErr> {
    let mut named = cascade.doomed.clone();
    named.extend(also.iter().cloned());
    let ids: Vec<i32> = cascade.lines.iter().map(|line| line.id).collect();
    forget_locks::lock_for(txn, site_owner, &named, &cascade.lines)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    let said: Vec<String> = (cascade.lines.iter())
        .flat_map(|line| line.records.iter().cloned())
        .collect();
    // Her log's, every audience it is written a forget in here, before a row
    // it may wait for goes (what was last said of them, the memories) and
    // before the server's clock: comparing holds those as it writes to it,
    // and a writer of a group's holds its own as it waits for the clock.
    crate::services::her_log::memories::before_forgetting(txn, site_owner, &said)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    let forgotten = crate::services::her_log::memories::forget_on(txn, site_owner, &cascade.doomed)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    // Her chat diary's notes that went, the site owner's in her log: after
    // the node locks, as every writer of the log takes them.
    if let Some(owner) = site_owner {
        let notes: Vec<String> = (cascade.diary.iter())
            .filter(|(whose, _)| *whose == owner)
            .map(|(_, id)| format!("state:diary:{id}"))
            .collect();
        crate::services::her_log::state::forget_on(txn, owner, &notes)
            .await
            .map_err(|error| DbErr::Custom(error.to_string()))?;
    }
    crate::services::her_log::talk::forget_said_on(txn, site_owner, &said).await;
    crate::services::her_log::talk::forget_lines_on(txn, site_owner, &cascade.lines).await;
    nodes::forget(txn, &named, &ids)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    for row in &cascade.rows {
        if let Some(user_id) = row.user_id.filter(|id| *id > 0) {
            crate::services::agent::merope::inner::forget_of(user_id);
        }
        if let Some(user_id) = row.user_id.filter(|id| *id > 0).or(site_owner) {
            super::forgotten::keep(txn, user_id, super::forgotten::MEMORY, &[row.id.clone()])
                .await?;
        }
    }
    agent_memories::Entity::delete_many()
        .filter(agent_memories::Column::Id.is_in(cascade.doomed.clone()))
        .exec(txn)
        .await?;
    forgotten
        .let_go(txn)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))
}

/// Has her forget one line of a conversation of `user_id`'s, truly (D6-g):
/// the memories it taught her ([`super::origins::quoting`], each as
/// [`forget_any`] forgets one: with its earlier versions and the words they
/// came from), the same words in her chat diary and queued work, what rests
/// on it on her nodes, and the line with her answer to it, as a memory
/// forgotten takes the lines it came from, whether it taught her anything or
/// not, and in the same forgetting what her answer taught her ([`gather`]).
/// A line of any kind goes (a card, a line of the system); only theirs and
/// hers are looked through for what they taught. Then, in her log, every
/// line that went
/// ([`crate::services::her_log::talk::forget_lines`]). The lines that went,
/// the line first, or none when the conversation has no such line of
/// theirs.
pub async fn forget_line(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    session_id: &str,
    message_id: i32,
) -> Result<Option<Vec<super::origins::Gone>>, DbErr> {
    let Some(session) = agent_sessions::Entity::find_by_id(session_id.to_string())
        .filter(agent_sessions::Column::UserId.eq(user_id))
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    let Some(line) = agent_messages::Entity::find_by_id(message_id)
        .filter(agent_messages::Column::SessionId.eq(session_id))
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    let site_owner = crate::services::principal::site_owner_id(db).await?;
    let place = crate::services::agent::sessions::session_venue(session.context.as_ref());
    let mut gone = vec![super::origins::Gone::of(&line)];
    let quotable = super::origins::Quotable {
        id: line.id,
        role: &line.role,
        content: &line.content,
        at: line.created_at,
    };
    // Looked for again once nothing else can be written: what going over the
    // talk kept of it meanwhile goes too.
    let said = ["user", "assistant"].contains(&line.role.as_str());
    let mut tries = 0;
    let txn = loop {
        // At once: gone for one of them, what they quote in the same words is
        // not looked for in another line for the next.
        let taught = if said {
            super::origins::quoting(db, user_id, place.as_deref(), &quotable).await?
        } else {
            Vec::new()
        };
        gone.extend((forget_memories(db, &taught).await?).into_iter().flatten());
        let txn = db.begin().await?;
        crate::services::agent::merope::store::memory_jobs::lock(&txn)
            .await
            .map_err(|error| DbErr::Custom(error.to_string()))?;
        tries += 1;
        if tries >= LOOKS
            || !said
            || super::origins::quoting(&txn, user_id, place.as_deref(), &quotable)
                .await?
                .is_empty()
        {
            break txn;
        }
        txn.rollback().await?;
    };
    let took = let_line_go(&txn, site_owner, user_id, &line, gone[0].clone()).await?;
    txn.commit().await?;
    crate::services::agent::merope::inner::forget_of(user_id);
    gone[0] = took[0].clone();
    gone.extend(took.into_iter().skip(1));
    let mut seen = std::collections::BTreeSet::new();
    gone.retain(|line| seen.insert(line.id));
    crate::services::her_log::talk::forget_lines(db, &gone).await;
    Ok(Some(gone))
}

/// The last of [`forget_line`], on `txn` holding the memory-work lock: what
/// `line` left of itself in her chat diary and queued work, the line
/// whatever it is with her answer to it when it is theirs (unless a memory
/// it taught took them already), in this forgetting what lines of hers
/// among them taught her, and the line kept as forgotten. The lines that
/// went, the line (`first`, as it was) first.
async fn let_line_go(
    txn: &sea_orm::DatabaseTransaction,
    site_owner: Option<i32>,
    user_id: i32,
    line: &agent_messages::Model,
    first: super::origins::Gone,
) -> Result<Vec<super::origins::Gone>, DbErr> {
    let notes =
        super::origins::forget_line_traces(txn, user_id, &line.content, line.created_at).await?;
    let mut now = vec![first];
    for took in super::origins::delete_line(txn, user_id, line.id).await? {
        if took.id == line.id {
            now[0] = took;
        } else {
            now.push(took);
        }
    }
    let mut cascade = gather(txn, &[], now).await?;
    cascade.diary.extend(notes.into_iter().map(|id| (user_id, id)));
    finish(txn, site_owner, &cascade, &[]).await?;
    super::forgotten::keep(
        txn,
        user_id,
        super::forgotten::LINE,
        &[super::forgotten::line_mark(
            &line.role,
            line.created_at.timestamp_micros(),
            &line.content,
        )],
    )
    .await?;
    let id = line.id.to_string();
    super::forgotten::keep(txn, user_id, super::forgotten::MESSAGE, &[id]).await?;
    txn.execute_raw(sea_orm::Statement::from_sql_and_values(
        sea_orm::DatabaseBackend::Postgres,
        "UPDATE agent_sessions SET message_count = \
           (SELECT COUNT(*) FROM agent_messages WHERE session_id = $1) WHERE id = $1",
        [line.session_id.clone().into()],
    ))
    .await?;
    let mut lines = cascade.lines;
    let mut seen = std::collections::BTreeSet::new();
    lines.retain(|line| seen.insert(line.id));
    Ok(lines)
}

/// Her line `line_id`, just written into `user_id`'s `session_id`: when it is
/// her answer to a line of theirs in that conversation that was forgotten
/// before it came (with no answer there to go with it:
/// [`super::forgotten::ANSWER_DUE`]), it goes as it lands, as forgetting
/// that line would have taken it ([`forget_line`]), here and in her log, and
/// what said it was due goes in the same transaction. An answer is one asked
/// for, said within [`super::origins::ANSWERED_WITHIN`] after that line, with
/// no line of theirs in the conversation since. Whether it went.
///
/// No reply waits on memory work it has nothing to do with: what is due is
/// looked for first with no lock; when nothing is, only a forgetting of
/// lines in this same conversation that has not committed yet is waited for
/// (its hold on the conversation, [`super::origins::hold`]) and what is due
/// looked for again. Only when something is due is the memory-work lock
/// taken, and it looked for once more under it.
pub(crate) async fn answer_came_late(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    session_id: &str,
    line_id: i32,
) -> Result<bool, DbErr> {
    let Some(line) = agent_messages::Entity::find_by_id(line_id)
        .filter(agent_messages::Column::SessionId.eq(session_id))
        .filter(agent_messages::Column::Role.eq("assistant"))
        .one(db)
        .await?
    else {
        return Ok(false);
    };
    let asked = line.metadata.as_ref().is_none_or(|metadata| {
        metadata.get("piece").is_none_or(|piece| piece.is_null())
            && metadata.get("unprompted").and_then(|on| on.as_bool()) != Some(true)
    });
    if !asked {
        return Ok(false);
    }
    let at = line.created_at.timestamp_micros();
    let before = crate::clock::now().fixed_offset() - super::origins::ANSWER_DUE_KEPT;
    super::forgotten::let_go_answers_due_before(db, user_id, before).await?;
    if answer_due_in(db, user_id, session_id, at).await?.is_none() {
        let waits = db.begin().await?;
        super::origins::hold(&waits, &[session_id.to_string()], true).await?;
        let due = answer_due_in(&waits, user_id, session_id, at).await?;
        waits.commit().await?;
        if due.is_none() {
            return Ok(false);
        }
    }
    let site_owner = crate::services::principal::site_owner_id(db).await?;
    let txn = db.begin().await?;
    crate::services::agent::merope::store::memory_jobs::lock(&txn)
        .await
        .map_err(|error| DbErr::Custom(error.to_string()))?;
    let Some(mark) = answer_due_in(&txn, user_id, session_id, at).await? else {
        txn.commit().await?;
        return Ok(false);
    };
    let Some(line) = agent_messages::Entity::find_by_id(line_id).one(&txn).await? else {
        txn.commit().await?;
        return Ok(false);
    };
    super::forgotten::let_go(&txn, user_id, super::forgotten::ANSWER_DUE, &[mark]).await?;
    let first = super::origins::Gone::of(&line);
    let gone = let_line_go(&txn, site_owner, user_id, &line, first).await?;
    txn.commit().await?;
    crate::services::agent::merope::inner::forget_of(user_id);
    crate::services::her_log::talk::forget_lines(db, &gone).await;
    Ok(true)
}

/// Of her line said at `at` (micros) in `user_id`'s `session_id`, asked
/// for: the mark of the line of theirs it answers there, forgotten before
/// it came ([`super::forgotten::ANSWER_DUE`]), when one is due: said within
/// [`super::origins::ANSWERED_WITHIN`] before it, with no line of theirs in
/// the conversation since. Wherever her line comes in (written here, copied
/// from her log, merged from a device's her): one that answers a line
/// forgotten does not stay.
pub(crate) async fn answer_due_in<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    session_id: &str,
    at: i64,
) -> Result<Option<String>, DbErr> {
    let within = super::origins::ANSWERED_WITHIN.num_microseconds().unwrap_or(i64::MAX);
    let due = super::forgotten::answers_due(db, user_id, Some(session_id), at - within, at).await?;
    for (mark, _, said) in due {
        if !theirs_since(db, user_id, Some(session_id), said, at).await? {
            return Ok(Some(mark));
        }
    }
    Ok(None)
}

/// For her line said at `at` copied from another end: the conversation of
/// `user_id`'s it answers a line forgotten in, when it does (a line of
/// theirs forgotten within [`super::origins::ANSWERED_WITHIN`] before it,
/// with no answer then, and no line of theirs since in any of their private
/// talks, where the copy may land: the one it answers is then surely that
/// line). None when it may answer another: it is copied as ever, and stays.
pub(crate) async fn answers_in<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    at: chrono::DateTime<chrono::FixedOffset>,
) -> Result<Option<String>, DbErr> {
    let at = at.timestamp_micros();
    let within = super::origins::ANSWERED_WITHIN.num_microseconds().unwrap_or(i64::MAX);
    let due = super::forgotten::answers_due(db, user_id, None, at - within, at).await?;
    for (_, session, said) in due {
        if !theirs_since(db, user_id, None, said, at).await? {
            return Ok(Some(session));
        }
    }
    Ok(None)
}

/// Whether `user_id` said anything in `session` (or, none, in any of their
/// private talks) after `from` and before `to` (micros).
async fn theirs_since<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    session: Option<&str>,
    from: i64,
    to: i64,
) -> Result<bool, DbErr> {
    let micros = |at: i64| {
        chrono::DateTime::from_timestamp_micros(at)
            .unwrap_or_default()
            .fixed_offset()
    };
    Ok(db
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT 1 AS one FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
             WHERE s.user_id = $1 AND m.role = 'user' AND m.created_at > $2 AND m.created_at < $3 \
               AND CASE WHEN $4::text IS NULL \
                 THEN COALESCE(s.context->>'mode', 'chat') = 'chat' \
                   AND (s.context->>'venue') IS NULL \
                 ELSE s.id = $4 END \
             LIMIT 1",
            [
                user_id.into(),
                micros(from).into(),
                micros(to).into(),
                session.map(str::to_string).into(),
            ],
        ))
        .await?
        .is_some())
}

/// Confirm a Work lesson or pattern still only tried (drawn from one run):
/// from now on Work goes about things by it. Returns whether one was.
pub async fn confirm_tried<C: ConnectionTrait>(db: &C, id: &str) -> Result<bool, DbErr> {
    super::work_memory::hold(db, id, 0.0).await
}

/// How many times what a line taught is looked for before it goes
/// ([`forget_line`]), should more be written of it each time.
const LOOKS: usize = 4;

/// How many times what lines of hers taken along taught her is gathered in
/// turn ([`gather`]): what those take along of hers may have taught her
/// more, but not on and on.
const TAKEN_ALONG_STEPS: usize = 8;

/// Steps followed either way along what replaced what: a loop in old rows
/// cannot keep it going.
const LINEAGE_STEPS: usize = 32;

/// How a memory came to be as it is, oldest first: the rows it replaced
/// (and what those replaced), itself, and what replaced it since. Retired
/// rows keep why (`invalid_reason`). For the admin reading the history,
/// never for recall. Empty when no such row.
pub async fn lineage<C: ConnectionTrait>(
    db: &C,
    id: &str,
) -> Result<Vec<agent_memories::Model>, DbErr> {
    let Some(row) = agent_memories::Entity::find_by_id(id.to_string())
        .one(db)
        .await?
    else {
        return Ok(Vec::new());
    };
    let mut seen = std::collections::HashSet::from([row.id.clone()]);
    // Back: whatever named one of these as what took its place.
    let mut before = Vec::new();
    let mut frontier = vec![row.id.clone()];
    for _ in 0..LINEAGE_STEPS {
        if frontier.is_empty() {
            break;
        }
        let replaced = agent_memories::Entity::find()
            .filter(agent_memories::Column::SupersededBy.is_in(frontier.clone()))
            .all(db)
            .await?;
        frontier = replaced
            .iter()
            .filter(|row| seen.insert(row.id.clone()))
            .map(|row| row.id.clone())
            .collect();
        before.extend(
            replaced
                .into_iter()
                .filter(|row| frontier.contains(&row.id)),
        );
    }
    // On: what took its place, and what took that one's.
    let mut after = Vec::new();
    let mut next = row.superseded_by.clone();
    for _ in 0..LINEAGE_STEPS {
        let Some(id) = next.take().filter(|id| seen.insert(id.clone())) else {
            break;
        };
        let Some(newer) = agent_memories::Entity::find_by_id(id).one(db).await? else {
            break;
        };
        next = newer.superseded_by.clone();
        after.push(newer);
    }
    let mut all = before;
    all.push(row);
    all.extend(after);
    all.sort_by_key(|row| row.created_at);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(user_id: Option<i32>, venue: &str, source: &str) -> agent_memories::Model {
        let now = crate::clock::now().fixed_offset();
        agent_memories::Model {
            id: "m".into(),
            user_id,
            kind: "fact".into(),
            content: "x".into(),
            evidence: None,
            speaker: "agent".into(),
            source: source.into(),
            venue: venue.into(),
            audience: serde_json::json!([]),
            concepts: serde_json::json!([]),
            importance: 0.5,
            access_count: 0,
            last_accessed_at: None,
            valid_from: now,
            invalid_at: None,
            invalid_reason: None,
            created_at: now,
            updated_at: now,
            superseded_by: None,
            origin: crate::services::agent::memory::unified::ORIGIN_SITE.into(),
            happened: None,
            refs: None,
            written_by: None,
            words_at: None,
        }
    }

    #[test]
    fn every_memory_is_hers_a_persons_or_a_groups() {
        let hers = row(None, "own", "doing");
        assert_eq!((whose(&hers), category(&hers)), (Whose::Hers, "experience"));
        let view = row(None, "own", "view");
        assert_eq!(category(&view), "view");
        let day = row(None, "own", "narrative");
        assert_eq!(category(&day), "day");

        let fact = row(Some(7), "private", "chat");
        assert_eq!((whose(&fact), category(&fact)), (Whose::Person(7), "chat"));
        let bit = row(Some(7), "private", "bit");
        assert_eq!(category(&bit), "bit");
        let lesson = row(Some(7), "private", "work");
        assert_eq!(category(&lesson), "work");
        let tried = row(Some(7), "private", "work_tried");
        assert_eq!(category(&tried), "tried");
        let mut done = row(Some(7), "private", "work");
        done.kind = "done".into();
        assert_eq!(category(&done), "done");

        // A group's rows are the group's, whichever member they are kept with.
        let learned = row(Some(7), "group:telegram:-100123", "chat");
        assert_eq!(
            (whose(&learned), category(&learned)),
            (Whose::Group("telegram:-100123".into()), "learned")
        );
        let stranger = row(None, "group:discord:22", "stranger");
        assert_eq!(
            (whose(&stranger), category(&stranger)),
            (Whose::Group("discord:22".into()), "stranger")
        );
    }

    /// The admin sees and manages hers, a person's and a group's alike.
    #[tokio::test]
    async fn the_admin_sees_every_place_and_can_edit_or_retire_any() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "memory_manage").await;
        let db = &schema.db;
        use sea_orm::ConnectionTrait;
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (31, 'ming');
             INSERT INTO agent_memories (id, user_id, kind, content, speaker, source, venue, audience, concepts, importance, access_count, valid_from, created_at, updated_at)
             VALUES ('own1', NULL, 'knowledge', '听了一首歌', 'agent', 'doing', 'own', '[]', '[]', 0.4, 0, NOW(), NOW(), NOW()),
                    ('p1', 31, 'fact', '喜欢猫', 'user', 'chat', 'private', '[31]', '[]', 0.5, 0, NOW(), NOW(), NOW()),
                    ('g1', NULL, 'fact', '在练吉他', 'agent', 'stranger', 'group:telegram:-100', '[]', '[]', 0.4, 0, NOW(), NOW(), NOW());",
        )
        .await
        .unwrap();
        let rows = list_all(db, 100).await.unwrap();
        let mut seen: Vec<(String, Whose, &str)> = rows
            .iter()
            .map(|row| (row.id.clone(), whose(row), category(row)))
            .collect();
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            vec![
                (
                    "g1".into(),
                    Whose::Group("telegram:-100".into()),
                    "stranger"
                ),
                ("own1".into(), Whose::Hers, "experience"),
                ("p1".into(), Whose::Person(31), "chat"),
            ]
        );
        assert!(update_any(db, "own1", "听了两首歌").await.unwrap());
        assert!(forget_any(db, "g1").await.unwrap());
        assert!(!forget_any(db, "g1").await.unwrap(), "already forgotten");
        assert!(
            agent_memories::Entity::find_by_id("g1".to_string())
                .one(db)
                .await
                .unwrap()
                .is_none(),
            "gone, not kept"
        );
        let left: Vec<String> = list_all(db, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.content)
            .collect();
        assert!(left.contains(&"听了两首歌".to_string()));
        assert_eq!(left.len(), 2);
        schema.drop().await;
    }

    /// Forgetting a memory takes its earlier versions and what was derived
    /// from them with it; a memory beside it stays.
    #[tokio::test]
    async fn forgetting_a_memory_deletes_its_earlier_versions_and_what_came_of_them() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "memory_forget").await;
        let db = &schema.db;
        use sea_orm::ConnectionTrait;
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (33, 'lan');
             INSERT INTO agent_memories (id, user_id, kind, content, speaker, source, venue, audience, concepts, importance, access_count, valid_from, invalid_at, invalid_reason, superseded_by, created_at, updated_at)
             VALUES ('a', 33, 'fact', '住在大阪', 'user', 'chat', 'private', '[33]', '[]', 0.5, 0, NOW(), NOW(), 'superseded', 'b', NOW() - INTERVAL '2 days', NOW()),
                    ('b', 33, 'fact', '搬去了京都', 'user', 'chat', 'private', '[33]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW() - INTERVAL '1 day', NOW()),
                    ('x', 33, 'fact', '喜欢猫', 'user', 'chat', 'private', '[33]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW(), NOW());
             INSERT INTO agent_memory_embeddings (memory_id, model, digest, vector, created_at)
             VALUES ('a', 'm', 'd', decode('00', 'hex'), NOW()), ('b', 'm', 'd', decode('00', 'hex'), NOW()), ('x', 'm', 'd', decode('00', 'hex'), NOW());
             INSERT INTO agent_memory_cues (memory_id, cues, created_at) VALUES ('b', '搬家', NOW());",
        )
        .await
        .unwrap();
        assert!(
            !forget_any(db, "a").await.unwrap(),
            "only an active memory is forgotten"
        );
        assert!(forget_any(db, "b").await.unwrap());
        let left: Vec<String> = agent_memories::Entity::find()
            .all(db)
            .await
            .unwrap()
            .into_iter()
            .map(|row| row.id)
            .collect();
        assert_eq!(left, ["x"]);
        let count = |sql: &'static str| async move {
            db.query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                sql.to_string(),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get_by_index::<i64>(0)
            .unwrap()
        };
        assert_eq!(
            count("SELECT COUNT(*) FROM agent_memory_embeddings").await,
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM agent_memory_cues").await, 0);
        schema.drop().await;
    }

    /// Forgetting takes the words it came from: the lines that said it in
    /// its place (with her answer), the same words in her diary and in work
    /// still queued, the notes it was kept from; for a day's line, the day.
    /// What another place or person said, or was said long before, stays.
    #[tokio::test]
    async fn forgetting_a_memory_deletes_the_words_it_came_from() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "memory_forget_origins").await;
        let db = &schema.db;
        use sea_orm::ConnectionTrait;
        // The day forgotten is two days back: the lines of the last hour fall
        // on today or, just past midnight, on yesterday, never on it.
        let that_day = crate::services::agent::merope::clock::today()
            .checked_sub_days(chrono::Days::new(2))
            .unwrap();
        let noon = crate::services::agent::merope::clock::day_start(that_day).unwrap()
            + chrono::Duration::hours(12);
        db.execute_unprepared(&format!(
            "INSERT INTO users (id, username) VALUES (34, 'mei'), (35, 'other');
             INSERT INTO agent_sessions (id, user_id, context, message_count, created_at, last_active_at)
             VALUES ('s-mei', 34, '{{\"mode\":\"chat\"}}', 6, NOW(), NOW()),
                    ('s-group', 34, '{{\"mode\":\"chat\",\"venue\":\"telegram:-1\"}}', 1, NOW(), NOW()),
                    ('s-other', 35, '{{\"mode\":\"chat\"}}', 1, NOW(), NOW());
             INSERT INTO agent_messages (session_id, role, content, created_at) VALUES
               ('s-mei', 'user', '我家  养了一只猫叫年糕', NOW() - INTERVAL '60 minutes'),
               ('s-mei', 'assistant', '年糕这个名字真好', NOW() - INTERVAL '59 minutes'),
               ('s-mei', 'user', '今天下雨了', NOW() - INTERVAL '30 minutes'),
               ('s-mei', 'assistant', '记得带伞', NOW() - INTERVAL '29 minutes'),
               ('s-mei', 'user', '养了一只猫叫年糕', NOW() - INTERVAL '3 days'),
               ('s-group', 'user', '养了一只猫叫年糕', NOW() - INTERVAL '60 minutes'),
               ('s-other', 'user', '养了一只猫叫年糕', NOW() - INTERVAL '60 minutes'),
               ('s-mei', 'user', '昨天的事', '{noon}'),
               ('s-mei', 'assistant', '昨天的回答', '{noon}'::timestamptz + INTERVAL '1 minute');
             INSERT INTO agent_diary (id, user_id, content, source, created_at) VALUES
               ('d1', 34, '我家 养了一只猫叫年糕', 'chat', NOW() - INTERVAL '60 minutes'),
               ('d2', 34, '今天下雨了', 'chat', NOW() - INTERVAL '30 minutes');
             INSERT INTO runtime_registry (namespace, record_id, owner_id, payload, expires_at) VALUES
               ('merope_memory_jobs', 'j-mei', 34, '{{\"owner\":34,\"data\":{{\"Chat\":{{\"user_text\":\"养了一只猫叫年糕\",\"reply\":\"\"}}}}}}', 9999999999),
               ('merope_memory_jobs', 'j-other', 35, '{{\"owner\":35,\"data\":{{\"Chat\":{{\"user_text\":\"养了一只猫叫年糕\",\"reply\":\"\"}}}}}}', 9999999999);
             INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, venue, audience, concepts, importance, access_count, valid_from, invalid_at, invalid_reason, superseded_by, created_at, updated_at)
             VALUES ('n', 34, 'fact', '养了猫', '养了一只猫叫年糕', 'user', 'chat_note', 'private', '[34]', '[]', 0.5, 0, NOW(), NOW(), 'settled', 'k', NOW() - INTERVAL '58 minutes', NOW()),
                    ('k', 34, 'fact', '家里有只猫叫年糕', '养了一只 猫叫年糕', 'user', 'chat', 'private', '[34]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW() - INTERVAL '40 minutes', NOW()),
                    ('w', 34, 'fact', '今天下雨', '今天下雨了', 'user', 'chat', 'private', '[34]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW(), NOW()),
                    ('day', 34, 'fact', '昨天聊了很多', '{{\"day\":\"{that_day}\"}}', 'agent', 'day_with', 'private', '[34]', '[]', 0.3, 0, NOW(), NULL, NULL, NULL, NOW(), NOW());"
        ))
        .await
        .unwrap();
        assert!(forget_any(db, "k").await.unwrap());
        let texts = |sql: &'static str| async move {
            db.query_all_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                sql.to_string(),
            ))
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get_by_index::<String>(0).unwrap())
            .collect::<Vec<String>>()
        };
        assert_eq!(
            texts("SELECT m.session_id || ':' || m.content FROM agent_messages m ORDER BY m.created_at, m.session_id").await,
            [
                "s-mei:养了一只猫叫年糕",
                "s-mei:昨天的事",
                "s-mei:昨天的回答",
                "s-group:养了一只猫叫年糕",
                "s-other:养了一只猫叫年糕",
                "s-mei:今天下雨了",
                "s-mei:记得带伞",
            ],
            "the line that said it and her answer go; elsewhere and long before stay"
        );
        assert_eq!(texts("SELECT id FROM agent_diary").await, ["d2"]);
        assert_eq!(
            texts("SELECT record_id FROM runtime_registry").await,
            ["j-other"]
        );
        assert_eq!(
            texts("SELECT id FROM agent_memories ORDER BY id").await,
            ["day", "w"]
        );
        assert_eq!(
            texts("SELECT message_count::text FROM agent_sessions WHERE id = 's-mei'").await,
            ["5"]
        );

        // A day's line is written from the whole day: the day goes with it.
        assert!(forget_any(db, "day").await.unwrap());
        assert_eq!(
            texts(
                "SELECT content FROM agent_messages WHERE session_id = 's-mei' ORDER BY created_at"
            )
            .await,
            ["养了一只猫叫年糕", "今天下雨了", "记得带伞"]
        );
        schema.drop().await;
    }

    /// A fact put together from several lines, gone over days after them:
    /// forgetting it takes each line it quotes, with her answer, and
    /// forgetting any of the lines takes it.
    #[tokio::test]
    async fn a_fact_of_several_lines_goes_with_each_of_them() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "memory_forget_merged").await;
        let db = &schema.db;
        use sea_orm::ConnectionTrait;
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (34, 'mei');
             INSERT INTO agent_sessions (id, user_id, context, message_count, created_at, last_active_at)
             VALUES ('s-mei', 34, '{\"mode\":\"chat\"}', 6, NOW(), NOW());
             INSERT INTO agent_messages (session_id, role, content, created_at) VALUES
               ('s-mei', 'user', '我家养了一只猫', NOW() - INTERVAL '50 hours'),
               ('s-mei', 'assistant', '叫什么呀', NOW() - INTERVAL '50 hours' + INTERVAL '1 minute'),
               ('s-mei', 'user', '它叫年糕', NOW() - INTERVAL '48 hours'),
               ('s-mei', 'user', '今天下雨了', NOW() - INTERVAL '47 hours'),
               ('s-mei', 'user', '我在学吉他', NOW() - INTERVAL '46 hours'),
               ('s-mei', 'user', '学到第三首了', NOW() - INTERVAL '45 hours');
             INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, venue, audience, concepts, importance, access_count, valid_from, created_at, updated_at)
             VALUES ('cat', 34, 'fact', '有只猫叫年糕', '我家养了一只猫 / 它叫年糕', 'user', 'chat', 'private', '[34]', '[]', 0.5, 0, NOW() - INTERVAL '50 hours', NOW(), NOW()),
                    ('guitar', 34, 'fact', '学吉他学到第三首', '我在学吉他 / 学到第三首了', 'user', 'chat', 'private', '[34]', '[]', 0.5, 0, NOW() - INTERVAL '46 hours', NOW(), NOW());",
        )
        .await
        .unwrap();
        let left = async || -> Vec<String> {
            db.query_all_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT content FROM agent_messages ORDER BY created_at",
            ))
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get_by_index::<String>(0).unwrap())
            .collect()
        };
        assert!(forget_any(db, "cat").await.unwrap());
        assert_eq!(
            left().await,
            ["今天下雨了", "我在学吉他", "学到第三首了"],
            "each line it quotes, and her answer"
        );
        let said = db
            .query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT created_at FROM agent_messages WHERE content = '学到第三首了'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "created_at")
            .unwrap();
        let quotable = super::super::origins::Quotable {
            id: 0,
            role: "user",
            content: "学到第三首了",
            at: said,
        };
        let taught = super::super::origins::quoting(db, 34, None, &quotable)
            .await
            .unwrap();
        assert_eq!(taught, ["guitar"]);
        schema.drop().await;
    }

    /// From any row of it, the admin reads what a memory replaced and what
    /// replaced it, retired rows with why.
    #[tokio::test]
    async fn a_memory_shows_what_it_replaced_and_what_replaced_it() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "memory_lineage").await;
        let db = &schema.db;
        use sea_orm::ConnectionTrait;
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (32, 'hua');
             INSERT INTO agent_memories (id, user_id, kind, content, speaker, source, venue, audience, concepts, importance, access_count, valid_from, invalid_at, invalid_reason, superseded_by, created_at, updated_at)
             VALUES ('a', 32, 'fact', '住在大阪', 'user', 'chat', 'private', '[32]', '[]', 0.5, 0, NOW(), NOW(), 'superseded', 'b', NOW() - INTERVAL '3 days', NOW()),
                    ('b', 32, 'fact', '搬去了京都', 'user', 'chat', 'private', '[32]', '[]', 0.5, 0, NOW(), NOW(), 'superseded', 'c', NOW() - INTERVAL '2 days', NOW()),
                    ('c', 32, 'fact', '又搬回了大阪', 'user', 'chat', 'private', '[32]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW() - INTERVAL '1 day', NOW()),
                    ('x', 32, 'fact', '喜欢猫', 'user', 'chat', 'private', '[32]', '[]', 0.5, 0, NOW(), NULL, NULL, NULL, NOW(), NOW());",
        )
        .await
        .unwrap();
        let ids = |rows: Vec<agent_memories::Model>| -> Vec<String> {
            rows.into_iter().map(|row| row.id).collect()
        };
        for from in ["a", "b", "c"] {
            assert_eq!(ids(lineage(db, from).await.unwrap()), ["a", "b", "c"]);
        }
        let middle = lineage(db, "b").await.unwrap();
        assert_eq!(middle[0].invalid_reason.as_deref(), Some("superseded"));
        assert_eq!(ids(lineage(db, "x").await.unwrap()), ["x"]);
        assert!(lineage(db, "missing").await.unwrap().is_empty());
        schema.drop().await;
    }
}
