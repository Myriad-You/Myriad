//! What else a line deleted ([`super::deleting`]) leaves of itself, gone
//! with it on the same transaction, read while it is still here: the line
//! written of its private day (`day_with`, written from that day's talk, or
//! with nothing to say of it its first lines of theirs as they are), her
//! words in the ledger of what she said and in her transcript of what she
//! said unasked, and the title its conversation was given of its first
//! lines. How the talk just left her goes too (`merope::inner`).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate};
use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, Statement};

use crate::services::agent::merope::{chat_days, clock};

/// How far apart her line and its row of the ledger, or of her transcript,
/// are written at most when the row does not name the line: sent first, a
/// piece at a time, and kept after.
const SAID_WITHIN: Duration = Duration::minutes(5);
/// How long after the pieces went out her line in a group is kept at most
/// (once all of them went: `group_turn::kept`), and slack for the clocks.
const KEPT_AFTER: Duration = Duration::minutes(1);

/// How many of a conversation's first lines its title is made of: those a
/// title is asked of (`api::agent::sessions::generate_session_title`), or
/// the first of theirs among them as it is (`sessions::fallback_title`).
const TITLED_FROM: i64 = 4;

/// The lines of the person's private days (`day_with`) that the lines
/// `ids` were said on, by line: of their private chat, as a day's line is
/// written from (`chat_lines::private_lines`). Each goes as one found only
/// by its words does, taking no other line ([`super::Gone::alike`]), and its
/// day is owed its line again, written from what is left of it however old
/// (`chat_days::owe`).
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
             WHERE (s.context->>'past') IS NULL AND m.id = ANY($1) AND s.user_id = $2 \
               AND (s.context->>'venue') IS NULL \
               AND COALESCE(s.context->>'mode', 'chat') = 'chat'",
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
    let mut owed = BTreeSet::new();
    for line in &said {
        let at: DateTime<FixedOffset> = line.try_get("", "created_at")?;
        let day = clock::date_of(&at);
        if let Some(lines) = of_day.get(&day) {
            out.insert(line.try_get("", "id")?, lines.clone());
            owed.insert(day);
        }
    }
    chat_days::owe(db, user_id, &owed).await?;
    Ok(out)
}

/// The day a day's line is of (its evidence, `{"day": "…"}`).
fn day_of(evidence: &str) -> Option<NaiveDate> {
    let value: serde_json::Value = serde_json::from_str(evidence).ok()?;
    value["day"].as_str()?.parse().ok()
}

/// Of the conversations the lines `ids` are in, those whose title may say
/// one of them: one of its first lines ([`TITLED_FROM`]), whose words the
/// title has some of ([`says_some_of`]). Nothing tells a title she was
/// given from one they typed, so one they typed goes only when it says
/// some of what goes too.
pub(super) async fn titled_by<C: ConnectionTrait>(
    db: &C,
    ids: &[i32],
) -> Result<Vec<String>, DbErr> {
    let first = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT f.session_id, f.content, s.title FROM \
               (SELECT DISTINCT session_id FROM agent_messages WHERE id = ANY($1)) d \
             JOIN LATERAL (SELECT a.id, a.session_id, a.content FROM agent_messages a \
               WHERE a.session_id = d.session_id ORDER BY a.created_at, a.id LIMIT $2) f ON true \
             JOIN agent_sessions s ON s.id = f.session_id \
             WHERE f.id = ANY($1) AND s.title IS NOT NULL ORDER BY f.session_id",
            [ids.to_vec().into(), TITLED_FROM.into()],
        ))
        .await?;
    let mut sessions = Vec::new();
    for row in &first {
        let session: String = row.try_get("", "session_id")?;
        let said: String = row.try_get("", "content")?;
        let title: String = row.try_get("", "title")?;
        if says_some_of(&title, &said) && !sessions.contains(&session) {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

/// Whether `title` says some of what `said` says: two characters running
/// of Chinese, Japanese or Korean, or a word of three letters or more, in
/// both, case aside. A title made of a line (or the line's first words, its
/// fallback) says some of it; one typed about something else does not.
pub(super) fn says_some_of(title: &str, said: &str) -> bool {
    let wide = |ch: char| {
        matches!(ch, '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}')
    };
    let (title, said) = (title.to_lowercase(), said.to_lowercase());
    let letters: String = said.chars().filter(|ch| ch.is_alphanumeric()).collect();
    let chars: Vec<char> = title.chars().collect();
    let two = chars.windows(2).any(|pair| {
        pair.iter().all(|ch| wide(*ch)) && letters.contains(&pair.iter().collect::<String>())
    });
    let words = |text: &str| -> BTreeSet<String> {
        text.split(|ch: char| !ch.is_alphanumeric() || wide(ch))
            .filter(|word| word.chars().count() >= 3)
            .map(str::to_string)
            .collect()
    };
    two || !words(&title).is_disjoint(&words(&said))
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
/// of here that is one of the pieces it went out as, to the same audience,
/// about when it was said: [`a_piece_of`]) and, in private, in her
/// transcript of what she said unasked (`agent_proactive_messages`: the say
/// a ledger's row of it names, or the line as it went out then). Each kept
/// as forgotten, so a device's copy does not land again
/// (`persona_sync::merge`). By line, what her log holds of it.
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
        let named_as = id.to_string();
        let audience = venue
            .as_deref()
            .map_or_else(|| format!("personal:{user_id}"), |venue| format!("group:{venue}"));
        // In a group, her line is kept once all its pieces went out.
        let private = venue.is_none();
        let after = if private { SAID_WITHIN } else { KEPT_AFTER };
        let near = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT d.id, d.payload->>'line' AS line, \
                   COALESCE(d.payload->>'text', '') AS text FROM agent_speech_said d \
                 WHERE (d.user_id = $1 AND d.payload->>'line' = $2) \
                    OR (d.audience = $3 AND COALESCE(d.payload->>'line', '') !~ '^[0-9]+$' \
                      AND d.at BETWEEN $4 AND $5) \
                 ORDER BY d.id",
                [
                    user_id.into(),
                    named_as.clone().into(),
                    audience.into(),
                    (at - SAID_WITHIN).into(),
                    (at + after).into(),
                ],
            ))
            .await?;
        let mut ledger: Vec<String> = Vec::new();
        let mut named: Option<String> = None;
        let mut says: Vec<String> = Vec::new();
        for row in &near {
            let said: String = row.try_get("", "id")?;
            let text: String = row.try_get("", "text")?;
            match row.try_get::<Option<String>>("", "line")? {
                Some(line) if line == named_as => named = Some(said.clone()),
                line if a_piece_of(&text, &content, private) => says.extend(line),
                _ => continue,
            }
            ledger.push(said);
        }
        if !ledger.is_empty() {
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM agent_speech_said WHERE id = ANY($1)",
                [ledger.clone().into()],
            ))
            .await?;
        }
        keep(db, user_id, SPEECH, &ledger).await?;
        let objects: Vec<String> = ledger.iter().map(|id| format!("speech:{id}")).collect();
        // In a group she keeps no transcript, and her line there is no row
        // of her log of its own: her log forgets each piece in the group's
        // audience (`her_log::talk::forget_said_on`), the same pieces the
        // ledger let go.
        if venue.is_some() {
            out.insert(
                id,
                Said {
                    row: None,
                    records: objects,
                },
            );
            continue;
        }
        let near = db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT p.id, p.say_id, p.content FROM agent_proactive_messages p \
                 WHERE p.user_id = $1 AND p.role = 'assistant' \
                   AND ((p.say_id IS NOT NULL AND p.say_id = ANY($2)) \
                     OR p.created_at BETWEEN $3 AND $4) \
                 ORDER BY p.id",
                [
                    user_id.into(),
                    says.clone().into(),
                    (at - SAID_WITHIN).into(),
                    (at + SAID_WITHIN).into(),
                ],
            ))
            .await?;
        let mut numbers: Vec<i64> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        for row in &near {
            let say: Option<String> = row.try_get("", "say_id")?;
            let number: i64 = row.try_get("", "id")?;
            let text: String = row.try_get("", "content")?;
            let named = say.as_ref().is_some_and(|say| says.contains(say));
            if !named && !a_piece_of(&text, &content, true) {
                continue;
            }
            numbers.push(number);
            lines.push(say.map_or_else(|| format!("pro_{number}"), |say| format!("say_{say}")));
        }
        if !numbers.is_empty() {
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "DELETE FROM agent_proactive_messages WHERE id = ANY($1)",
                [numbers.into()],
            ))
            .await?;
        }
        lines.retain(|line| line.len() <= 128);
        keep(db, user_id, PROACTIVE, &lines).await?;
        let mut said = Said {
            row: None,
            records: (lines.iter())
                .map(|line| format!("state:proactive_line:{line}"))
                .collect(),
        };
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

/// Whether `piece` (a row of the ledger, or of her transcript) is one of
/// the pieces her line `said` went out as: all of it, or a whole run of
/// its parts as they went out one by one (a group's chunks, kept joined by
/// new lines: `group_turn::kept`), space aside. Never a few words inside
/// one, nor a piece too short to tell whose it is ([`super::quoted::few`]):
/// in a group the same short words to someone else a moment later are
/// theirs. In private (`alone`), her whole line however short, as no one
/// else hears it.
fn a_piece_of(piece: &str, said: &str, alone: bool) -> bool {
    let bare = |text: &str| -> String { text.split_whitespace().collect() };
    let piece = bare(piece);
    if piece.is_empty() {
        return false;
    }
    if alone && piece == bare(said) {
        return true;
    }
    if super::quoted::few(&piece) {
        return false;
    }
    let parts: Vec<String> = said.split('\n').map(bare).collect();
    (0..parts.len()).any(|from| {
        let mut run = String::new();
        parts[from..].iter().any(|part| {
            run.push_str(part);
            run == piece
        })
    })
}
