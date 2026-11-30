//! What comes by chat app while she is not on the site (moving between her
//! ends, or living on another one) is held here, in the order it came, and
//! read when she is back (D3). Nobody is answered meanwhile, not even with
//! a refusal: she is simply not there to read it.
//!
//! When she is back, every chat where she may write unasked is read at
//! once, one chat after another in the order their first held message came
//! (D3-5). Where a bot may only answer what is fresh (the official QQ bot,
//! Feishu), what is held waits for that person's next message and is read
//! with it (D3-7). Nothing held expires: a row goes when she reads it, when
//! its pairing is gone, or when the owner clears what is held (D3-4).
//!
//! Held while she lives on another end too (D3-6), unless her mind is on a
//! PC that can think with it (its link syncs her): then it is lent there
//! (`chat.lend`), the site answers nothing itself, and what she says back is
//! sent here as her ([`say_lent`], `her_log::lend`). Their message goes into
//! the chat's history once her mind there takes it ([`keep_lent`]); one it
//! never took is held again ([`hold_lent`]).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex as StdMutex};

use chrono::{DateTime, Utc};
use myriad_agent_rules::channel::ChannelImageRef;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, DbErr, Statement};
use serde_json::{Value, json};

use super::brought::{WORDS, Words};
use super::{continue_text, runtime::with_chat_lock};
use crate::services::channel_platform::ChannelPlatform;
use crate::services::persona_sync::lease;

tokio::task_local! {
    /// The platform message being handled, as the channel claimed it: what a
    /// held message is known by, so one message is held once.
    pub(crate) static INBOUND: String;
}

/// What she is told when she reads what was held, by chat, until her turn
/// there takes it (see `chat::answer`).
static CAME_WHILE_AWAY: LazyLock<StdMutex<HashMap<String, String>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// She is not on the site now: what comes is held, not answered.
pub(crate) fn away() -> bool {
    !lease::place().here()
}

/// A refusal because she is not on the site (a race with a move starting):
/// held like anything else that came, never sent back.
pub(super) fn is_away_refusal(body: &Value) -> bool {
    matches!(
        body.get("code").and_then(Value::as_str),
        Some("host_frozen" | "host_moved" | "mind_elsewhere")
    )
}

fn statement(sql: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values)
}

fn images_json(images: &[ChannelImageRef]) -> Value {
    Value::Array(
        images
            .iter()
            .map(|image| {
                json!({ "url": image.url, "name": image.name, "mime": image.mime, "size": image.size })
            })
            .collect(),
    )
}

/// What a held row keeps beside its text (`images`): its pictures, and,
/// when the message brought any, where what it brought stands in the text
/// (`brought::Words::kept`), as `{"images": [...], "words": ...}`.
fn kept_json(images: &[ChannelImageRef], words: &Words) -> Value {
    match words.kept() {
        Some(kept) => json!({ "images": images_json(images), "words": kept }),
        None => images_json(images),
    }
}

/// Of a held row's `images`, the words of `text` ([`kept_json`]).
fn words_of(text: &str, value: &Value) -> Words {
    Words::from_kept(text, value.get("words"))
}

fn images_of(value: &Value) -> Vec<ChannelImageRef> {
    value
        .get("images")
        .unwrap_or(value)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|image| {
            Some(ChannelImageRef {
                url: image.get("url")?.as_str()?.to_string(),
                name: image.get("name")?.as_str()?.to_string(),
                mime: image.get("mime")?.as_str()?.to_string(),
                size: image.get("size")?.as_u64()?,
            })
        })
        .collect()
}

/// Hold one message of a chat until she is back. Its id is the claimed
/// platform message when the caller has one; a message held twice is kept
/// once.
pub(super) async fn hold(
    db: &DatabaseConnection,
    sink: &super::ChannelSink,
    session_key: &str,
    user_id: i32,
    words: &Words,
    images: &[ChannelImageRef],
) {
    let platform = sink.platform();
    let text = words.whole.as_str();
    // What a piece of hers had to say is held for the chat it came in.
    let session_key = super::works::chat_of(session_key);
    // Answered from the session once she is back: where, and paired with whom.
    super::remember_sink(db, user_id, session_key, sink).await;
    let inbound = INBOUND
        .try_with(|id| id.clone())
        .ok()
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| format!("held:{}", uuid::Uuid::new_v4()));
    if lend(db, platform, session_key, user_id, &inbound, words, images).await {
        return;
    }
    let result = db
        .execute_raw(statement(
            "INSERT INTO agent_channel_held \
             (platform, session_key, inbound_id, user_id, text, images) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (platform, inbound_id) DO NOTHING",
            vec![
                platform.slug().into(),
                session_key.into(),
                inbound.into(),
                user_id.into(),
                text.into(),
                kept_json(images, words).into(),
            ],
        ))
        .await;
    match result {
        Ok(_) => tracing::info!(
            %platform,
            "[Channel] she is not on the site; what came is held until she is back"
        ),
        Err(error) => tracing::warn!(%error, %platform, "[Channel] could not hold what came"),
    }
}

/// Lines of the chat before the new one lent with it, at most.
const RECENT: u64 = 20;

/// Lend what came to her mind on a PC; whether it was (else it is held).
/// Pictures do not go in a lend: what came with one is held for when she is
/// back.
async fn lend(
    db: &DatabaseConnection,
    platform: ChannelPlatform,
    session_key: &str,
    user_id: i32,
    inbound: &str,
    words: &Words,
    images: &[ChannelImageRef],
) -> bool {
    use crate::services::her_log::lend::{self as her, Place};
    let text = words.whole.as_str();
    if !images.is_empty() || text.trim().is_empty() {
        return false;
    }
    let Some(device) = her::mind_on_a_pc(db).await else {
        return false;
    };
    let Ok(audience) = her::chat_audience(db, user_id).await else {
        return false;
    };
    let Ok(chat_session) = kept_chat(db, platform, session_key, user_id).await else {
        return false;
    };
    let recent = match &chat_session {
        Some(chat_session) => recent_lines(db, chat_session).await,
        None => Vec::new(),
    };
    // As a turn here reads it: what they said with each file named (no
    // file's text is their words), and where what they forwarded stands.
    let said = words.said();
    let one = her::Message {
        id: inbound.to_string(),
        from: None,
        name: None,
        text: said.text,
        at_ms: crate::clock::now().timestamp_millis(),
        to_her: true,
        mine: false,
        who: None,
        passed: said.passed,
        files: said.files,
        unread: said.unread,
    };
    let place = Place::Chat {
        user: user_id,
        session_key: session_key.to_string(),
    };
    // Only someone paired with an account here is lent a chat: a member.
    let about = her::About {
        who: Some(json!({ "kind": "member", "user_id": user_id, "bound": true })),
        through: her::through(db, &device, &audience).await,
        ..Default::default()
    };
    // Their line goes into the chat once her mind takes it, as a turn here
    // keeps it; given back untaken, it is held as if never lent.
    let chat = her::ChatLent {
        platform: platform.slug().to_string(),
        session_key: session_key.to_string(),
        user: user_id,
        inbound: inbound.to_string(),
        text: text.to_string(),
        words: words.clone(),
        chat_session,
    };
    her::lend(
        &device,
        &audience,
        place,
        about,
        &[one],
        &recent,
        Some(chat),
    )
}

/// The lines of `chat_session` before a new one, as a lend carries them:
/// as a turn here reads each, and in a line of theirs that passed words on
/// (`sessions::PASSED`), where those stand. Such a line goes as it was kept
/// (space around it aside), so where they stand stays exact; a file in it
/// is named, its text not lent.
async fn recent_lines(
    db: &DatabaseConnection,
    chat_session: &str,
) -> Vec<crate::services::her_log::lend::Message> {
    use crate::services::agent::sessions::{self, PASSED, PassedOn};
    let Ok(lines) = sessions::load_session_lines(db, chat_session, RECENT, true).await else {
        return Vec::new();
    };
    let mut recent = Vec::new();
    for (n, line) in lines.into_iter().enumerate() {
        if !matches!(line.read.role.as_str(), "user" | "assistant") {
            continue;
        }
        let at_ms = (line.read.created_at.as_deref())
            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
            .map_or(0, |at| at.timestamp_millis());
        let mine = line.read.role == "assistant";
        let noted = line.metadata.as_ref().and_then(|metadata| metadata.get(PASSED));
        let stand = sessions::passed_in(&line.content, noted);
        let (text, passed) = if mine || stand.is_empty() {
            (line.read.content, Vec::new())
        } else {
            let kept: Vec<PassedOn> = noted
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default();
            let text = line.content.trim();
            let lead = line.content.len() - line.content.trim_start().len();
            let passed = (kept.into_iter())
                .filter(|one| stand.contains(&(one.start..one.end)))
                .filter_map(|one| {
                    let start = one.start.max(lead) - lead;
                    let end = one.end.min(lead + text.len()) - lead;
                    (start < end).then_some(PassedOn { start, end, ..one })
                })
                .collect();
            (text.to_string(), passed)
        };
        recent.push(crate::services::her_log::lend::Message {
            id: format!("{chat_session}#{n}"),
            from: None,
            name: None,
            text,
            at_ms,
            to_her: false,
            mine,
            who: None,
            passed,
            files: Vec::new(),
            unread: Vec::new(),
        });
    }
    recent
}

/// Her mind on a PC took a private message lent to it: their line is kept
/// in the chat, as a turn here keeps it, and as heard there: what is kept of
/// it is kept there alone. In the chat it was lent from, though her persona
/// was cleared since: it was said to the one before.
pub(crate) async fn keep_lent(
    db: &DatabaseConnection,
    chat: &crate::services::her_log::lend::ChatLent,
) {
    if let Some(chat_session) = &chat.chat_session {
        // As a turn here keeps it: the files' text, read there, out of it, and
        // what they forwarded kept as passed on (`brought`).
        let said = Words::from_kept(&chat.text, chat.words.kept().as_ref()).said();
        let _ = crate::services::agent::sessions::persist_user_message_left_for_her_with(
            db,
            chat_session,
            &said.text,
            &chat.platform,
            &said.passed,
        )
        .await;
    }
}

/// A private message lent and never taken is the site's again: held until
/// she is back, as if it had never been lent.
pub(crate) async fn hold_lent(
    db: &DatabaseConnection,
    chat: &crate::services::her_log::lend::ChatLent,
) {
    let result = db
        .execute_raw(statement(
            "INSERT INTO agent_channel_held \
             (platform, session_key, inbound_id, user_id, text, images) \
             VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (platform, inbound_id) DO NOTHING",
            vec![
                chat.platform.clone().into(),
                chat.session_key.clone().into(),
                chat.inbound.clone().into(),
                chat.user.into(),
                chat.text.clone().into(),
                kept_json(&[], &Words::from_kept(&chat.text, chat.words.kept().as_ref())).into(),
            ],
        ))
        .await;
    if let Err(error) = result {
        tracing::warn!(%error, platform = %chat.platform, "[Channel] could not hold again what was lent");
    }
}

/// Her chat with them in this conversation, when there is one: the one kept,
/// or the one it is gone on in since her persona was cleared. An `Err` when
/// that could not be read or made.
async fn kept_chat(
    db: &DatabaseConnection,
    platform: ChannelPlatform,
    session_key: &str,
    user_id: i32,
) -> Result<Option<String>, ()> {
    let stored = crate::services::runtime_registry::get::<super::StoredSession>(
        db,
        platform.session_ns(),
        session_key,
    )
    .await
    .map_err(|error| tracing::warn!(%error, "[Channel] a chat's session could not be read"))?;
    if stored
        .and_then(|stored| stored.chat_session_id)
        .is_none_or(|id| id.is_empty())
    {
        return Ok(None);
    }
    super::chat::chat_session(db, platform, user_id, session_key)
        .await
        .map(Some)
        .ok_or(())
}

/// Her line from her mind on a PC, sent in the chat `session_key` with
/// `user_id` as she sends her own, and kept there as hers, marked with the
/// say it came from (`line`, `<device>/<say id>`): in the partner's own
/// talk the mind also writes it as a `speech.said` row, which takes this
/// line as its copy instead of being copied again (`her_log::talk::fold`).
pub(crate) async fn say_lent(
    db: &DatabaseConnection,
    user_id: i32,
    session_key: &str,
    text: &str,
    line: &str,
) -> Result<(), &'static str> {
    let sink = super::chat_waiting::sink_for(db, user_id, session_key)
        .await
        .ok_or("the chat is not reachable")?;
    // Not sent where it could not be kept.
    let chat_session = kept_chat(db, sink.platform(), session_key, user_id)
        .await
        .map_err(|()| "the chat's session could not be read")?;
    sink.send_text(text).await.map_err(|_| "not sent")?;
    if let Some(chat_session) = chat_session {
        let _ = crate::services::agent::sessions::persist_assistant_message(
            db,
            &chat_session,
            None,
            text,
            Some(serde_json::json!({ crate::services::her_log::talk::LENT_SAY: line })),
        )
        .await;
    }
    Ok(())
}

/// What was held in one chat, taken to be read now.
pub(super) struct Taken {
    /// All of it read together, with where what each brought stands.
    pub(super) words: Words,
    pub(super) images: Vec<ChannelImageRef>,
}

/// Takes what is held in `session_key`, oldest first, and leaves for her
/// turn there the fact that it came while she was away and when.
pub(super) async fn take(db: &DatabaseConnection, session_key: &str) -> Option<Taken> {
    let rows = db
        .query_all_raw(statement(
            "DELETE FROM agent_channel_held WHERE session_key = $1 \
             RETURNING id, text, images, arrived_at",
            vec![session_key.into()],
        ))
        .await
        .map_err(|error| tracing::warn!(%error, "[Channel] could not read what was held"))
        .ok()?;
    let mut held: Vec<(i64, Words, Vec<ChannelImageRef>, DateTime<Utc>)> = rows
        .iter()
        .filter_map(|row| {
            let text: String = row.try_get("", "text").ok()?;
            let kept: Value = row.try_get("", "images").ok()?;
            Some((
                row.try_get("", "id").ok()?,
                words_of(&text, &kept),
                images_of(&kept),
                row.try_get::<DateTime<chrono::FixedOffset>>("", "arrived_at")
                    .ok()?
                    .with_timezone(&Utc),
            ))
        })
        .collect();
    if held.is_empty() {
        return None;
    }
    held.sort_by_key(|(id, ..)| *id);
    let first = held.first().map(|row| row.3)?;
    let last = held.last().map(|row| row.3)?;
    if let Ok(mut notes) = CAME_WHILE_AWAY.lock() {
        notes.insert(
            session_key.to_string(),
            came_while_away(first, last, held.len()),
        );
    }
    let mut images = Vec::new();
    let mut all = Vec::new();
    for (_, words, kept, _) in held {
        all.push(words);
        images.extend(kept);
    }
    Some(Taken {
        words: Words::join(all),
        images,
    })
}

/// The fact she reads with what was held: that it came while she was not
/// on the site, and when, in her time.
fn came_while_away(first: DateTime<Utc>, last: DateTime<Utc>, count: usize) -> String {
    let zone = crate::services::agent::merope::clock::zone();
    let at = |when: DateTime<Utc>| when.with_timezone(&zone).format("%m-%d %H:%M").to_string();
    let when = if count == 1 || at(first) == at(last) {
        format!("at {}", at(first))
    } else {
        format!("from {} to {}", at(first), at(last))
    };
    format!(
        "What they wrote here came while you were not on this site ({count} message(s), \
         {when}, your time): you could not read it then, and are reading it now."
    )
}

/// The fact for this chat's turn, if what she reads was held.
pub(super) fn note_for(session_key: &str) -> Option<String> {
    CAME_WHILE_AWAY
        .lock()
        .ok()
        .and_then(|mut notes| notes.remove(session_key))
}

/// How many messages are held now (for the owner's devices page).
pub async fn count<C: ConnectionTrait>(db: &C) -> Result<i64, DbErr> {
    Ok(db
        .query_one_raw(statement(
            "SELECT COUNT(*)::BIGINT AS held FROM agent_channel_held",
            Vec::new(),
        ))
        .await?
        .and_then(|row| row.try_get::<i64>("", "held").ok())
        .unwrap_or(0))
}

/// The owner lets go of everything held: it will not be read.
pub async fn clear<C: ConnectionTrait>(db: &C) -> Result<u64, DbErr> {
    Ok(db
        .execute_raw(statement("DELETE FROM agent_channel_held", Vec::new()))
        .await?
        .rows_affected())
}

/// She is back: every chat where she may write unasked is read, one after
/// another in the order its first held message came. A chat whose pairing
/// is gone has nobody to answer: what it held goes.
pub async fn replay(db: DatabaseConnection) {
    if away() {
        return;
    }
    let chats = match db
        .query_all_raw(statement(
            "SELECT session_key, platform, user_id, MIN(id) AS first FROM agent_channel_held \
             GROUP BY session_key, platform, user_id ORDER BY first",
            Vec::new(),
        ))
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "[Channel] could not read what was held");
            return;
        }
    };
    for row in &chats {
        let (Ok(session_key), Ok(slug), Ok(user_id)) = (
            row.try_get::<String>("", "session_key"),
            row.try_get::<String>("", "platform"),
            row.try_get::<i32>("", "user_id"),
        ) else {
            continue;
        };
        let Some(platform) = ChannelPlatform::ALL
            .into_iter()
            .find(|platform| platform.slug() == slug)
        else {
            continue;
        };
        // Answered only while fresh: read with their next message.
        if !platform.may_send_unasked() {
            continue;
        }
        if away() {
            return;
        }
        match super::chat_waiting::sink_for(&db, user_id, &session_key).await {
            Some(sink) => {
                let Some(taken) = take(&db, &session_key).await else {
                    continue;
                };
                tracing::info!(%platform, "[Channel] she is back: reading what was held");
                let (db, key) = (db.clone(), session_key.clone());
                with_chat_lock(&session_key, async move {
                    let words = taken.words.clone();
                    let text = &taken.words.whole;
                    let held = continue_text(&db, user_id, "", text, &taken.images, &key, sink);
                    WORDS.scope(words, held).await;
                })
                .await;
            }
            None if !super::chat_waiting::paired(&db, platform, user_id, &session_key).await => {
                let _ = db
                    .execute_raw(statement(
                        "DELETE FROM agent_channel_held WHERE session_key = $1",
                        vec![session_key.clone().into()],
                    ))
                    .await;
                tracing::info!(%platform, "[Channel] what was held for a chat no longer paired is let go");
            }
            // Paired, but the bot is not there now: kept for next time.
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_she_is_told_says_when_and_how_many() {
        let first = DateTime::parse_from_rfc3339("2026-10-13T05:02:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let last = first + chrono::Duration::minutes(88);
        let one = came_while_away(first, first, 1);
        assert!(one.contains("1 message(s), at "), "{one}");
        let many = came_while_away(first, last, 3);
        assert!(many.contains("3 message(s), from "), "{many}");
        assert!(many.contains("not on this site"), "{many}");
    }

    #[test]
    fn only_a_refusal_for_her_absence_is_held() {
        assert!(is_away_refusal(&json!({"code": "host_frozen"})));
        assert!(is_away_refusal(&json!({"code": "host_moved"})));
        assert!(!is_away_refusal(&json!({"code": "rate_limited"})));
        assert!(!is_away_refusal(&json!({"error": "x"})));
    }

    /// Held in the order it came, one message once however often it comes,
    /// read together and then gone; cleared, nothing is left to read.
    #[tokio::test]
    async fn what_is_held_is_read_once_in_the_order_it_came() {
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared("INSERT INTO users (id, username) VALUES (41, 'owner41')")
            .await
            .unwrap();
        let sink = onebot_sink(db);
        for (id, text) in [
            ("tg:1:7", "下雨了"),
            ("tg:1:8", "你在吗"),
            ("tg:1:7", "下雨了"),
        ] {
            INBOUND
                .scope(id.to_string(), hold(db, &sink, "tg:1", 41, &Words::plain(text), &[]))
                .await;
        }
        hold(db, &sink, "tg:2", 41, &Words::plain("另一个对话"), &[]).await;
        assert_eq!(count(db).await.unwrap(), 3);
        let taken = take(db, "tg:1").await.unwrap();
        assert_eq!(taken.words.whole, "下雨了\n你在吗");
        let note = note_for("tg:1").unwrap();
        assert!(note.contains("2 message(s)"), "{note}");
        assert!(note_for("tg:1").is_none());
        assert!(take(db, "tg:1").await.is_none());
        assert_eq!(count(db).await.unwrap(), 1);
        assert_eq!(clear(db).await.unwrap(), 1);
        assert_eq!(count(db).await.unwrap(), 0);
        fixture.close().await;
    }

    /// What a held message brought (a forward, a file) is held with it and
    /// read back where it stood, beside what was held after it; given to her
    /// mind on a PC and taken there, it is kept as a turn here keeps it.
    #[tokio::test]
    async fn what_a_held_message_brought_is_held_with_it() {
        use myriad_agent_rules::channel::{ChannelFileRead, ChannelFileRef, compose_channel_parts};
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared("INSERT INTO users (id, username) VALUES (41, 'owner41')")
            .await
            .unwrap();
        let sink = onebot_sink(db);
        let file = ChannelFileRef {
            url: String::new(),
            name: "a.txt".into(),
            size: 10,
        };
        let parts = compose_channel_parts("明天不来了", &[], &[(file, ChannelFileRead::Text("通知全文".into()))]);
        let forward = Words::of(&parts, Some("妈妈"));
        let comment = Words::plain("她说明天不来了，你怎么看");
        INBOUND
            .scope("ob:1:1".into(), hold(db, &sink, "ob:1", 41, &comment, &[]))
            .await;
        INBOUND
            .scope("ob:1:2".into(), hold(db, &sink, "ob:1", 41, &forward, &[]))
            .await;
        let taken = take(db, "ob:1").await.unwrap();
        assert!(taken.images.is_empty());
        let said = taken.words.said();
        assert_eq!(said.text, "她说明天不来了，你怎么看\n明天不来了\n\n（发来文件「a.txt」）");
        let passed: Vec<&str> = (said.passed.iter())
            .map(|one| &said.text[one.start..one.end])
            .collect();
        assert_eq!(passed, ["明天不来了\n\n（发来文件「a.txt」）"]);
        assert_eq!(said.files.len(), 1);
        // Lent and taken there: kept with what was passed on, the file named.
        db.execute_unprepared(
            "INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
             created_at, last_active_at) VALUES ('ses_lent', 41, 't', '{\"mode\":\"chat\"}', 0, \
             false, NOW(), NOW())",
        )
        .await
        .unwrap();
        let lent = crate::services::her_log::lend::ChatLent {
            platform: "onebot".into(),
            session_key: "ob:1".into(),
            user: 41,
            inbound: "ob:1:3".into(),
            text: forward.whole.clone(),
            words: forward.clone(),
            chat_session: Some("ses_lent".into()),
        };
        keep_lent(db, &lent).await;
        let row = db
            .query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DatabaseBackend::Postgres,
                "SELECT content, metadata::jsonb AS metadata FROM agent_messages WHERE session_id = 'ses_lent'",
            ))
            .await
            .unwrap()
            .unwrap();
        let content: String = row.try_get("", "content").unwrap();
        let metadata: Value = row.try_get("", "metadata").unwrap();
        assert_eq!(content, "明天不来了\n\n（发来文件「a.txt」）");
        assert_eq!(metadata["leftForHer"], true);
        assert_eq!(metadata["passed"][0]["start"], 0);
        assert_eq!(metadata["passed"][0]["end"], content.len());
        // Never taken there: held again as it came.
        hold_lent(db, &lent).await;
        let again = take(db, "ob:1").await.unwrap();
        assert!(again.words.passes_on());
        assert_eq!(again.words.said().text, content);
        fixture.close().await;
    }

    /// The lines before a new one, lent with it: a line of theirs that
    /// passed words on says where they stand in the text lent (the line as
    /// kept, space around it aside), and whom from; a line of theirs with
    /// none, and hers, say nothing of it, as before.
    #[tokio::test]
    async fn the_lines_lent_before_a_new_one_say_what_in_them_was_passed_on() {
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        let forward = "明天不来了\n\n（发来文件「a.txt」）";
        let kept = format!("  她说：{forward}\n");
        let start = kept.find(forward).unwrap();
        let end = start + forward.len();
        let noted = json!({ "passed": [{ "start": start, "end": end, "from": "妈妈" }] });
        db.execute_unprepared(
            "INSERT INTO users (id, username) VALUES (41, 'owner41'); \
             INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
             created_at, last_active_at) VALUES ('ses_tg', 41, 't', '{\"mode\":\"chat\"}', 3, \
             false, NOW(), NOW())",
        )
        .await
        .unwrap();
        for (role, content, metadata, ago) in [
            ("user", kept.as_str(), Some(noted), 3),
            ("assistant", "好，我知道了", None, 2),
            ("user", "  你怎么看 ", None, 1),
        ] {
            db.execute_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DatabaseBackend::Postgres,
                "INSERT INTO agent_messages (session_id, role, content, metadata, created_at) \
                 VALUES ('ses_tg', $1, $2, $3, NOW() - $4 * INTERVAL '1 minute')",
                [role.into(), content.into(), metadata.into(), ago.into()],
            ))
            .await
            .unwrap();
        }
        let recent = recent_lines(db, "ses_tg").await;
        assert_eq!(recent.len(), 3);
        let first = &recent[0];
        assert_eq!(first.text, format!("她说：{forward}"));
        assert_eq!(first.passed.len(), 1);
        let one = &first.passed[0];
        assert_eq!(&first.text[one.start..one.end], forward);
        assert_eq!(one.from, "妈妈");
        assert!(first.files.is_empty());
        assert!(recent[1].mine && recent[1].passed.is_empty());
        assert_eq!(recent[2].text, "你怎么看");
        assert!(recent[2].passed.is_empty());
        fixture.close().await;
    }

    /// Five files sent while she was away, each a message: read back
    /// together, every file is read and none of their text is in what is
    /// kept as their words.
    #[tokio::test]
    async fn files_held_while_she_was_away_are_read_not_kept_as_theirs() {
        use myriad_agent_rules::channel::{ChannelFileRead, ChannelFileRef, compose_channel_parts};
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared("INSERT INTO users (id, username) VALUES (41, 'owner41')")
            .await
            .unwrap();
        let sink = onebot_sink(db);
        for n in 1..=5 {
            let file = ChannelFileRef {
                url: String::new(),
                name: format!("{n}.txt"),
                size: 10,
            };
            let parts = compose_channel_parts("", &[], &[(file, ChannelFileRead::Text(format!("第{n}份")))]);
            let words = Words::of(&parts, None);
            INBOUND
                .scope(format!("ob:1:{n}"), hold(db, &sink, "ob:1", 41, &words, &[]))
                .await;
        }
        let said = take(db, "ob:1").await.unwrap().words.said();
        assert_eq!(said.files.len(), 5);
        assert!((1..=5).all(|n| !said.text.contains(&format!("第{n}份"))), "{}", said.text);
        assert!((1..=5).all(|n| said.text.contains(&format!("（发来文件「{n}.txt」）"))));
        fixture.close().await;
    }

    fn onebot_sink(db: &DatabaseConnection) -> super::super::ChannelSink {
        super::super::ChannelSink {
            transport: super::super::transport::ChannelTransport::OneBot {
                user_id: "20002".into(),
                temp_group: None,
            },
            binding: crate::services::channel_pairing::ChannelBinding {
                user_id: 41,
                provider: "onebot".into(),
                identity_id: 1,
                scope: String::new(),
            },
            db: db.clone(),
        }
    }

    /// What is held keeps where to answer its chat, so she can answer it once
    /// she is back even where no Work run ever kept it (a chat that only
    /// talked to her).
    #[tokio::test]
    async fn a_held_chat_keeps_where_to_answer_it() {
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared("INSERT INTO users (id, username) VALUES (41, 'owner41')")
            .await
            .unwrap();
        let platform = ChannelPlatform::OneBot;
        let stored = super::super::StoredSession {
            chat_session_id: Some("ses_x".into()),
            ..Default::default()
        };
        super::super::put_session(db, platform, 41, "ob:1", stored)
            .await
            .unwrap();
        let sink = onebot_sink(db);
        hold(db, &sink, "ob:1", 41, &Words::plain("下雨了"), &[]).await;
        let kept = super::super::load_session(db, platform, "ob:1")
            .await
            .unwrap();
        assert_eq!(kept.binding.map(|binding| binding.user_id), Some(41));
        assert!(kept.address.is_some());
        assert_eq!(kept.chat_session_id.as_deref(), Some("ses_x"));
        assert_eq!(count(db).await.unwrap(), 1);
        fixture.close().await;
    }

    /// Her persona cleared: a chat app's chat goes on in one of its own, kept
    /// for that chat from then on, and never in the panel's; what she says
    /// there from a PC goes into it too.
    #[tokio::test]
    async fn a_chat_apps_chat_goes_on_in_one_of_its_own_once_she_is_cleared() {
        use sea_orm::ConnectionTrait;
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        let db = &fixture.db;
        db.execute_unprepared(
            "INSERT INTO users (id, username, is_owner) VALUES (41, 'owner41', true); \
             INSERT INTO agent_sessions (id, user_id, context, message_count, archived, \
             created_at, last_active_at) VALUES \
             ('old_panel', 41, '{\"mode\":\"chat\"}', 0, false, NOW(), NOW()), \
             ('old_app', 41, '{\"mode\":\"chat\"}', 0, false, NOW(), NOW())",
        )
        .await
        .unwrap();
        let platform = ChannelPlatform::OneBot;
        let stored = super::super::StoredSession {
            chat_session_id: Some("old_app".into()),
            ..Default::default()
        };
        super::super::put_session(db, platform, 41, "ob:1", stored)
            .await
            .unwrap();
        let app = async || kept_chat(db, platform, "ob:1", 41).await.unwrap().unwrap();
        assert_eq!(app().await, "old_app");
        crate::services::agent::merope::clear_persona_on(db)
            .await
            .unwrap();
        let panel = async || {
            crate::services::agent::sessions::ensure_session(
                db,
                Some("old_panel"),
                41,
                crate::services::agent::AgentInteractionMode::Chat,
            )
            .await
            .unwrap()
        };
        let (on_panel, on_app) = (panel().await, app().await);
        assert_ne!(on_panel, on_app);
        assert!(on_app != "old_app" && on_panel != "old_panel");
        assert_eq!(panel().await, on_panel);
        assert_eq!(app().await, on_app);
        let kept = super::super::load_session(db, platform, "ob:1")
            .await
            .unwrap();
        assert_eq!(kept.chat_session_id, Some(on_app));
        fixture.close().await;
    }

    #[test]
    fn images_come_back_as_they_were_held() {
        let images = vec![ChannelImageRef {
            url: "https://example.invalid/a.png".into(),
            name: "a.png".into(),
            mime: "image/png".into(),
            size: 3,
        }];
        assert_eq!(images_of(&images_json(&images)), images);
    }
}
