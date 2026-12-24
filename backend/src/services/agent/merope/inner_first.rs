//! After she has said something first in a group. No one had spoken to her,
//! so there is no exchange to look back on: not how it left her, nothing of
//! the account the turn is on. Only what to come back to there, and which of
//! it she just took up.

use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};

use myriad_merope::inner::{schema_after_speaking_first, system_after_speaking_first};

use super::super::{call, threads};
use super::{CALL_TIMEOUT, REFLECTION_TIMEOUT, SCHEMA_NAME};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Noted {
    #[serde(default)]
    keep: Vec<threads::Kept>,
    /// Indexes into openThreads.
    #[serde(default)]
    done: Vec<usize>,
}

/// `account` is whose budget the call is on, not whom she talked to.
pub(super) fn spawn(
    db: DatabaseConnection,
    account: i32,
    venue: String,
    reply: String,
    history: Vec<Value>,
    at: chrono::DateTime<chrono::Utc>,
) {
    super::super::background::spawn("inner state", async move {
        if !super::super::is_enabled().await {
            return;
        }
        let noting = note(&db, account, &venue, &reply, history, at);
        if tokio::time::timeout(REFLECTION_TIMEOUT, noting)
            .await
            .is_err()
        {
            tracing::warn!("[Merope] noting what to come back to in a group took too long");
        }
    });
}

async fn note(
    db: &DatabaseConnection,
    account: i32,
    venue: &str,
    reply: &str,
    history: Vec<Value>,
    at: chrono::DateTime<chrono::Utc>,
) {
    let soul = crate::services::agent::identity::get_speaking_soul()
        .await
        .unwrap_or_default();
    let open = threads::open_in_group(db, venue).await;
    let input = json!({
        "yourReply": reply,
        "history": history,
        "openThreads": threads::as_input(&open),
    })
    .to_string();
    let Ok(raw) = call::Ask::new(call::Voice::Hers, account, "inner")
        .within(CALL_TIMEOUT)
        .json_raw(
            &system_after_speaking_first(&soul),
            &input,
            SCHEMA_NAME,
            &schema_after_speaking_first(),
        )
        .await
    else {
        return;
    };
    let json = myriad_agent_rules::extract_json_object_from_ai_response(raw.trim());
    let Ok(noted) = serde_json::from_str::<Noted>(json.as_deref().unwrap_or(raw.trim())) else {
        return;
    };
    let done: Vec<String> = noted
        .done
        .iter()
        .filter_map(|index| open.get(*index).map(|thread| thread.id.clone()))
        .collect();
    // What the account asked her not to keep is not kept here either: lines
    // of theirs may be in the talk she saw. None is, when that cannot be told.
    let about: Vec<String> = noted
        .keep
        .iter()
        .map(|kept| format!("{}: {}", kept.about, kept.then))
        .collect();
    let mut keep = noted.keep;
    if !about.is_empty() {
        let out = super::super::asked::to_leave_out(db, account, &about)
            .await
            .unwrap_or_else(|_| (0..about.len()).collect());
        let mut at = 0..;
        keep.retain(|_| at.next().is_some_and(|index| !out.contains(&index)));
    }
    super::come_back_in_group(db, venue, &keep, &done, at).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::agent::merope::memory_nodes::group_read_tests::seed_group;
    use crate::services::agent::merope::memory_nodes::read_tests::{GROUP, SEVEN, owned};
    use crate::services::channel_group::g0;

    /// She is asked about what she said and the group's own threads, never
    /// about the account; what she took up closes.
    #[tokio::test]
    async fn having_said_something_first_she_notes_only_the_groups_threads() {
        let Some(schema) = owned("inner_first").await else {
            return;
        };
        let db = &schema.db;
        g0::enter(g0::World::new(0.5));
        seed_group(db).await;
        let at = crate::clock::now();
        let exam: threads::Kept = serde_json::from_value(
            json!({"about": "考试", "then": "问阿绿考得怎样", "dueInHours": null}),
        )
        .unwrap();
        threads::keep_in_group(db, GROUP, &exam, at).await;
        let open = threads::open_in_group(db, GROUP).await;
        let taken = open
            .iter()
            .position(|thread| thread.about == "考试")
            .unwrap();
        g0::with(|world| {
            world.models.entry("inner".into()).or_default().push_back(Some(
                json!({"keep": [{"about": "展览", "then": "问大家去没去", "dueInHours": 20}], "done": [taken]})
                    .to_string(),
            ));
        });
        note(db, SEVEN, GROUP, "阿绿你考得怎么样", Vec::new(), at).await;
        let left: Vec<String> = threads::open_in_group(db, GROUP)
            .await
            .into_iter()
            .map(|thread| thread.about)
            .collect();
        let log = g0::leave().unwrap().log;
        assert!(left.contains(&"展览".to_string()), "{left:?}");
        assert!(!left.contains(&"考试".to_string()), "{left:?}");
        let asked = serde_json::to_string(&log).unwrap();
        assert!(asked.contains("阿绿你考得怎么样"), "{asked}");
        for never in ["GROUP-SORE", "feelingTowardThem", "remembered", "userText"] {
            assert!(!asked.contains(never), "{never}: {asked}");
        }
        schema.drop().await;
    }
}
