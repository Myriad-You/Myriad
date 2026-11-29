//! Deleting the lines a forgetting takes, each kept as forgotten
//! ([`super::super::forgotten`]): a person's lines with her answer to each,
//! one line whatever it is, a private day, the chat diary's notes. What a
//! line among them taught her, theirs or hers, is looked for before it goes
//! ([`Gone::taught`]), while the note on it is there to tell; so is what
//! else it leaves of itself ([`super::traces`]): its day's line, her words
//! in the ledger of what she said, the title of its conversation.
//!
//! Her answer to a line of theirs is what she said right after it in its
//! conversation, asked for (not unprompted) and within [`ANSWERED_WITHIN`]:
//! no line says which it answers (her lines in her log carry no `replyTo`,
//! `myriad_persona_log::payloads::SpeechSaid`), so a line of hers said long
//! after, or unasked, is not taken for one. A line of theirs that went with
//! no answer there yet is kept as one an answer is due to
//! ([`super::super::forgotten::ANSWER_DUE`]): the answer, when it comes
//! after (she was still answering, or it is on its way from another end),
//! goes as it lands (`manage::answer_came_late`).

use chrono::{DateTime, Duration, FixedOffset};
use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, Statement};

use super::{DIARY_SOURCE_CHAT, Gone, Quotable, Quote, quoting_how};

/// How long after a line of theirs her answer to it comes at most.
pub(crate) const ANSWERED_WITHIN: Duration = Duration::minutes(10);

/// How long a line's answer is kept as due ([`super::super::forgotten::ANSWER_DUE`]):
/// her answer copied from another end comes as late as that end was away,
/// so not only [`ANSWERED_WITHIN`]; a day, as long as a line is gone over
/// within ([`super::QUOTED_WITHIN`]).
pub(crate) const ANSWER_DUE_KEPT: Duration = Duration::days(1);

/// The lines `quoted` (`id`, `role`, `session_id`, `created_at`), each with
/// her answer to it: the answer's id, and for one of theirs with no answer,
/// when it was said (`due`) and in which conversation (`session`).
fn with_answers(quoted: &str) -> String {
    format!(
        "WITH quoted AS ({quoted}), answers AS ( \
           SELECT q.id AS of, r.id, q.session_id FROM quoted q \
           JOIN LATERAL ( \
             SELECT a.id, a.role, a.created_at, a.metadata FROM agent_messages a \
             WHERE a.session_id = q.session_id AND a.role IN ('user', 'assistant') \
               AND (a.metadata->>'piece') IS NULL \
               AND (a.created_at, a.id) > (q.created_at, q.id) \
             ORDER BY a.created_at, a.id LIMIT 1) r \
             ON r.role = 'assistant' AND r.created_at <= q.created_at + make_interval(mins => $3) \
               AND COALESCE(r.metadata->>'unprompted', '') <> 'true' \
           WHERE q.role = 'user' \
         ) \
         SELECT q.id, \
           CASE WHEN q.role = 'user' AND NOT EXISTS (SELECT 1 FROM answers a WHERE a.of = q.id) \
             THEN q.created_at END AS due, \
           q.session_id AS session \
         FROM quoted q \
         UNION ALL SELECT a.id, NULL::timestamptz, a.session_id FROM answers a"
    )
}

/// Holds the conversations `sessions` (sorted, each once) until the end of
/// the transaction: a forgetting of lines in them for good (`shared`
/// false), before it reads which lines go and which answers are due; her
/// answer written in one (`shared`), to wait for such a forgetting and only
/// such a one (`manage::answer_came_late`), never for any other memory work.
pub(crate) async fn hold<C: ConnectionTrait>(
    db: &C,
    sessions: &[String],
    shared: bool,
) -> Result<(), DbErr> {
    let lock = if shared {
        "SELECT pg_advisory_xact_lock_shared(hashtextextended('myriad-answer-due:' || $1, 0))"
    } else {
        "SELECT pg_advisory_xact_lock(hashtextextended('myriad-answer-due:' || $1, 0))"
    };
    for session in sessions {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            lock,
            [session.clone().into()],
        ))
        .await?;
    }
    Ok(())
}

/// The window [`with_answers`] takes as its `$3`, in minutes.
fn within() -> sea_orm::Value {
    (ANSWERED_WITHIN.num_minutes() as i32).into()
}

/// The person's lines `ids` (`agent_messages.id`) that are theirs or hers,
/// and her answer to each line of theirs.
pub(crate) async fn delete_lines<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[i32],
) -> Result<Vec<Gone>, DbErr> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    delete_messages(
        db,
        user_id,
        &with_answers(
            "SELECT m.id, m.role, m.session_id, m.created_at FROM agent_messages m \
             JOIN agent_sessions s ON s.id = m.session_id \
             WHERE s.user_id = $1 AND m.id = ANY($2) AND m.role IN ('user', 'assistant')",
        ),
        vec![user_id.into(), ids.to_vec().into(), within()],
    )
    .await
}

/// One line of the person's, `id`, whatever it is (theirs, hers, a card, a
/// line of the system), and her answer when it is theirs.
pub(crate) async fn delete_line<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    id: i32,
) -> Result<Vec<Gone>, DbErr> {
    delete_messages(
        db,
        user_id,
        &with_answers(
            "SELECT m.id, m.role, m.session_id, m.created_at FROM agent_messages m \
             JOIN agent_sessions s ON s.id = m.session_id \
             WHERE s.user_id = $1 AND m.id = ANY($2)",
        ),
        vec![user_id.into(), vec![id].into(), within()],
    )
    .await
}

/// Every line of a private day with the person.
pub(crate) async fn delete_day<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
) -> Result<Vec<Gone>, DbErr> {
    delete_messages(
        db,
        user_id,
        "SELECT m.id, m.session_id AS session FROM agent_messages m \
         JOIN agent_sessions s ON s.id = m.session_id \
         WHERE s.user_id = $1 AND s.context->>'mode' = 'chat' \
           AND (s.context->>'venue') IS NULL \
           AND m.created_at >= $2 AND m.created_at < $3",
        vec![user_id.into(), start.into(), end.into()],
    )
    .await
}

/// Deletes `user_id`'s lines that `select` finds (their ids, and for one of
/// theirs with no answer, when and in which conversation: `due`,
/// `session`), keeps each as
/// forgotten, and has each conversation count what is left in it, and with
/// them what they leave of themselves ([`super::traces`]). The lines
/// deleted, each with what it taught her ([`Gone::taught`], [`Gone::alike`]:
/// its day's line among these) and, of hers, what her log holds of what she
/// said in it ([`Gone::records`]).
async fn delete_messages<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    select: &str,
    values: Vec<sea_orm::Value>,
) -> Result<Vec<Gone>, DbErr> {
    let find = || {
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            select,
            values.clone(),
        ))
    };
    // Their conversations held first, then read again: an answer of hers
    // written there meanwhile is one of them, or waits for this to be done
    // and finds what is due ([`hold`]).
    let mut held: Vec<String> = find()
        .await?
        .iter()
        .filter_map(|row| row.try_get::<Option<String>>("", "session").ok().flatten())
        .collect();
    held.sort();
    held.dedup();
    hold(db, &held, false).await?;
    let found = find().await?;
    let mut ids: Vec<i32> = Vec::new();
    let mut due: Vec<String> = Vec::new();
    for row in &found {
        ids.push(row.try_get("", "id")?);
        let at: Option<DateTime<FixedOffset>> = row.try_get("", "due").ok().flatten();
        let session: Option<String> = row.try_get("", "session").ok().flatten();
        if let (Some(at), Some(session)) = (at, session) {
            due.push(super::super::forgotten::answer_due(&session, at));
        }
    }
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut taught = taught_by(db, user_id, &ids).await?;
    let mut days = super::traces::days_of(db, user_id, &ids).await?;
    let titled = super::traces::titled_by(db, &ids).await?;
    let mut said = super::traces::let_said_go(db, user_id, &ids).await?;
    // How the talk just left her may hold what goes.
    crate::services::agent::merope::inner::forget_of(user_id);
    let deleted = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_messages WHERE id = ANY($1) \
             RETURNING session_id, id, role, log_row, content, created_at",
            [ids.into()],
        ))
        .await?;
    let marks = deleted
        .iter()
        .map(|row| {
            let at: DateTime<FixedOffset> = row.try_get("", "created_at")?;
            Ok(super::super::forgotten::line_mark(
                &row.try_get::<String>("", "role")?,
                at.timestamp_micros(),
                &row.try_get::<String>("", "content")?,
            ))
        })
        .collect::<Result<Vec<_>, DbErr>>()?;
    use super::super::forgotten::{ANSWER_DUE, LINE, MESSAGE, keep, let_go_answers_due_before};
    keep(db, user_id, LINE, &marks).await?;
    if !due.is_empty() {
        let before = crate::clock::now().fixed_offset() - ANSWER_DUE_KEPT;
        let_go_answers_due_before(db, user_id, before).await?;
        keep(db, user_id, ANSWER_DUE, &due).await?;
    }
    let lines = deleted
        .iter()
        .map(|row| {
            let id = row.try_get("", "id")?;
            let (taught, mut alike) = taught.remove(&id).unwrap_or_default();
            alike.extend(days.remove(&id).into_iter().flatten());
            let hers = said.remove(&id).unwrap_or_default();
            let log_row: Option<String> = row.try_get("", "log_row")?;
            Ok(Gone {
                id,
                session_id: row.try_get("", "session_id")?,
                role: row.try_get("", "role")?,
                log_row: log_row.or(hers.row),
                taught,
                alike,
                records: hers.records,
            })
        })
        .collect::<Result<Vec<_>, DbErr>>()?;
    let ids: Vec<String> = lines.iter().map(|line| line.id.to_string()).collect();
    keep(db, user_id, MESSAGE, &ids).await?;
    let mut sessions: Vec<String> = lines.iter().map(|line| line.session_id.clone()).collect();
    sessions.sort();
    sessions.dedup();
    if sessions.is_empty() {
        return Ok(lines);
    }
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_sessions s SET message_count = \
           (SELECT COUNT(*) FROM agent_messages m WHERE m.session_id = s.id) \
         WHERE s.id = ANY($1)",
        [sessions.into()],
    ))
    .await?;
    super::traces::untitle(db, user_id, &titled).await?;
    Ok(lines)
}

/// What each line among `ids`, theirs or hers, taught her, while it is
/// here: what is known to come from it (the note on it, `tell`), and what
/// only says its words. Of theirs, every memory of what they said there
/// that it taught, not only the one a forgetting is of: all that rests on
/// a line goes with it, however it is gone.
async fn taught_by<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[i32],
) -> Result<std::collections::BTreeMap<i32, (Vec<String>, Vec<String>)>, DbErr> {
    let said = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.id, m.role, m.content, m.created_at, s.context->>'venue' AS venue \
             FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
             WHERE m.id = ANY($1) AND m.role IN ('user', 'assistant') AND s.user_id = $2",
            [ids.to_vec().into(), user_id.into()],
        ))
        .await?;
    let mut taught = std::collections::BTreeMap::new();
    for line in &said {
        let id: i32 = line.try_get("", "id")?;
        let role: String = line.try_get("", "role")?;
        let content: String = line.try_get("", "content")?;
        let place: Option<String> = line.try_get("", "venue")?;
        let quotable = Quotable {
            id,
            role: &role,
            content: &content,
            at: line.try_get("", "created_at")?,
        };
        let (known, alike): (Vec<_>, Vec<_>) = quoting_how(db, user_id, place.as_deref(), &quotable)
            .await?
            .into_iter()
            .partition(|(_, known)| *known);
        if !known.is_empty() || !alike.is_empty() {
            let ids = |of: Vec<(String, bool)>| -> Vec<String> {
                of.into_iter().map(|(id, _)| id).collect()
            };
            taught.insert(id, (ids(known), ids(alike)));
        }
    }
    Ok(taught)
}

/// Her chat diary of the person in `from..=to`: the entries holding
/// `quote`, or all of them, each kept as forgotten
/// ([`super::super::forgotten::DIARY`]). Their ids, for her log to forget
/// them too once the node locks are taken (`manage::finish`): a node's lock
/// goes before the log's.
pub(crate) async fn delete_diary<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    quote: Option<&Quote>,
    from: DateTime<FixedOffset>,
    to: DateTime<FixedOffset>,
) -> Result<Vec<String>, DbErr> {
    let gone = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_diary WHERE user_id = $1 AND source = $2 \
               AND created_at BETWEEN $3 AND $4 \
               AND ($5::text IS NULL \
                    OR CASE WHEN $6 THEN btrim(regexp_replace(content, '\\s+', ' ', 'g')) = $5 \
                       ELSE position($5 in regexp_replace(content, '\\s+', ' ', 'g')) > 0 END) \
             RETURNING id",
            [
                user_id.into(),
                DIARY_SOURCE_CHAT.into(),
                from.into(),
                to.into(),
                quote.map(|quote| quote.text.clone()).into(),
                quote.is_some_and(|quote| quote.whole).into(),
            ],
        ))
        .await?;
    let ids = gone
        .iter()
        .map(|row| row.try_get::<String>("", "id"))
        .collect::<Result<Vec<_>, DbErr>>()?;
    use super::super::forgotten::{DIARY, keep};
    keep(db, user_id, DIARY, &ids).await?;
    Ok(ids)
}
