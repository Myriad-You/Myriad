//! What the partner says to her in private, as rows of her log (D6): the
//! end that hears a line writes it, wherever her mind is, so another end
//! her mind moves to knows what was said there.
//!
//! - Only the owner's private chat with her (a chat session of the site
//!   owner's with no venue): groups, others' talk and Work are not written.
//! - Only the partner's half: hers is already `speech.said`.
//! - One segment a conversation, `segment:site_<session id>`, opened by a
//!   `segment.open` before its first line; each line is a `segment.line`
//!   with the message's id as its `line`.
//! - The site's picture links are taken out of the text and counted
//!   (`pictures`): the pictures stay here.
//! - Words in it someone else wrote, that they passed on (a forward,
//!   `sessions::PASSED`), are said by where they stand in the row's text
//!   (`passed`), once every side of theirs reads them ([`READS_PASSED`]):
//!   another end reads that part as passed on, never as theirs. A file
//!   they sent is named in the text, never its words.
//!
//! What another end heard and what she said there come back the other way
//! ([`fold`], D6-e): copies in the site's own conversations, which every
//! reader of them (her prompt, the panel, search) reads as any line. A copy
//! is never written to the log again.
//!
//! Forgetting a line is forgetting it on every end (D6-g): a line forgotten
//! here is a forget of its row ([`forget_lines`]); a row forgotten anywhere
//! takes its line here with what it taught her ([`fold`]).

use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, DatabaseTransaction, Statement,
    TransactionTrait,
};
use serde_json::{Value, json};

use myriad_persona_log::{
    Author, Row,
    payloads::{self, SegmentLine, SegmentOpen, SpeechSaid},
};

use super::{Error, NODE, keys, store};
use crate::services::agent::memory::origins::Gone;
use crate::services::agent::sessions::{self, PassedOn};

/// The core ABI that reads a `segment.line` saying what in it was passed on
/// (`passed`): a side below it would hold the line's body back, and get no
/// rows of the audience while one is to go.
pub(crate) const READS_PASSED: u32 = 7;

/// The partner said `text` (message `message` of session `session`) at
/// `at`, where `place` names (`web`, `app`, a chat app): kept in her log
/// when it is on and the owner syncs it. `passed` is what of `text` they
/// passed on (the message's `metadata.passed`). Never fails the message: a
/// line the log does not take stays on the site only.
pub async fn partner_said(
    db: &DatabaseConnection,
    session: &str,
    message: i32,
    text: &str,
    passed: &[PassedOn],
    at: DateTime<Utc>,
    place: &str,
) {
    if !super::enabled() {
        return;
    }
    let Ok(site_owner) = crate::services::site_owner::site_owner_user_id(db).await else {
        return;
    };
    if let Err(error) = keep(
        db,
        keys::root(),
        site_owner,
        session,
        message,
        text,
        passed,
        at,
        place,
    )
    .await
    {
        // Nothing writes it later: one that did not reach her log never
        // reaches the other ends.
        tracing::warn!(%error, "[her-log] the partner's line stays on the site only");
    }
}

/// [`partner_said`] for the site owner `site_owner`: the line's row, or
/// none when it is not one the log keeps.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn keep(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
    session: &str,
    message: i32,
    text: &str,
    passed: &[PassedOn],
    at: DateTime<Utc>,
    place: &str,
) -> Result<Option<Row>, Error> {
    if !private_with(db, session, site_owner).await? {
        return Ok(None);
    }
    if !store::account(db, site_owner)
        .await?
        .is_some_and(|account| account.on())
    {
        return Ok(None);
    }
    let (text, pictures, mut passed) = without_pictures_keeping(text, passed);
    if text.is_empty() && pictures == 0 {
        return Ok(None);
    }
    if !passed.is_empty()
        && !super::relay::every_side_reads(db, site_owner, READS_PASSED).await?
    {
        passed.clear();
    }
    let owner = super::owner(db, site_owner).await?;
    let audience = owner.personal();
    let object = format!("segment:{NODE}_{session}");
    let at = at.timestamp_millis();
    if !opened(db, site_owner, &audience, &object).await? {
        let open = SegmentOpen {
            at,
            place: place.to_string(),
        };
        store::write_owners(
            db,
            root,
            &owner,
            &audience,
            None,
            &object,
            "segment.open",
            &serde_json::to_value(open).unwrap_or_default(),
        )
        .await?;
    }
    let line = SegmentLine {
        at,
        text,
        line: Some(message.to_string()),
        reply_to: None,
        pictures: (pictures > 0).then_some(pictures),
        card: None,
        passed: (passed.into_iter())
            .map(|one| payloads::PassedOn {
                start: one.start,
                end: one.end,
                from: one.from,
            })
            .collect(),
    };
    let row = store::write_owners(
        db,
        root,
        &owner,
        &audience,
        None,
        &object,
        "segment.line",
        &serde_json::to_value(line).unwrap_or_default(),
    )
    .await?;
    // The line knows its row: forgotten anywhere, it goes here too.
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_messages SET log_row = $1 WHERE id = $2 AND session_id = $3",
        [row.id.clone().into(), message.into(), session.into()],
    ))
    .await?;
    Ok(Some(row))
}

/// Whether `session` is `user`'s private chat with her.
async fn private_with<C: ConnectionTrait>(db: &C, session: &str, user: i32) -> Result<bool, Error> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT context FROM agent_sessions WHERE id = $1 AND user_id = $2",
            [session.into(), user.into()],
        ))
        .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let context: Option<Value> = row.try_get("", "context")?;
    let context = context.unwrap_or_default();
    Ok(context.get("mode").and_then(Value::as_str) == Some("chat")
        && context.get("venue").is_none_or(Value::is_null))
}

/// Whether the segment `object` was opened in `audience` already.
async fn opened<C: ConnectionTrait>(
    db: &C,
    user: i32,
    audience: &str,
    object: &str,
) -> Result<bool, Error> {
    Ok(db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS one FROM agent_log_rows WHERE user_id = $1 AND audience = $2 \
             AND object = $3 AND kind = 'segment.open' LIMIT 1",
            [user.into(), audience.into(), object.into()],
        ))
        .await?
        .is_some())
}

/// How long after a conversation's last line a line said elsewhere still
/// goes on with it (D6-f); past that, it is a new conversation.
const GOES_ON_WITHIN_HOURS: i64 = 6;

/// Copies the lines of the site owner's private talk with her that another
/// of their ends wrote into her log (the partner's `segment.line`s, her
/// `speech.said`s) into the site's conversations, and forgets here the lines
/// whose row was forgotten (copies or not), with what they taught her. Each segment goes into one conversation, settled
/// the first time the site sees it: the private chat last talked in within
/// [`GOES_ON_WITHIN_HOURS`] before its first line, or a new one. Her lines go
/// into the conversation talked in last before she said them, or the latest
/// one. Each copy is at its row's time and says where it was said. Done
/// again any time, it copies nothing twice. How many copies it made.
pub async fn fold(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    site_owner: i32,
) -> Result<usize, Error> {
    let owner = super::owner(db, site_owner).await?;
    let audience = owner.personal();
    forget_forgotten(db, site_owner).await?;
    let mut rows = store::rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT r.envelope FROM agent_log_rows r \
             WHERE r.user_id = $1 AND r.audience = $2 AND r.origin <> $3 AND NOT r.forgotten \
               AND r.kind IN ('segment.line', 'speech.said') \
               AND NOT EXISTS (SELECT 1 FROM agent_messages m WHERE m.log_row = r.id)",
            [site_owner.into(), audience.clone().into(), NODE.into()],
        ))
        .await?,
    )?;
    rows.retain(|row| {
        matches!(
            (row.kind.as_str(), row.author),
            ("segment.line", Author::Owner) | ("speech.said", Author::Her)
        )
    });
    if rows.is_empty() {
        return Ok(0);
    }
    rows.sort_by(|a, b| a.hlc.cmp(&b.hlc).then_with(|| a.id.cmp(&b.id)));
    let held: Vec<&Row> = rows.iter().collect();
    let bodies = store::bodies(db, root, site_owner, &audience, &held).await?;
    let mut copied = 0;
    for row in &rows {
        // A body still to come is copied when it comes.
        let Some(body) = bodies.get(&row.id) else {
            continue;
        };
        let at = DateTime::<Utc>::from_timestamp_millis(row.hlc.wall_ms as i64).unwrap_or_default();
        let name = crate::services::persona_sync::lease::device_name(db, &row.origin)
            .await
            .ok()
            .flatten();
        let copy = match row.kind.as_str() {
            "segment.line" => {
                let Ok(line) = serde_json::from_value::<SegmentLine>(body.clone()) else {
                    continue;
                };
                let place = place_of(db, root, site_owner, &audience, &row.object).await?;
                let session = segment_session(db, site_owner, &row.object, at).await?;
                let mut metadata = json!({
                    "said": { "on": row.origin, "name": name, "place": place },
                    "pictures": line.pictures,
                });
                // What in it they passed on is kept as a line here keeps it.
                let passed: Vec<PassedOn> = (line.passed.iter())
                    .map(|one| PassedOn {
                        from: one.from.clone(),
                        start: one.start,
                        end: one.end,
                    })
                    .collect();
                let passed = sessions::standing(&line.text, &passed);
                if !passed.is_empty() {
                    metadata[sessions::PASSED] = json!(passed);
                }
                Copy {
                    session,
                    role: "user",
                    text: line.text,
                    metadata,
                }
            }
            _ => {
                let Ok(said) = serde_json::from_value::<SpeechSaid>(body.clone()) else {
                    continue;
                };
                // Said here for her mind on a PC: the line is here already.
                if bound_to_lent(db, site_owner, row, said.line.as_deref()).await? {
                    continue;
                }
                // Her answer to a line forgotten here before it came goes in
                // that line's conversation, to go there as it lands.
                use crate::services::agent::memory::manage;
                let due = if said.source == "reply" {
                    manage::answers_in(db, site_owner, at.fixed_offset()).await?
                } else {
                    None
                };
                let session = match due {
                    Some(session) => session,
                    None => match past_chat(db, site_owner, at).await? {
                        Some(session) => session,
                        None => match last_talked(db, site_owner, at, true).await? {
                            Some(session) => session,
                            None => new_private_chat(db, site_owner).await?,
                        },
                    },
                };
                let mut metadata = json!({
                    "said": { "on": row.origin, "name": name, "place": said.place },
                });
                use crate::services::agent::chat_prompt::{CUT_OFF_KEY, CUT_OFF_UNSENT};
                if said.extent == "none" {
                    metadata[CUT_OFF_KEY] = json!(CUT_OFF_UNSENT);
                } else if said.interrupted {
                    metadata[CUT_OFF_KEY] =
                        json!(crate::services::agent::chat_prompt::cut_off_kind(true));
                    if let Some(heard) = said.heard {
                        metadata["heardChars"] = json!(heard);
                    }
                }
                if said.source != "reply" {
                    metadata["unprompted"] = json!(true);
                }
                Copy {
                    session,
                    role: "assistant",
                    text: said.text,
                    metadata,
                }
            }
        };
        // Her answer to a line of theirs forgotten here before it came goes
        // as it lands (`memory::manage::answer_came_late`).
        let answers = copy.role == "assistant" && copy.metadata.get("unprompted").is_none();
        let session = copy.session.clone();
        let Some(line) = copy.write(db, row, at).await? else {
            continue;
        };
        copied += 1;
        if answers {
            use crate::services::agent::memory::manage::answer_came_late;
            // One that fails to go stays for now; the rest is copied all
            // the same.
            if let Err(error) = answer_came_late(db, site_owner, &session, line).await {
                tracing::warn!(%error, line, "[her-log] an answer to a forgotten line stays");
            }
        }
    }
    Ok(copied)
}

/// The metadata key of a line the site sent for her mind on a PC
/// (`channel_work::held::say_lent`): `<device>/<say id>`.
pub const LENT_SAY: &str = "lentSay";

/// Whether `row`, her `speech.said` of a say `line` she sent through the
/// site from her mind on a PC, is the line the site kept of that say: it
/// becomes that line's row (so forgetting either takes the other), and no
/// copy is made. Only a line of the site owner's, from the row's own device,
/// not yet any row's.
async fn bound_to_lent(
    db: &DatabaseConnection,
    site_owner: i32,
    row: &Row,
    line: Option<&str>,
) -> Result<bool, Error> {
    let Some(line) = line.filter(|line| !line.is_empty()) else {
        return Ok(false);
    };
    let bound = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_messages m SET log_row = $1 \
             FROM agent_sessions s \
             WHERE m.session_id = s.id AND s.user_id = $2 AND m.role = 'assistant' \
               AND m.log_row IS NULL AND (m.metadata->>$3) = $4",
            [
                row.id.clone().into(),
                site_owner.into(),
                LENT_SAY.into(),
                format!("{}/{line}", row.origin).into(),
            ],
        ))
        .await?
        .rows_affected();
    Ok(bound > 0)
}

/// Has her forget, on her log, the lines of the site owner's private talk
/// forgotten here (D6-g): a forget of each one's row, which every end takes,
/// and each forgets there what the line taught her. A line's row is the one
/// it is a copy of, the one it was written as (the partner's), or, hers, the
/// `speech.said` row of what she said (`agent_speech_said`, by `line`). A
/// line the log never had, or whose row is forgotten already, is forgotten
/// here only. Never fails the forgetting here: a forget the log does not
/// take is only logged.
pub async fn forget_lines(db: &DatabaseConnection, lines: &[Gone]) {
    if !super::currently_enabled() || lines.is_empty() {
        return;
    }
    let Ok(site_owner) = crate::services::site_owner::site_owner_user_id(db).await else {
        return;
    };
    for line in lines {
        if let Err(error) = forget_row_of(db, site_owner, line).await {
            tracing::warn!(%error, line = line.id, "[her-log] a line forgotten here is not forgotten on her log");
        }
    }
    // What she said in them beside their rows, as [`forget_said_on`] would
    // have: once the rest is kept, should that not have been taken.
    let records: Vec<String> = (lines.iter())
        .flat_map(|line| line.records.iter().cloned())
        .collect();
    if records.is_empty() {
        return;
    }
    let forgotten: Result<(), Error> = async {
        let txn = db.begin().await?;
        forget_said(&txn, site_owner, &records).await?;
        txn.commit().await.map_err(Error::from)
    }
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(
            %error,
            records = records.len(),
            "[her-log] what she said in lines forgotten here is not forgotten on her log"
        );
    }
}

/// [`forget_lines`], of the site owner `site_owner`, in the transaction that
/// forgets them here and before the forgets of what rests on them on her
/// nodes: an end that takes those in has what they rest on forgotten too
/// (`memory_nodes::intent_grounds`). Under the node locks
/// (`memory_nodes::forget_locks::lock_for`). All at once: the log is read
/// once for them. Not taken by the log, they are undone alone, and tried again
/// one by one once the rest is kept ([`forget_lines`]).
pub async fn forget_lines_on(txn: &DatabaseTransaction, site_owner: Option<i32>, lines: &[Gone]) {
    let Some(site_owner) = site_owner.filter(|_| super::currently_enabled()) else {
        return;
    };
    if lines.is_empty() {
        return;
    }
    let forgotten: Result<(), Error> = async {
        let alone = txn.begin().await?;
        let done: Result<(), Error> = async {
            let mut of = None;
            let mut targets = Vec::new();
            for line in lines {
                if let Some((owner, target)) = row_of(&alone, site_owner, line).await? {
                    of = Some(owner);
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
            if let Some(owner) = of {
                store::forget_all_on(&alone, &owner, &owner.personal(), &targets).await?;
            }
            Ok(())
        }
        .await;
        match done {
            Ok(()) => alone.commit().await.map_err(Error::from),
            Err(error) => {
                alone.rollback().await?;
                Err(error)
            }
        }
    }
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(%error, lines = lines.len(), "[her-log] lines forgotten here are left to be forgotten on her log after");
    }
}

/// Her log's records of what she said in lines forgotten here, beside each
/// line's own row (`Gone::records`: a row of the ledger of what she said
/// that is not the line's, `speech:<id>`; her transcript's copy of a line
/// said unasked, `state:proactive_line:<id>`): each still held in her log
/// forgotten there too, in the audience it is in (the site owner's private
/// talk; a group's; someone else's private talk, which only the server
/// holds), an owner's `forget` of it, so every end lets its words go, and
/// comparing no longer knows it. Only while her log is on and the site
/// owner syncs it; in the forgetting's transaction, once the node locks are
/// taken (`memory::manage::finish`): a node's lock goes before the log's.
/// As [`forget_lines_on`], it never fails the forgetting here: not taken by
/// the log, it is undone alone and tried again once the rest is kept
/// ([`forget_lines`]).
pub async fn forget_said_on(
    txn: &DatabaseTransaction,
    site_owner: Option<i32>,
    records: &[String],
) {
    let Some(user) = site_owner.filter(|_| super::currently_enabled()) else {
        return;
    };
    if records.is_empty() {
        return;
    }
    let forgotten: Result<(), Error> = async {
        let alone = txn.begin().await?;
        match forget_said(&alone, user, records).await {
            Ok(()) => alone.commit().await.map_err(Error::from),
            Err(error) => {
                alone.rollback().await?;
                Err(error)
            }
        }
    }
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(
            %error,
            records = records.len(),
            "[her-log] what she said in lines forgotten here is left to be forgotten on her log after"
        );
    }
}

/// [`forget_said_on`] in `user`'s log, on `db`: the records still held and
/// not forgotten yet (a second time, none: a forget names its record too,
/// and is never one), each in its own audience. A
/// record is one row of what she said (`speech:<id>`, by the ledger's own
/// id) or of her transcript, so it is in one audience only.
async fn forget_said<C: ConnectionTrait>(
    txn: &C,
    user: i32,
    records: &[String],
) -> Result<(), Error> {
    if records.is_empty()
        || !store::account(txn, user)
            .await?
            .is_some_and(|account| account.on())
    {
        return Ok(());
    }
    let owner = super::owner(txn, user).await?;
    let held = txn
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT DISTINCT audience, object FROM agent_log_rows \
             WHERE user_id = $1 AND object = ANY($2) AND NOT forgotten AND kind <> 'forget' \
             ORDER BY audience, object",
            [user.into(), records.to_vec().into()],
        ))
        .await?;
    let mut by_audience: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for row in &held {
        let object: String = row.try_get("", "object")?;
        (by_audience.entry(row.try_get("", "audience")?).or_default()).push(object);
    }
    // Every audience's lock, by name, before what was last said of them goes
    // and before the server's clock: comparing holds the log's as it writes
    // what was last said, and each forget takes the clock.
    for audience in by_audience.keys() {
        store::lock_audience(txn, user, audience).await?;
    }
    for object in by_audience.values().flatten() {
        super::state::drop_known(txn, user, object).await?;
    }
    for (audience, objects) in &by_audience {
        store::forget_all_on(txn, &owner, audience, objects).await?;
    }
    Ok(())
}

/// [`forget_lines`] of one line, for the site owner `site_owner`: the
/// forget written, or none when there is none to write.
pub(crate) async fn forget_row_of(
    db: &DatabaseConnection,
    site_owner: i32,
    line: &Gone,
) -> Result<Option<Row>, Error> {
    let Some((owner, target)) = row_of(db, site_owner, line).await? else {
        return Ok(None);
    };
    store::forget(db, &owner, &owner.personal(), &target)
        .await
        .map(Some)
}

/// What a forget of `line`'s row names, and whose log: none when the log
/// never had it, or it is forgotten already.
async fn row_of<C: ConnectionTrait>(
    db: &C,
    site_owner: i32,
    line: &Gone,
) -> Result<Option<(super::Owner, String)>, Error> {
    if !private_with(db, &line.session_id, site_owner).await?
        || !store::account(db, site_owner)
            .await?
            .is_some_and(|account| account.on())
    {
        return Ok(None);
    }
    let row = match &line.log_row {
        Some(row) => Some(row.clone()),
        None if line.role == "assistant" => db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT r.id FROM agent_speech_said d JOIN agent_log_rows r \
                   ON r.user_id = $1 AND r.object = 'speech:' || d.id AND r.origin = $3 \
                 WHERE d.user_id = $1 AND d.payload->>'line' = $2 LIMIT 1",
                [site_owner.into(), line.id.to_string().into(), NODE.into()],
            ))
            .await?
            .map(|row| row.try_get("", "id"))
            .transpose()?,
        None => None,
    };
    let Some(row) = row else {
        return Ok(None);
    };
    let forgotten = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT forgotten FROM agent_log_rows WHERE user_id = $1 AND id = $2",
            [site_owner.into(), row.clone().into()],
        ))
        .await?
        .map(|kept| kept.try_get::<bool>("", "forgotten"))
        .transpose()?;
    if forgotten != Some(false) {
        return Ok(None);
    }
    let owner = super::owner(db, site_owner).await?;
    Ok(Some((owner, format!("row:{row}"))))
}

/// The site owner's lines whose row of her log is forgotten (by an end
/// that forgot it there, or here before the line went), forgotten here too
/// with what they taught her ([`crate::services::agent::memory::manage::forget_line`]).
async fn forget_forgotten(db: &DatabaseConnection, site_owner: i32) -> Result<(), Error> {
    let lines = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.session_id, m.id FROM agent_log_rows r \
             JOIN agent_messages m ON m.log_row = r.id \
             JOIN agent_sessions s ON s.id = m.session_id AND s.user_id = $1 \
             WHERE r.user_id = $1 AND r.forgotten \
             UNION \
             SELECT m.session_id, m.id FROM agent_log_rows r \
             JOIN agent_speech_said d ON r.object = 'speech:' || d.id AND d.user_id = $1 \
             JOIN agent_messages m ON m.id::text = d.payload->>'line' AND m.role = 'assistant' \
               AND m.log_row IS NULL \
             JOIN agent_sessions s ON s.id = m.session_id AND s.user_id = $1 \
             WHERE r.user_id = $1 AND r.forgotten AND r.origin = $2 AND r.kind = 'speech.said'",
            [site_owner.into(), NODE.into()],
        ))
        .await?;
    for line in lines {
        let session: String = line.try_get("", "session_id")?;
        let id: i32 = line.try_get("", "id")?;
        crate::services::agent::memory::manage::forget_line(db, site_owner, &session, id).await?;
    }
    Ok(())
}

/// One line said elsewhere, as the site's conversation keeps it.
struct Copy {
    session: String,
    role: &'static str,
    text: String,
    metadata: Value,
}

impl Copy {
    /// Writes it as `row`'s copy at `at`: the line, when it was not there
    /// yet.
    async fn write(
        self,
        db: &DatabaseConnection,
        row: &Row,
        at: DateTime<Utc>,
    ) -> Result<Option<i32>, Error> {
        let written = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO agent_messages \
                 (session_id, role, content, metadata, created_at, origin, log_row) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT DO NOTHING RETURNING id",
                [
                    self.session.clone().into(),
                    self.role.into(),
                    self.text.into(),
                    self.metadata.into(),
                    at.into(),
                    row.origin.clone().into(),
                    row.id.clone().into(),
                ],
            ))
            .await?
            .map(|line| line.try_get::<i32>("", "id"))
            .transpose()?;
        if written.is_some() {
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE agent_sessions SET last_active_at = GREATEST(last_active_at, $2), \
                 message_count = (SELECT COUNT(*) FROM agent_messages WHERE session_id = $1) \
                 WHERE id = $1",
                [self.session.into(), at.into()],
            ))
            .await?;
        }
        Ok(written)
    }
}

/// Where segment `object` is, as its `segment.open` says (`app`, a chat
/// app); none when that has not come.
async fn place_of(
    db: &DatabaseConnection,
    root: &dyn keys::Root,
    user: i32,
    audience: &str,
    object: &str,
) -> Result<Option<String>, Error> {
    let opens = store::rows_of(
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT envelope FROM agent_log_rows WHERE user_id = $1 AND audience = $2 \
             AND object = $3 AND kind = 'segment.open' AND NOT forgotten LIMIT 1",
            [user.into(), audience.into(), object.into()],
        ))
        .await?,
    )?;
    let held: Vec<&Row> = opens.iter().collect();
    Ok(store::bodies(db, root, user, audience, &held)
        .await?
        .into_values()
        .next()
        .and_then(|body| serde_json::from_value::<SegmentOpen>(body).ok())
        .map(|open| open.place))
}

/// The site's conversation a line of segment `object` said at `at` goes in:
/// the one the segment is settled in, settled now when it is not yet. A
/// segment may go on past her persona being cleared (a device keeps one for
/// as long as a conversation there is open): its lines of before go into the
/// past, whichever it is settled in, and those since into one that is not of
/// the past, where it is settled from then on.
async fn segment_session(
    db: &DatabaseConnection,
    user: i32,
    object: &str,
    at: DateTime<Utc>,
) -> Result<String, Error> {
    if let Some(session) = past_chat(db, user, at).await? {
        return Ok(session);
    }
    if let Some(session) = settled(db, user, object).await? {
        return Ok(session);
    }
    let session = match last_talked(db, user, at, false).await? {
        Some(session) => session,
        None => new_private_chat(db, user).await?,
    };
    // Settled anew over one of the past; over one settled meanwhile, not.
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_her_segments (user_id, object, session_id) VALUES ($1, $2, $3) \
         ON CONFLICT (user_id, object) DO UPDATE SET session_id = EXCLUDED.session_id \
         WHERE EXISTS (SELECT 1 FROM agent_sessions s WHERE s.id = agent_her_segments.session_id \
           AND (s.context->>'past') IS NOT NULL)",
        [user.into(), object.into(), session.into()],
    ))
    .await?;
    // Another fold may have settled it first.
    settled(db, user, object)
        .await?
        .ok_or_else(|| Error::Refused("a segment's conversation was not kept".into()))
}

/// The conversation the segment is settled in, unless that is of the past.
async fn settled(
    db: &DatabaseConnection,
    user: i32,
    object: &str,
) -> Result<Option<String>, Error> {
    Ok(db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT g.session_id FROM agent_her_segments g \
             LEFT JOIN agent_sessions s ON s.id = g.session_id \
             WHERE g.user_id = $1 AND g.object = $2 AND (s.context->>'past') IS NULL",
            [user.into(), object.into()],
        ))
        .await?
        .map(|row| row.try_get("", "session_id"))
        .transpose()?)
}

/// `user`'s private chat with her that has the last line before `at`, when
/// that line is less than [`GOES_ON_WITHIN_HOURS`] old then; with `any`,
/// whichever was talked in last when none is.
async fn last_talked(
    db: &DatabaseConnection,
    user: i32,
    at: DateTime<Utc>,
    any: bool,
) -> Result<Option<String>, Error> {
    const PRIVATE: &str = "s.user_id = $1 AND s.context->>'mode' = 'chat' \
        AND s.context->>'venue' IS NULL AND NOT s.archived AND (s.context->>'past') IS NULL";
    let within = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            format!(
                "SELECT s.id FROM agent_sessions s JOIN agent_messages m ON m.session_id = s.id \
                 WHERE {PRIVATE} AND m.created_at <= $2 AND m.created_at > $3 \
                 ORDER BY m.created_at DESC, m.id DESC LIMIT 1"
            ),
            [
                user.into(),
                at.into(),
                (at - Duration::hours(GOES_ON_WITHIN_HOURS)).into(),
            ],
        ))
        .await?;
    let row = match within {
        Some(row) => Some(row),
        None if any => {
            db.query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                format!("SELECT s.id FROM agent_sessions s WHERE {PRIVATE} ORDER BY s.last_active_at DESC LIMIT 1"),
                [user.into()],
            ))
            .await?
        }
        None => None,
    };
    Ok(row.map(|row| row.try_get("", "id")).transpose()?)
}

/// For a line said before her persona was cleared that came only now: a
/// conversation of the past (`merope::past`), so the next her does not read
/// it. None for a line said since, or when she never was.
async fn past_chat(
    db: &DatabaseConnection,
    user: i32,
    at: DateTime<Utc>,
) -> Result<Option<String>, Error> {
    use crate::services::agent::merope::past;
    let Some(cleared) = past::cleared_at(db).await?.filter(|cleared| at <= *cleared) else {
        return Ok(None);
    };
    let there = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT s.id FROM agent_sessions s WHERE s.user_id = $1 \
             AND s.context->>'mode' = 'chat' AND s.context->>'venue' IS NULL \
             AND (s.context->>'past') IS NOT NULL AND NOT s.archived \
             ORDER BY s.last_active_at DESC LIMIT 1",
            [user.into()],
        ))
        .await?;
    if let Some(row) = there {
        return Ok(Some(row.try_get("", "id")?));
    }
    let session = new_private_chat(db, user).await?;
    past::mark_one(db, &session, cleared).await?;
    Ok(Some(session))
}

async fn new_private_chat(db: &DatabaseConnection, user: i32) -> Result<String, Error> {
    crate::services::agent::sessions::ensure_session_in(
        db,
        None,
        user,
        crate::services::agent::AgentInteractionMode::Chat,
        None,
    )
    .await
    .map_err(Error::Refused)
}

static PICTURE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"!\[[^\]]*\]\([^)]*\)").unwrap());

/// `text` without the pictures in it (`![…](…)`), trimmed, and how many
/// there were.
#[cfg(test)]
fn without_pictures(text: &str) -> (String, u32) {
    let (text, pictures, _) = without_pictures_keeping(text, &[]);
    (text, pictures)
}

/// [`without_pictures`], with where each of `passed` (byte offsets of
/// `text`) stands in what is left: what of it is left, or none when nothing
/// of it is (only those that stand, `sessions::standing`).
fn without_pictures_keeping(text: &str, passed: &[PassedOn]) -> (String, u32, Vec<PassedOn>) {
    // Where each part of `text` left between pictures goes in what is left.
    let mut parts: Vec<(std::ops::Range<usize>, usize)> = Vec::new();
    let mut left = String::new();
    let mut pictures = 0;
    let mut at = 0;
    for picture in PICTURE.find_iter(text) {
        parts.push((at..picture.start(), left.len()));
        left.push_str(&text[at..picture.start()]);
        at = picture.end();
        pictures += 1;
    }
    parts.push((at..text.len(), left.len()));
    left.push_str(&text[at..]);
    let lead = left.len() - left.trim_start().len();
    let trimmed = left.trim().to_string();
    // A place of `text` in `trimmed`: the first byte left at or after it
    // (`after`), or the last before it.
    let place = |offset: usize, after: bool| -> usize {
        let mut found = if after { trimmed.len() + lead } else { 0 };
        for (part, to) in &parts {
            if offset >= part.start && offset <= part.end {
                found = to + (offset - part.start);
                break;
            }
            if after && part.start > offset {
                found = *to;
                break;
            }
            if !after && part.end < offset {
                found = to + part.len();
            }
        }
        found.saturating_sub(lead).min(trimmed.len())
    };
    let kept = (passed.iter())
        .filter(|one| one.start < one.end && one.end <= text.len())
        .map(|one| PassedOn {
            from: one.from.clone(),
            start: place(one.start, true),
            end: place(one.end, false),
        })
        .collect::<Vec<_>>();
    let kept = sessions::standing(&trimmed, &kept).into_iter().cloned().collect();
    (trimmed, pictures, kept)
}

#[cfg(test)]
mod tests {
    use super::{PassedOn, without_pictures, without_pictures_keeping};

    fn passed(text: &str, part: &str) -> PassedOn {
        let start = text.find(part).unwrap();
        PassedOn {
            from: "妈妈".into(),
            start,
            end: start + part.len(),
        }
    }

    /// What they passed on stands where it is left once the pictures are
    /// out: a picture inside it goes from it, one before it moves it, and
    /// one that was all of it leaves nothing of it.
    #[test]
    fn what_they_passed_on_keeps_its_place_once_the_pictures_are_out() {
        let text = " ![a](/api/media/1) 看：明天 ![b](/api/media/2)三点见。";
        let (left, pictures, kept) =
            without_pictures_keeping(text, &[passed(text, "明天 ![b](/api/media/2)三点见。")]);
        assert_eq!((left.as_str(), pictures), ("看：明天 三点见。", 2));
        assert_eq!(kept.len(), 1);
        assert_eq!(&left[kept[0].start..kept[0].end], "明天 三点见。");
        assert_eq!(kept[0].from, "妈妈");

        let text = "早 ![a](/api/media/1)";
        let picture = passed(text, "![a](/api/media/1)");
        let (left, _, kept) = without_pictures_keeping(text, &[picture]);
        assert_eq!((left.as_str(), kept), ("早", Vec::new()));

        let text = "![a](/api/media/1)明天见";
        let whole = passed(text, "![a](/api/media/1)明天见");
        let (left, _, kept) = without_pictures_keeping(text, &[whole]);
        assert_eq!(&left[kept[0].start..kept[0].end], "明天见");
        assert_eq!(without_pictures_keeping("明天见", &[]).2, Vec::new());
    }

    #[test]
    fn pictures_are_counted_and_taken_out() {
        assert_eq!(
            without_pictures("看 ![猫](/api/media/1) 和 ![](/api/media/2)"),
            ("看  和".to_string(), 2)
        );
        assert_eq!(without_pictures("  早  "), ("早".to_string(), 0));
        assert_eq!(without_pictures("![a](b)"), (String::new(), 1));
    }
}
