//! A confirmed taking back takes its locks in their order
//! (`persona_sync::lease::order`): queued memory work first, then the locks
//! forgetting it on her nodes takes, then the memory's row
//! (`take_back_check::confirm`). A database of its own, skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`. Every word here is made up.

use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::json;

use super::{Author, RowIn, partner, take_back_check, write};
use crate::services::her_log::{Settings, keys, pen, store, test_partner, test_settings};

const MEMORY: &str = "m1";

/// A memory of `owner`'s let go as taken back, waiting for the second look,
/// that a fact on her nodes in their talk with her (`talk`) rests on.
async fn taken_back(db: &DatabaseConnection, owner: i32, partner_id: &str, talk: &str) {
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username) VALUES ({owner}, 'someone'); \
         INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
           concepts, valid_from, created_at, updated_at, invalid_at, invalid_reason) VALUES \
         ('{MEMORY}', {owner}, 'fact', '养了一盆虎尾兰', 'chat', 'private', '[{owner}]', '[]', \
          now(), now(), now(), now(), 'superseded')"
    ))
    .await
    .unwrap();
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    keys::test_root::use_here(keys::test_root::TestRoot([9; 32]));
    test_partner::give(db, owner, partner_id).await;
    partner::remember(Some(partner_id));
    let thought = pen::think().expect("her mind is here in tests");
    store::start(db, owner).await.unwrap();
    let made = myriad_nodes::entries::fact_rows(
        serde_json::from_value(json!({
            "audience": talk,
            "start": {"name": "houseplants"},
            "facts": [{"memory": MEMORY, "text": "has a snake plant", "saidBy": ["partner"]}],
        }))
        .unwrap(),
    )
    .unwrap();
    let rows: Vec<RowIn> = made
        .rows
        .into_iter()
        .map(|row| RowIn {
            id: row.id,
            node: made.node.clone(),
            kind: row.kind,
            body: row.body,
            author: Author::Her,
        })
        .collect();
    write::write(db, owner, talk, &rows, Some(&thought))
        .await
        .unwrap();
    let txn = db.begin().await.unwrap();
    take_back_check::hold(&txn, owner, &[MEMORY.to_string()], None)
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// A connection of its own to `schema`, and its backend's pid: what runs on
/// it is watched by that.
async fn one_connection(url: &str, schema: &str) -> (DatabaseConnection, i32) {
    let mut options = sea_orm::ConnectOptions::new(url.to_string());
    options
        .set_schema_search_path(schema)
        .max_connections(1)
        .sqlx_logging(false);
    let one = sea_orm::Database::connect(options).await.unwrap();
    let pid = one
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT pg_backend_pid() AS pid",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "pid")
        .unwrap();
    (one, pid)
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

/// Until the backend `pid` waits for a lock `holding` holds, or a while.
/// The locks are not named here: queued memory work's is named in one place
/// only (`persona_sync::lease::order`).
async fn until_held_up(
    watch: &DatabaseConnection,
    what: &str,
    pid: i32,
    holding: &sea_orm::DatabaseTransaction,
) {
    let waiting = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT COUNT(*)::BIGINT AS n WHERE $2 = ANY(pg_blocking_pids($1))",
        [pid.into(), pid_of(holding).await.into()],
    );
    for _ in 0..1500 {
        let n: i64 = watch
            .query_one_raw(waiting.clone())
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        if n > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{what} never waited");
}

/// The advisory lock of `owner`'s nodes in `talk`, as `pg_locks` shows it.
async fn node_lock(watch: &DatabaseConnection, owner: i32, talk: &str) -> (i64, i64, i32) {
    let row = watch
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT (k >> 32) & 4294967295 AS class, k & 4294967295 AS object FROM \
               (SELECT hashtextextended('myriad-memory-nodes:' || $1 || ':' || $2, 0) AS k) h",
            [owner.to_string().into(), talk.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "class").unwrap(),
        row.try_get("", "object").unwrap(),
        1,
    )
}

/// What waits for the second look is confirmed while another holds queued
/// memory work: the confirming waits for it before it takes any lock of her
/// nodes, which are free meanwhile; then it goes through.
#[tokio::test]
async fn confirming_a_taking_back_waits_for_memory_work_first() {
    const OWNER: i32 = 6;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b0";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "take_back_order_work").await;
    let db = &schema.db;
    let talk = format!("personal:{PARTNER}");
    taken_back(db, OWNER, PARTNER, &talk).await;
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    let (one, pid) = one_connection(&url, schema.name()).await;

    let holding = db.begin().await.unwrap();
    crate::services::agent::merope::store::lock_persona_on(&holding)
        .await
        .unwrap();
    let confirming = {
        let one = one.clone();
        tokio::spawn(async move { take_back_check::confirmed_now(&one, OWNER).await })
    };
    until_held_up(&watch, "the confirming", pid, &holding).await;
    // While it waits, her nodes there are no one's.
    let (class, object, _) = node_lock(&watch, OWNER, &talk).await;
    let free: bool = watch
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT NOT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' \
               AND classid::bigint = $1 AND objid::bigint = $2 AND objsubid = 1) AS free",
            [class.into(), object.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "free")
        .unwrap();
    holding.rollback().await.unwrap();

    tokio::time::timeout(Duration::from_secs(60), confirming)
        .await
        .expect("the confirming ends")
        .unwrap();
    assert!(free, "her nodes are free while the confirming waits");
    one.close().await.unwrap();
    watch.close().await.unwrap();
    schema.drop().await;
}

/// What waits for the second look is confirmed while another holds her
/// nodes in their talk, where a fact rests on the memory: the confirming
/// waits for them before it holds the memory's row, which is free
/// meanwhile; then it goes through.
#[tokio::test]
async fn confirming_a_taking_back_waits_for_her_nodes_before_the_memory() {
    const OWNER: i32 = 7;
    const PARTNER: &str = "partner_019b76daa800001122334455667788b1";
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "take_back_order_nodes").await;
    let db = &schema.db;
    let talk = format!("personal:{PARTNER}");
    taken_back(db, OWNER, PARTNER, &talk).await;
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    let (one, pid) = one_connection(&url, schema.name()).await;

    let holding = db.begin().await.unwrap();
    holding
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('myriad-memory-nodes:' || $1 || ':' || $2, 0))",
            [OWNER.to_string().into(), talk.clone().into()],
        ))
        .await
        .unwrap();
    let confirming = {
        let one = one.clone();
        tokio::spawn(async move { take_back_check::confirmed_now(&one, OWNER).await })
    };
    until_held_up(&watch, "the confirming", pid, &holding).await;
    // While it waits, the memory's row is no one's.
    let other = db.begin().await.unwrap();
    let free = other
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT 1 AS one FROM agent_memories WHERE id = $1 FOR UPDATE NOWAIT",
            [MEMORY.into()],
        ))
        .await
        .map(|row| row.is_some());
    other.rollback().await.unwrap();
    holding.rollback().await.unwrap();

    tokio::time::timeout(Duration::from_secs(60), confirming)
        .await
        .expect("the confirming ends")
        .unwrap();
    assert!(
        matches!(free, Ok(true)),
        "the memory's row is free while the confirming waits: {free:?}"
    );
    let state: String = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT state FROM agent_takeback_check WHERE user_id = $1 AND memory_id = $2",
            [OWNER.into(), MEMORY.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "state")
        .unwrap();
    assert_eq!(state, take_back_check::CONFIRMED);
    one.close().await.unwrap();
    watch.close().await.unwrap();
    schema.drop().await;
}
