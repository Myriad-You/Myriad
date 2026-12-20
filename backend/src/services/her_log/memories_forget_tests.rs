//! A memory another end forgot, taken in here: what she said in her answer
//! to the line it came from goes too (a database of its own; skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`). Every word here is made up.

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};

use super::super::keys::test_root::TestRoot;
use super::super::{state, store};
use super::take_in;

const OWNER: i32 = 41;
const PARTNER: &str = "partner_019b76daa80000112233445566778899";

async fn texts(db: &DatabaseConnection, sql: &str) -> Vec<String> {
    db.query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get_by_index::<String>(0).unwrap())
        .collect()
}

#[tokio::test]
async fn what_she_said_in_her_answer_goes_with_a_memory_forgotten_elsewhere() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_said_answer").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true);
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
           created_at, last_active_at) \
         VALUES ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 4, false, NOW(), NOW());
         INSERT INTO agent_messages (id, session_id, role, content, metadata, created_at) VALUES
           (901, 'ses_a', 'user', '我上个月确诊了糖尿病', '{{\"told\":[\"diagnosis\"]}}', \
            NOW() - INTERVAL '60 minutes'),
           (902, 'ses_a', 'assistant', '那你记得每天按时吃药', '{{\"told\":[\"meds\"]}}', \
            NOW() - INTERVAL '59 minutes'),
           (903, 'ses_a', 'user', '今天天气不错', NULL, NOW() - INTERVAL '50 minutes'),
           (904, 'ses_a', 'assistant', '适合出去走走', NULL, NOW() - INTERVAL '49 minutes');
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, valid_from, created_at, updated_at) VALUES
           ('diagnosis', {OWNER}, 'fact', '上个月确诊了糖尿病', '我上个月确诊了糖尿病', 'user', \
            'chat', 'private', '[{OWNER}]', '[]', NOW() - INTERVAL '58 minutes', \
            NOW() - INTERVAL '58 minutes', NOW()),
           ('meds', {OWNER}, 'fact', '提醒过按时吃药', '记得每天按时吃药', 'agent', 'said', \
            'private', '[{OWNER}]', '[]', NOW() - INTERVAL '55 minutes', \
            NOW() - INTERVAL '55 minutes', NOW()),
           ('tea', {OWNER}, 'preference', '喜欢茶', '喜欢茶', 'user', 'chat', 'private', \
            '[{OWNER}]', '[]', NOW(), NOW(), NOW());"
    ))
    .await
    .unwrap();
    store::start(db, OWNER).await.unwrap();
    super::super::test_partner::give(db, OWNER, PARTNER).await;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    // Forgotten on another end.
    store::forget(db, &owner, &owner.personal(), "memory:diagnosis")
        .await
        .unwrap();
    take_in(db, &root, &owner).await.unwrap();
    assert_eq!(
        texts(db, "SELECT id FROM agent_memories ORDER BY id").await,
        ["tea"]
    );
    assert_eq!(
        texts(db, "SELECT content FROM agent_messages ORDER BY created_at").await,
        ["今天天气不错", "适合出去走走"]
    );
    schema.drop().await;
}

/// The line of a day with them, forgotten on another end: that end lets it
/// go with one line said that day, or alone, and keeps the rest of the day.
/// So does the site: the line goes, the day's talk and her diary of it stay.
#[tokio::test]
async fn the_line_of_a_day_forgotten_elsewhere_takes_none_of_the_day() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_day_line").await;
    let db = &schema.db;
    let day = crate::services::agent::merope::clock::date_of(&crate::clock::now().fixed_offset());
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true);
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
           created_at, last_active_at) \
         VALUES ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 2, false, NOW(), NOW());
         INSERT INTO agent_messages (id, session_id, role, content, metadata, created_at) VALUES
           (901, 'ses_a', 'user', '今天天气不错', NULL, NOW()),
           (902, 'ses_a', 'assistant', '适合出去走走', NULL, NOW());
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, valid_from, created_at, updated_at) VALUES
           ('that_day', {OWNER}, 'fact', '一起聊了天气', '{{\"day\":\"{day}\"}}', 'agent', \
            'day_with', 'private', '[{OWNER}]', '[]', NOW(), NOW(), NOW());"
    ))
    .await
    .unwrap();
    store::start(db, OWNER).await.unwrap();
    super::super::test_partner::give(db, OWNER, PARTNER).await;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    store::forget(db, &owner, &owner.personal(), "memory:that_day")
        .await
        .unwrap();
    take_in(db, &root, &owner).await.unwrap();
    assert!(texts(db, "SELECT id FROM agent_memories").await.is_empty());
    assert_eq!(
        texts(db, "SELECT content FROM agent_messages ORDER BY id").await,
        ["今天天气不错", "适合出去走走"]
    );
    schema.drop().await;
}

/// Two memories forgotten elsewhere, the later one failing here: what she
/// said in her answer to the first one's line goes with the first, not left
/// for after both.
#[tokio::test]
async fn a_later_memory_that_fails_to_go_keeps_nothing_an_earlier_one_took() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_said_partway").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true);
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
           created_at, last_active_at) \
         VALUES ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 2, false, NOW(), NOW());
         INSERT INTO agent_messages (id, session_id, role, content, metadata, created_at) VALUES
           (901, 'ses_a', 'user', '我上个月确诊了糖尿病', '{{\"told\":[\"diagnosis\"]}}', \
            NOW() - INTERVAL '60 minutes'),
           (902, 'ses_a', 'assistant', '那你记得每天按时吃药', '{{\"told\":[\"meds\"]}}', \
            NOW() - INTERVAL '59 minutes');
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
           venue, audience, concepts, valid_from, created_at, updated_at) VALUES
           ('diagnosis', {OWNER}, 'fact', '上个月确诊了糖尿病', '我上个月确诊了糖尿病', 'user', \
            'chat', 'private', '[{OWNER}]', '[]', NOW() - INTERVAL '58 minutes', \
            NOW() - INTERVAL '58 minutes', NOW()),
           ('meds', {OWNER}, 'fact', '提醒过按时吃药', '记得每天按时吃药', 'agent', 'said', \
            'private', '[{OWNER}]', '[]', NOW() - INTERVAL '55 minutes', \
            NOW() - INTERVAL '55 minutes', NOW()),
           ('tea', {OWNER}, 'preference', '喜欢茶', '喜欢茶', 'user', 'chat', 'private', \
            '[{OWNER}]', '[]', NOW(), NOW(), NOW());"
    ))
    .await
    .unwrap();
    store::start(db, OWNER).await.unwrap();
    super::super::test_partner::give(db, OWNER, PARTNER).await;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    for object in ["memory:diagnosis", "memory:tea"] {
        store::forget(db, &owner, &owner.personal(), object)
            .await
            .unwrap();
    }
    db.execute_unprepared(
        "CREATE FUNCTION refuse_tea() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN RAISE EXCEPTION 'not now'; END $$; \
         CREATE TRIGGER refuse_tea BEFORE DELETE ON agent_memories \
           FOR EACH ROW WHEN (OLD.id = 'tea') EXECUTE FUNCTION refuse_tea();",
    )
    .await
    .unwrap();
    assert!(take_in(db, &root, &owner).await.is_err());
    assert_eq!(
        texts(db, "SELECT id FROM agent_memories ORDER BY id").await,
        ["tea"]
    );
    assert!(
        texts(db, "SELECT content FROM agent_messages")
            .await
            .is_empty()
    );
    schema.drop().await;
}

/// Two memories of one line of the owner's: forgetting one here, or taking
/// in its forget from another end, takes the line and the other memory of
/// it, and her log forgets that one too, so every end lets it go as the
/// site does (and as a Mac does when it erases the line itself).
#[tokio::test]
async fn the_other_memory_of_its_line_goes_from_her_log_too() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    for by in ["here", "elsewhere"] {
        let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_siblings").await;
        let db = &schema.db;
        db.execute_unprepared(&format!(
            "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true);
             INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
               created_at, last_active_at) \
             VALUES ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 4, false, NOW(), NOW());
             INSERT INTO agent_messages (id, session_id, role, content, metadata, created_at) \
             VALUES
               (901, 'ses_a', 'user', '我上个月确诊了糖尿病，医生让我每天吃二甲双胍', \
                '{{\"told\":[\"diagnosis\",\"metformin\"]}}', NOW() - INTERVAL '60 minutes'),
               (902, 'ses_a', 'assistant', '那要好好照顾自己', NULL, \
                NOW() - INTERVAL '59 minutes'),
               (903, 'ses_a', 'user', '今天天气不错', NULL, NOW() - INTERVAL '50 minutes');
             INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
               venue, audience, concepts, valid_from, created_at, updated_at) VALUES
               ('diagnosis', {OWNER}, 'fact', '上个月确诊了糖尿病', '我上个月确诊了糖尿病', \
                'user', 'chat', 'private', '[{OWNER}]', '[]', NOW() - INTERVAL '58 minutes', \
                NOW() - INTERVAL '58 minutes', NOW()),
               ('metformin', {OWNER}, 'fact', '每天吃二甲双胍', '医生让我每天吃二甲双胍', \
                'user', 'chat', 'private', '[{OWNER}]', '[]', NOW() - INTERVAL '58 minutes', \
                NOW() - INTERVAL '58 minutes', NOW()),
               ('tea', {OWNER}, 'preference', '喜欢茶', '喜欢茶', 'user', 'chat', 'private', \
                '[{OWNER}]', '[]', NOW(), NOW(), NOW());"
        ))
        .await
        .unwrap();
        store::start(db, OWNER).await.unwrap();
        super::super::test_partner::give(db, OWNER, PARTNER).await;
        let root = TestRoot([9; 32]);
        let owner = super::super::owner(db, OWNER).await.unwrap();
        state::sync(db, &root, OWNER).await.unwrap();
        super::super::test_settings::set(super::super::Settings {
            enabled: true,
            ..super::super::Settings::default()
        });
        if by == "here" {
            assert!(
                crate::services::agent::memory::manage::forget_any(db, "diagnosis")
                    .await
                    .unwrap()
            );
        } else {
            store::forget(db, &owner, &owner.personal(), "memory:diagnosis")
                .await
                .unwrap();
            take_in(db, &root, &owner).await.unwrap();
        }
        assert_eq!(
            texts(db, "SELECT id FROM agent_memories ORDER BY id").await,
            ["tea"],
            "{by}"
        );
        assert_eq!(
            texts(db, "SELECT content FROM agent_messages ORDER BY created_at").await,
            ["今天天气不错"],
            "{by}"
        );
        let forgets = texts(
            db,
            &format!(
                "SELECT DISTINCT object FROM agent_log_rows \
                 WHERE user_id = {OWNER} AND kind = 'forget' AND object LIKE 'memory:%' \
                 ORDER BY object"
            ),
        )
        .await;
        assert_eq!(forgets, ["memory:diagnosis", "memory:metformin"], "{by}");
        schema.drop().await;
    }
}

/// Her log failing to forget what she said beside a line (her transcript's
/// copy of a line she said unasked) does not undo the forgetting here: the
/// line and the copy go, and her log forgets it when tried again once the
/// rest is kept.
#[tokio::test]
async fn her_log_failing_on_what_she_said_leaves_the_forgetting_kept() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_said_fails").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true);
         INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
           created_at, last_active_at) \
         VALUES ('ses_a', {OWNER}, 'a', '{{\"mode\":\"chat\"}}', 1, false, NOW(), NOW());
         INSERT INTO agent_messages (id, session_id, role, content, metadata, created_at) VALUES
           (901, 'ses_a', 'assistant', '想起来问问你，药吃了吗', '{{\"unprompted\":true}}', \
            NOW() - INTERVAL '30 minutes');
         INSERT INTO agent_proactive_messages (user_id, role, content, event_key, notified, \
           created_at) VALUES ({OWNER}, 'assistant', '想起来问问你，药吃了吗', 'reach', true, \
           NOW() - INTERVAL '30 minutes' + INTERVAL '2 seconds');"
    ))
    .await
    .unwrap();
    store::start(db, OWNER).await.unwrap();
    super::super::test_partner::give(db, OWNER, PARTNER).await;
    let root = TestRoot([9; 32]);
    state::sync(db, &root, OWNER).await.unwrap();
    let copy = texts(
        db,
        "SELECT 'state:proactive_line:pro_' || id FROM agent_proactive_messages",
    )
    .await
    .remove(0);
    let in_log = format!(
        "SELECT kind FROM agent_log_rows WHERE user_id = {OWNER} AND object = '{copy}' \
         ORDER BY kind"
    );
    assert!(!texts(db, &in_log).await.is_empty(), "her log has the copy");
    // Her log refuses the first forget of it.
    db.execute_unprepared(&format!(
        "CREATE SEQUENCE refuse_once; \
         CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN IF nextval('refuse_once') = 1 THEN RAISE EXCEPTION 'not now'; END IF; \
              RETURN NEW; END $$; \
         CREATE TRIGGER refuse_once BEFORE INSERT ON agent_log_rows FOR EACH ROW \
           WHEN (NEW.kind = 'forget' AND NEW.object = '{copy}') \
           EXECUTE FUNCTION refuse_once();"
    ))
    .await
    .unwrap();
    super::super::test_settings::set(super::super::Settings {
        enabled: true,
        ..super::super::Settings::default()
    });
    let gone = crate::services::agent::memory::manage::forget_line(db, OWNER, "ses_a", 901)
        .await
        .expect("the forgetting is kept")
        .unwrap();
    assert_eq!(gone.iter().map(|line| line.id).collect::<Vec<_>>(), [901]);
    assert!(
        texts(db, "SELECT content FROM agent_messages")
            .await
            .is_empty()
    );
    assert!(
        texts(db, "SELECT content FROM agent_proactive_messages")
            .await
            .is_empty()
    );
    // Tried again once the rest was kept.
    assert!(
        texts(db, &in_log).await.contains(&"forget".to_string()),
        "her log forgot it after"
    );
    schema.drop().await;
}
