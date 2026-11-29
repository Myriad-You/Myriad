//! What else rests on a line goes with it, whichever way it goes: the other
//! memories of what they said in it, the line of its day, her words in the
//! ledger of what she said and her transcript, the title made of it. On a
//! database of its own; every word here is made up.

use super::*;
use crate::services::agent::memory::manage::{forget_any, forget_line};
use crate::services::agent::merope::chat_lines::tests::{OTHER, line, schema, session};
use sea_orm::DatabaseConnection;

const CHAT: Option<&str> = Some(r#"{"mode":"chat"}"#);
const GROUP: Option<&str> = Some(r#"{"mode":"chat","venue":"qq:42"}"#);

/// A memory of `user_id`'s in `venue` from `source`, quoting `evidence`,
/// written `minutes_ago`, known to come from `lines`.
async fn memory(
    db: &DatabaseConnection,
    id: &str,
    (user_id, venue): (i32, &str),
    source: &str,
    evidence: &str,
    minutes_ago: i32,
    lines: &[i32],
) {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, importance, access_count, valid_from, created_at, \
           updated_at) \
         VALUES ($1, $2, 'fact', $1, $3, 'user', $4, $5, jsonb_build_array($2), '[]', 0.4, 0, \
           NOW() - $6 * INTERVAL '1 minute', NOW() - $6 * INTERVAL '1 minute', NOW())",
        [
            id.into(),
            user_id.into(),
            evidence.into(),
            source.into(),
            venue.into(),
            minutes_ago.into(),
        ],
    ))
    .await
    .unwrap();
    tell(db, lines, id).await.unwrap();
}

async fn texts(db: &DatabaseConnection, sql: &str) -> Vec<String> {
    db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index::<String>(0).unwrap())
        .collect()
}

async fn wipe(db: &DatabaseConnection) {
    db.execute_unprepared(
        "DELETE FROM agent_messages; DELETE FROM agent_sessions; DELETE FROM agent_memories; \
         DELETE FROM agent_forgotten; DELETE FROM agent_speech_said; \
         DELETE FROM agent_proactive_messages",
    )
    .await
    .unwrap();
}

/// Two memories of one line of theirs: forgetting either takes the line,
/// and the other goes with it, as forgetting the line takes both, kept as
/// forgotten as any memory is. What another line of theirs taught stays, as
/// does what the same words taught someone else, or them in a group.
#[tokio::test]
async fn a_memory_forgotten_takes_the_others_of_its_line() {
    let Some(schema) = schema("origins_siblings").await else {
        return;
    };
    let db = &schema.db;
    for by in ["memory", "line"] {
        wipe(db).await;
        session(db, "mine", OTHER, CHAT, false).await;
        let said = "我上个月确诊了糖尿病，医生让我每天吃二甲双胍";
        let both = line(db, "mine", "user", said, 60, None).await;
        line(db, "mine", "assistant", "那要好好照顾自己", 59, None).await;
        let moving = line(db, "mine", "user", "我下个月搬去大阪", 50, None).await;
        line(db, "mine", "assistant", "大阪很好玩", 49, None).await;
        session(db, "there", OTHER, GROUP, false).await;
        let there = line(db, "there", "user", said, 60, None).await;
        session(db, "theirs", 1, CHAT, false).await;
        let theirs = line(db, "theirs", "user", said, 60, None).await;
        let private = (OTHER, "private");
        memory(db, "diagnosis", private, "chat", "我上个月确诊了糖尿病", 58, &[both]).await;
        let metformin = "医生让我每天吃二甲双胍";
        memory(db, "metformin", private, "chat", metformin, 58, &[both]).await;
        memory(db, "osaka", private, "chat", "我下个月搬去大阪", 48, &[moving]).await;
        memory(db, "group", (OTHER, "group:qq:42"), "chat", metformin, 58, &[there]).await;
        memory(db, "someone", (1, "private"), "chat", metformin, 58, &[theirs]).await;
        if by == "memory" {
            assert!(forget_any(db, "diagnosis").await.unwrap());
        } else {
            assert!(forget_line(db, OTHER, "mine", both).await.unwrap().is_some());
        }
        assert_eq!(
            texts(db, "SELECT id FROM agent_memories ORDER BY id").await,
            ["group", "osaka", "someone"],
            "{by}"
        );
        assert_eq!(
            texts(
                db,
                "SELECT content FROM agent_messages WHERE session_id = 'mine' ORDER BY created_at"
            )
            .await,
            ["我下个月搬去大阪", "大阪很好玩"],
            "{by}"
        );
        let marks = texts(
            db,
            "SELECT mark FROM agent_forgotten WHERE what = 'memory' ORDER BY mark",
        )
        .await;
        assert_eq!(marks, ["diagnosis", "metformin"], "{by}");
    }
    schema.drop().await;
}

/// The line of a private day goes with a line said that day, however it
/// goes, and takes no other line of the day: the night writes it again from
/// what is left. Another day's, someone else's, stay.
#[tokio::test]
async fn the_line_of_a_day_goes_with_a_line_said_that_day() {
    let Some(schema) = schema("origins_day_line").await else {
        return;
    };
    let db = &schema.db;
    for by in ["line", "memory", "her line"] {
        wipe(db).await;
        session(db, "mine", OTHER, CHAT, false).await;
        let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
        let answer = line(db, "mine", "assistant", "那要好好照顾自己", 59, None).await;
        line(db, "mine", "user", "今天天气不错", 50, None).await;
        line(db, "mine", "assistant", "适合出去走走", 49, None).await;
        let at: chrono::DateTime<chrono::FixedOffset> = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT created_at FROM agent_messages WHERE id = $1",
                [said.into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "created_at")
            .unwrap();
        let day = crate::services::agent::merope::clock::date_of(&at);
        let of = |day: chrono::NaiveDate| serde_json::json!({ "day": day.to_string() }).to_string();
        let before = day.pred_opt().unwrap();
        memory(db, "that_day", (OTHER, "private"), "day_with", &of(day), 30, &[]).await;
        memory(db, "day_before", (OTHER, "private"), "day_with", &of(before), 30, &[]).await;
        memory(db, "someone", (1, "private"), "day_with", &of(day), 30, &[]).await;
        let diagnosis = "我上个月确诊了糖尿病";
        memory(db, "diagnosis", (OTHER, "private"), "chat", diagnosis, 58, &[said]).await;
        match by {
            "line" => assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some()),
            "her line" => assert!(forget_line(db, OTHER, "mine", answer).await.unwrap().is_some()),
            _ => assert!(forget_any(db, "diagnosis").await.unwrap()),
        }
        let left = texts(db, "SELECT id FROM agent_memories ORDER BY id").await;
        assert!(!left.contains(&"that_day".to_string()), "{by}: {left:?}");
        assert!(left.contains(&"day_before".to_string()), "{by}: {left:?}");
        assert!(left.contains(&"someone".to_string()), "{by}: {left:?}");
        assert!(
            texts(db, "SELECT content FROM agent_messages ORDER BY created_at")
                .await
                .contains(&"今天天气不错".to_string()),
            "{by}: the rest of the day stays"
        );
    }
    schema.drop().await;
}

/// A row of the ledger of what she said, of `user_id`'s talk to `audience`,
/// naming `line` (none: no line), saying `text`, written `seconds_ago`.
async fn said_row(
    db: &DatabaseConnection,
    id: &str,
    (user_id, audience): (Option<i32>, &str),
    line: Option<String>,
    text: &str,
    seconds_ago: i32,
) {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_speech_said (id, audience, user_id, called, at, payload) \
         VALUES ($1, $2, $3, true, NOW() - $6 * INTERVAL '1 second', \
           jsonb_build_object('line', $4::text, 'text', $5::text))",
        [
            id.into(),
            audience.into(),
            user_id.into(),
            line.into(),
            text.into(),
            seconds_ago.into(),
        ],
    ))
    .await
    .unwrap();
}

/// Her words in a line of hers that goes go from the ledger of what she
/// said (the row naming the line; one naming none that holds its words,
/// written about then, to them) and from her transcript of what she said
/// unasked, each kept as forgotten. Another line's row stays, as do the same
/// words said long before, or in a group.
#[tokio::test]
async fn her_words_go_from_the_ledger_with_her_line() {
    let Some(schema) = schema("origins_ledger").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
    let answer = line(db, "mine", "assistant", "那你记得每天按时吃药", 59, None).await;
    let pushed = r#"{"unprompted": true}"#;
    let asking = "想起来问问你，药吃了吗";
    let unasked = line(db, "mine", "assistant", asking, 30, Some(pushed)).await;
    line(db, "mine", "user", "吃了", 20, None).await;
    let kept = line(db, "mine", "assistant", "好的呀", 19, None).await;
    let private = (Some(OTHER), "personal:7");
    let told = "那你记得每天按时吃药";
    said_row(db, "sd_answer", private, Some(answer.to_string()), told, 59 * 60).await;
    said_row(db, "sd_unasked", private, None, "想起来问问你， 药吃了吗", 30 * 60 - 3).await;
    said_row(db, "sd_kept", private, Some(kept.to_string()), "好的呀", 19 * 60).await;
    said_row(db, "sd_long_ago", private, None, asking, 5 * 3600).await;
    said_row(db, "sd_group", (None, "group:qq:42"), None, asking, 30 * 60).await;
    db.execute_unprepared(&format!(
        "INSERT INTO agent_proactive_messages (user_id, role, content, event_key, notified, \
           created_at) VALUES \
         ({OTHER}, 'assistant', '{asking}', 'reach', true, NOW() - INTERVAL '1798 seconds'), \
         ({OTHER}, 'assistant', '{asking}', 'reach', true, NOW() - INTERVAL '5 hours')"
    ))
    .await
    .unwrap();
    let transcript = texts(db, "SELECT 'pro_' || min(id) FROM agent_proactive_messages").await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    assert!(forget_line(db, OTHER, "mine", unasked).await.unwrap().is_some());
    assert_eq!(
        texts(db, "SELECT id FROM agent_speech_said ORDER BY id").await,
        ["sd_group", "sd_kept", "sd_long_ago"]
    );
    assert_eq!(
        texts(
            db,
            "SELECT (created_at < NOW() - INTERVAL '1 hour')::text FROM agent_proactive_messages"
        )
        .await,
        ["true"],
        "the one said then went, the one long before stays"
    );
    let marks = texts(
        db,
        "SELECT what || ' ' || mark FROM agent_forgotten \
         WHERE what IN ('speech', 'proactive_line') ORDER BY what, mark",
    )
    .await;
    assert_eq!(
        marks,
        [
            format!("proactive_line {}", transcript[0]),
            "speech sd_answer".to_string(),
            "speech sd_unasked".to_string(),
        ]
    );
    schema.drop().await;
}

/// A conversation's title is made of its first lines: one of them gone, the
/// title goes too, so it never says it; a line gone after them leaves it.
#[tokio::test]
async fn a_title_made_of_a_line_gone_goes_with_it() {
    let Some(schema) = schema("origins_title").await else {
        return;
    };
    let db = &schema.db;
    let mut talks = Vec::new();
    for (session_id, title) in [("first", "确诊了糖尿病"), ("later", "周末去哪")] {
        session(db, session_id, OTHER, CHAT, false).await;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_sessions SET title = $2 WHERE id = $1",
            [session_id.into(), title.into()],
        ))
        .await
        .unwrap();
        let mut ids = Vec::new();
        for (role, text, minutes) in [
            ("user", "我上个月确诊了糖尿病", 60),
            ("assistant", "那要好好照顾自己", 59),
            ("user", "周末去哪玩呢", 50),
            ("assistant", "去海边吧", 49),
            ("user", "我还养了一只猫", 40),
            ("assistant", "叫什么名字", 39),
        ] {
            ids.push(line(db, session_id, role, text, minutes, None).await);
        }
        talks.push(ids);
    }
    assert!(forget_line(db, OTHER, "first", talks[0][0]).await.unwrap().is_some());
    assert!(forget_line(db, OTHER, "later", talks[1][4]).await.unwrap().is_some());
    let titles = texts(
        db,
        "SELECT id || ':' || COALESCE(title, '') FROM agent_sessions ORDER BY id",
    )
    .await;
    assert_eq!(titles, ["first:", "later:周末去哪"]);
    schema.drop().await;
}
