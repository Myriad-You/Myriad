//! Reading her conversations back: which sessions are a person's own (not a
//! group's), and a session's recent messages as a conversation. The HTTP
//! side of sessions is in `api::agent`.

use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    PaginatorTrait, QueryFilter, QueryOrder,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::models::entities::{agent_messages, agent_sessions};

/// Sessions that are the user's own conversations, not a group's.
pub(crate) fn private_sessions() -> sea_orm::sea_query::SimpleExpr {
    sea_orm::sea_query::Expr::cust("(agent_sessions.context::jsonb ->> 'venue') IS NULL")
}

/// Whether a conversation is of before her persona was cleared
/// (`merope::past`): read by the one it was with, never by the next her.
pub(crate) fn of_the_past(context: Option<&Value>) -> bool {
    context
        .and_then(|value| value.get("past"))
        .is_some_and(|past| !past.is_null())
}

/// Her chats, those [`of_the_past`] left out: never Work's, which is not
/// marked as of the past and is not hers to read.
pub(crate) fn of_a_chat() -> sea_orm::sea_query::SimpleExpr {
    sea_orm::sea_query::Expr::cust(
        "COALESCE(agent_sessions.context::jsonb ->> 'mode', 'chat') = 'chat' \
         AND (agent_sessions.context::jsonb ->> 'past') IS NULL",
    )
}

/// Messages of a chat [`of_the_past`] left out.
pub(crate) fn not_said_in_the_past() -> sea_orm::sea_query::SimpleExpr {
    sea_orm::sea_query::Expr::cust(
        "NOT EXISTS (SELECT 1 FROM agent_sessions s WHERE s.id = agent_messages.session_id \
         AND s.context->>'mode' = 'chat' AND (s.context->>'past') IS NOT NULL)",
    )
}

/// A session's last `max_messages`, oldest first, as a conversation.
pub(crate) async fn load_session_history(
    db: &DatabaseConnection,
    session_id: &str,
    max_messages: u64,
    for_chat: bool,
) -> Result<Vec<crate::services::agent::ConversationMessage>, sea_orm::DbErr> {
    Ok(load_session_lines(db, session_id, max_messages, for_chat)
        .await?
        .into_iter()
        .map(|line| line.read)
        .collect())
}

/// One line of a session: as a turn reads it, and as it is kept.
pub(crate) struct SessionLine {
    pub read: crate::services::agent::ConversationMessage,
    pub content: String,
    pub metadata: Option<Value>,
}

/// [`load_session_history`], each line with what is kept of it beside it.
pub(crate) async fn load_session_lines(
    db: &DatabaseConnection,
    session_id: &str,
    max_messages: u64,
    for_chat: bool,
) -> Result<Vec<SessionLine>, sea_orm::DbErr> {
    let messages = agent_messages::Entity::find()
        .filter(agent_messages::Column::SessionId.eq(session_id))
        .filter(not_said_in_the_past())
        .order_by_desc(agent_messages::Column::CreatedAt)
        .paginate(db, max_messages)
        .fetch_page(0)
        .await?;

    Ok(messages
        .into_iter()
        .rev()
        .map(|message| SessionLine {
            read: crate::services::agent::chat_prompt::reconstruct_conversation_message(
                message.role,
                message.content.clone(),
                Some(message.created_at.to_rfc3339()),
                message.metadata.as_ref(),
                for_chat,
            ),
            content: message.content,
            metadata: message.metadata,
        })
        .collect())
}

/// How many of the latest private chat messages a chat turn has in front of
/// her (see [`load_private_chat_history`]).
pub(crate) const PRIVATE_CHAT_IN_FRONT: u64 = 20;

/// A person's last `max_messages` with her in private chat, oldest first,
/// whichever of their private conversations they were in (the site's panel,
/// a chat app): one talk going on between them, not one per window. Groups
/// and Work are not part of it, nor a conversation they deleted.
pub(crate) async fn load_private_chat_history(
    db: &DatabaseConnection,
    user_id: i32,
    max_messages: u64,
) -> Result<Vec<crate::services::agent::ConversationMessage>, sea_orm::DbErr> {
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.role, m.content, m.metadata, m.created_at FROM agent_messages m \
             JOIN agent_sessions s ON s.id = m.session_id \
             WHERE (s.context->>'past') IS NULL AND s.user_id = $1 AND s.context->>'mode' = 'chat' AND s.context->>'venue' IS NULL \
               AND NOT s.archived AND m.role IN ('user', 'assistant') \
             ORDER BY m.created_at DESC LIMIT $2",
            [user_id.into(), (max_messages as i64).into()],
        ))
        .await?;
    let mut history = Vec::with_capacity(rows.len());
    for row in rows.iter().rev() {
        let role: String = row.try_get("", "role")?;
        let content: String = row.try_get("", "content")?;
        let metadata: Option<Value> = row.try_get("", "metadata")?;
        let created_at: chrono::DateTime<chrono::FixedOffset> = row.try_get("", "created_at")?;
        history.push(
            crate::services::agent::chat_prompt::reconstruct_conversation_message(
                role,
                content,
                Some(created_at.to_rfc3339()),
                metadata.as_ref(),
                true,
            ),
        );
    }
    Ok(history)
}

pub(crate) fn session_store_failed(context: &'static str, error: impl std::fmt::Display) -> String {
    tracing::error!(%error, context, "agent session store failed");
    format!("Failed to {context}")
}

pub(crate) fn session_mode(
    context: Option<&Value>,
) -> crate::services::agent::AgentInteractionMode {
    match context
        .and_then(|value| value.get("mode"))
        .and_then(Value::as_str)
    {
        Some("chat") => crate::services::agent::AgentInteractionMode::Chat,
        _ => crate::services::agent::AgentInteractionMode::Work,
    }
}

pub(crate) fn session_context(mode: crate::services::agent::AgentInteractionMode) -> Value {
    session_context_in(mode, None)
}

pub(crate) fn session_context_in(
    mode: crate::services::agent::AgentInteractionMode,
    venue: Option<&str>,
) -> Value {
    match venue {
        Some(venue) => json!({ "mode": mode.as_str(), "venue": venue }),
        None => json!({ "mode": mode.as_str() }),
    }
}

/// The group a session belongs to, if it is a group's.
pub(crate) fn session_venue(context: Option<&Value>) -> Option<String> {
    context
        .and_then(|value| value.get("venue"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

// 会话管理 API

/// 创建会话
/// POST /api/agent/sessions

pub(crate) fn require_user_message_persisted<T, E>(result: Result<T, E>) -> Result<T, E> {
    result
}

/// 标题降级：截取第一条用户消息
pub(crate) fn fallback_title(messages: &[agent_messages::Model]) -> String {
    messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| {
            let s: String = m.content.chars().take(47).collect();
            if m.content.chars().count() > 50 {
                format!("{}...", s)
            } else {
                s
            }
        })
        .unwrap_or_else(|| "New conversation".to_string())
}

/// 会话消息持久化辅助函数
pub(crate) async fn persist_user_message(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
) -> Result<(), String> {
    persist_user_message_from(db, session_id, content, "web", &[]).await
}

/// [`persist_user_message`] said where `place` names (`web`, `app`, a chat
/// app): in the owner's private chat it goes into her log too (D6). `passed`
/// is what of `content` they passed on (a message forwarded from someone
/// else), kept with it ([`PASSED`]).
pub(crate) async fn persist_user_message_from(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    place: &str,
    passed: &[PassedOn],
) -> Result<(), String> {
    let metadata = passed_metadata(content, passed);
    persist_user_message_as(db, session_id, content, place, metadata).await
}

/// Where a message of theirs keeps the words in it they passed on, not
/// their own (`agent_messages.metadata`): where each stands in the message
/// (byte offsets of `content`, recorded when the message was put together,
/// never found again by its words), with whom it came from. Going over the
/// talk reads those as passed on (`myriad_merope::settle_raw::Who::Passed`):
/// nothing is kept of them as theirs, while the rest of the message is gone
/// over as ever.
pub(crate) const PASSED: &str = "passed";

/// Words passed on in a message of theirs, as kept ([`PASSED`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PassedOn {
    /// Who wrote it, as the chat app named them; empty when it named no one.
    #[serde(default)]
    pub from: String,
    pub start: usize,
    pub end: usize,
}

/// Of `passed`, those that stand in `content`: on its characters, not
/// empty, each after the one before.
pub(crate) fn standing<'a>(content: &str, passed: &'a [PassedOn]) -> Vec<&'a PassedOn> {
    let mut at = 0;
    passed
        .iter()
        .filter(|one| {
            let stands = one.start >= at
                && one.start < one.end
                && one.end <= content.len()
                && content.is_char_boundary(one.start)
                && content.is_char_boundary(one.end)
                && !content[one.start..one.end].trim().is_empty();
            if stands {
                at = one.end;
            }
            stands
        })
        .collect()
}

/// The metadata keeping `passed` with `content`: those that stand in it, or
/// none.
fn passed_metadata(content: &str, passed: &[PassedOn]) -> Option<Value> {
    let kept = standing(content, passed);
    (!kept.is_empty()).then(|| json!({ PASSED: kept }))
}

/// Of `content`, the words passed on that `metadata` (the message's) keeps
/// ([`PASSED`]): only those that stand in it.
pub(crate) fn passed_kept(content: &str, metadata: Option<&Value>) -> Vec<PassedOn> {
    let kept: Vec<PassedOn> = metadata
        .and_then(|metadata| metadata.get(PASSED))
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    standing(content, &kept).into_iter().cloned().collect()
}

/// Of `content`, where the words passed on that `passed` (the message's
/// `metadata->'passed'`) keeps are: only those that stand in it.
pub(crate) fn passed_in(content: &str, passed: Option<&Value>) -> Vec<std::ops::Range<usize>> {
    let kept: Vec<PassedOn> = passed
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    standing(content, &kept)
        .into_iter()
        .map(|one| one.start..one.end)
        .collect()
}

/// Of their message `content` (its `metadata->'passed'` beside it), their
/// own words: what they passed on taken out (`settle_raw::own_words`).
pub(crate) fn own_words_of(content: &str, passed: Option<&Value>) -> String {
    let ranges = passed_in(content, passed);
    if ranges.is_empty() {
        return content.to_string();
    }
    myriad_merope::settle_raw::own_words(content, &ranges)
}

/// [`persist_user_message_from`], of a line her mind on another device
/// hears: noted as that, so what is kept of it is kept there alone
/// (`merope::chat_remember::settle_raw` reads it as context only).
pub(crate) async fn persist_user_message_left_for_her(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    place: &str,
) -> Result<(), String> {
    persist_user_message_left_for_her_with(db, session_id, content, place, &[]).await
}

/// [`persist_user_message_left_for_her`], with what of it they passed on
/// ([`PASSED`]).
pub(crate) async fn persist_user_message_left_for_her_with(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    place: &str,
    passed: &[PassedOn],
) -> Result<(), String> {
    let mut left = serde_json::Map::new();
    left.insert("leftForHer".into(), true.into());
    if let Some(Value::Object(passed)) = passed_metadata(content, passed) {
        left.extend(passed);
    }
    persist_user_message_as(db, session_id, content, place, Some(Value::Object(left))).await
}

/// `metadata`, with whether she was there as the line was said: with her
/// switch off, or she on another of her ends, it was said to no one of hers,
/// and nothing of it is kept as hers (`merope::chat_remember::settle_raw`
/// reads it as context only).
async fn with_her_or_not(metadata: Option<Value>) -> Option<Value> {
    if crate::services::agent::merope::is_enabled().await {
        return metadata;
    }
    match metadata {
        None => Some(json!({ "withoutHer": true })),
        Some(Value::Object(mut metadata)) => {
            metadata.insert("withoutHer".into(), true.into());
            Some(Value::Object(metadata))
        }
        other => other,
    }
}

async fn persist_user_message_as(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    place: &str,
    metadata: Option<Value>,
) -> Result<(), String> {
    let now = crate::clock::now().fixed_offset();
    let metadata = with_her_or_not(metadata).await;
    // Her log's row of the line says the same of it.
    let passed = passed_kept(content, metadata.as_ref());
    let msg = agent_messages::ActiveModel {
        id: sea_orm::ActiveValue::NotSet,
        session_id: Set(session_id.to_string()),
        task_id: Set(None),
        role: Set("user".to_string()),
        content: Set(content.to_string()),
        metadata: Set(metadata),
        created_at: Set(now),
        origin: Set(None),
        log_row: Set(None),
    };
    let inserted = agent_messages::Entity::insert(msg)
        .exec(db)
        .await
        .map_err(|error| session_store_failed("save user message", error))?;
    bind_message_media(db, session_id, inserted.last_insert_id, content, None).await;
    crate::services::her_log::talk::partner_said(
        db,
        session_id,
        inserted.last_insert_id,
        content,
        &passed,
        now.to_utc(),
        place,
    )
    .await;
    Ok(())
}

/// Protect media a stored message shows. History is read long after the run,
/// so its images must not look unreferenced in the media library. Bound as
/// the session owner: a message cannot pin someone else's media, and guests
/// bind nothing. Never fails the message write: dead links are skipped and
/// a binding error is only logged.
pub(crate) async fn bind_message_media(
    db: &DatabaseConnection,
    session_id: &str,
    message_id: i32,
    content: &str,
    metadata: Option<&Value>,
) {
    use crate::services::media::{Authority, Citations, Consumer, MediaActor, Unresolved, bind};
    use sea_orm::TransactionTrait;
    let owner = agent_sessions::Entity::find_by_id(session_id)
        .one(db)
        .await
        .ok()
        .flatten()
        .map(|session| session.user_id);
    let actor = owner.and_then(|id| MediaActor::user(id).ok());
    let authority = actor
        .as_ref()
        .map_or(Authority::Anonymous, Authority::Actor);
    let origins = crate::services::media::configured_origins().await;
    let mut citations = Citations::fields(&origins, None, content);
    if let Some(metadata) = metadata {
        for citation in Citations::strings(&origins, metadata, |i| format!("meta:{i}")).iter() {
            citations.push_path(citation.slot.clone(), citation.path.clone());
        }
    }
    let result = async {
        let txn = db.begin().await?;
        bind(
            &txn,
            &Consumer::agent_message(message_id),
            &citations,
            authority,
            Unresolved::Skip,
        )
        .await?;
        txn.commit().await?;
        Ok::<_, crate::services::media::MediaError>(())
    }
    .await;
    if let Err(error) = result {
        tracing::warn!(%error, message_id, "agent message media references not recorded");
    }
}

pub(crate) async fn persist_assistant_message(
    db: &DatabaseConnection,
    session_id: &str,
    task_id: Option<&str>,
    content: &str,
    metadata: Option<Value>,
) -> Result<(), String> {
    persist_message(db, session_id, task_id, "assistant", content, metadata).await
}

/// A turn that failed, kept in the transcript for whoever reads it but not
/// as anything she said: `system`, which nothing reads back as her words or
/// theirs.
pub(crate) async fn persist_failed_turn(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    metadata: Option<Value>,
) -> Result<(), String> {
    persist_message(db, session_id, None, "system", content, metadata).await
}

async fn persist_message(
    db: &DatabaseConnection,
    session_id: &str,
    task_id: Option<&str>,
    role: &str,
    content: &str,
    metadata: Option<Value>,
) -> Result<(), String> {
    let now = crate::clock::now().fixed_offset();
    persist_message_at(db, session_id, task_id, role, content, metadata, now)
        .await
        .map(|_| ())
}

/// One of her lines that belongs at `at` in the transcript, not where it is
/// written (a piece that ended while nobody was reading). Its id.
pub(crate) async fn persist_assistant_message_at(
    db: &DatabaseConnection,
    session_id: &str,
    content: &str,
    metadata: Option<Value>,
    at: sea_orm::prelude::DateTimeWithTimeZone,
) -> Result<i32, String> {
    persist_message_at(db, session_id, None, "assistant", content, metadata, at).await
}

async fn persist_message_at(
    db: &DatabaseConnection,
    session_id: &str,
    task_id: Option<&str>,
    role: &str,
    content: &str,
    metadata: Option<Value>,
    at: sea_orm::prelude::DateTimeWithTimeZone,
) -> Result<i32, String> {
    let now = crate::clock::now().fixed_offset();
    let metadata = with_her_or_not(metadata).await;
    let cited_metadata = metadata.clone();
    let msg = agent_messages::ActiveModel {
        id: sea_orm::ActiveValue::NotSet,
        session_id: Set(session_id.to_string()),
        task_id: Set(task_id.map(|s| s.to_string())),
        role: Set(role.to_string()),
        content: Set(content.to_string()),
        metadata: Set(metadata),
        created_at: Set(at),
        origin: Set(None),
        log_row: Set(None),
    };
    let inserted = agent_messages::Entity::insert(msg)
        .exec(db)
        .await
        .map_err(|error| session_store_failed("save assistant message", error))?;
    bind_message_media(
        db,
        session_id,
        inserted.last_insert_id,
        content,
        cited_metadata.as_ref(),
    )
    .await;

    // 更新会话消息计数和最后活跃时间
    if let Ok(Some(session)) = agent_sessions::Entity::find_by_id(session_id).one(db).await {
        if role == "assistant" {
            said_in_private(
                db,
                &session,
                content,
                cited_metadata.as_ref(),
                inserted.last_insert_id,
            )
            .await;
            // Her answer to a line forgotten while she was answering it goes
            // as it is written.
            let id = inserted.last_insert_id;
            let late = crate::services::agent::memory::manage::answer_came_late(
                db,
                session.user_id,
                session_id,
                id,
            );
            if let Err(error) = late.await {
                tracing::warn!(%error, "[Agent] an answer to a forgotten line was not forgotten");
            }
        }
        let mut active: agent_sessions::ActiveModel = session.into();
        active.last_active_at = Set(now);
        if let Ok(count) = agent_messages::Entity::find()
            .filter(agent_messages::Column::SessionId.eq(session_id))
            .count(db)
            .await
        {
            active.message_count = Set(count as i32);
        }
        let _ = active.update(db).await;
    }

    Ok(inserted.last_insert_id)
}

/// Her answer in a private chat, kept in the ledger of what she said
/// (`speech`): called on, so it passed only the audience and the grants.
/// Her lines said unasked are kept there by the path that said them
/// (`unprompted`), and a group's by the group; a line that never went out
/// (`cutOff: unsent`) is kept as not said.
async fn said_in_private(
    db: &DatabaseConnection,
    session: &agent_sessions::Model,
    content: &str,
    metadata: Option<&Value>,
    message_id: i32,
) {
    use crate::services::agent::chat_prompt::{CUT_OFF_KEY, CUT_OFF_UNSENT};
    use crate::services::agent::speech::{self, Extent, Source, ledger};
    let context = session.context.as_ref();
    let private_chat = context
        .and_then(|context| context.get("mode"))
        .and_then(Value::as_str)
        == Some("chat")
        && context
            .and_then(|context| context.get("venue"))
            .is_none_or(Value::is_null);
    let unprompted = metadata
        .and_then(|metadata| metadata.get("unprompted"))
        .and_then(Value::as_bool)
        == Some(true);
    if !private_chat || unprompted || session.user_id <= 0 {
        return;
    }
    let cut = metadata
        .and_then(|metadata| metadata.get(CUT_OFF_KEY))
        .and_then(Value::as_str);
    let mut out = ledger::Out::full("web", "chat")
        .extent(if cut == Some(CUT_OFF_UNSENT) {
            Extent::None
        } else {
            Extent::Full
        })
        .line(Some(message_id.to_string()));
    out.interrupted = cut.is_some_and(|cut| cut != CUT_OFF_UNSENT);
    ledger::write(
        db,
        ledger::Line {
            to: &speech::private(session.user_id),
            source: Source::Reply,
            called: true,
            thing: None,
            // Her words only: a line she left, or only reacted to, said nothing.
            text: &myriad_merope::unanswered::read(content).said,
        },
        out,
        None,
    )
    .await;
}

/// 加载会话历史消息作为对话上下文。
///
/// Chat (`for_chat`) 只保留对白；Work 仍可把任务元数据、确认卡和前端动作
/// 追加进 planner 可见内容。
/// Her spoken reply was cut off after it had been saved whole: the voice runs
/// behind the text, so mark it as possibly not heard to the end.
pub(crate) async fn mark_spoken_reply_cut_off(
    db: &DatabaseConnection,
    session_id: &str,
    run_id: &str,
) -> Result<bool, sea_orm::DbErr> {
    mark_spoken_reply_cut_off_at(db, session_id, run_id, None).await
}

/// As [`mark_spoken_reply_cut_off`], keeping how many of its characters were
/// said aloud (`heardChars`) when the end that said it knows.
pub(crate) async fn mark_spoken_reply_cut_off_at(
    db: &DatabaseConnection,
    session_id: &str,
    run_id: &str,
    heard_chars: Option<u64>,
) -> Result<bool, sea_orm::DbErr> {
    let recent = agent_messages::Entity::find()
        .filter(agent_messages::Column::SessionId.eq(session_id))
        .filter(agent_messages::Column::Role.eq("assistant"))
        .order_by_desc(agent_messages::Column::CreatedAt)
        .paginate(db, 4)
        .fetch_page(0)
        .await?;
    let Some(reply) = recent.into_iter().find(|message| {
        message
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.get("runId"))
            .and_then(Value::as_str)
            == Some(run_id)
    }) else {
        return Ok(false);
    };
    let mut metadata = reply.metadata.clone().unwrap_or_else(|| json!({}));
    if let Some(object) = metadata.as_object_mut() {
        object.insert(
            crate::services::agent::chat_prompt::CUT_OFF_KEY.into(),
            json!(crate::services::agent::chat_prompt::cut_off_kind(true)),
        );
        if let Some(heard) = heard_chars {
            object.insert("heardChars".into(), json!(heard));
        }
    }
    let mut active: agent_messages::ActiveModel = reply.into();
    active.metadata = Set(Some(metadata));
    active.update(db).await?;
    Ok(true)
}

/// A private session: the one asked for if it belongs to the user, has this
/// mode and is not a group's; otherwise a new private one.
pub(crate) async fn ensure_session(
    db: &DatabaseConnection,
    session_id: Option<&str>,
    user_id: i32,
    mode: crate::services::agent::AgentInteractionMode,
) -> Result<String, String> {
    ensure_session_in(db, session_id, user_id, mode, None).await
}

/// The conversation the old one `past` is gone on in: the one it went on in
/// before (`context.since`), else a new one, which it is from now on. Each
/// old conversation has its own, so the panel's and a chat app's stay apart;
/// two messages at once into one old conversation go into one. One they
/// deleted is not gone on in: another takes its place. Deleted and of the
/// past itself, it is only followed to the one it went on in.
async fn gone_on_in(
    db: &DatabaseConnection,
    past: &str,
    user_id: i32,
    venue: Option<&str>,
) -> Result<String, sea_orm::DbErr> {
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
    let txn = db.begin().await?;
    let Some(row) = txn
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT s.context->>'since' AS since FROM agent_sessions s \
             WHERE s.id = $1 AND (s.context->>'past') IS NOT NULL FOR UPDATE",
            [past.into()],
        ))
        .await?
    else {
        // Of the past no more: gone on in itself.
        txn.commit().await?;
        return Ok(past.to_string());
    };
    if let Some(since) = row.try_get::<Option<String>>("", "since")? {
        let there = agent_sessions::Entity::find_by_id(&since)
            .filter(agent_sessions::Column::UserId.eq(user_id))
            .one(&txn)
            .await?;
        if there.is_some_and(|there| !there.archived || of_the_past(there.context.as_ref())) {
            txn.commit().await?;
            return Ok(since);
        }
    }
    let id = new_session(
        &txn,
        user_id,
        crate::services::agent::AgentInteractionMode::Chat,
        venue,
    )
    .await?;
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_sessions SET context = context::jsonb || jsonb_build_object('since', $2::text) \
         WHERE id = $1 AND context->>'past' IS NOT NULL",
        [past.into(), id.clone().into()],
    ))
    .await?;
    txn.commit().await?;
    Ok(id)
}

async fn new_session<C: sea_orm::ConnectionTrait>(
    db: &C,
    user_id: i32,
    mode: crate::services::agent::AgentInteractionMode,
    venue: Option<&str>,
) -> Result<String, sea_orm::DbErr> {
    let id = format!("ses_{}", uuid::Uuid::new_v4().simple());
    let now = crate::clock::now().fixed_offset();
    let session = agent_sessions::ActiveModel {
        id: Set(id.clone()),
        user_id: Set(user_id),
        title: Set(None),
        context: Set(Some(session_context_in(mode, venue))),
        message_count: Set(0),
        archived: Set(false),
        created_at: Set(now),
        last_active_at: Set(now),
    };
    agent_sessions::Entity::insert(session).exec(db).await?;
    Ok(id)
}

/// The session asked for if it belongs to the user, is not of the past
/// ([`of_the_past`]) and has this mode and
/// venue (`None` private, or a group such as `telegram:-100123`); one of the
/// past goes on in one of its own ([`gone_on_in`]); otherwise
/// a new one, carrying its venue from the moment it exists. A group's
/// conversation is never read back as a private one, and a private request
/// never continues a group's session.
pub(crate) async fn ensure_session_in(
    db: &DatabaseConnection,
    session_id: Option<&str>,
    user_id: i32,
    mode: crate::services::agent::AgentInteractionMode,
    venue: Option<&str>,
) -> Result<String, String> {
    // One of the past is gone on in the one it went on in, which another
    // clearing may have made one of the past too.
    let mut asked = session_id.map(str::to_string);
    for _ in 0..PASTS_FOLLOWED {
        let Some(sid) = asked.take() else {
            break;
        };
        let Some(session) = agent_sessions::Entity::find_by_id(&sid)
            .filter(agent_sessions::Column::UserId.eq(user_id))
            .one(db)
            .await
            .map_err(|error| session_store_failed("find session", error))?
        else {
            break;
        };
        let stored_venue = session_venue(session.context.as_ref());
        if session_mode(session.context.as_ref()) == mode && stored_venue.as_deref() == venue {
            let past = mode == crate::services::agent::AgentInteractionMode::Chat
                && of_the_past(session.context.as_ref());
            if !past {
                return Ok(sid);
            }
            asked = Some(
                gone_on_in(db, &sid, user_id, venue)
                    .await
                    .map_err(|error| session_store_failed("go on in a new session", error))?,
            );
            continue;
        }
        tracing::info!(
            session_id = sid,
            requested_mode = mode.as_str(),
            stored_mode = session_mode(session.context.as_ref()).as_str(),
            group_session = stored_venue.is_some(),
            group_request = venue.is_some(),
            "[Agent API] Session mode or venue mismatch; creating an isolated session"
        );
    }

    // 自动创建新会话
    new_session(db, user_id, mode, venue)
        .await
        .map_err(|error| session_store_failed("create session", error))
}

/// How many clearings in a row an old conversation is followed through.
const PASTS_FOLLOWED: usize = 64;
