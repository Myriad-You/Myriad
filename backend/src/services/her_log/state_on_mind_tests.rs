//! What stays on her mind goes in her log as `state:on_mind:*` under the id
//! of its audience, and another end's comes in (a database of its own;
//! skipped without `MYRIAD_MEDIA_TEST_DATABASE_URL`). Every word here is
//! made up.

use myriad_persona_log::{Row, row::Author};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::{Value, json};

use super::super::keys::test_root::TestRoot;
use super::super::memories::carried_tests::{OWNER, from_the_mac, site, written};
use super::super::{Owner, lease, store};

/// What stays on her mind as the site keeps it.
async fn keep_on_mind(db: &DatabaseConnection, about: Option<i32>, what: &str, since: &str) {
    let on_mind = json!({"what": what, "about": about, "from": "talk",
        "since": since, "thoughtAt": since, "steps": 0});
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO runtime_registry (namespace, record_id, payload, expires_at, updated_at) \
         VALUES ('merope_on_mind', 'now', $1, 9999999999, now()) ON CONFLICT (namespace, record_id) \
         DO UPDATE SET payload = EXCLUDED.payload, updated_at = now()",
        [on_mind.into()],
    ))
    .await
    .unwrap();
}

async fn on_mind_here(db: &DatabaseConnection) -> Option<Value> {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT payload FROM runtime_registry WHERE namespace = 'merope_on_mind' \
         AND record_id = 'now'",
    ))
    .await
    .unwrap()
    .map(|row| row.try_get("", "payload").unwrap())
}

/// How many rows of what is on her mind her log has, in both audiences.
async fn on_mind_rows(db: &DatabaseConnection, personal: &str) -> usize {
    let mut count = 0;
    for audience in [Owner::OWN, personal] {
        count += store::rows(db, OWNER, audience)
            .await
            .unwrap()
            .iter()
            .filter(|row| row.object.starts_with("state:on_mind:"))
            .count();
    }
    count
}

/// What stays on her mind goes under the id of its audience: about the
/// owner between her and them, her own in her own; the one it replaced is
/// written gone, and one about anyone else stays here. Another end's newer
/// one comes in and takes the place of hers, which is written gone; gone on
/// that end, it goes here, and only it.
#[tokio::test]
async fn what_stays_on_her_mind_goes_by_whom_it_is_about() {
    let Some(schema) = site("her_log_on_mind").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    let last = |rows: Vec<(Row, Value)>| rows.last().map(|(_, body)| body.clone());

    keep_on_mind(db, Some(OWNER), "他说的那家店", "2026-12-01T10:00:00Z").await;
    super::sync(db, &root, OWNER).await.unwrap();
    let theirs = last(written(db, &root, &personal, "state:on_mind:owner").await).unwrap();
    assert_eq!(
        (theirs["format"].as_u64(), theirs["state"].as_str()),
        (Some(4), Some("live"))
    );
    assert_eq!(theirs["body"]["about"], "owner");
    assert_eq!(theirs["body"]["what"], "他说的那家店");
    assert!(
        written(db, &root, Owner::OWN, "state:on_mind:owner")
            .await
            .is_empty()
    );
    // Compared again, nothing new.
    super::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(on_mind_rows(db, &personal).await, 1);

    // Her own now: hers is written, the owner's gone.
    keep_on_mind(db, None, "那首歌最后一句", "2026-12-02T10:00:00Z").await;
    super::sync(db, &root, OWNER).await.unwrap();
    let hers = last(written(db, &root, Owner::OWN, "state:on_mind:own").await).unwrap();
    assert_eq!(hers["state"], "live");
    assert!(hers["body"].get("about").is_none());
    let gone = last(written(db, &root, &personal, "state:on_mind:owner").await).unwrap();
    assert_eq!(
        (gone["state"].as_str(), &gone["body"]),
        (Some("deleted"), &Value::Null)
    );
    assert!(
        written(db, &root, &personal, "state:on_mind:own")
            .await
            .is_empty()
    );
    assert_eq!(on_mind_rows(db, &personal).await, 3);

    // About someone else: not the site's to tell, so hers goes and nothing
    // new is written.
    keep_on_mind(db, Some(77), "那个人的事", "2026-12-03T10:00:00Z").await;
    super::sync(db, &root, OWNER).await.unwrap();
    let gone = last(written(db, &root, Owner::OWN, "state:on_mind:own").await).unwrap();
    assert_eq!(gone["state"], "deleted");
    assert_eq!(on_mind_rows(db, &personal).await, 4);

    // Hers again; another end's, about the owner and newer, comes in here.
    keep_on_mind(db, None, "那首歌最后一句", "2026-12-02T10:00:00Z").await;
    super::sync(db, &root, OWNER).await.unwrap();
    let epoch = lease::current(db).await.unwrap().epoch;
    let later = chrono::DateTime::parse_from_rfc3339("2026-12-10T00:00:00Z")
        .unwrap()
        .timestamp_micros();
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &root,
        &owner,
        &personal,
        None,
        "state:on_mind:owner",
        "state.write",
        &json!({"at": 1, "format": 4, "kind": "on_mind", "id": "owner", "state": "live",
            "body": {"what": "周末去不去海边", "about": "owner", "from": "talk",
                "since": later, "thoughtAt": later, "steps": 0}}),
        (Author::Her, Some(epoch)),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    from_the_mac(db, &["state:on_mind:owner"]).await;
    super::take_in(db, &root, OWNER).await.unwrap();
    let here = on_mind_here(db).await.unwrap();
    assert_eq!(
        (here["what"].as_str(), here["about"].as_i64()),
        (Some("周末去不去海边"), Some(OWNER as i64))
    );
    // Hers, replaced here, is written gone; theirs is not written back.
    super::sync(db, &root, OWNER).await.unwrap();
    let gone = last(written(db, &root, Owner::OWN, "state:on_mind:own").await).unwrap();
    assert_eq!(gone["state"], "deleted");
    let rows = written(db, &root, &personal, "state:on_mind:owner").await;
    assert_eq!(rows.last().unwrap().0.origin, "dev_mac");

    // Gone on another end: hers is not what goes; theirs is.
    let txn = db.begin().await.unwrap();
    super::remove_here(&txn, OWNER, "state:on_mind:own")
        .await
        .unwrap();
    txn.commit().await.unwrap();
    assert!(on_mind_here(db).await.is_some());
    let txn = db.begin().await.unwrap();
    super::remove_here(&txn, OWNER, "state:on_mind:owner")
        .await
        .unwrap();
    txn.commit().await.unwrap();
    assert_eq!(on_mind_here(db).await, None);
    schema.drop().await;
}

/// What is on her mind here about someone other than the owner is not
/// another end's to take away: its own and the owner's going here
/// (`remove_here`, where a record gone on the end holding her goes) leave
/// it, and the one about the owner goes by its own id. (`take_in` sends
/// there only what the site's snapshot has under that id, which one about
/// someone else never is.)
#[tokio::test]
async fn gone_on_another_end_leaves_what_is_about_someone_else() {
    let Some(schema) = site("her_log_on_mind_gone").await else {
        return;
    };
    let db = &schema.db;
    let gone = async |object: &str| {
        let txn = db.begin().await.unwrap();
        super::remove_here(&txn, OWNER, object).await.unwrap();
        txn.commit().await.unwrap();
    };
    keep_on_mind(db, Some(77), "那个人的事", "2026-12-05T10:00:00Z").await;
    for object in ["state:on_mind:own", "state:on_mind:owner"] {
        gone(object).await;
        let here = on_mind_here(db).await.unwrap();
        assert_eq!(
            (here["what"].as_str(), here["about"].as_i64()),
            (Some("那个人的事"), Some(77)),
            "{object}"
        );
    }
    // The owner's goes by its id.
    keep_on_mind(db, Some(OWNER), "他说的那家店", "2026-12-06T10:00:00Z").await;
    gone("state:on_mind:own").await;
    assert!(on_mind_here(db).await.is_some());
    gone("state:on_mind:owner").await;
    assert_eq!(on_mind_here(db).await, None);
    schema.drop().await;
}
