//! Her words in a line forgotten here go from her log in the audience she
//! said them in, not only in the site owner's private talk: in a group the
//! same pieces of her line the ledger lets go (whole pieces of it, from five
//! minutes before to a minute after it was kept, none too short to tell
//! whose: `memory::origins::traces`), and in someone else's private talk
//! (which only the server holds) the row of her line. A forget of each in
//! its audience, so her log keeps none of her words there. What is not of
//! her line stays. Every word here is made up.

use super::*;
use crate::services::agent::memory::manage::forget_line;

/// Someone other than the site owner.
const THEM: i32 = 42;
const THERE: &str = "group:qq:42";
const THEIRS: &str = "personal:42";

/// A line of `session`, `seconds_ago`: its id.
async fn line(
    db: &DatabaseConnection,
    session: &str,
    role: &str,
    text: &str,
    seconds_ago: i64,
) -> i32 {
    db.query_one_raw(sea_orm::Statement::from_sql_and_values(
        sea_orm::DatabaseBackend::Postgres,
        "INSERT INTO agent_messages (session_id, role, content, created_at) \
         VALUES ($1, $2, $3, NOW() - $4 * INTERVAL '1 second') RETURNING id",
        [session.into(), role.into(), text.into(), seconds_ago.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "id")
    .unwrap()
}

/// A row of the ledger of what she said to `audience` (`line` the line it
/// names), `seconds_ago`, and her log's row of it there.
async fn said_row(
    db: &DatabaseConnection,
    id: &str,
    audience: (&str, Option<i32>),
    line: Option<i32>,
    text: &str,
    seconds_ago: i64,
) {
    let (log_audience, user) = audience;
    let ledger = user.map_or_else(|| log_audience.to_string(), |user| format!("personal:{user}"));
    let mut payload = said(text, 1);
    if let Some(line) = line {
        payload["line"] = json!(line.to_string());
    }
    db.execute_raw(sea_orm::Statement::from_sql_and_values(
        sea_orm::DatabaseBackend::Postgres,
        "INSERT INTO agent_speech_said (id, audience, user_id, called, at, payload) \
         VALUES ($1, $2, $3, true, NOW() - $4 * INTERVAL '1 second', $5)",
        [
            id.into(),
            ledger.into(),
            user.into(),
            seconds_ago.into(),
            payload.clone().into(),
        ],
    ))
    .await
    .unwrap();
    let owner = owner(db).await;
    store::write_hers(
        db,
        &root(),
        &owner,
        log_audience,
        None,
        &format!("speech:{id}"),
        "speech.said",
        &payload,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn her_words_go_from_her_log_in_a_group_and_in_someone_elses_talk() {
    let Some(schema) = schema("her_log_said_forget_audiences").await else {
        return;
    };
    let db = &schema.db;
    super::super::test_settings::set(on());
    db.execute_unprepared(&format!(
        "UPDATE users SET is_owner = true WHERE id = {OWNER}; \
         INSERT INTO users (id, username) VALUES ({THEM}, 'them'); \
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) VALUES \
         ('there', {THEM}, NULL, '{{\"mode\":\"chat\",\"venue\":\"qq:42\"}}', 2, false, \
          NOW(), NOW()), \
         ('theirs', {THEM}, NULL, '{{\"mode\":\"chat\"}}', 2, false, NOW(), NOW())"
    ))
    .await
    .unwrap();
    assert_eq!(settled(db).await, super::super::pen::Pen::Here);

    // In a group: her answer went out as one piece; a moment later she
    // says a short 「好的」 to someone else there, and much later the same
    // words again.
    let asked = line(db, "there", "user", "你周末有空吗", 600).await;
    line(db, "there", "assistant", "哈哈，好的，我看看", 540).await;
    let group = (THERE, None);
    said_row(db, "sd_hers", group, None, "哈哈，好的，我看看", 538).await;
    said_row(db, "sd_to_b", group, None, "好的", 510).await;
    said_row(db, "sd_later", group, None, "哈哈，好的，我看看", 60).await;
    // In their own private talk with her, which only the server holds.
    let told = line(db, "theirs", "user", "我明天要去医院复查", 1800).await;
    let answer = line(db, "theirs", "assistant", "祝你一切顺利，回来跟我说说", 1790).await;
    let private = (THEIRS, Some(THEM));
    said_row(db, "sd_answer", private, Some(answer), "祝你一切顺利，回来跟我说说", 1790).await;
    said_row(db, "sd_else", private, None, "早上好", 7200).await;

    assert!(forget_line(db, THEM, "there", asked).await.unwrap().is_some());
    assert!(forget_line(db, THEM, "theirs", told).await.unwrap().is_some());

    let rows = |sql: &'static str| async move {
        db.query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            sql,
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index::<String>(0).unwrap())
        .collect::<Vec<_>>()
    };
    assert_eq!(
        rows("SELECT id FROM agent_speech_said ORDER BY id").await,
        ["sd_else", "sd_later", "sd_to_b"],
        "the ledger let her line's pieces go"
    );
    assert_eq!(
        rows(
            "SELECT audience || ' ' || object FROM agent_log_rows \
             WHERE kind = 'forget' ORDER BY audience, object"
        )
        .await,
        ["group:qq:42 speech:sd_hers", "personal:42 speech:sd_answer"],
        "her log forgets the same, each in its audience"
    );
    assert_eq!(
        rows(
            "SELECT object FROM agent_log_rows WHERE kind = 'speech.said' AND NOT forgotten \
             ORDER BY object"
        )
        .await,
        ["speech:sd_else", "speech:sd_later", "speech:sd_to_b"],
        "what was not of her line stays"
    );
    schema.drop().await;
}
