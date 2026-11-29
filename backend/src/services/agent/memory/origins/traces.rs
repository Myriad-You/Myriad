//! What else a line deleted ([`super::deleting`]) leaves of itself, gone
//! with it on the same transaction, read while it is still here: the line
//! written of its private day (`day_with`, written from that day's talk, or
//! with nothing to say of it its first lines of theirs as they are), her
//! words in the ledger of what she said and in her transcript of what she
//! said unasked, and the title its conversation was given of its first
//! lines. How the talk just left her goes too (`merope::inner`).

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};
use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, Statement};

use crate::services::agent::merope::{chat_days, clock};

/// How far apart her line and its row of the ledger, or of her transcript,
/// are written at most when the row does not name the line: sent first, a
/// piece at a time, and kept after.
const SAID_WITHIN: Duration = Duration::minutes(5);

/// How many of a conversation's first lines its title is made of: those a
/// title is asked of (`api::agent::sessions::generate_session_title`), or
/// the first of theirs among them as it is (`sessions::fallback_title`).
const TITLED_FROM: i64 = 4;

/// The lines of the person's private days (`day_with`) that the lines
/// `ids` were said on, by line. Each goes as one found only by its words
/// does, taking no other line ([`super::Gone::alike`]): the night writes
/// the day again from what is left of it (`chat_days::go_over`).
pub(super) async fn days_of<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[i32],
) -> Result<BTreeMap<i32, Vec<String>>, DbErr> {
    let said = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.id, m.created_at FROM agent_messages m \
             JOIN agent_sessions s ON s.id = m.session_id \
             WHERE m.id = ANY($1) AND s.user_id = $2 AND (s.context->>'venue') IS NULL",
            [ids.to_vec().into(), user_id.into()],
        ))
        .await?;
    if said.is_empty() {
        return Ok(BTreeMap::new());
    }
    let days = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT id, evidence FROM agent_memories \
             WHERE user_id = $1 AND venue = 'private' AND source = $2 AND invalid_at IS NULL",
            [user_id.into(), chat_days::SOURCE.into()],
        ))
        .await?;
    let mut of_day: BTreeMap<NaiveDate, Vec<String>> = BTreeMap::new();
    for row in &days {
        let evidence: Option<String> = row.try_get("", "evidence")?;
        if let Some(day) = evidence.as_deref().and_then(day_of) {
            of_day.entry(day).or_default().push(row.try_get("", "id")?);
        }
    }
    let mut out = BTreeMap::new();
    for line in &said {
        let at: DateTime<FixedOffset> = line.try_get("", "created_at")?;
        if let Some(lines) = of_day.get(&clock::date_of(&at)) {
            out.insert(line.try_get("", "id")?, lines.clone());
        }
    }
    Ok(out)
}

/// The day a day's line is of (its evidence, `{"day": "…"}`).
fn day_of(evidence: &str) -> Option<NaiveDate> {
    let value: serde_json::Value = serde_json::from_str(evidence).ok()?;
    value["day"].as_str()?.parse().ok()
}

/// Of the conversations the lines `ids` are in, those whose title may be
/// made of one of them: one of its first lines ([`TITLED_FROM`]).
pub(super) async fn titled_by<C: ConnectionTrait>(
    db: &C,
    ids: &[i32],
) -> Result<Vec<String>, DbErr> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT DISTINCT f.session_id FROM \
           (SELECT DISTINCT session_id FROM agent_messages WHERE id = ANY($1)) d \
         JOIN LATERAL (SELECT a.id, a.session_id FROM agent_messages a \
           WHERE a.session_id = d.session_id ORDER BY a.created_at, a.id LIMIT $2) f ON true \
         WHERE f.id = ANY($1) ORDER BY f.session_id",
        [ids.to_vec().into(), TITLED_FROM.into()],
    ))
    .await?
    .iter()
    .map(|row| row.try_get("", "session_id"))
    .collect()
}

/// No title for the person's conversations `sessions` ([`titled_by`]), so
/// none says a line gone: one with none is shown untitled, and may be given
/// one again of what is left.
pub(super) async fn untitle<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    sessions: &[String],
) -> Result<(), DbErr> {
    if sessions.is_empty() {
        return Ok(());
    }
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_sessions SET title = NULL \
         WHERE id = ANY($1) AND user_id = $2 AND title IS NOT NULL",
        [sessions.to_vec().into(), user_id.into()],
    ))
    .await?;
    Ok(())
}

/// What one line of hers said, as her log and the ledger hold it beside
/// the line ([`let_said_go`]).
#[derive(Debug, Default)]
pub(super) struct Said {
    /// The row of her log her line is there, as the ledger's row of it is
    /// (`speech:<id>`, by the line it names: `her_log::talk`), for the line
    /// to be forgotten there by it when it is no row itself.
    pub(super) row: Option<String>,
    /// Her log's other records of it, for her log to forget too.
    pub(super) records: Vec<String>,
}

/// Her words in the lines of hers among `ids` (the person's), deleted
/// where they are kept beside them: in the ledger of what she said
/// (`agent_speech_said`: the row naming the line, or one naming no line
/// of here that holds its words, to the same audience, about when it was
/// said) and, in private, in her transcript of what she said unasked
/// (`agent_proactive_messages`: the say a ledger's row of it names, or its
/// words then). Each kept as forgotten, so a device's copy does not land
/// again (`persona_sync::merge`). By line, what her log holds of it.
pub(super) async fn let_said_go<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    ids: &[i32],
) -> Result<BTreeMap<i32, Said>, DbErr> {
    use crate::services::agent::memory::forgotten::{PROACTIVE, SPEECH, keep};
    let hers = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.id, m.content, m.created_at, s.context->>'venue' AS venue \
             FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
             WHERE m.id = ANY($1) AND m.role = 'assistant' AND s.user_id = $2",
            [ids.to_vec().into(), user_id.into()],
        ))
        .await?;
    let mut out = BTreeMap::new();
    for line in &hers {
        let id: i32 = line.try_get("", "id")?;
        let content: String = line.try_get("", "content")?;
        let at: DateTime<FixedOffset> = line.try_get("", "created_at")?;
        let venue: Option<String> = line.try_get("", "venue")?;
        let words: String = content.split_whitespace().collect();
        let named_as = id.to_string();
        let audience = venue
            .as_deref()
            .map_or_else(|| format!("personal:{user_id}"), |venue| format!("group:{venue}"));
        let gone = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM agent_speech_said d \
                 WHERE (d.user_id = $1 AND d.payload->>'line' = $2) \
                    OR (d.audience = $3 AND COALESCE(d.payload->>'line', '') !~ '^[0-9]+$' \
                      AND d.at BETWEEN $4 AND $5 \
                      AND regexp_replace(COALESCE(d.payload->>'text', ''), '\\s+', '', 'g') <> '' \
                      AND position(regexp_replace(d.payload->>'text', '\\s+', '', 'g') in $6) > 0) \
                 RETURNING d.id, d.payload->>'line' AS line",
                [
                    user_id.into(),
                    named_as.clone().into(),
                    audience.into(),
                    (at - SAID_WITHIN).into(),
                    (at + SAID_WITHIN).into(),
                    words.clone().into(),
                ],
            ))
            .await?;
        let mut ledger: Vec<String> = Vec::new();
        let mut named: Option<String> = None;
        let mut says: Vec<String> = Vec::new();
        for row in &gone {
            let said: String = row.try_get("", "id")?;
            match row.try_get::<Option<String>>("", "line")? {
                Some(line) if line == named_as => named = Some(said.clone()),
                Some(say) => says.push(say),
                None => {}
            }
            ledger.push(said);
        }
        keep(db, user_id, SPEECH, &ledger).await?;
        // In a group she keeps no transcript, and her log's rows of it stay
        // with its audience there.
        if venue.is_some() {
            continue;
        }
        let transcript = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM agent_proactive_messages p \
                 WHERE p.user_id = $1 AND p.role = 'assistant' \
                   AND ((p.say_id IS NOT NULL AND p.say_id = ANY($2)) \
                     OR (p.created_at BETWEEN $3 AND $4 \
                       AND regexp_replace(p.content, '\\s+', '', 'g') <> '' \
                       AND position(regexp_replace(p.content, '\\s+', '', 'g') in $5) > 0)) \
                 RETURNING p.id, p.say_id",
                [
                    user_id.into(),
                    says.into(),
                    (at - SAID_WITHIN).into(),
                    (at + SAID_WITHIN).into(),
                    words.into(),
                ],
            ))
            .await?;
        let mut lines: Vec<String> = Vec::new();
        for row in &transcript {
            let say: Option<String> = row.try_get("", "say_id")?;
            let number: i64 = row.try_get("", "id")?;
            lines.push(say.map_or_else(|| format!("pro_{number}"), |say| format!("say_{say}")));
        }
        lines.retain(|line| line.len() <= 128);
        keep(db, user_id, PROACTIVE, &lines).await?;
        let mut said = Said {
            row: None,
            records: (lines.iter())
                .map(|line| format!("state:proactive_line:{line}"))
                .collect(),
        };
        let objects: Vec<String> = ledger.iter().map(|id| format!("speech:{id}")).collect();
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT id, object FROM agent_log_rows \
                 WHERE user_id = $1 AND object = ANY($2) AND origin = $3 \
                   AND kind = 'speech.said' AND NOT forgotten ORDER BY object, id",
                [
                    user_id.into(),
                    objects.clone().into(),
                    crate::services::her_log::NODE.into(),
                ],
            ))
            .await?;
        let mut held: Vec<(String, String)> = Vec::new();
        for row in &rows {
            held.push((row.try_get("", "object")?, row.try_get("", "id")?));
        }
        // The one naming the line first, as her log finds it.
        let first = named
            .map(|named| format!("speech:{named}"))
            .filter(|named| held.iter().any(|(object, _)| object == named))
            .or_else(|| held.first().map(|(object, _)| object.clone()));
        said.row = (held.iter())
            .find(|(object, _)| Some(object) == first.as_ref())
            .map(|(_, row)| row.clone());
        let others = objects.into_iter().filter(|object| Some(object) != first.as_ref());
        said.records.extend(others);
        out.insert(id, said);
    }
    Ok(out)
}
