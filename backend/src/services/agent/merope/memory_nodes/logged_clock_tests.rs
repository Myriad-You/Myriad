//! A row of her nodes that goes into her log takes the log's lock before the
//! server's clock (`write`): one that waits for the log's lock holds no clock
//! another writer of her log waits for (a database of its own, skipped
//! without `MYRIAD_MEDIA_TEST_DATABASE_URL`). Every word here is made up.

use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};
use serde_json::json;

use super::{Author, RowIn, partner, write};
use crate::services::her_log::{self, Settings, keys, pen, store, test_partner, test_settings};

/// Not the other tests' account: her log's locks are the database's.
const OWNER: i32 = 5;
const PARTNER: &str = "partner_019b76daa800001122334455667788ae";

#[tokio::test]
async fn a_row_of_her_nodes_waits_for_the_log_before_it_takes_the_clock() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "memory_nodes_logged_clock").await;
    let db = &schema.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username) VALUES ({OWNER}, 'five')"
    ))
    .await
    .unwrap();
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    keys::test_root::use_here(keys::test_root::TestRoot([9; 32]));
    test_partner::give(db, OWNER, PARTNER).await;
    partner::remember(Some(PARTNER));
    let talk = format!("personal:{PARTNER}");
    let thought = pen::think().expect("her mind is here in tests");
    store::start(db, OWNER).await.unwrap();
    let owner = her_log::owner(db, OWNER).await.unwrap();
    // The server's clock has a row.
    store::forget(db, &owner, &talk, "node:elsewhere")
        .await
        .unwrap();
    let made = myriad_nodes::entries::fact_rows(
        serde_json::from_value(json!({
            "audience": talk,
            "start": {"name": "houseplants"},
            "facts": [{"memory": "m1", "text": "has a snake plant", "saidBy": ["partner"]}],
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

    let holding = db.begin().await.unwrap();
    holding
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('myriad-her-log:' || $1 || ':' || $2, 0))",
            [OWNER.to_string().into(), talk.clone().into()],
        ))
        .await
        .unwrap();
    let writing = {
        let (db, talk) = (db.clone(), talk.clone());
        tokio::spawn(async move { write::write(&db, OWNER, &talk, &rows, Some(&thought)).await })
    };
    let watch = sea_orm::Database::connect(&url).await.unwrap();
    let waiting = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l, \
           (SELECT hashtextextended('myriad-her-log:' || $1 || ':' || $2, 0) AS key) k \
         WHERE l.locktype = 'advisory' AND NOT l.granted AND l.objsubid = 1 \
           AND l.classid::bigint = ((k.key >> 32) & 4294967295) \
           AND l.objid::bigint = (k.key & 4294967295)",
        [OWNER.to_string().into(), talk.clone().into()],
    );
    let mut waited = false;
    for _ in 0..1500 {
        let n: i64 = watch
            .query_one_raw(waiting.clone())
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap();
        if n > 0 {
            waited = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(waited, "the row waits for the log's lock");
    // While it waits, the clock is no one's.
    let clock = db.begin().await.unwrap();
    clock
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT last FROM agent_log_clock WHERE node = $1 FOR UPDATE NOWAIT",
            [her_log::NODE.into()],
        ))
        .await
        .expect("the clock is free");
    clock.rollback().await.unwrap();
    holding.rollback().await.unwrap();
    tokio::time::timeout(Duration::from_secs(60), writing)
        .await
        .expect("the row is written")
        .unwrap()
        .unwrap();
    watch.close().await.unwrap();
    schema.drop().await;
}
