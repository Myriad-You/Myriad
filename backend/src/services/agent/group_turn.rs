//! A member's turn in a group, as her group mind asks it (D2c-8 A, D2c-9 A):
//! the group's own part of what she answers from (the game, her stickers, the
//! words she knows, the group's talk and how it reads) is put together in the
//! core; what she knows of this person and how she is, and everything a Chat
//! turn keeps around it, stay here, the same as for a private chat.
//!
//! A turn opens ([`begin`]): it is the member's Chat turn in their session in
//! the group (claimed as their live turn, their line kept, a lane taken, their
//! AI budget reserved), their words land on how she feels, and what she knows
//! of them is read. She is asked within it ([`say`]). It closes ([`end`])
//! with her words ready to go out; what of them went out is kept in their
//! session and taken into her memory, her thoughts after it run, the budget
//! is settled ([`kept`]). A turn the group mind leaves
//! (nothing to say, past its time) closes without anything kept of her.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use sea_orm::DatabaseConnection;
use serde_json::{Value, json};

use super::agent_footer::{AgentTurnBudget, AgentTurnKind};
use super::chat_timing::TurnTimer;
use super::queue::LaneGuard;
use super::run::ProcessContext;
use super::types::{ConversationMessage, UserRequest};
use super::{Agent, AgentInteractionMode, CHAT_LANE_QUEUE};

/// A member's turn, as the group mind opens it.
pub struct Start {
    pub user_id: i32,
    /// The group, as sessions keep it (`telegram:-100123`).
    pub venue: String,
    pub session_id: String,
    /// What they said (or, saying something first, what stands in for it).
    pub input: String,
    /// The group's recent lines, oldest first.
    pub transcript: Vec<ConversationMessage>,
    pub speaker: String,
    pub chime: Option<String>,
    /// Saying something first: nobody's words to keep as theirs.
    pub first: bool,
}

/// An open turn: what she knows of them and how she is, as sections, and
/// what she is doing on her own right now, if anything.
pub struct Begun {
    pub turn: String,
    pub sections: Vec<String>,
    pub doing: Option<String>,
}

/// What she has in mind for the turn. No one is behind what she says first:
/// the account is only whose budget it is on.
async fn sections_for(start: &Start) -> Vec<String> {
    if start.first {
        return super::merope::speaking_prompt_first_in_group(start.user_id, &start.venue).await;
    }
    super::merope::speaking_prompt_in_group(
        start.user_id,
        &start.input,
        &start.venue,
        Some(&start.speaker),
    )
    .await
}

struct Open {
    db: DatabaseConnection,
    request: UserRequest,
    session_id: String,
    slot_id: u64,
    cancelled: Option<tokio::sync::oneshot::Receiver<()>>,
    lane: Option<LaneGuard>,
    budget: Option<AgentTurnBudget>,
    memory_input_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// How long the turn takes, logged when it ends (`chat_timing`).
    timer: Option<TurnTimer>,
}

static OPEN: LazyLock<Mutex<HashMap<String, Open>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn take(turn: &str) -> Option<Open> {
    OPEN.lock().ok()?.remove(turn)
}

fn put(turn: &str, open: Open) {
    if let Ok(mut all) = OPEN.lock() {
        all.insert(turn.to_string(), open);
    }
}

/// Open a member's turn; none when it may not be had (she is not here, their
/// line cannot be kept, the lanes are full, their budget is spent).
pub async fn begin(db: &DatabaseConnection, start: Start) -> Option<Begun> {
    // She is on no end while she moves, and not here while she lives on
    // another: every Chat turn is refused.
    crate::services::persona_sync::lease::refuse_while_away().ok()?;
    let user_id = start.user_id;
    let session_id = start.session_id.clone();
    let turn = format!("run_{}", uuid::Uuid::new_v4().simple());
    let claim = super::turn::claim_speaking_turn(user_id, &session_id, &turn, false).await;
    let finish = |slot_id| super::turn::finish_chat_turn(user_id, &session_id, slot_id);
    // Saying something first, the words that stand in for theirs were never
    // said by anyone: they are not kept as theirs.
    if !start.first
        && super::sessions::require_user_message_persisted(
            super::sessions::persist_user_message(db, &session_id, &start.input).await,
        )
        .is_err()
    {
        finish(claim.slot_id).await;
        return None;
    }
    let lane_key = super::queue::LaneQueue::make_lane_key(user_id, Some(&session_id));
    let mut cancelled = claim.cancelled;
    let acquired = tokio::select! {
        biased;
        _ = &mut cancelled => None,
        result = CHAT_LANE_QUEUE.acquire_timeout(
            &lane_key,
            std::time::Duration::from_secs(super::queue::LaneQueue::DEFAULT_ACQUIRE_TIMEOUT_SECS),
        ) => Some(result),
    };
    let Some(Ok(lane)) = acquired else {
        finish(claim.slot_id).await;
        return None;
    };
    let mut context = super::run::build_request_context(ProcessContext {
        mode: Some(AgentInteractionMode::Chat),
        session_id: Some(session_id.clone()),
        ..Default::default()
    });
    context.lane_key = Some(lane_key);
    context.session_id = Some(session_id.clone());
    context.conversation_history = Some(start.transcript.clone());
    context.venue = Some(start.venue.clone());
    context.chime = start.chime.clone();
    context.speaker = Some(start.speaker.clone());
    context.nobody_said = start.first;
    context.run_id = Some(turn.clone());
    let request = UserRequest {
        raw_input: start.input.clone(),
        timestamp: crate::clock::now(),
        user_id,
        context: Some(context),
    };
    let budget = match AgentTurnBudget::reserve(
        db,
        user_id,
        "agent.process_with_progress",
        turn.clone(),
        AgentTurnKind::Fresh,
    )
    .await
    {
        Ok(budget) => budget,
        Err(_) => {
            finish(claim.slot_id).await;
            return None;
        }
    };
    let mut timer = TurnTimer::start(user_id, true);
    let (sections, memory_input_at) = budget
        .scope(async {
            super::consciousness::remember_turn_presence(&request);
            super::merope::mark_activity(db, user_id, "thinking").await;
            let memory_input_at = super::merope::note_user_turn(db, &request)
                .await
                .map(|(_, at)| at);
            let sections = timer.prompt(sections_for(&start)).await;
            (sections, memory_input_at)
        })
        .await;
    let doing = super::merope::doing::current()
        .map(|doing| super::merope::doing::now_line(&doing, crate::clock::now()));
    put(
        &turn,
        Open {
            db: db.clone(),
            request,
            session_id: session_id.clone(),
            slot_id: claim.slot_id,
            cancelled: Some(cancelled),
            lane: Some(lane),
            budget: Some(budget),
            memory_input_at,
            timer: Some(timer),
        },
    );
    Some(Begun {
        turn,
        sections,
        doing,
    })
}

/// Ask her, within the open turn, what she says to the whole `prompt`: the
/// raw text (empty when she gave nothing), or how it failed.
pub async fn say(turn: &str, prompt: &str) -> Result<String, &'static str> {
    let Some(mut open) = take(turn) else {
        return Err("failed");
    };
    let agent = Agent::new(open.db.clone()).await;
    let budget = open.budget.take();
    let mut cancelled = open.cancelled.take();
    // Out of the turn while she is asked: should this be dropped midway,
    // the timer goes with it and logs the turn as dropped.
    let mut timer = open.timer.take();
    let asked = async {
        let asking = async {
            match &budget {
                Some(budget) => {
                    budget
                        .scope(agent.stream_group_reply(&open.request, prompt))
                        .await
                }
                None => agent.stream_group_reply(&open.request, prompt).await,
            }
        };
        match timer.as_mut() {
            Some(timer) => timer.model(asking).await,
            None => asking.await,
        }
    };
    // A newer turn of theirs, or a stop, cuts this one off.
    let said = match cancelled.as_mut() {
        Some(cancelled) => tokio::select! {
            biased;
            _ = cancelled => Err("superseded"),
            said = asked => said,
        },
        None => asked.await,
    };
    open.budget = budget;
    open.cancelled = cancelled;
    open.timer = timer;
    put(turn, open);
    said
}

/// Run `work` within the open turn `turn`, when it is one: what it asks a
/// model is the member's turn's, as a game judged in their Chat turn was.
pub async fn within<F: std::future::Future>(turn: Option<&str>, work: F) -> F::Output {
    let Some(mut open) = turn.and_then(take) else {
        return work.await;
    };
    let budget = open.budget.take();
    let turn = turn.unwrap_or_default().to_string();
    put(&turn, open);
    let done = match &budget {
        Some(budget) => budget.scope(work).await,
        None => work.await,
    };
    if let Some(mut open) = take(&turn) {
        open.budget = budget;
        put(&turn, open);
    }
    done
}

/// Close the turn. With what she said (a sticker she picked as the chat app
/// sends it), it is kept and taken in, and her words as they stand are
/// given back; without, it is left, nothing of hers kept.
pub async fn end(turn: &str, said: Option<String>, sticker: Option<Value>) -> Option<String> {
    let mut open = take(turn)?;
    if let Some(timer) = open.timer.take() {
        timer.finish(said.is_some());
    }
    let db = open.db.clone();
    let request = open.request.clone();
    let user_id = request.user_id;
    let budget = open.budget.take();
    let reply = match said {
        None => {
            super::merope::mark_activity(&db, user_id, "idle").await;
            None
        }
        Some(said) => {
            let published = super::process_chat::published_reply(&db, &request, &said);
            Some(match &budget {
                Some(budget) => budget.scope(published).await,
                None => published.await,
            })
        }
    };
    drop(open.lane.take());
    super::turn::finish_chat_turn(user_id, &open.session_id, open.slot_id).await;
    match &reply {
        // What of it goes out is kept once it has ([`kept`]).
        Some(reply) => hold(
            turn,
            Said {
                db,
                request,
                session_id: open.session_id.clone(),
                memory_input_at: open.memory_input_at,
                budget,
                reply: reply.clone(),
                sticker,
            },
        ),
        None => {
            if let Some(budget) = budget {
                budget.settle(&db).await;
            }
        }
    }
    reply
}

/// A closed turn's words, waiting to be kept until it is known what of them
/// went out.
struct Said {
    db: DatabaseConnection,
    request: UserRequest,
    session_id: String,
    memory_input_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    budget: Option<AgentTurnBudget>,
    reply: String,
    sticker: Option<Value>,
}

static SAID: LazyLock<Mutex<HashMap<String, Said>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// How long closed words wait to hear what went out; a turn the group mind
/// dropped meanwhile (a restart) keeps nothing of them.
const SAID_WAITS: std::time::Duration = std::time::Duration::from_secs(15 * 60);

fn hold(turn: &str, said: Said) {
    if let Ok(mut all) = SAID.lock() {
        all.insert(turn.to_string(), said);
    }
    let turn = turn.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(SAID_WAITS).await;
        kept(&turn, "", false).await;
    });
}

/// What someone said that she may wonder about. Having said something first,
/// there are no words of anyone's.
fn to_wonder_about(request: &UserRequest) -> Option<&str> {
    let nobody_said = (request.context.as_ref()).is_some_and(|context| context.nobody_said);
    (!nobody_said).then_some(request.raw_input.as_str())
}

/// Her thoughts once her words went out: how it left her, and what of theirs
/// she would look up.
fn thoughts_after(db: &DatabaseConnection, request: &UserRequest, reply: &str) {
    super::merope::spawn_inner_after(db.clone(), request, reply);
    let Some(said) = to_wonder_about(request) else {
        return;
    };
    super::merope::spawn_curiosity(
        request.user_id,
        said.to_string(),
        reply.to_string(),
        super::merope::audience_for(request),
        super::merope::turn_context(request),
    );
}

/// What of a closed turn went out: only that is kept in their session and
/// taken into her memory, and her thoughts after it run on it. Words that
/// never reached the group were not said: nothing of them is kept.
pub async fn kept(turn: &str, went_out: &str, sticker_went: bool) {
    let Some(said) = SAID.lock().ok().and_then(|mut all| all.remove(turn)) else {
        return;
    };
    let Said {
        db,
        request,
        session_id,
        memory_input_at,
        budget,
        reply,
        sticker,
    } = said;
    let user_id = request.user_id;
    let went_out = went_out.trim();
    let sticker = sticker.filter(|_| sticker_went);
    if went_out.is_empty() && sticker.is_none() {
        if let Some(budget) = budget {
            budget.settle(&db).await;
        }
        return;
    }
    // Her words as published, cut to what of them went out.
    let reply = if went_out.is_empty() || went_out == reply.trim() {
        reply
    } else {
        went_out.to_string()
    };
    let remember = async {
        if !reply.trim().is_empty() {
            super::merope::enqueue_chat_remember(
                &db,
                user_id,
                request.raw_input.clone(),
                reply.clone(),
                memory_input_at,
                super::merope::audience_for(&request),
                super::merope::turn_context(&request),
            )
            .await;
            thoughts_after(&db, &request, &reply);
        }
        super::merope::mark_activity(&db, user_id, "idle").await;
    };
    match &budget {
        Some(budget) => budget.scope(remember).await,
        None => remember.await,
    }
    let data = super::process_chat::group_reply_data(&db, &request, &reply, sticker).await;
    let metadata = json!({
        "suggestions": Vec::<String>::new(),
        "dataDisplay": Value::Null,
        "frontendAction": Value::Null,
        "data": data,
        "runId": turn,
        "taskId": Value::Null,
        "task": Value::Null,
    });
    if let Err(error) =
        super::sessions::persist_assistant_message(&db, &session_id, None, &reply, Some(metadata))
            .await
    {
        tracing::warn!("[Group] Failed to persist her group reply: {error}");
    }
    if let Some(budget) = budget {
        budget.settle(&db).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent::merope::memory_nodes::read_tests::{GROUP, OWNER, SEVEN, owned};
    use crate::services::channel_group::g0;

    /// The turn goes by whether anyone said anything, not by the empty name
    /// of the one who did not.
    #[tokio::test]
    async fn a_turn_she_starts_is_to_no_one_and_one_she_answers_is_to_them() {
        let Some(schema) = owned("group_turn_first").await else {
            return;
        };
        let mut world = g0::World::new(0.5);
        world.db = Some(schema.db.clone());
        g0::enter(world);
        let start = |first: bool, speaker: &str| Start {
            user_id: SEVEN,
            venue: GROUP.into(),
            session_id: "s".into(),
            input: "（没人在跟你说话。）".into(),
            transcript: Vec::new(),
            speaker: speaker.into(),
            chime: Some("想起一件事".into()),
            first,
        };
        let starting = sections_for(&start(true, "")).await.join("\n\n");
        let answering = sections_for(&start(false, "七")).await.join("\n\n");
        g0::leave();
        assert!(starting.contains("Nobody is talking to you"), "{starting}");
        assert!(!starting.contains("The latest line is"), "{starting}");
        assert!(answering.contains("The latest line is 七's"), "{answering}");
        schema.drop().await;
    }

    const NO_ONES: &str = "（没人在跟你说话。）";

    fn turn(nobody_said: bool) -> UserRequest {
        let mut context = super::super::run::build_request_context(ProcessContext {
            mode: Some(AgentInteractionMode::Chat),
            ..Default::default()
        });
        context.venue = Some(GROUP.into());
        context.nobody_said = nobody_said;
        UserRequest {
            raw_input: NO_ONES.into(),
            timestamp: crate::clock::now(),
            user_id: OWNER,
            context: Some(context),
        }
    }

    /// What her thoughts after `request` asked the model of how it left her.
    async fn asked_after(db: &DatabaseConnection, request: &UserRequest) -> String {
        let mut world = g0::World::new(0.5);
        world.db = Some(db.clone());
        g0::enter(world);
        thoughts_after(db, request, "阿绿你考得怎么样");
        let log = || g0::with(|world| serde_json::to_string(&world.log).unwrap()).unwrap();
        for _ in 0..200 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if log().contains("\"operation\":\"inner\"") {
                break;
            }
        }
        let log = log();
        g0::leave();
        assert!(log.contains("\"operation\":\"inner\""), "{log}");
        log
    }

    /// Having said something first, what stands in for their words is taken
    /// for no one's: not looked back on, not wondered about. The same words
    /// said by someone are both.
    #[tokio::test]
    async fn after_a_turn_she_starts_no_words_are_taken_for_anyones() {
        let Some(schema) = owned("group_turn_after").await else {
            return;
        };
        let (starting, answering) = (turn(true), turn(false));
        assert_eq!(to_wonder_about(&starting), None);
        assert_eq!(to_wonder_about(&answering), Some(NO_ONES));
        let first = asked_after(&schema.db, &starting).await;
        assert!(!first.contains(NO_ONES), "{first}");
        let answered = asked_after(&schema.db, &answering).await;
        assert!(answered.contains(NO_ONES), "{answered}");
        schema.drop().await;
    }
}
