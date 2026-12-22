//! Comparing her memories with her log and forgetting one of them at once
//! (a database of its own, skipped without `MYRIAD_MEDIA_TEST_DATABASE_URL`).
//! Every word here is made up.

use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};

use super::super::keys::test_root::TestRoot;
use super::super::{Owner, Settings, state, store, test_settings};
use myriad_persona_log::row::Author;

const ROOT: TestRoot = TestRoot([9; 32]);
/// Not the other tests' owner: her log's locks are the database's, not a
/// schema's.
const USER: i32 = 4141;
const PARTNER: &str = "partner_019b76daa800001122334455667788ab";

async fn number(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) -> i64 {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        sql,
        values,
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "n")
    .unwrap()
}

/// Until `what` says something waits, or a while.
async fn until_waiting(
    watch: &DatabaseConnection,
    what: &str,
    sql: &str,
    values: Vec<sea_orm::Value>,
) {
    for _ in 0..1500 {
        if number(watch, sql, values.clone()).await > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} never waited");
}

/// One of the site owner's memories, with why it is kept, her log told of
/// it; then, as before the upgrade, no time its words changed, and a cue
/// given since: comparing writes it again and keeps when its words changed.
/// Forgetting it meanwhile holds her log and is held, once there, until
/// comparing waits too; then both go through, and it is gone here and in
/// her log.
#[tokio::test]
async fn a_forgetting_and_comparing_at_once_both_go_through() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_forget").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true); \
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, source, venue, \
           audience, concepts, valid_from, created_at, updated_at) VALUES \
         ('old', {USER}, 'fact', '养了一只猫', '我家有只猫', 'chat', 'private', '[{USER}]', \
          '[\"猫\"]', now(), now(), now())"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let owner = super::super::owner(db, USER).await.unwrap();
    state::sync(db, &ROOT, USER).await.unwrap();
    db.execute_unprepared(
        "UPDATE agent_memories SET words_at = NULL, concepts = '[\"猫\", \"橘猫\"]' WHERE id = 'old'",
    )
    .await
    .unwrap();

    let watch = sea_orm::Database::connect(&url).await.unwrap();
    // The forgetting waits where it keeps the memory as forgotten: after her
    // log's locks, before the memory's row goes.
    let holding = db.begin().await.unwrap();
    holding
        .execute_unprepared(&format!(
            "INSERT INTO agent_forgotten (user_id, what, mark, forgotten_at) \
             VALUES ({USER}, 'memory', 'old', now())"
        ))
        .await
        .unwrap();
    let pid: i32 = holding
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "pid")
        .unwrap();
    let forgetting = {
        let db = db.clone();
        tokio::spawn(async move {
            let txn = db.begin().await?;
            crate::services::agent::merope::api::store::lock_persona_on(&txn)
                .await
                .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
            let ids = ["old".to_string()];
            let cascade =
                crate::services::agent::memory::manage::gather(&txn, &ids, Vec::new()).await?;
            crate::services::agent::memory::manage::finish(&txn, Some(USER), &cascade, &[]).await?;
            txn.commit().await
        })
    };
    until_waiting(
        &watch,
        "the forgetting",
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l JOIN pg_stat_activity a ON a.pid = $1 \
         WHERE l.locktype = 'transactionid' AND NOT l.granted AND l.transactionid = a.backend_xid",
        vec![pid.into()],
    )
    .await;
    let comparing = {
        let db = db.clone();
        tokio::spawn(async move { state::sync(&db, &ROOT, USER).await.map(|_| ()) })
    };
    until_waiting(
        &watch,
        "comparing",
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l, \
           (SELECT hashtextextended('myriad-her-log:' || $1 || ':' || a, 0) AS key \
            FROM unnest($2::text[]) a) k \
         WHERE l.locktype = 'advisory' AND NOT l.granted AND l.objsubid = 1 \
           AND l.classid::bigint = ((k.key >> 32) & 4294967295) \
           AND l.objid::bigint = (k.key & 4294967295)",
        vec![
            USER.to_string().into(),
            vec![Owner::OWN.to_string(), owner.personal()].into(),
        ],
    )
    .await;
    holding.rollback().await.unwrap();

    let forgot = tokio::time::timeout(Duration::from_secs(60), forgetting)
        .await
        .expect("the forgetting ends")
        .unwrap();
    let compared = tokio::time::timeout(Duration::from_secs(60), comparing)
        .await
        .expect("comparing ends")
        .unwrap();
    assert!(forgot.is_ok(), "the forgetting went through: {forgot:?}");
    assert!(compared.is_ok(), "comparing went through: {compared:?}");
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_memories WHERE id = 'old'",
            vec![]
        )
        .await,
        0
    );
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_log_rows \
             WHERE object = 'memory:old' AND kind <> 'forget' AND NOT forgotten",
            vec![]
        )
        .await,
        0
    );
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_her_state_rows WHERE object = 'memory:old'",
            vec![]
        )
        .await,
        0
    );
    watch.close().await.unwrap();
    schema.drop().await;
}

/// The backend pid of `txn`'s connection.
async fn pid_of(txn: &sea_orm::DatabaseTransaction) -> i32 {
    txn.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT pg_backend_pid() AS pid",
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "pid")
    .unwrap()
}

/// Until the backend `pid` waits for a lock, or a while.
async fn until_stuck(watch: &DatabaseConnection, what: &str, pid: i32) {
    until_waiting(
        watch,
        what,
        "SELECT COUNT(*)::BIGINT AS n FROM pg_stat_activity \
         WHERE pid = $1 AND wait_event_type = 'Lock'",
        vec![pid.into()],
    )
    .await;
}

/// A forgetting of a memory and of a line of hers, whose record of what she
/// said is in a group's audience of her log, and a writer of that group's
/// audience at once: the forgetting holds the server's clock once it forgot
/// the memory there, and the writer holds the group's audience as it waits
/// for the clock. Both go through, and what she said is forgotten in her
/// log with the rest (a forgetting that lost would leave it for after).
#[tokio::test]
async fn a_forgetting_and_a_writer_of_a_group_at_once_both_go_through() {
    const USER: i32 = 4242;
    const PARTNER: &str = "partner_019b76daa800001122334455667788ac";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_group").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true); \
         INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
           concepts, valid_from, created_at, updated_at) VALUES \
         ('old', {USER}, 'fact', '养了一只猫', 'chat', 'private', '[{USER}]', '[]', \
          now(), now(), now())"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let owner = super::super::owner(db, USER).await.unwrap();
    state::sync(db, &ROOT, USER).await.unwrap();
    let group = "group:7";
    let says = |text: &str| serde_json::json!({"at": 1, "kind": "fact", "text": text});
    let said = "memory:said_in_group";
    let txn = db.begin().await.unwrap();
    let author = (Author::Owner, None);
    store::write_row_on(
        &txn,
        &ROOT,
        &owner,
        group,
        None,
        said,
        "memory.write",
        &says("群里说过一句"),
        author,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    // What was last said of it: where the forgetting is held.
    state::keep(db, USER, said, "d").await.unwrap();

    let watch = sea_orm::Database::connect(&url).await.unwrap();
    let holding = db.begin().await.unwrap();
    holding
        .execute_unprepared(&format!(
            "SELECT 1 FROM agent_her_state_rows WHERE user_id = {USER} AND object = '{said}' \
             FOR UPDATE"
        ))
        .await
        .unwrap();
    let line = crate::services::agent::memory::origins::Gone {
        id: 1,
        session_id: "ses_none".into(),
        role: "assistant".into(),
        log_row: None,
        taught: Vec::new(),
        alike: Vec::new(),
        records: vec![said.to_string()],
    };
    let forgetting_txn = db.begin().await.unwrap();
    let forgetting_pid = pid_of(&forgetting_txn).await;
    let forgetting = tokio::spawn(async move {
        let txn = forgetting_txn;
        crate::services::agent::merope::api::store::lock_persona_on(&txn)
            .await
            .map_err(|error| sea_orm::DbErr::Custom(error.to_string()))?;
        let ids = ["old".to_string()];
        let cascade =
            crate::services::agent::memory::manage::gather(&txn, &ids, vec![line]).await?;
        crate::services::agent::memory::manage::finish(&txn, Some(USER), &cascade, &[]).await?;
        txn.commit().await
    });
    until_stuck(&watch, "the forgetting", forgetting_pid).await;
    let writing_txn = db.begin().await.unwrap();
    let writing_pid = pid_of(&writing_txn).await;
    let writing = tokio::spawn(async move {
        let txn = writing_txn;
        let says = serde_json::json!({"at": 1, "kind": "fact", "text": "群里又说了一句"});
        store::write_row_on(
            &txn,
            &ROOT,
            &owner,
            group,
            None,
            "memory:another",
            "memory.write",
            &says,
            author,
        )
        .await?;
        txn.commit().await.map_err(super::super::Error::from)
    });
    until_stuck(&watch, "the writer", writing_pid).await;
    holding.rollback().await.unwrap();

    let forgot = tokio::time::timeout(Duration::from_secs(60), forgetting)
        .await
        .expect("the forgetting ends")
        .unwrap();
    let wrote = tokio::time::timeout(Duration::from_secs(60), writing)
        .await
        .expect("the writer ends")
        .unwrap();
    assert!(forgot.is_ok(), "the forgetting went through: {forgot:?}");
    assert!(wrote.is_ok(), "the writer went through: {wrote:?}");
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_log_rows \
             WHERE object = $1 AND kind <> 'forget' AND NOT forgotten",
            vec![said.into()]
        )
        .await,
        0,
        "what she said is forgotten in her log"
    );
    watch.close().await.unwrap();
    schema.drop().await;
}

/// Her log's records of what she said in a line forgotten here, forgotten
/// there again once the rest is kept (`talk::forget_lines`), and a
/// comparison that writes one of them again, at once: comparing holds her
/// log's audiences as it waits for the server's clock, then writes what was
/// last said of the record; the forgetting deletes that. Both go through,
/// and the record is forgotten in her log.
#[tokio::test]
async fn forgetting_what_she_said_again_and_comparing_at_once_both_go_through() {
    const USER: i32 = 4343;
    const PARTNER: &str = "partner_019b76daa800001122334455667788ad";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_said").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true); \
         INSERT INTO agent_proactive_messages (user_id, role, content, event_key, notified, \
           created_at) VALUES ({USER}, 'assistant', '想起来问问你，药吃了吗', 'reach', true, \
           NOW() - INTERVAL '30 minutes')"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let owner = super::super::owner(db, USER).await.unwrap();
    state::sync(db, &ROOT, USER).await.unwrap();
    let copy: String = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT 'state:proactive_line:pro_' || id AS copy FROM agent_proactive_messages",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "copy")
        .unwrap();
    let held = "SELECT COUNT(*)::BIGINT AS n FROM agent_log_rows \
                WHERE object = $1 AND kind <> 'forget' AND NOT forgotten";
    assert_eq!(number(db, held, vec![copy.clone().into()]).await, 1);
    // Changed since: comparing writes it again.
    db.execute_unprepared(
        "UPDATE agent_proactive_messages SET content = '想起来问问你，药按时吃了吗'",
    )
    .await
    .unwrap();

    let watch = sea_orm::Database::connect(&url).await.unwrap();
    let holding = db.begin().await.unwrap();
    holding
        .execute_unprepared(&format!(
            "SELECT 1 FROM agent_log_clock WHERE node = '{}' FOR UPDATE",
            super::super::NODE
        ))
        .await
        .unwrap();
    let holding_pid = pid_of(&holding).await;
    let comparing = {
        let db = db.clone();
        tokio::spawn(async move { state::sync(&db, &ROOT, USER).await.map(|_| ()) })
    };
    until_waiting(
        &watch,
        "comparing",
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l JOIN pg_stat_activity a ON a.pid = $1 \
         WHERE l.locktype = 'transactionid' AND NOT l.granted AND l.transactionid = a.backend_xid",
        vec![holding_pid.into()],
    )
    .await;
    let line = crate::services::agent::memory::origins::Gone {
        id: 1,
        session_id: "ses_none".into(),
        role: "assistant".into(),
        log_row: None,
        taught: Vec::new(),
        alike: Vec::new(),
        records: vec![copy.clone()],
    };
    let forgetting = {
        let db = db.clone();
        tokio::spawn(async move { super::super::talk::forget_lines(&db, &[line]).await })
    };
    until_waiting(
        &watch,
        "the forgetting",
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l, \
           (SELECT hashtextextended('myriad-her-log:' || $1 || ':' || $2, 0) AS key) k \
         WHERE l.locktype = 'advisory' AND NOT l.granted AND l.objsubid = 1 \
           AND l.classid::bigint = ((k.key >> 32) & 4294967295) \
           AND l.objid::bigint = (k.key & 4294967295)",
        vec![USER.to_string().into(), owner.personal().into()],
    )
    .await;
    holding.rollback().await.unwrap();

    let compared = tokio::time::timeout(Duration::from_secs(60), comparing)
        .await
        .expect("comparing ends")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(60), forgetting)
        .await
        .expect("the forgetting ends")
        .unwrap();
    assert!(compared.is_ok(), "comparing went through: {compared:?}");
    assert_eq!(
        number(db, held, vec![copy.into()]).await,
        0,
        "the record is forgotten in her log"
    );
    watch.close().await.unwrap();
    schema.drop().await;
}

/// Taking her records in from another end waits for a comparison of them
/// (her records' lock), as comparing waits for it: the two write the same
/// rows, each in an order of its own.
#[tokio::test]
async fn taking_her_records_in_waits_for_comparing_them() {
    const USER: i32 = 4444;
    const PARTNER: &str = "partner_019b76daa800001122334455667788af";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_records").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true)"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let owner = super::super::owner(db, USER).await.unwrap();
    state::sync(db, &ROOT, USER).await.unwrap();
    // A diary entry another end wrote.
    let at = crate::clock::now().timestamp_millis();
    let entry = serde_json::json!({
        "at": at,
        "format": myriad_persona_sync::FORMAT_VERSION,
        "kind": "diary",
        "id": "d9",
        "state": "live",
        "body": {"content": "下雨的那天", "source": "chat", "createdAt": at, "subject": "owner"},
    });
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &ROOT,
        &owner,
        &owner.personal(),
        None,
        "state:diary:d9",
        "state.write",
        &entry,
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    db.execute_unprepared(
        "UPDATE agent_log_rows SET origin = 'dev_mac', \
         envelope = jsonb_set(envelope, '{origin}', '\"dev_mac\"') WHERE object = 'state:diary:d9'",
    )
    .await
    .unwrap();

    let holding = db.begin().await.unwrap();
    state::one_at_a_time(&holding, USER).await.unwrap();
    let taking = {
        let db = db.clone();
        tokio::spawn(async move { state::take_in(&db, &ROOT, USER).await })
    };
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    until_waiting(
        &watch,
        "taking in",
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l, \
           (SELECT hashtextextended('myriad-her-records:' || $1, 0) AS key) k \
         WHERE l.locktype = 'advisory' AND NOT l.granted AND l.objsubid = 1 \
           AND l.classid::bigint = ((k.key >> 32) & 4294967295) \
           AND l.objid::bigint = (k.key & 4294967295)",
        vec![USER.to_string().into()],
    )
    .await;
    holding.rollback().await.unwrap();
    let taken = tokio::time::timeout(Duration::from_secs(60), taking)
        .await
        .expect("taking in ends")
        .unwrap()
        .unwrap();
    assert_eq!(taken, 1);
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_diary WHERE id = 'd9'",
            vec![]
        )
        .await,
        1
    );
    watch.close().await.unwrap();
    schema.drop().await;
}
