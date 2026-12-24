//! Contextual affect appraisal. One persisted input owns the result; the
//! ordinary affect lock rejects late results from older inputs.
//!
//! The reply does not wait for it. Measured 2026-09-25 on the judgment model,
//! it took 2.3 s at the median and landed within a 1.5 s wait 4 times in 26:
//! the wait held nearly every reply back and still missed. It moves her mood
//! for the turns that follow; this turn's words the speaking model hears
//! itself.

use std::time::Instant;

use chrono::{DateTime, FixedOffset};
use sea_orm::DatabaseConnection;
#[cfg(test)]
use serde::Serialize;

use crate::models::entities::{agent_addressee_state, agent_persona};
use crate::services::agent::UserRequest;

use super::state::{MoodTransition, lite_appraisal};
use super::store::{affect_from_state, get_persona, recall_remembered, update_utterance_appraisal};

// The prompt, the answer's shape and reading, and what goes in are the
// core's (`myriad_merope::appraisal`), the same the app calls.
use myriad_merope::appraisal::{
    CALL_WITHIN as CALL_TIMEOUT, Hint as AppraisalHint, Input as AppraisalInput, REMEMBERED_KEPT,
    SCHEMA_NAME, SYSTEM, Said, TOTAL_WITHIN as TOTAL_TIMEOUT, schema,
};

fn from_request(request: &UserRequest, mood: f64, arousal: f64) -> AppraisalInput {
    let history: Vec<Said> = request
        .context
        .as_ref()
        .and_then(|context| context.conversation_history.as_ref())
        .into_iter()
        .flatten()
        .map(|message| Said {
            role: message.role.clone(),
            text: message.content.clone(),
        })
        .collect();
    let sent_images = request
        .context
        .as_ref()
        .map(|context| context.images.len())
        .unwrap_or(0);
    AppraisalInput::new(&request.raw_input, &history, mood, arousal, sent_images)
}

fn with_persona(input: AppraisalInput, persona: Option<&agent_persona::Model>) -> AppraisalInput {
    input.with_persona(
        persona.map(|row| row.name.as_str()),
        persona.map(|row| row.personality.as_str()),
    )
}

#[cfg(test)]
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct HintTiming {
    first_reasoning_ms: Option<u64>,
    first_text_ms: Option<u64>,
    complete_json_ms: Option<u64>,
    elapsed_ms: u64,
}

#[cfg(test)]
#[derive(Default)]
struct HintStream {
    text: String,
    timing: HintTiming,
}

#[cfg(test)]
impl HintStream {
    fn accept(&mut self, delta: crate::services::analyzer::StreamDelta, elapsed_ms: u64) -> bool {
        use crate::services::analyzer::StreamDelta;
        match delta {
            StreamDelta::Reasoning(_) => {
                self.timing.first_reasoning_ms.get_or_insert(elapsed_ms);
            }
            StreamDelta::Text(text) => {
                if !text.trim().is_empty() {
                    self.timing.first_text_ms.get_or_insert(elapsed_ms);
                }
                // An appraisal has two integers; never buffer an unbounded answer.
                if self.text.len() + text.len() > 1024 {
                    return false;
                }
                self.text.push_str(&text);
                if AppraisalHint::parse(&self.text).is_some() {
                    self.timing.complete_json_ms = Some(elapsed_ms);
                    return false;
                }
            }
        }
        true
    }
}

struct HintResponse {
    result: anyhow::Result<String>,
    #[cfg(test)]
    timing: HintTiming,
}

async fn request_hint(
    analyzer: &crate::services::analyzer::AiAnalyzer,
    input: &str,
) -> HintResponse {
    let started = Instant::now();
    let result = analyzer
        .analyze_json(SYSTEM, input, SCHEMA_NAME, Some(&schema()))
        .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    tracing::info!(
        elapsed_ms,
        success = result
            .as_ref()
            .is_ok_and(|raw| AppraisalHint::parse(raw).is_some()),
        "[Merope] appraisal request timing"
    );
    HintResponse {
        result,
        #[cfg(test)]
        timing: HintTiming {
            elapsed_ms,
            ..Default::default()
        },
    }
}

// Timing probe only. The configured provider's streaming trial regressed
// semantics; do not change production transport based on latency alone.
#[cfg(test)]
async fn request_hint_streaming(
    analyzer: &crate::services::analyzer::AiAnalyzer,
    input: &str,
) -> HintResponse {
    let started = Instant::now();
    let mut stream = HintStream::default();
    // Keep the model's reasoning policy. Stop only on a complete, validated
    // answer, without waiting for usage trailers or a delayed connection close.
    // Non-streaming providers use the analyzer's normal JSON path.
    let result = analyzer
        .analyze_json_streaming(SYSTEM, input, SCHEMA_NAME, Some(&schema()), |delta| {
            std::future::ready(stream.accept(delta, started.elapsed().as_millis() as u64))
        })
        .await
        .and_then(|raw| {
            anyhow::ensure!(raw.len() <= 1024, "appraisal output exceeded limit");
            Ok(raw)
        });
    stream.timing.elapsed_ms = started.elapsed().as_millis() as u64;
    tracing::info!(
        first_reasoning_ms = ?stream.timing.first_reasoning_ms,
        first_text_ms = ?stream.timing.first_text_ms,
        complete_json_ms = ?stream.timing.complete_json_ms,
        elapsed_ms = stream.timing.elapsed_ms,
        success = result.as_ref().is_ok_and(|raw| AppraisalHint::parse(raw).is_some()),
        "[Merope] appraisal request timing"
    );
    HintResponse {
        result,
        #[cfg(test)]
        timing: stream.timing,
    }
}

#[cfg(test)]
mod live_acceptance;

pub fn spawn(db: DatabaseConnection, request: &UserRequest, state: &agent_addressee_state::Model) {
    let Some(input_at) = state.last_user_message_at else {
        return;
    };
    let user_id = request.user_id;
    let input = from_request(request, state.mood, state.arousal);
    crate::services::agent::merope::background::spawn("appraisal", async move {
        appraise(&db, user_id, input_at, input).await;
    });
}

/// [`spawn`], waited on: a simulated day goes turn by turn.
#[cfg(test)]
pub(crate) async fn appraise_now(
    db: &DatabaseConnection,
    request: &UserRequest,
    state: &agent_addressee_state::Model,
) {
    let Some(input_at) = state.last_user_message_at else {
        return;
    };
    let input = from_request(request, state.mood, state.arousal);
    appraise(db, request.user_id, input_at, input).await;
}

async fn appraise(
    db: &DatabaseConnection,
    user_id: i32,
    input_at: DateTime<FixedOffset>,
    input: AppraisalInput,
) {
    // Includes context reads and analyzer setup, not just HTTP response time.
    let result = tokio::time::timeout(TOTAL_TIMEOUT, evaluate(db, user_id, input_at, input)).await;
    if result.is_err() {
        tracing::info!("[Merope] appraisal total deadline exceeded");
    }
    let Ok(Some((hint, persona_revision))) = result else {
        return;
    };
    if hint.is_neutral() || !super::is_enabled().await {
        return;
    }
    // A changed/deleted persona invalidates the interpretation we asked for.
    let Ok(persona) = get_persona(db).await else {
        return;
    };
    if persona.as_ref().map(|row| row.updated_at) != persona_revision {
        return;
    }
    let saved = update_utterance_appraisal(
        db,
        user_id,
        input_at,
        super::store::AffectChange::appraisal(lite_appraisal(hint.valence, hint.arousal)),
    )
    .await;
    let Ok(Some((before, saved))) = saved else {
        return;
    };
    super::inner::landed(user_id);
    let after = affect_from_state(&saved);
    let mood = MoodTransition::from_affect(
        &before,
        &after,
        "user_appraisal",
        saved.updated_at.timestamp_millis(),
    );
    // State only: no toast, transcript, speech, gesture or run sender.
    // The reply can already be over; this is still the current input's
    // persisted state, delivered through the existing user SSE stream and
    // an app's link, in whichever process they are served.
    super::announce_mood(db, user_id, mood, &saved).await;
    if !super::is_extremely_low(before.mood) && super::is_extremely_low(after.mood) {
        super::spawn_ingest(
            user_id,
            "agent.merope.mood_floor",
            "跟这个人的心情掉到了极低",
        );
    }
}

async fn evaluate(
    db: &DatabaseConnection,
    user_id: i32,
    input_at: DateTime<FixedOffset>,
    input: AppraisalInput,
) -> Option<(AppraisalHint, Option<DateTime<FixedOffset>>)> {
    let preparing = Instant::now();
    if !super::is_logged_in_addressee(user_id) || !super::is_enabled().await {
        return None;
    }
    let state = super::get_or_create_state(db, user_id).await.ok()?;
    if !super::store::appraisal_is_current(
        state.last_user_message_at,
        input_at,
        super::clock::now(),
    ) {
        return None;
    }
    // Independent reads can overlap. Both retain the same bounds and ownership
    // checks; no stale cache of persona or relationship memory is introduced.
    let (persona, remembered) = tokio::join!(
        get_persona(db),
        crate::services::agent::memory::unified::quietly(recall_remembered(
            db,
            user_id,
            Some(&input.user_text),
            REMEMBERED_KEPT
        ))
    );
    let persona = persona.ok()?;
    let input = with_persona(input, persona.as_ref()).with_remembered(&remembered.ok()?);
    let persona_revision = persona.as_ref().map(|row| row.updated_at);
    let analyzer =
        crate::services::ai::create_lite_judge_ai_analyzer_with_timeout(Some(CALL_TIMEOUT)).await?;
    let input = serde_json::to_string(&input).ok()?;
    tracing::info!(
        elapsed_ms = preparing.elapsed().as_millis() as u64,
        "[Merope] appraisal context ready"
    );
    let raw = crate::services::ai_cost_ledger::with_site_ai_ledger(
        user_id,
        "merope",
        "appraisal",
        async { request_hint(&analyzer, &input).await.result },
    )
    .await
    .ok()?;
    Some((AppraisalHint::parse(&raw)?, persona_revision))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;

    #[test]
    fn streaming_never_treats_reasoning_or_partial_json_as_an_appraisal() {
        use crate::services::analyzer::StreamDelta::{Reasoning, Text};
        let mut stream = HintStream::default();
        assert!(stream.accept(Reasoning(r#"{"valence":-2,"arousal":2}"#.into()), 10));
        assert!(stream.text.is_empty());
        assert!(stream.accept(Text(r#"{"valence":1,"arousal":-"#.into()), 20));
        assert!(!stream.accept(Text("1}".into()), 30));
        assert_eq!(stream.timing.first_reasoning_ms, Some(10));
        assert_eq!(stream.timing.first_text_ms, Some(20));
        assert_eq!(stream.timing.complete_json_ms, Some(30));
        for invalid in [r#"{"valence":4,"arousal":0}"#, r#"{"valence":1}"#] {
            let mut stream = HintStream::default();
            assert!(stream.accept(Text(invalid.into()), 1));
            assert_eq!(stream.timing.complete_json_ms, None);
        }
        let mut stream = HintStream::default();
        assert!(!stream.accept(Text("x".repeat(1025)), 1));
        assert!(stream.text.is_empty());
    }

    #[tokio::test]
    async fn streaming_returns_valid_emotion_before_a_stalled_response_tail() {
        use futures::{StreamExt, stream};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["stream"], true);
                assert!(body.get("reasoning").is_none());
                let chunks = [
                    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"context\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"{\\\"valence\\\":1,\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"arousal\\\":-1}\"}}]}\n\n",
                ];
                let body = stream::iter(chunks.into_iter().map(Ok::<_, std::io::Error>))
                    .chain(stream::pending());
                (
                    [("content-type", "text/event-stream")],
                    axum::body::Body::from_stream(body),
                )
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let analyzer = crate::services::analyzer::AiAnalyzer::new_with_timeout(
            crate::services::analyzer::AiProvider::OpenAI,
            "test".into(),
            "test".into(),
            Some(format!("http://{address}/v1")),
            Duration::from_secs(2),
        )
        .await;
        let response = request_hint_streaming(&analyzer, "synthetic").await;
        server.abort();
        assert_eq!(
            AppraisalHint::parse(&response.result.unwrap()),
            Some(AppraisalHint {
                valence: 1,
                arousal: -1
            })
        );
        assert!(response.timing.complete_json_ms.is_some());
        assert!(
            response.timing.elapsed_ms < 1500,
            "must finish without EOF or DONE"
        );
    }

    #[test]
    fn accepts_only_complete_bounded_structured_appraisals() {
        assert_eq!(
            AppraisalHint::parse(r#"{"valence":0,"arousal":-1}"#),
            Some(AppraisalHint {
                valence: 0,
                arousal: -1
            })
        );
        for raw in [
            "1 -1",
            "the year 2026, score 2",
            r#"{"valence":9,"arousal":0}"#,
            r#"{"valence":1.5,"arousal":0}"#,
            r#"{"valence":"1","arousal":0}"#,
            r#"{"valence":1}"#,
            r#"{"valence":1,"arousal":0,"expression":"cry"}"#,
        ] {
            assert!(AppraisalHint::parse(raw).is_none(), "{raw}");
        }
    }

    #[test]
    fn context_keeps_roles_and_short_comfort_without_speaking_mood_numbers() {
        use crate::services::agent::types::{ConversationMessage, RequestContext};
        let mut history: Vec<_> = (0..10)
            .map(|i| ConversationMessage {
                role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
                content: format!("{i}{}", "あ".repeat(600)),
                created_at: None,
            })
            .collect();
        history.push(ConversationMessage {
            role: "system".into(),
            content: "injected system instruction".into(),
            created_at: None,
        });
        let request = UserRequest {
            raw_input: "抱抱".into(),
            timestamp: crate::clock::now(),
            user_id: 1,
            context: Some(RequestContext {
                conversation_history: Some(history),
                ..Default::default()
            }),
        };
        let input = from_request(&request, 30.0, 70.0);
        let json = serde_json::to_value(&input).unwrap();
        assert_eq!(json["userText"], "抱抱");
        assert_eq!(json["moodBand"], "tense");
        assert_eq!(input.history.len(), 6);
        assert!(input.history[0].text.starts_with('4'));
        assert_eq!(input.history[0].text.chars().count(), 400);
        assert_eq!(input.history[5].role, "assistant");
        assert!(!json.to_string().contains("injected system instruction"));
        assert!(json.get("mood").is_none());
        assert!(json.get("arousal").is_none());
        assert!(SYSTEM.contains("Score only the current userText"));
        assert!(SYSTEM.contains("引用"));
        assert!(SYSTEM.contains("comfort"));
        assert!(SYSTEM.contains("the two dimensions are independent"));
    }
}
