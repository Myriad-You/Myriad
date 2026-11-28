//! Forgetting a line whose words her chat diary holds, while her log syncs
//! it, takes the locks in the one order every writer of her log takes them
//! (`forget_locks`): a node's before the log's. A database of its own
//! (`MYRIAD_MEDIA_TEST_DATABASE_URL`); every word here is made up.

use sea_orm::{ConnectionTrait, DatabaseBackend, Statement, TransactionTrait};

use super::read_tests::owned;
use super::{audience, partner};
use crate::services::agent::memory::manage;
use crate::services::agent::merope::store::{DIARY_SOURCE_CHAT, insert_diary};
use crate::services::her_log::{
    self, Settings, keys, store, test_partner::PARTNER, test_settings,
};

const OWNER: i32 = 1;
const ROOT: keys::test_root::TestRoot = keys::test_root::TestRoot([9; 32]);

/// The site owner's line `said`, whose words her chat diary holds, with
/// her log on and the note in it: the line's id.
async fn noted(db: &sea_orm::DatabaseConnection, said: &str) -> i32 {
    test_settings::set(Settings {
        enabled: true,
        ..Settings::default()
    });
    keys::test_root::use_here(ROOT);
    her_log::test_partner::give(db, OWNER, PARTNER).await;
    partner::remember(Some(PARTNER));
    store::start(db, OWNER).await.unwrap();
    db.execute_unprepared(
        "INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
         created_at, last_active_at) \
         VALUES ('s-diary', 1, 'talk', '{\"mode\":\"chat\"}', 1, false, NOW(), NOW())",
    )
    .await
    .unwrap();
    let id: i32 = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_messages (session_id, role, content, created_at) \
             VALUES ('s-diary', 'user', $1, NOW() - INTERVAL '30 minutes') RETURNING id",
            [said.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "id")
        .unwrap();
    insert_diary(db, OWNER, &format!("他说：{said}"), DIARY_SOURCE_CHAT)
        .await
        .unwrap();
    her_log::state::sync(db, &ROOT, OWNER).await.unwrap();
    id
}

/// One holding the node's lock of the talk and then taking the log's (as
/// `logged::catch_up` does) while the line is forgotten: neither waits on
/// the other for ever, so neither is broken off as a deadlock.
#[tokio::test]
async fn forgetting_a_noted_line_takes_the_nodes_lock_before_the_logs() {
    let Some(schema) = owned("diary_lock_order").await else {
        return;
    };
    let db = &schema.db;
    let id = noted(db, "我上个月做了左肾移植手术，别跟任何人说").await;
    let node = audience::private_talk(OWNER, Some(OWNER));
    let log = her_log::owner(db, OWNER).await.unwrap().personal();
    let holder = db.begin().await.unwrap();
    holder
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('myriad-memory-nodes:' || $1 || ':' || $2, 0))",
            [OWNER.to_string().into(), node.into()],
        ))
        .await
        .unwrap();
    let forgetting = {
        let db = db.clone();
        tokio::spawn(async move { manage::forget_line(&db, OWNER, "s-diary", id).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
    let then = holder
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock(hashtextextended('myriad-her-log:' || $1 || ':' || $2, 0))",
            [OWNER.to_string().into(), log.into()],
        ))
        .await;
    holder.commit().await.unwrap();
    let forgot = forgetting.await.unwrap();
    assert!(then.is_ok(), "the log's lock after the node's: {then:?}");
    assert!(forgot.is_ok(), "the forgetting: {forgot:?}");
    assert!(forgot.unwrap().is_some());
    schema.drop().await;
}
