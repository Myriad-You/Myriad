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

/// Until a backend waits for a lock `holding` holds, or a while. Her
/// records' lock is named in one place only (`persona_sync::lease::order`):
/// what waits for it is found by who holds it up.
async fn until_held_up_by(
    watch: &DatabaseConnection,
    what: &str,
    holding: &sea_orm::DatabaseTransaction,
) {
    until_waiting(
        watch,
        what,
        "SELECT COUNT(*)::BIGINT AS n FROM pg_stat_activity \
         WHERE $1 = ANY(pg_blocking_pids(pid))",
        vec![pid_of(holding).await.into()],
    )
    .await;
}

/// A forgetting of a memory and of a line of hers, whose record of what she
/// said is in a group's audience of her log, while another holds that
/// audience: the forgetting waits for it before it takes the server's
/// clock, which is free meanwhile. Then it goes through, and what she said
/// is forgotten in her log with the rest.
#[tokio::test]
async fn a_forgetting_waits_for_a_group_of_her_log_before_it_takes_the_clock() {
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
    let said = "memory:said_in_group";
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &ROOT,
        &owner,
        group,
        None,
        said,
        "memory.write",
        &serde_json::json!({"at": 1, "kind": "fact", "text": "群里说过一句"}),
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();

    let watch = sea_orm::Database::connect(&url).await.unwrap();
    // Another holds the group's audience of her log.
    let holding = db.begin().await.unwrap();
    store::lock_audience(&holding, USER, group).await.unwrap();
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
    // While it waits, the clock is no one's.
    let clock = db.begin().await.unwrap();
    let free = clock
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT last FROM agent_log_clock WHERE node = $1 FOR UPDATE NOWAIT",
            [super::super::NODE.into()],
        ))
        .await
        .map(|row| row.is_some());
    clock.rollback().await.unwrap();
    holding.rollback().await.unwrap();

    let forgot = tokio::time::timeout(Duration::from_secs(60), forgetting)
        .await
        .expect("the forgetting ends")
        .unwrap();
    assert!(
        matches!(free, Ok(true)),
        "the clock is free while the forgetting waits: {free:?}"
    );
    assert!(forgot.is_ok(), "the forgetting went through: {forgot:?}");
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
    until_held_up_by(&watch, "taking in", &holding).await;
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

/// Her diary entry `d9`, saying `content`, written into her log in the owner's
/// talk with her on `txn`, as the site writes one.
async fn diary_row(txn: &sea_orm::DatabaseTransaction, owner: &Owner, content: &str) {
    let at = crate::clock::now().timestamp_millis();
    let entry = serde_json::json!({
        "at": at,
        "format": myriad_persona_sync::FORMAT_VERSION,
        "kind": "diary",
        "id": "d9",
        "state": "live",
        "body": {"content": content, "source": "chat", "createdAt": at, "subject": "owner"},
    });
    store::write_row_on(
        txn,
        &ROOT,
        owner,
        &owner.personal(),
        None,
        "state:diary:d9",
        "state.write",
        &entry,
        (Author::Owner, None),
    )
    .await
    .unwrap();
}

/// Every row of `d9` but those of another end, made another end's.
const DIARY_FROM_ANOTHER: &str = "UPDATE agent_log_rows SET origin = 'dev_mac', \
     envelope = jsonb_set(envelope, '{origin}', '\"dev_mac\"') \
     WHERE object = 'state:diary:d9' AND origin <> 'dev_mac'";

/// A diary entry changed here, and an older one of it from another end in her
/// log: taking it in waits for her records' lock while a comparison holds it
/// and writes the one changed here into her log. Once taking in holds the
/// lock, what it read before is read again: the site's own is newest now,
/// and it stays as it was changed here.
#[tokio::test]
async fn taking_her_records_in_reads_again_what_comparing_wrote_meanwhile() {
    const USER: i32 = 4545;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b2";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_records_again").await;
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
    // Written on another end, taken in here, then changed here.
    let txn = db.begin().await.unwrap();
    diary_row(&txn, &owner, "下雨的那天").await;
    txn.commit().await.unwrap();
    db.execute_unprepared(DIARY_FROM_ANOTHER).await.unwrap();
    assert_eq!(state::take_in(db, &ROOT, USER).await.unwrap(), 1);
    let changed = "下雨的那天，带了伞";
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_diary SET content = $1 WHERE id = 'd9'",
        [changed.into()],
    ))
    .await
    .unwrap();
    // Another end writes it again, not knowing of the change here.
    let txn = db.begin().await.unwrap();
    diary_row(&txn, &owner, "下雨的那天，没带伞").await;
    txn.commit().await.unwrap();
    db.execute_unprepared(DIARY_FROM_ANOTHER).await.unwrap();

    // A comparison holds her records' lock; taking in waits for it.
    let holding = db.begin().await.unwrap();
    state::one_at_a_time(&holding, USER).await.unwrap();
    let taking = {
        let db = db.clone();
        tokio::spawn(async move { state::take_in(&db, &ROOT, USER).await })
    };
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    until_held_up_by(&watch, "taking in", &holding).await;
    // The comparison writes the one changed here, and what it said of it.
    diary_row(&holding, &owner, changed).await;
    state::keep(&holding, USER, "state:diary:d9", "written meanwhile")
        .await
        .unwrap();
    holding.commit().await.unwrap();
    let taken = tokio::time::timeout(Duration::from_secs(60), taking)
        .await
        .expect("taking in ends")
        .unwrap()
        .unwrap();
    assert_eq!(taken, 0);
    let content: String = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT content FROM agent_diary WHERE id = 'd9'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "content")
        .unwrap();
    assert_eq!(content, changed);
    watch.close().await.unwrap();
    schema.drop().await;
}

/// A memory another end wrote, new here, forgotten here while taking it in
/// waits for its turn (her records' lock): it was not forgotten yet when her
/// log was walked, and is once taking in holds the lock. It does not come.
#[tokio::test]
async fn one_forgotten_here_while_it_waits_to_be_taken_in_does_not_come() {
    use crate::services::agent::memory::forgotten;
    const USER: i32 = 4646;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b3";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_forgotten_new").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true)"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let owner = super::super::owner(db, USER).await.unwrap();
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &ROOT,
        &owner,
        &owner.personal(),
        None,
        "memory:f9",
        "memory.write",
        &serde_json::json!({"at": 1, "kind": "fact", "text": "养了一只猫"}),
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    db.execute_unprepared(
        "UPDATE agent_log_rows SET origin = 'dev_mac', \
         hlc = regexp_replace(hlc, '[^-]+$', 'dev_mac'), \
         envelope = jsonb_set(jsonb_set(envelope, '{origin}', '\"dev_mac\"'), '{hlc}', \
         to_jsonb(regexp_replace(hlc, '[^-]+$', 'dev_mac'))) WHERE object = 'memory:f9'",
    )
    .await
    .unwrap();

    let holding = db.begin().await.unwrap();
    state::one_at_a_time(&holding, USER).await.unwrap();
    let taking = {
        let (db, owner) = (db.clone(), owner.clone());
        tokio::spawn(async move { super::take_in(&db, &ROOT, &owner).await })
    };
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    until_held_up_by(&watch, "taking in", &holding).await;
    forgotten::keep(&holding, USER, forgotten::MEMORY, &["f9".to_string()])
        .await
        .unwrap();
    holding.commit().await.unwrap();
    let taken = tokio::time::timeout(Duration::from_secs(60), taking)
        .await
        .expect("taking in ends")
        .unwrap()
        .unwrap();
    assert_eq!(taken, 0);
    let kept = "SELECT COUNT(*)::BIGINT AS n FROM agent_memories";
    assert_eq!(number(db, kept, vec![]).await, 0);
    // It would have come, had it not been forgotten.
    db.execute_unprepared("DELETE FROM agent_forgotten")
        .await
        .unwrap();
    assert_eq!(super::take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(number(db, kept, vec![]).await, 1);
    watch.close().await.unwrap();
    schema.drop().await;
}

/// More memories new to her log than one transaction compares: all go in by
/// one comparison, in several transactions, so her log is not held through
/// it, and comparing again writes nothing. So when all are gone from here.
#[tokio::test]
async fn many_at_once_go_into_her_log_in_several_transactions() {
    const USER: i32 = 4747;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b7";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_many").await;
    let db = &schema.db;
    let many = state::AT_ONCE * 2 + 5;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_owner) VALUES ({USER}, 'owner', true); \
         INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
           concepts, valid_from, created_at, updated_at) \
         SELECT 'm' || n, {USER}, 'fact', '第' || n || '件事', 'chat', 'private', '[{USER}]', \
           '[]', now(), now(), now() FROM generate_series(1, {many}) n"
    ))
    .await
    .unwrap();
    store::start(db, USER).await.unwrap();
    super::super::test_partner::give(db, USER, PARTNER).await;
    let synced = state::sync(db, &ROOT, USER).await.unwrap();
    assert_eq!(synced.memories.written, many);
    let transactions = "SELECT COUNT(DISTINCT xmin::text)::BIGINT AS n \
         FROM agent_her_state_rows WHERE object LIKE 'memory:%'";
    assert!(number(db, transactions, vec![]).await >= 3);
    let again = state::sync(db, &ROOT, USER).await.unwrap();
    assert_eq!((again.written, again.memories), (0, Default::default()));

    db.execute_unprepared("DELETE FROM agent_memories")
        .await
        .unwrap();
    let synced = state::sync(db, &ROOT, USER).await.unwrap();
    assert_eq!(synced.memories.retired, many);
    assert!(number(db, transactions, vec![]).await >= 3);
    let again = state::sync(db, &ROOT, USER).await.unwrap();
    assert_eq!((again.written, again.memories), (0, Default::default()));
    schema.drop().await;
}

/// A diary entry another end wrote goes from here while a comparison that
/// read it already waits for her records' lock: it is not written into her
/// log again as something of the site's, whether her log was told of the one
/// here before (`told`) or it was new.
#[tokio::test]
async fn a_record_gone_while_comparing_waits_is_not_written_again() {
    for told in [true, false] {
        gone_while_comparing_waits(told).await;
    }
}

async fn gone_while_comparing_waits(told: bool) {
    const USER: i32 = 4848;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b8";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "her_log_race_gone").await;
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
    let txn = db.begin().await.unwrap();
    diary_row(&txn, &owner, "下雨的那天").await;
    txn.commit().await.unwrap();
    db.execute_unprepared(DIARY_FROM_ANOTHER).await.unwrap();
    assert_eq!(state::take_in(db, &ROOT, USER).await.unwrap(), 1);
    if !told {
        state::drop_known(db, USER, "state:diary:d9").await.unwrap();
    }

    let holding = db.begin().await.unwrap();
    state::one_at_a_time(&holding, USER).await.unwrap();
    let comparing = {
        let db = db.clone();
        tokio::spawn(async move { state::sync(&db, &ROOT, USER).await })
    };
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    until_held_up_by(&watch, "comparing", &holding).await;
    holding
        .execute_unprepared("DELETE FROM agent_diary WHERE id = 'd9'")
        .await
        .unwrap();
    state::drop_known(&holding, USER, "state:diary:d9")
        .await
        .unwrap();
    holding.commit().await.unwrap();
    let synced = tokio::time::timeout(Duration::from_secs(60), comparing)
        .await
        .expect("comparing ends")
        .unwrap()
        .unwrap();
    assert_eq!((synced.written, synced.gone), (0, 0), "told: {told}");
    assert_eq!(
        number(
            db,
            "SELECT COUNT(*)::BIGINT AS n FROM agent_log_rows \
             WHERE object = 'state:diary:d9' AND origin <> 'dev_mac'",
            vec![]
        )
        .await,
        0
    );
    watch.close().await.unwrap();
    schema.drop().await;
}
