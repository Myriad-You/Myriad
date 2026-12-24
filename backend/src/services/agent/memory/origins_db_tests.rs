//! What a memory of several lines came from, a few words of it said in many
//! lines, on a database of its own. Every word here is made up.

use super::*;
use crate::services::agent::memory::manage::{forget_all, forget_any, forget_line};
use crate::services::agent::merope::chat_lines::{
    private_lines,
    tests::{OTHER, line, schema, session},
};
use sea_orm::DatabaseConnection;

const CHAT: Option<&str> = Some(r#"{"mode":"chat"}"#);

/// A talk with '不是' said in four lines of it, theirs and hers, and the
/// memory `exam`, of the first two lines of theirs.
async fn talk(db: &DatabaseConnection) -> Vec<i32> {
    session(db, "mine", OTHER, CHAT, false).await;
    let mut ids = Vec::new();
    for (role, text, minutes) in [
        ("user", "我周五考试", 60),
        ("assistant", "是数学吗", 59),
        ("user", "不是", 58),
        ("assistant", "那是英语", 57),
        ("user", "那件事不是这样的", 50),
        ("assistant", "不是吧，真的吗", 49),
        ("user", "今天不是周三吗", 40),
    ] {
        ids.push(line(db, "mine", role, text, minutes, None).await);
    }
    db.execute_unprepared(
        "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, importance, access_count, valid_from, created_at, updated_at) \
         VALUES ('exam', 7, 'fact', '周五考试，不是数学', '我周五考试 / 不是', 'user', 'chat', \
           'private', '[7]', '[]', 0.5, 0, NOW() - INTERVAL '60 minutes', \
           NOW() - INTERVAL '10 minutes', NOW())",
    )
    .await
    .unwrap();
    ids
}

async fn lines(db: &DatabaseConnection) -> Vec<String> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT content FROM agent_messages ORDER BY created_at",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get("", "content").unwrap())
    .collect()
}

async fn kept(db: &DatabaseConnection) -> bool {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT 1 AS one FROM agent_memories WHERE id = 'exam'",
    ))
    .await
    .unwrap()
    .is_some()
}

/// Forgetting it takes the lines it came from with her answer, not every
/// line with a few words of it in it, theirs or hers.
#[tokio::test]
async fn forgetting_it_takes_no_other_line_with_a_few_of_its_words() {
    let Some(schema) = schema("origins_few").await else {
        return;
    };
    let db = &schema.db;
    talk(db).await;
    assert!(forget_any(db, "exam").await.unwrap());
    assert_eq!(
        lines(db).await,
        ["那件事不是这样的", "不是吧，真的吗", "今天不是周三吗"]
    );
    schema.drop().await;
}

/// One quoting a few words alone takes the line that says only them, no
/// other with them in it, and forgetting such a line leaves it.
#[tokio::test]
async fn one_quoting_a_few_words_alone_takes_no_other_line() {
    let Some(schema) = schema("origins_few_alone").await else {
        return;
    };
    let db = &schema.db;
    let ids = talk(db).await;
    db.execute_unprepared("UPDATE agent_memories SET evidence = '不是' WHERE id = 'exam'")
        .await
        .unwrap();
    assert!(
        forget_line(db, OTHER, "mine", ids[6])
            .await
            .unwrap()
            .is_some()
    );
    assert!(kept(db).await);
    assert!(forget_any(db, "exam").await.unwrap());
    assert_eq!(
        lines(db).await,
        [
            "我周五考试",
            "是数学吗",
            "那件事不是这样的",
            "不是吧，真的吗"
        ]
    );
    schema.drop().await;
}

/// One quoting a few words alone takes its line, and her diary of what that
/// line said: not what only has the same words in it.
#[tokio::test]
async fn a_few_words_take_what_says_only_them_in_her_diary() {
    let Some(schema) = schema("origins_few_known").await else {
        return;
    };
    let db = &schema.db;
    for known in [true, false] {
        db.execute_unprepared(
            "DELETE FROM agent_messages; DELETE FROM agent_sessions; DELETE FROM agent_diary",
        )
        .await
        .unwrap();
        let ids = talk(db).await;
        db.execute_unprepared(
            "UPDATE agent_memories SET evidence = '不是' WHERE id = 'exam'; \
             INSERT INTO agent_diary (id, user_id, content, source, created_at) VALUES \
               ('whole', 7, '不是', 'chat', NOW() - INTERVAL '30 minutes'), \
               ('part', 7, '说了不是数学', 'chat', NOW() - INTERVAL '30 minutes')",
        )
        .await
        .unwrap();
        if known {
            tell(db, &[ids[2]], "exam").await.unwrap();
        }
        assert!(forget_any(db, "exam").await.unwrap());
        let left = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT string_agg(id, ',') AS ids FROM agent_diary",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            left.try_get::<String>("", "ids").unwrap(),
            "part",
            "{known}"
        );
        assert!(!lines(db).await.contains(&"不是".to_string()));
    }
    schema.drop().await;
}

/// What they asked in a group, kept as of no place: forgetting it takes the
/// line there it is known to come from, and none in private.
#[tokio::test]
async fn what_they_asked_in_a_group_goes_with_its_line_there() {
    let Some(schema) = schema("origins_asked_group").await else {
        return;
    };
    let db = &schema.db;
    talk(db).await;
    session(
        db,
        "there",
        OTHER,
        Some(r#"{"mode":"chat","venue":"qq:42"}"#),
        false,
    )
    .await;
    let asking = line(db, "there", "user", "我周五考试的事别记了", 30, None).await;
    db.execute_unprepared(
        "UPDATE agent_memories SET source = 'asked', evidence = '我周五考试' WHERE id = 'exam'",
    )
    .await
    .unwrap();
    tell(db, &[asking], "exam").await.unwrap();
    db.execute_unprepared("UPDATE agent_memories SET created_at = NOW() WHERE id = 'exam'")
        .await
        .unwrap();
    let before = lines(db).await.len();
    assert!(forget_any(db, "exam").await.unwrap());
    let left = lines(db).await;
    assert_eq!(left.len(), before - 1, "{left:?}");
    assert!(left.contains(&"我周五考试".to_string()));
    schema.drop().await;
}

/// Forgetting another line with a few of its words in it leaves it, and the
/// lines it came from.
#[tokio::test]
async fn forgetting_another_line_with_a_few_of_its_words_leaves_it() {
    let Some(schema) = schema("origins_few_line").await else {
        return;
    };
    let db = &schema.db;
    let ids = talk(db).await;
    for other in [ids[4], ids[6]] {
        assert!(
            forget_line(db, OTHER, "mine", other)
                .await
                .unwrap()
                .is_some()
        );
    }
    assert!(kept(db).await);
    let left = lines(db).await;
    assert!(left.contains(&"我周五考试".to_string()) && left.contains(&"不是".to_string()));
    // One it came from takes it.
    assert!(
        forget_line(db, OTHER, "mine", ids[0])
            .await
            .unwrap()
            .is_some()
    );
    assert!(!kept(db).await);
    schema.drop().await;
}

/// Taken back, the lines it came from are not looked back to, with her
/// answer; another with a few of its words in it is.
#[tokio::test]
async fn taken_back_it_hides_no_other_line_with_a_few_of_its_words() {
    let Some(schema) = schema("origins_few_back").await else {
        return;
    };
    let db = &schema.db;
    talk(db).await;
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded' \
         WHERE id = 'exam'",
    )
    .await
    .unwrap();
    let said: Vec<String> = private_lines(db, OTHER, 100)
        .await
        .into_iter()
        .map(|line| line.content)
        .collect();
    assert_eq!(
        said,
        ["那件事不是这样的", "不是吧，真的吗", "今天不是周三吗"]
    );
    schema.drop().await;
}

/// Known to come from a line, it goes with that line and no other saying
/// the very same.
#[tokio::test]
async fn known_to_come_from_a_line_it_goes_with_that_one_alone() {
    let Some(schema) = schema("origins_told").await else {
        return;
    };
    let db = &schema.db;
    let ids = talk(db).await;
    let again = line(db, "mine", "user", "我周五考试", 30, None).await;
    tell(db, &[ids[0], ids[2]], "exam").await.unwrap();
    // Noted once, and beside what else is noted of the line.
    tell(db, &[ids[0]], "exam").await.unwrap();
    let noted: String = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT metadata::text AS noted FROM agent_messages WHERE id = $1",
            [ids[0].into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "noted")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&noted).unwrap(),
        serde_json::json!({ "told": ["exam"] })
    );
    assert!(
        forget_line(db, OTHER, "mine", again)
            .await
            .unwrap()
            .is_some()
    );
    assert!(kept(db).await);
    let again = line(db, "mine", "user", "我周五考试", 30, None).await;
    assert!(forget_any(db, "exam").await.unwrap());
    let left = lines(db).await;
    assert!(!left.contains(&"不是".to_string()));
    assert_eq!(left.iter().filter(|text| *text == "我周五考试").count(), 1);
    let _ = again;
    schema.drop().await;
}

/// A long line is queued a part at a time: forgotten, no part of it stays
/// queued; another's part does.
#[tokio::test]
async fn forgetting_a_long_line_takes_each_part_of_it_still_queued() {
    let Some(schema) = schema("origins_long").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let text: String = (0..400).map(|n| format!("第{n}件小事说给你听。")).collect();
    let parts: Vec<String> = myriad_merope::settle_raw::line_parts(&text)
        .into_iter()
        .map(str::to_string)
        .collect();
    assert!(parts.len() > 2);
    let id = line(db, "mine", "user", &text, 5, None).await;
    for (nth, part) in parts
        .iter()
        .map(String::as_str)
        .chain(["别的一句话，说了点别的"])
        .enumerate()
    {
        let payload = serde_json::json!({ "owner": OTHER, "data": { "Chat": { "user_text": part, "reply": "" } } });
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO runtime_registry (namespace, record_id, owner_id, payload, expires_at) \
             VALUES ('merope_memory_jobs', $1, 7, $2::jsonb, 9999999999)",
            [format!("part-{nth}").into(), payload.into()],
        ))
        .await
        .unwrap();
    }
    assert!(forget_line(db, OTHER, "mine", id).await.unwrap().is_some());
    let queued: Vec<String> = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT record_id FROM runtime_registry",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get("", "record_id").unwrap())
        .collect();
    assert_eq!(queued, [format!("part-{}", parts.len())]);
    schema.drop().await;
}

/// Lines said one after another are queued as one, a line each: forgotten,
/// a short one is not kept through that, however it ends; what only has its
/// words in it is.
#[tokio::test]
async fn forgetting_a_short_line_takes_what_it_is_queued_in() {
    let Some(schema) = schema("origins_folded").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let id = line(db, "mine", "user", "我怀孕了", 5, None).await;
    for (record, text, reply) in [
        ("folded", "我怀孕了\n今天天气不错", ""),
        ("last", "今天天气不错\n我怀孕了。", ""),
        ("answer", "今天天气不错", "我怀孕了"),
        ("other", "今天天气不错\n她说我怀孕了会很累", ""),
    ] {
        let payload = serde_json::json!({ "owner": OTHER, "data": { "Chat": { "user_text": text, "reply": reply } } });
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO runtime_registry (namespace, record_id, owner_id, payload, expires_at) \
             VALUES ('merope_memory_jobs', $1, 7, $2::jsonb, 9999999999)",
            [record.into(), payload.into()],
        ))
        .await
        .unwrap();
    }
    assert!(forget_line(db, OTHER, "mine", id).await.unwrap().is_some());
    let queued: Vec<String> = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT record_id FROM runtime_registry",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get("", "record_id").unwrap())
        .collect();
    assert_eq!(queued, ["other"]);
    schema.drop().await;
}

/// What quotes nothing a line is found by goes by the line it was told in:
/// taken back, that line is not looked back to; that line forgotten, it is.
#[tokio::test]
async fn what_quotes_nothing_goes_by_the_line_it_was_told_in() {
    let Some(schema) = schema("origins_no_quote").await else {
        return;
    };
    let db = &schema.db;
    for (evidence, said) in [("对", "对"), ("[图片] 这是我家的猫", "[图片] 这是我家的猫")]
    {
        let ids = talk(db).await;
        let yes = line(db, "mine", "user", said, 30, None).await;
        let other = line(db, "mine", "user", "今天好累", 20, None).await;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_memories SET evidence = $1 WHERE id = 'exam'",
            [evidence.into()],
        ))
        .await
        .unwrap();
        tell(db, &[yes], "exam").await.unwrap();
        db.execute_unprepared(
            "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded' \
             WHERE id = 'exam'",
        )
        .await
        .unwrap();
        let read: Vec<i32> = private_lines(db, OTHER, 100)
            .await
            .into_iter()
            .map(|line| line.id)
            .collect();
        assert!(!read.contains(&yes), "{said}");
        assert!(read.contains(&other) && read.contains(&ids[2]), "{said}");
        db.execute_unprepared(
            "UPDATE agent_memories SET invalid_at = NULL, invalid_reason = NULL WHERE id = 'exam'",
        )
        .await
        .unwrap();
        assert!(forget_line(db, OTHER, "mine", yes).await.unwrap().is_some());
        assert!(!kept(db).await, "{said}");
        db.execute_unprepared("DELETE FROM agent_messages; DELETE FROM agent_sessions")
            .await
            .unwrap();
    }
    schema.drop().await;
}

/// What is noted of a line meanwhile stays beside what it taught her.
#[tokio::test]
async fn telling_keeps_what_is_noted_of_the_line_meanwhile() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("origins_meanwhile").await else {
        return;
    };
    let db = &schema.db;
    let ids = talk(db).await;
    let first = ids[0];
    let meanwhile = db.begin().await.unwrap();
    meanwhile
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_messages SET metadata = '{\"notKept\": \"true\"}' WHERE id = $1",
            [first.into()],
        ))
        .await
        .unwrap();
    let telling = {
        let db = db.clone();
        tokio::spawn(async move { tell(&db, &[first], "exam").await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    meanwhile.commit().await.unwrap();
    telling.await.unwrap().unwrap();
    let noted: String = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT metadata::text AS noted FROM agent_messages WHERE id = $1",
            [first.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "noted")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&noted).unwrap(),
        serde_json::json!({ "notKept": "true", "told": ["exam"] })
    );
    schema.drop().await;
}

/// The lines a memory is told by are noted on each line as before, and
/// named on the memory the site wrote (`refs`, `message:<id>`, once each in
/// byte order); one another end wrote names none of the site's lines.
#[tokio::test]
async fn telling_names_the_lines_on_the_memory_too() {
    let Some(schema) = schema("origins_refs").await else {
        return;
    };
    let db = &schema.db;
    let ids = talk(db).await;
    tell(db, &[ids[2], ids[0]], "exam").await.unwrap();
    tell(db, &[ids[0], ids[4]], "exam").await.unwrap();
    for (at, told) in ids.iter().enumerate() {
        let noted: Option<String> = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT metadata::text AS noted FROM agent_messages WHERE id = $1",
                [(*told).into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "noted")
            .unwrap();
        let expected = [0, 2, 4]
            .contains(&at)
            .then(|| serde_json::json!({ "told": ["exam"] }));
        assert_eq!(
            noted.map(|noted| serde_json::from_str::<serde_json::Value>(&noted).unwrap()),
            expected,
            "line {at}"
        );
    }
    let refs = |id: &'static str| async move {
        db.query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT refs FROM agent_memories WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<Option<serde_json::Value>>("", "refs")
        .unwrap()
    };
    let mut named: Vec<String> = [0, 2, 4]
        .iter()
        .map(|at| format!("message:{}", ids[*at]))
        .collect();
    named.sort();
    assert_eq!(refs("exam").await, Some(serde_json::json!(named)));
    db.execute_unprepared(
        "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, importance, access_count, valid_from, created_at, \
           updated_at, origin) \
         VALUES ('theirs', 7, 'fact', '周五考试', '我周五考试', 'user', 'chat', 'private', \
           '[7]', '[]', 0.5, 0, NOW(), NOW(), NOW(), 'dev_mac')",
    )
    .await
    .unwrap();
    tell(db, &[ids[0]], "theirs").await.unwrap();
    assert_eq!(refs("theirs").await, None);
    schema.drop().await;
}

/// Two that quote the same few words go together: the line that says only
/// them goes, and gone for the one is not taken for the other's to be in
/// another line. Forgetting that line, too.
#[tokio::test]
async fn two_that_quote_the_same_few_words_take_one_line() {
    let Some(schema) = schema("origins_few_twice").await else {
        return;
    };
    let db = &schema.db;
    for by in ["one", "both", "line"] {
        db.execute_unprepared(
            "DELETE FROM agent_messages; DELETE FROM agent_sessions; DELETE FROM agent_memories",
        )
        .await
        .unwrap();
        session(db, "mine", OTHER, CHAT, false).await;
        let said = line(db, "mine", "user", "离婚了", 60, None).await;
        line(db, "mine", "assistant", "怎么突然", 59, None).await;
        line(db, "mine", "user", "你怎么知道我离婚了", 50, None).await;
        line(db, "mine", "assistant", "你说过的", 49, None).await;
        // The note, and what it was kept as; or two kept of one line.
        for (id, holds) in [("kept", "NULL"), ("note", "'kept'")] {
            let by = if by == "one" { holds } else { "NULL" };
            let gone = if by == "NULL" { "NULL" } else { "NOW()" };
            db.execute_unprepared(&format!(
                "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, \
                   source, venue, audience, concepts, importance, access_count, valid_from, \
                   created_at, updated_at, superseded_by, invalid_at) \
                 VALUES ('{id}', 7, 'fact', '{id}：离婚了', '离婚了', 'user', 'chat', 'private', \
                   '[7]', '[]', 0.5, 0, NOW() - INTERVAL '60 minutes', \
                   NOW() - INTERVAL '10 minutes', NOW(), {by}, {gone})"
            ))
            .await
            .unwrap();
        }
        assert!(match by {
            "one" => forget_any(db, "kept").await.unwrap(),
            "both" => {
                let both = ["kept".to_string(), "note".to_string()];
                forget_all(db, &both).await.unwrap()
            }
            _ => {
                let gone = forget_line(db, OTHER, "mine", said).await.unwrap();
                gone.is_some()
            }
        });
        assert_eq!(lines(db).await, ["你怎么知道我离婚了", "你说过的"], "{by}");
        let left = db
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT id FROM agent_memories",
            ))
            .await
            .unwrap();
        assert!(left.is_empty(), "{by}");
    }
    schema.drop().await;
}

/// A line forgotten takes what was said right after it, when that is hers:
/// not her answer to what they said next.
#[tokio::test]
async fn a_line_forgotten_takes_no_answer_to_another() {
    let Some(schema) = schema("origins_no_answer").await else {
        return;
    };
    let db = &schema.db;
    talk(db).await;
    let unanswered = line(db, "mine", "user", "猫又跑出去了", 30, None).await;
    line(db, "mine", "user", "晚上吃什么好呢", 29, None).await;
    line(db, "mine", "assistant", "火锅吧", 28, None).await;
    db.execute_unprepared("UPDATE agent_memories SET evidence = '猫又跑出去了' WHERE id = 'exam'")
        .await
        .unwrap();
    tell(db, &[unanswered], "exam").await.unwrap();
    assert!(forget_any(db, "exam").await.unwrap());
    let left = lines(db).await;
    assert!(!left.contains(&"猫又跑出去了".to_string()), "{left:?}");
    assert!(left.contains(&"火锅吧".to_string()), "{left:?}");
    schema.drop().await;
}

/// A memory of `user_id`'s in `venue` (`of`) from `source`, quoting
/// `evidence`, written `minutes_ago`, known to come from `lines`.
async fn kept_of(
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
         VALUES ($1, $2, 'fact', $1, $3, 'agent', $4, $5, jsonb_build_array($2), '[]', 0.4, 0, \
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

async fn memories(db: &DatabaseConnection) -> Vec<String> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT id FROM agent_memories ORDER BY id",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get("", "id").unwrap())
    .collect()
}

async fn lines_of(db: &DatabaseConnection, session: &str) -> Vec<String> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT content FROM agent_messages WHERE session_id = $1 ORDER BY created_at",
        [session.into()],
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| row.try_get("", "content").unwrap())
    .collect()
}

/// What she told them in her answer to a line that goes, kept as what she
/// said (`said`), goes with it, as she forgets any memory: by forgetting a
/// memory of that line, the line itself, or the line that taught her
/// nothing. What she said the same way in another answer still here stays,
/// as does what she said in a group or to someone else.
#[tokio::test]
async fn what_she_said_in_her_answer_goes_with_their_line() {
    let Some(schema) = schema("origins_said_answer").await else {
        return;
    };
    let db = &schema.db;
    for by in ["memory", "line", "line alone"] {
        db.execute_unprepared(
            "DELETE FROM agent_messages; DELETE FROM agent_sessions; \
             DELETE FROM agent_memories; DELETE FROM agent_forgotten",
        )
        .await
        .unwrap();
        session(db, "mine", OTHER, CHAT, false).await;
        let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
        let answer = line(db, "mine", "assistant", "那你记得每天按时吃药", 59, None).await;
        line(db, "mine", "user", "今天天气不错", 50, None).await;
        line(db, "mine", "assistant", "适合出去走走", 49, None).await;
        line(db, "mine", "user", "我又忘了吃药", 30, None).await;
        let again = line(db, "mine", "assistant", "那你记得每天按时吃药", 29, None).await;
        let group = r#"{"mode":"chat","venue":"qq:42"}"#;
        session(db, "there", OTHER, Some(group), false).await;
        let there = line(db, "there", "assistant", "那你记得每天按时吃药", 59, None).await;
        session(db, "theirs", 1, CHAT, false).await;
        let theirs = line(db, "theirs", "assistant", "那你记得每天按时吃药", 59, None).await;
        if by == "memory" || by == "line" {
            let evidence = "我上个月确诊了糖尿病";
            kept_of(db, "diagnosis", (OTHER, "private"), "chat", evidence, 58, &[said]).await;
        }
        let meds = "记得每天按时吃药";
        kept_of(db, "meds", (OTHER, "private"), "said", meds, 55, &[answer]).await;
        kept_of(db, "again", (OTHER, "private"), "said", meds, 25, &[again]).await;
        kept_of(db, "group", (OTHER, "group:qq:42"), "said", meds, 55, &[there]).await;
        kept_of(db, "theirs", (1, "private"), "said", meds, 55, &[theirs]).await;
        if by == "memory" {
            assert!(forget_any(db, "diagnosis").await.unwrap());
        } else {
            let gone = forget_line(db, OTHER, "mine", said).await.unwrap().unwrap();
            let gone: Vec<i32> = gone.iter().map(|line| line.id).collect();
            assert!(gone.contains(&said) && gone.contains(&answer), "{by}: {gone:?}");
        }
        assert_eq!(memories(db).await, ["again", "group", "theirs"], "{by}");
        assert_eq!(
            lines_of(db, "mine").await,
            ["今天天气不错", "适合出去走走", "我又忘了吃药", "那你记得每天按时吃药"],
            "{by}"
        );
        assert_eq!(lines_of(db, "there").await.len(), 1, "{by}");
        // Kept as forgotten, as every memory forgotten is.
        let marked = db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT 1 AS one FROM agent_forgotten WHERE what = 'memory' AND mark = 'meds'",
            ))
            .await
            .unwrap();
        assert!(marked.is_some(), "{by}");
    }
    schema.drop().await;
}

/// What she said in several lines goes when any of them does, and with it
/// each of them, as a memory forgotten takes the lines it came from.
#[tokio::test]
async fn what_she_said_in_several_lines_goes_when_any_of_them_does() {
    let Some(schema) = schema("origins_said_several").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
    let answer = line(db, "mine", "assistant", "那你记得每天按时吃药", 59, None).await;
    line(db, "mine", "user", "好的我会的", 58, None).await;
    let later = line(db, "mine", "assistant", "吃完药告诉我一声", 57, None).await;
    let evidence = "记得每天按时吃药 / 吃完药告诉我一声";
    kept_of(db, "meds", (OTHER, "private"), "said", evidence, 55, &[answer, later]).await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    assert!(memories(db).await.is_empty());
    assert_eq!(lines_of(db, "mine").await, ["好的我会的"]);
    schema.drop().await;
}

/// A line of any kind forgotten goes: a card, a line of the system, as one
/// of theirs or hers; and the conversation counts what is left.
#[tokio::test]
async fn a_line_of_any_role_forgotten_goes() {
    let Some(schema) = schema("origins_any_role").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let card = line(db, "mine", "card", "一张卡片", 30, None).await;
    let system = line(db, "mine", "system", "这一轮没有答上", 20, None).await;
    line(db, "mine", "user", "今天天气不错", 10, None).await;
    for id in [card, system] {
        let gone = forget_line(db, OTHER, "mine", id).await.unwrap().unwrap();
        assert_eq!(gone.iter().map(|line| line.id).collect::<Vec<_>>(), [id]);
    }
    assert_eq!(lines_of(db, "mine").await, ["今天天气不错"]);
    schema.drop().await;
}

/// What she said kept with nothing noted of the line it came from goes with
/// a line of hers that says it, but takes no other line of hers that says
/// the same: that one answered something else.
#[tokio::test]
async fn what_she_said_found_by_its_words_takes_no_other_line() {
    let Some(schema) = schema("origins_said_alike").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
    line(db, "mine", "assistant", "那你记得每天按时吃药", 59, None).await;
    line(db, "mine", "user", "我又忘了吃药", 30, None).await;
    line(db, "mine", "assistant", "那你记得每天按时吃药", 29, None).await;
    kept_of(db, "meds", (OTHER, "private"), "said", "记得每天按时吃药", 25, &[]).await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    assert!(memories(db).await.is_empty());
    assert_eq!(
        lines_of(db, "mine").await,
        ["我又忘了吃药", "那你记得每天按时吃药"]
    );
    schema.drop().await;
}

/// Her answer is what she said right after it, asked for: not a line of
/// hers long after, nor one she said unasked.
#[tokio::test]
async fn her_answer_is_said_right_after_and_asked_for() {
    let Some(schema) = schema("origins_answer_bound").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let long_ago = line(db, "mine", "user", "我上个月确诊了糖尿病", 180, None).await;
    line(db, "mine", "assistant", "下午好呀，今天怎么样", 60, None).await;
    let unasked = line(db, "mine", "user", "我最近睡不好", 30, None).await;
    let pushed = r#"{"unprompted": true}"#;
    line(db, "mine", "assistant", "想起来问问你，猫还好吗", 29, Some(pushed)).await;
    for id in [long_ago, unasked] {
        let gone = forget_line(db, OTHER, "mine", id).await.unwrap().unwrap();
        assert_eq!(gone.iter().map(|line| line.id).collect::<Vec<_>>(), [id]);
    }
    assert_eq!(
        lines_of(db, "mine").await,
        ["下午好呀，今天怎么样", "想起来问问你，猫还好吗"]
    );
    schema.drop().await;
}

/// Her answer written after the line it answers was forgotten (she was
/// still answering) goes as it is written.
#[tokio::test]
async fn her_answer_to_a_line_forgotten_before_it_came_goes() {
    let Some(schema) = schema("origins_answer_late").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    line(db, "mine", "user", "今天天气不错", 30, None).await;
    line(db, "mine", "assistant", "适合出去走走", 29, None).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 1, None).await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    crate::services::agent::sessions::persist_assistant_message(
        db,
        "mine",
        None,
        "那你记得每天按时吃药",
        None,
    )
    .await
    .unwrap();
    assert_eq!(lines_of(db, "mine").await, ["今天天气不错", "适合出去走走"]);
    // Their next line, and her answer to it, are theirs as ever.
    line(db, "mine", "user", "我养了一只猫", 0, None).await;
    crate::services::agent::sessions::persist_assistant_message(db, "mine", None, "好可爱", None)
        .await
        .unwrap();
    assert_eq!(lines_of(db, "mine").await.len(), 4);
    schema.drop().await;
}

/// A forget that fails partway leaves nothing half done: the memory, its
/// line, her answer and what she said in it are all there still, and a
/// forget once it can goes through with all of it.
#[tokio::test]
async fn a_forget_that_fails_partway_leaves_nothing_half_done() {
    let Some(schema) = schema("origins_said_atomic").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 60, None).await;
    let answer = line(db, "mine", "assistant", "那你记得每天按时吃药", 59, None).await;
    kept_of(db, "diagnosis", (OTHER, "private"), "chat", "我上个月确诊了糖尿病", 58, &[said])
        .await;
    kept_of(db, "meds", (OTHER, "private"), "said", "记得每天按时吃药", 55, &[answer]).await;
    db.execute_unprepared(
        "CREATE FUNCTION refuse_meds() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'not now'; END $$; \
         CREATE TRIGGER refuse_meds BEFORE DELETE ON agent_memories \
           FOR EACH ROW WHEN (OLD.id = 'meds') EXECUTE FUNCTION refuse_meds();",
    )
    .await
    .unwrap();
    assert!(forget_any(db, "diagnosis").await.is_err());
    assert_eq!(memories(db).await, ["diagnosis", "meds"]);
    assert_eq!(lines_of(db, "mine").await.len(), 2);
    db.execute_unprepared("DROP TRIGGER refuse_meds ON agent_memories")
        .await
        .unwrap();
    assert!(forget_any(db, "diagnosis").await.unwrap());
    assert!(memories(db).await.is_empty());
    assert!(lines_of(db, "mine").await.is_empty());
    schema.drop().await;
}

async fn answers_due(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT COUNT(*) AS n FROM agent_forgotten WHERE what = 'answer_due'",
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get::<i64>("", "n")
    .unwrap()
}

/// Her answer in another conversation of theirs (a question asked of Work)
/// is not taken for the answer to a line forgotten in the chat meanwhile.
#[tokio::test]
async fn an_answer_in_another_conversation_is_not_taken_for_one() {
    let Some(schema) = schema("origins_answer_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    session(db, "work", OTHER, Some(r#"{"mode":"work"}"#), false).await;
    line(db, "work", "user", "帮我把这周的周报整理一下", 2, None).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 1, None).await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    crate::services::agent::sessions::persist_assistant_message(
        db,
        "work",
        None,
        "周报整理好了，在附件里",
        None,
    )
    .await
    .unwrap();
    assert_eq!(lines_of(db, "work").await.len(), 2);
    schema.drop().await;
}

/// Her answer written while its line is being forgotten goes once the
/// forgetting is done, not left because it came in between.
#[tokio::test]
async fn an_answer_written_while_its_line_is_forgotten_goes() {
    let Some(schema) = schema("origins_answer_between").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 1, None).await;
    db.execute_unprepared(
        "CREATE FUNCTION slow_mark() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN PERFORM pg_sleep(1.5); RETURN NEW; END $$; \
         CREATE TRIGGER slow_mark BEFORE INSERT ON agent_forgotten \
           FOR EACH ROW WHEN (NEW.what = 'answer_due') EXECUTE FUNCTION slow_mark();",
    )
    .await
    .unwrap();
    let forgetting = {
        let db = db.clone();
        tokio::spawn(async move { forget_line(&db, OTHER, "mine", said).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    crate::services::agent::sessions::persist_assistant_message(
        db,
        "mine",
        None,
        "那你记得每天按时吃药",
        None,
    )
    .await
    .unwrap();
    assert!(forgetting.await.unwrap().unwrap().is_some());
    assert!(lines_of(db, "mine").await.is_empty());
    assert_eq!(answers_due(db).await, 0);
    schema.drop().await;
}

/// A line's answer is not due past its day: what is kept of one goes.
#[tokio::test]
async fn an_answer_due_is_not_kept_past_its_day() {
    let Some(schema) = schema("origins_answer_old").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    db.execute_unprepared(
        "INSERT INTO agent_forgotten (user_id, what, mark, forgotten_at) \
         VALUES (7, 'answer_due', 'mine|1000000', NOW() - INTERVAL '2 days')",
    )
    .await
    .unwrap();
    crate::services::agent::sessions::persist_assistant_message(db, "mine", None, "早上好", None)
        .await
        .unwrap();
    assert_eq!(answers_due(db).await, 0);
    assert_eq!(lines_of(db, "mine").await, ["早上好"]);
    schema.drop().await;
}

/// Her answer to a forgotten line that fails to go keeps what said it is
/// due, for it to go once it can.
#[tokio::test]
async fn a_late_answer_that_fails_to_go_is_still_due() {
    let Some(schema) = schema("origins_answer_kept").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 1, None).await;
    assert!(forget_line(db, OTHER, "mine", said).await.unwrap().is_some());
    assert_eq!(answers_due(db).await, 1);
    db.execute_unprepared(
        "CREATE FUNCTION refuse_answer() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'not now'; END $$; \
         CREATE TRIGGER refuse_answer BEFORE DELETE ON agent_messages \
           FOR EACH ROW WHEN (OLD.role = 'assistant') EXECUTE FUNCTION refuse_answer();",
    )
    .await
    .unwrap();
    crate::services::agent::sessions::persist_assistant_message(
        db,
        "mine",
        None,
        "那你记得每天按时吃药",
        None,
    )
    .await
    .unwrap();
    assert_eq!(answers_due(db).await, 1);
    schema.drop().await;
}

/// Her answer where no answer is due does not wait on the memory work: one
/// holding its lock (a forgetting, a job going over a talk) holds up no
/// reply of hers.
#[tokio::test]
async fn an_answer_with_none_due_does_not_wait_on_memory_work() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("origins_answer_unheld").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, CHAT, false).await;
    line(db, "mine", "user", "今天天气不错", 1, None).await;
    let busy = db.begin().await.unwrap();
    crate::services::agent::merope::store::memory_jobs::lock(&busy)
        .await
        .unwrap();
    let written = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        crate::services::agent::sessions::persist_assistant_message(
            db,
            "mine",
            None,
            "适合出去走走",
            None,
        ),
    )
    .await;
    busy.rollback().await.unwrap();
    assert!(written.is_ok(), "her reply waited on the memory work");
    assert_eq!(lines_of(db, "mine").await.len(), 2);
    schema.drop().await;
}
