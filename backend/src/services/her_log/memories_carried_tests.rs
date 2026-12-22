//! What a memory carries beside its words goes out in her log and comes
//! back as it went (ABI 8: `evidence`, `refs`, `happened`, with `when`; a
//! database of its own, skipped without `MYRIAD_MEDIA_TEST_DATABASE_URL`).
//! Every word here is made up.

use myriad_persona_log::{Row, row::Author};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};

use super::super::keys::test_root::TestRoot;
use super::super::{state, store};
use super::{TransactionTrait, memories, take_in};

pub(in super::super) const OWNER: i32 = 41;
pub(in super::super) const PARTNER: &str = "partner_019b76daa80000112233445566778899";

pub(in super::super) async fn site(name: &str) -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, name).await;
    schema
        .db
        .execute_unprepared(&format!(
            "INSERT INTO users (id, username, is_owner) VALUES ({OWNER}, 'owner', true)"
        ))
        .await
        .unwrap();
    store::start(&schema.db, OWNER).await.unwrap();
    super::super::test_partner::give(&schema.db, OWNER, PARTNER).await;
    Some(schema)
}

/// The rows of `object` in `audience`, oldest first, each with its body.
pub(in super::super) async fn written(
    db: &DatabaseConnection,
    root: &TestRoot,
    audience: &str,
    object: &str,
) -> Vec<(Row, Value)> {
    let mut rows: Vec<Row> = store::rows(db, OWNER, audience)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.object == object)
        .collect();
    myriad_persona_log::row::sort(&mut rows);
    let refs: Vec<&Row> = rows.iter().collect();
    let mut bodies = store::bodies(db, root, OWNER, audience, &refs)
        .await
        .unwrap();
    rows.into_iter()
        .map(|row| {
            let body = bodies.remove(&row.id).unwrap_or(Value::Null);
            (row, body)
        })
        .collect()
}

/// Rows written as if by another end (`dev_mac`).
pub(in super::super) async fn from_the_mac(db: &DatabaseConnection, objects: &[&str]) {
    for object in objects {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_log_rows SET origin = 'dev_mac', \
             envelope = jsonb_set(envelope, '{origin}', '\"dev_mac\"') WHERE object = $1",
            [(*object).into()],
        ))
        .await
        .unwrap();
    }
}

pub(in super::super) async fn one(db: &DatabaseConnection, sql: &str) -> sea_orm::QueryResult {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        sql.to_string(),
    ))
    .await
    .unwrap()
    .unwrap()
}

/// A memory of the site's goes out with why it is kept, the lines it rests
/// on, when it happened and when it would come to mind, and comparing again
/// writes nothing; one another end wrote with them comes in with them, its
/// cues kept, and is not written back.
#[tokio::test]
async fn a_memory_goes_out_and_comes_in_with_what_it_carries() {
    let Some(schema) = site("her_log_carried").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, evidence, source, venue, \
         audience, concepts, valid_from, created_at, updated_at, happened, refs) VALUES \
         ('m1', {OWNER}, 'fact', '养了一只猫叫年糕', '上周养了一只猫 / 叫年糕', 'chat', \
          'private', '[{OWNER}]', '[]', now(), now(), now(), \
          '{{\"from\": \"2026-10\", \"about\": true}}', '[\"message:12\", \"message:5\"]'); \
         INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
         VALUES ('m1', '说起宠物时', now())"
    ))
    .await
    .unwrap();
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &personal, "memory:m1").await;
        assert_eq!(rows.len(), 1, "written once");
        let body = &rows[0].1;
        assert_eq!(body["evidence"], "上周养了一只猫 / 叫年糕");
        assert_eq!(body["refs"], json!(["message:12", "message:5"]));
        assert_eq!(body["happened"], json!({"from": "2026-10", "about": true}));
        assert_eq!(body["when"], json!(["说起宠物时"]));
        assert_eq!(
            myriad_persona_log::payloads::check("memory.write", body),
            Ok(true)
        );
    }

    // Written by another end with all of it.
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &root,
        &owner,
        &personal,
        None,
        "memory:m9",
        "memory.write",
        &json!({"at": 1, "kind": "fact", "text": "周五有考试", "source": "elsewhere",
            "when": ["说起周末时"], "evidence": "我周五考试", "refs": ["message:a7"],
            "happened": {"from": "2026-10-16"}}),
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    from_the_mac(db, &["memory:m9"]).await;
    take_in(db, &root, &owner).await.unwrap();
    let kept = one(
        db,
        "SELECT m.evidence, m.refs, m.happened, m.written_by, m.origin, c.cues \
         FROM agent_memories m JOIN agent_memory_cues c ON c.memory_id = m.id WHERE m.id = 'm9'",
    )
    .await;
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some("我周五考试".into())
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:a7"]))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-10-16"}))
    );
    assert_eq!(
        kept.try_get::<Option<String>>("", "written_by").unwrap(),
        Some("log@1".into())
    );
    assert_eq!(kept.try_get::<String>("", "origin").unwrap(), "dev_mac");
    assert_eq!(kept.try_get::<String>("", "cues").unwrap(), "说起周末时");
    // Taken in as it is: comparing writes none of it back.
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(written(db, &root, &personal, "memory:m9").await.len(), 1);
    schema.drop().await;
}

/// What another end wrote comes only after the site wrote the memory again,
/// or retired it: the site's newer row stands, but when that end would have
/// it come to mind is not lost with it. Put together with the site's once;
/// her log has both already, each in its end's own row, and every end puts
/// them together as the site does, so nothing is said for it.
#[tokio::test]
async fn cues_that_came_late_are_not_lost_under_the_sites_newer_row() {
    let Some(schema) = site("her_log_cues_late").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    let both = myriad_merope::cues::merge(&["说起宠物时".into()], &["聊到旅行时".into()]);
    for (id, then) in [
        ("late_again", "content = '养了一只橘猫', words_at = now()"),
        (
            "late_retired",
            "invalid_at = now(), invalid_reason = 'faded'",
        ),
    ] {
        let object = format!("memory:{id}");
        // That end's row, written first, comes only after the site's.
        let txn = db.begin().await.unwrap();
        store::write_row_on(
            &txn,
            &root,
            &owner,
            &personal,
            None,
            &object,
            "memory.write",
            &json!({"at": 1, "kind": "fact", "text": "养了一只猫", "when": ["聊到旅行时"]}),
            (Author::Owner, None),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        from_the_mac(db, &[&object]).await;
        hold(db, "dev_mac", false).await;
        db.execute_unprepared(&format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, created_at, updated_at) VALUES \
             ('{id}', {OWNER}, 'fact', '养了一只猫', 'chat', 'private', '[{OWNER}]', '[]', now(), \
              now(), now()); \
             INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
             VALUES ('{id}', '说起宠物时', now());"
        ))
        .await
        .unwrap();
        state::sync(db, &root, OWNER).await.unwrap();
        db.execute_unprepared(&format!(
            "UPDATE agent_memories SET {then}, updated_at = now() WHERE id = '{id}'"
        ))
        .await
        .unwrap();
        state::sync(db, &root, OWNER).await.unwrap();
        come(db).await;
        let rows = written(db, &root, &personal, &object).await;
        assert_eq!(rows[0].0.origin, "dev_mac");
        assert_ne!(rows.last().unwrap().0.origin, "dev_mac");

        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1, "{id}");
        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0, "{id}: once");
        let kept = one(
            db,
            &format!(
                "SELECT c.cues, m.content, m.invalid_at IS NOT NULL AS retired \
                 FROM agent_memories m JOIN agent_memory_cues c ON c.memory_id = m.id \
                 WHERE m.id = '{id}'"
            ),
        )
        .await;
        assert_eq!(
            kept.try_get::<String>("", "cues").unwrap(),
            both.join("\n"),
            "{id}"
        );
        // The site's own newer row stands in all else.
        assert_eq!(
            kept.try_get::<bool>("", "retired").unwrap(),
            id == "late_retired"
        );
        assert_eq!(
            kept.try_get::<String>("", "content").unwrap(),
            if id == "late_again" {
                "养了一只橘猫"
            } else {
                "养了一只猫"
            }
        );
        let said = async || {
            written(db, &root, &personal, &object)
                .await
                .iter()
                .filter(|(_, body)| body["when"] == json!(both))
                .count()
        };
        for _ in 0..2 {
            state::sync(db, &root, OWNER).await.unwrap();
            take_in(db, &root, &owner).await.unwrap();
            assert_eq!(said().await, 0, "{id}");
        }
    }
    schema.drop().await;
}

/// Another end wrote the memory again, and the site retired it before that
/// row came: the words are that end's, newer than the site's, and it stays
/// retired. The site's older words are not written over them.
#[tokio::test]
async fn words_that_came_late_stand_under_the_sites_newer_retiring() {
    let Some(schema) = site("her_log_words_late").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
         concepts, valid_from, created_at, updated_at) VALUES \
         ('m5', {OWNER}, 'fact', '养了一只猫', 'chat', 'private', '[{OWNER}]', '[]', now(), \
          now(), now())"
    ))
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    // That end's, after the site's words; not taken in yet.
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        &root,
        &owner,
        &personal,
        None,
        "memory:m5",
        "memory.write",
        &json!({"at": 2, "kind": "fact", "text": "养了两只猫", "when": ["聊到旅行时"]}),
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    db.execute_unprepared(
        "UPDATE agent_log_rows SET origin = 'dev_mac', \
         envelope = jsonb_set(envelope, '{origin}', '\"dev_mac\"') \
         WHERE object = 'memory:m5' AND hlc = \
           (SELECT MAX(hlc) FROM agent_log_rows WHERE object = 'memory:m5'); \
         UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'faded' WHERE id = 'm5'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    let kinds = async || {
        written(db, &root, &personal, "memory:m5")
            .await
            .iter()
            .map(|(row, _)| (row.kind.clone(), row.origin == "dev_mac"))
            .collect::<Vec<_>>()
    };
    let then = [
        ("memory.write".to_string(), false),
        ("memory.write".to_string(), true),
        ("memory.retire".to_string(), false),
    ];
    assert_eq!(kinds().await, then);

    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let kept = one(
        db,
        "SELECT m.content, m.invalid_at IS NOT NULL AS retired, c.cues \
         FROM agent_memories m JOIN agent_memory_cues c ON c.memory_id = m.id WHERE m.id = 'm5'",
    )
    .await;
    assert_eq!(kept.try_get::<String>("", "content").unwrap(), "养了两只猫");
    assert!(kept.try_get::<bool>("", "retired").unwrap());
    assert_eq!(kept.try_get::<String>("", "cues").unwrap(), "聊到旅行时");
    // Nothing is written back over them.
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(kinds().await, then);

    // One the site let go of, and said so, does not come back with words that
    // came late.
    db.execute_unprepared(
        "DELETE FROM agent_memories WHERE id = 'm5'; \
         UPDATE agent_her_state_rows SET took = NULL, digest = 'memory:m5' \
         WHERE object = 'memory:m5'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(kinds().await.len(), 4);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let here = one(db, "SELECT COUNT(*)::BIGINT AS n FROM agent_memories").await;
    assert_eq!(here.try_get::<i64>("", "n").unwrap(), 0);
    schema.drop().await;
}

/// `body` as `kind` of `object`, written now by the end `origin`: its
/// envelope as that end writes one, the clock's node its own too.
pub(in super::super) async fn by_another(
    db: &DatabaseConnection,
    root: &TestRoot,
    (object, origin): (&str, &str),
    kind: &str,
    body: Value,
) {
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    let txn = db.begin().await.unwrap();
    store::write_row_on(
        &txn,
        root,
        &owner,
        &personal,
        None,
        object,
        kind,
        &body,
        (Author::Owner, None),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_log_rows SET origin = $2::text, \
         hlc = regexp_replace(hlc, '[^-]+$', $2::text), \
         envelope = jsonb_set(jsonb_set(envelope, '{origin}', to_jsonb($2::text)), \
           '{hlc}', to_jsonb(regexp_replace(hlc, '[^-]+$', $2::text))) \
         WHERE object = $1 AND hlc = (SELECT MAX(hlc) FROM agent_log_rows WHERE object = $1)",
        [object.into(), origin.into()],
    ))
    .await
    .unwrap();
}

/// Retired there, put back in use here, and before her log is told that end's
/// words come: they are taken, and it stays in use, which her log is then
/// told once. The other way round too.
#[tokio::test]
async fn what_was_done_here_and_not_said_yet_is_not_lost_to_another_ends_row() {
    let Some(schema) = site("her_log_unsaid").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    for (id, retired_first) in [("back", true), ("gone", false)] {
        let object = format!("memory:{id}");
        db.execute_unprepared(&format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, created_at, updated_at, invalid_at, invalid_reason) VALUES \
             ('{id}', {OWNER}, 'fact', '养了一只猫', 'chat', 'private', '[{OWNER}]', '[]', now(), \
              now(), now(), {})",
            if retired_first {
                "now(), 'faded'"
            } else {
                "NULL, NULL"
            }
        ))
        .await
        .unwrap();
        state::sync(db, &root, OWNER).await.unwrap();
        let here = if retired_first {
            "invalid_at = NULL, invalid_reason = NULL"
        } else {
            "invalid_at = now(), invalid_reason = 'faded'"
        };
        db.execute_unprepared(&format!(
            "UPDATE agent_memories SET {here} WHERE id = '{id}'"
        ))
        .await
        .unwrap();
        by_another(
            db,
            &root,
            (&object, "dev_mac"),
            "memory.write",
            json!({"at": 2, "kind": "fact", "text": "养了两只猫"}),
        )
        .await;
        if retired_first {
            by_another(
                db,
                &root,
                (&object, "dev_mac"),
                "memory.retire",
                json!({"at": 3, "why": "faded"}),
            )
            .await;
        }
        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1, "{id}");
        let kept = async || {
            let row = one(
                db,
                &format!(
                    "SELECT content, invalid_at IS NULL AS used FROM agent_memories \
                     WHERE id = '{id}'"
                ),
            )
            .await;
            (
                row.try_get::<String>("", "content").unwrap(),
                row.try_get::<bool>("", "used").unwrap(),
            )
        };
        assert_eq!(kept().await, ("养了两只猫".to_string(), retired_first));
        let before = written(db, &root, &personal, &object).await.len();
        for _ in 0..2 {
            state::sync(db, &root, OWNER).await.unwrap();
            take_in(db, &root, &owner).await.unwrap();
        }
        let rows = written(db, &root, &personal, &object).await;
        assert_eq!(rows.len(), before + 1, "{id}: said once");
        assert_eq!(
            rows.last().unwrap().0.kind,
            if retired_first {
                "memory.restore"
            } else {
                "memory.retire"
            }
        );
        assert_eq!(kept().await, ("养了两只猫".to_string(), retired_first));
    }
    schema.drop().await;
}

/// What the end `origin` wrote is not here yet: its rows and their bodies,
/// or (`bodies`) the bodies alone, until [`come`].
pub(in super::super) async fn hold(db: &DatabaseConnection, origin: &str, bodies: bool) {
    db.execute_unprepared(&format!(
        "CREATE TABLE IF NOT EXISTS held_bodies AS SELECT * FROM agent_log_payloads WHERE false; \
         CREATE TABLE IF NOT EXISTS held_rows AS SELECT * FROM agent_log_rows WHERE false; \
         INSERT INTO held_bodies SELECT * FROM agent_log_payloads p WHERE p.row_id IN \
           (SELECT id FROM agent_log_rows WHERE origin = '{origin}'); \
         DELETE FROM agent_log_payloads WHERE row_id IN (SELECT row_id FROM held_bodies)"
    ))
    .await
    .unwrap();
    if !bodies {
        db.execute_unprepared(&format!(
            "INSERT INTO held_rows SELECT * FROM agent_log_rows WHERE origin = '{origin}'; \
             DELETE FROM agent_log_rows WHERE origin = '{origin}'"
        ))
        .await
        .unwrap();
    }
}

/// What [`hold`] held is here now.
pub(in super::super) async fn come(db: &DatabaseConnection) {
    db.execute_unprepared(
        "INSERT INTO agent_log_rows SELECT * FROM held_rows; DELETE FROM held_rows; \
         INSERT INTO agent_log_payloads SELECT * FROM held_bodies; DELETE FROM held_bodies",
    )
    .await
    .unwrap();
}

/// The site's `id` as a fact `text`, kept now, her log not told yet.
pub(in super::super) async fn kept_now(db: &DatabaseConnection, id: &str, text: &str) {
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
         concepts, valid_from, created_at, updated_at) VALUES \
         ('{id}', {OWNER}, 'fact', '{text}', 'chat', 'private', '[{OWNER}]', '[]', now(), now(), now())"
    ))
    .await
    .unwrap();
}

/// What the site has of `id`: its text, and whether it is in use.
pub(in super::super) async fn kept_as(db: &DatabaseConnection, id: &str) -> (String, bool) {
    let row = one(
        db,
        &format!(
            "SELECT content, invalid_at IS NULL AS used FROM agent_memories WHERE id = '{id}'"
        ),
    )
    .await;
    (
        row.try_get("", "content").unwrap(),
        row.try_get("", "used").unwrap(),
    )
}

/// Words changed here, and her log not told yet: a retiring that comes first
/// is taken and they stay; words written elsewhere after that take their
/// place, as they would in the log; and what is said then is said once.
#[tokio::test]
async fn words_changed_here_and_not_said_yet_are_not_lost_either() {
    let Some(schema) = site("her_log_unsaid_words").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    let edit = async |id: &str, text: &str, ago: i32| {
        db.execute_unprepared(&format!(
            "UPDATE agent_memories SET content = '{text}', \
             updated_at = now() - interval '{ago} seconds', \
             words_at = now() - interval '{ago} seconds' WHERE id = '{id}'"
        ))
        .await
        .unwrap();
    };
    for id in ["a", "b", "c"] {
        kept_now(db, id, "养了一只猫").await;
    }
    state::sync(db, &root, OWNER).await.unwrap();
    let mac = |text: &str| json!({"at": 2, "kind": "fact", "text": text});
    // Only retired there.
    edit("a", "养了三只猫", 0).await;
    by_another(
        db,
        &root,
        ("memory:a", "dev_mac"),
        "memory.retire",
        json!({"at": 3, "why": "faded"}),
    )
    .await;
    // Written there before it was changed here, and after.
    by_another(
        db,
        &root,
        ("memory:b", "dev_mac"),
        "memory.write",
        mac("养了两只猫"),
    )
    .await;
    edit("b", "养了三只猫", -1).await;
    edit("c", "养了三只猫", 60).await;
    by_another(
        db,
        &root,
        ("memory:c", "dev_mac"),
        "memory.write",
        mac("养了两只猫"),
    )
    .await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 3);
    let then = [
        ("a", ("养了三只猫".to_string(), false)),
        ("b", ("养了三只猫".to_string(), true)),
        ("c", ("养了两只猫".to_string(), true)),
    ];
    for (id, kept) in &then {
        assert_eq!(&kept_as(db, id).await, kept, "{id}");
    }
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    }
    for (id, kept) in &then {
        assert_eq!(&kept_as(db, id).await, kept, "{id}");
    }
    let kinds = async |id: &str| {
        written(db, &root, &personal, &format!("memory:{id}"))
            .await
            .iter()
            .map(|(row, _)| row.kind.clone())
            .collect::<Vec<_>>()
    };
    let (write, retire) = ("memory.write", "memory.retire");
    // Said retired already: its new words go without a retiring again.
    assert_eq!(kinds("a").await, [write, retire, write]);
    assert_eq!(kinds("b").await, [write, write, write]);
    assert_eq!(kinds("c").await, [write, write]);
    schema.drop().await;
}

/// Retired here before her log ever had it: it stays so. Deleted here and
/// her log not told yet: it does not come back.
#[tokio::test]
async fn what_went_here_before_her_log_knew_stays_gone() {
    let Some(schema) = site("her_log_unsaid_gone").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    kept_now(db, "gone", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    kept_now(db, "new", "养了一只猫").await;
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'faded' WHERE id = 'new'; \
         DELETE FROM agent_memories WHERE id = 'gone'",
    )
    .await
    .unwrap();
    for object in ["memory:new", "memory:gone"] {
        by_another(
            db,
            &root,
            (object, "dev_mac"),
            "memory.write",
            json!({"at": 2, "kind": "fact", "text": "养了两只猫"}),
        )
        .await;
    }
    take_in(db, &root, &owner).await.unwrap();
    assert_eq!(kept_as(db, "new").await, ("养了两只猫".to_string(), false));
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    }
    for object in ["memory:new", "memory:gone"] {
        let rows = written(db, &root, &owner.personal(), object).await;
        assert_eq!(rows.last().unwrap().0.kind, "memory.retire", "{object}");
    }
    let here = one(
        db,
        "SELECT COUNT(*)::BIGINT AS n FROM agent_memories WHERE id = 'gone'",
    )
    .await;
    assert_eq!(here.try_get::<i64>("", "n").unwrap(), 0);
    schema.drop().await;
}

/// A row may be here before its body. What else the site has of the memory
/// goes out beside the words it has, said to be as old as they are, so the
/// ones still to come stand over them when they do; a retiring counts before
/// it says why.
#[tokio::test]
async fn what_is_still_to_come_stands_when_it_comes() {
    let Some(schema) = site("her_log_bodies_late").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    kept_now(db, "late", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = async || written(db, &root, &personal, "memory:late").await.len();

    by_another(
        db,
        &root,
        ("memory:late", "dev_mac"),
        "memory.write",
        json!({"at": 2, "kind": "fact", "text": "养了两只猫"}),
    )
    .await;
    hold(db, "dev_mac", true).await;
    // What the fill of old rows does.
    db.execute_unprepared("UPDATE agent_memories SET refs = '[\"message:1\"]' WHERE id = 'late'")
        .await
        .unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    state::sync(db, &root, OWNER).await.unwrap();
    come(db).await;
    let said = written(db, &root, &personal, "memory:late").await;
    assert_eq!(said.len(), 3);
    assert_eq!(said[2].1["text"], "养了一只猫");
    assert_eq!(said[2].1["wordsAt"], said[0].1["wordsAt"], "no newer");
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "late").await, ("养了两只猫".to_string(), true));
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(rows().await, 3, "nothing written back");
    assert_eq!(said[2].1["refs"], json!(["message:1"]));

    by_another(
        db,
        &root,
        ("memory:late", "dev_mac"),
        "memory.retire",
        json!({"at": 3, "why": "faded"}),
    )
    .await;
    hold(db, "dev_mac", true).await;
    // Only the retiring's: the words came before.
    db.execute_unprepared(
        "INSERT INTO agent_log_payloads SELECT * FROM held_bodies WHERE row_id IN \
           (SELECT id FROM agent_log_rows WHERE kind = 'memory.write'); \
         DELETE FROM held_bodies WHERE row_id IN \
           (SELECT id FROM agent_log_rows WHERE kind = 'memory.write')",
    )
    .await
    .unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "late").await, ("养了两只猫".to_string(), false));
    state::sync(db, &root, OWNER).await.unwrap();
    come(db).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    assert_eq!(kept_as(db, "late").await, ("养了两只猫".to_string(), false));
    state::sync(db, &root, OWNER).await.unwrap();
    let said: Vec<String> = written(db, &root, &personal, "memory:late")
        .await
        .into_iter()
        .map(|(row, body)| format!("{} {} {body}", row.kind, row.origin))
        .collect();
    assert_eq!(said.len(), 4, "{said:#?}");
    schema.drop().await;
}

/// Words whose body never comes (held back for good where they were written)
/// keep neither a later retiring out, nor what the site does of it.
#[tokio::test]
async fn words_that_never_come_keep_nothing_else_out() {
    let Some(schema) = site("her_log_bodies_never").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    kept_now(db, "never", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    let object = ("memory:never", "dev_mac");
    let words = json!({"at": 2, "kind": "fact", "text": "养了两只猫"});
    by_another(db, &root, object, "memory.write", words).await;
    db.execute_unprepared(
        "DELETE FROM agent_log_payloads WHERE row_id IN \
         (SELECT id FROM agent_log_rows WHERE origin = 'dev_mac')",
    )
    .await
    .unwrap();
    let retire = json!({"at": 3, "why": "faded"});
    by_another(db, &root, object, "memory.retire", retire).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0, "once");
    let here = kept_as(db, "never").await;
    assert_eq!(here, ("养了一只猫".to_string(), false));
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:never").await;
    assert_eq!(rows.len(), 3, "nothing said over them");
    // Put back in use here: said, its words not.
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NULL, invalid_reason = NULL WHERE id = 'never'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let rows = written(db, &root, &owner.personal(), "memory:never").await;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3].0.kind, "memory.restore");
    schema.drop().await;
}

/// What an earlier version took in: their newest row kept, a retiring, while
/// a third end's words written before it came only after. Those are newer than
/// what is here, and are taken.
#[tokio::test]
async fn words_that_came_late_before_an_earlier_version_are_taken() {
    let Some(schema) = site("her_log_bare_mark").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words = |text: &str| json!({"at": 1, "kind": "fact", "text": text});
    let mac = ("memory:m7", "dev_mac");
    by_another(db, &root, mac, "memory.write", words("养了一只猫")).await;
    let third = ("memory:m7", "dev_old");
    by_another(db, &root, third, "memory.write", words("养了两只猫")).await;
    let retire = json!({"at": 3, "why": "faded"});
    by_another(db, &root, mac, "memory.retire", retire).await;
    hold(db, "dev_old", false).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "m7").await, ("养了一只猫".to_string(), false));
    come(db).await;
    db.execute_unprepared(
        "UPDATE agent_her_state_rows SET took = (SELECT id FROM agent_log_rows \
           WHERE object = 'memory:m7' ORDER BY hlc DESC LIMIT 1) WHERE object = 'memory:m7'",
    )
    .await
    .unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "m7").await, ("养了两只猫".to_string(), false));
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let rows = written(db, &root, &owner.personal(), "memory:m7").await;
    assert_eq!(rows.len(), 3, "nothing written back");

    // Deleted here and said, and written again there while retired: it does
    // not come back as a retired one.
    db.execute_unprepared(
        "DELETE FROM agent_memories WHERE id = 'm7'; \
         UPDATE agent_her_state_rows SET digest = replace(digest, 'retired:', 'memory:')",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    by_another(db, &root, mac, "memory.write", words("养了三只猫")).await;
    let retire = json!({"at": 4, "why": "faded"});
    by_another(db, &root, mac, "memory.retire", retire).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let here = one(db, "SELECT COUNT(*)::BIGINT AS n FROM agent_memories").await;
    assert_eq!(here.try_get::<i64>("", "n").unwrap(), 0);
    schema.drop().await;
}

/// A write taken in and then forgotten on its own: what it said goes from
/// here, and is not written to her log again as the site's.
#[tokio::test]
async fn words_forgotten_since_are_not_taken_for_the_sites_own() {
    let Some(schema) = site("her_log_words_forgotten").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words = |text: &str| json!({"at": 1, "kind": "fact", "text": text});
    let mac = ("memory:m8", "dev_mac");
    by_another(db, &root, mac, "memory.write", words("养了一只猫")).await;
    by_another(db, &root, mac, "memory.write", words("养了两只猫")).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    forget_newest(db, "memory:m8", "memory.write").await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "m8").await, ("养了一只猫".to_string(), true));
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:m8").await;
    assert_eq!(rows.len(), 2);
    schema.drop().await;
}

/// Makes the newest row of `object` a stub, as a forget of that row alone does.
pub(in super::super) async fn forget_newest(db: &DatabaseConnection, object: &str, kind: &str) {
    db.execute_unprepared(&format!(
        "DELETE FROM agent_log_payloads WHERE row_id = (SELECT id FROM agent_log_rows \
           WHERE object = '{object}' AND envelope->>'kind' = '{kind}' ORDER BY hlc DESC LIMIT 1); \
         UPDATE agent_log_rows SET forgotten = true, \
           envelope = jsonb_set(envelope - 'payload', '{{forgotten}}', 'true') \
         WHERE id = (SELECT id FROM agent_log_rows WHERE object = '{object}' \
                     AND envelope->>'kind' = '{kind}' ORDER BY hlc DESC LIMIT 1)"
    ))
    .await
    .unwrap();
}

/// Another end's words, the only ones of theirs, are forgotten on their own:
/// the site goes back to its own, and with none left it says no more than
/// whether the memory is in use.
#[tokio::test]
async fn forgotten_words_are_not_written_to_her_log_again() {
    let Some(schema) = site("her_log_words_not_again").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words = |text: &str| json!({"at": 1, "kind": "fact", "text": text});
    let cue = "UPDATE agent_memories SET concepts = '[{\"name\": \"猫\", \"aliases\": []}]'";

    kept_now(db, "m9", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    let mac = ("memory:m9", "dev_mac");
    let more = json!({"at": 1, "kind": "fact", "text": "养了两只猫", "when": ["路过猫咖"],
        "refs": ["message:1"]});
    by_another(db, &root, mac, "memory.write", more).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    forget_newest(db, "memory:m9", "memory.write").await;
    // Before it is taken in, what changed here of it stays.
    db.execute_unprepared(cue).await.unwrap();
    let synced = state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:m9").await;
    assert_eq!(rows.len(), 2);
    // What her log has stands over what is here: taken in as soon as the
    // comparison is kept (`lookAgain`), and once.
    assert_eq!(synced.memories.to_look_at, 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0, "once");
    assert_eq!(kept_as(db, "m9").await, ("养了一只猫".to_string(), true));
    let here = memories(db, &owner).await.unwrap().pop().unwrap();
    assert!(
        here.local.when.is_empty() && here.local.refs.is_empty(),
        "nor what came with them"
    );
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:m9").await;
    assert_eq!(rows.len(), 2);
    // The site's own words forgotten on their own: changed here after that is
    // taken in, it is said again.
    db.execute_unprepared(
        "UPDATE agent_memories SET content = '养了三只猫', updated_at = now(), words_at = now() \
         WHERE id = 'm9'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        written(db, &root, &owner.personal(), "memory:m9")
            .await
            .len(),
        3
    );
    forget_newest(db, "memory:m9", "memory.write").await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    assert_eq!(kept_as(db, "m9").await, ("养了一只猫".to_string(), true));
    db.execute_unprepared(
        "UPDATE agent_memories SET content = '养了四只猫', updated_at = now(), words_at = now() \
         WHERE id = 'm9'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        written(db, &root, &owner.personal(), "memory:m9")
            .await
            .len(),
        4
    );

    // Theirs alone, and only a retiring of theirs left.
    let mac = ("memory:m10", "dev_mac");
    by_another(db, &root, mac, "memory.write", words("学了钢琴")).await;
    let retire = json!({"at": 3, "why": "faded"});
    by_another(db, &root, mac, "memory.retire", retire).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    forget_newest(db, "memory:m10", "memory.write").await;
    db.execute_unprepared(cue).await.unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let rows = written(db, &root, &owner.personal(), "memory:m10").await;
    assert_eq!(rows.len(), 2, "its words are not said again");
    schema.drop().await;
}

/// A memory her log has only another end's words of, which have not come,
/// retired here before the two were ever compared: that is said, with the
/// words the site has, and those stand over the older ones when they come.
#[tokio::test]
async fn a_retiring_goes_out_with_its_words_though_others_never_came() {
    let Some(schema) = site("her_log_retired_beside").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words = json!({"at": 1, "kind": "fact", "text": "养了两只猫"});
    by_another(db, &root, ("memory:m12", "dev_mac"), "memory.write", words).await;
    hold(db, "dev_mac", true).await;
    kept_now(db, "m12", "养了一只猫").await;
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'faded' WHERE id = 'm12'",
    )
    .await
    .unwrap();
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &owner.personal(), "memory:m12").await;
        let kinds: Vec<&str> = rows.iter().map(|(row, _)| row.kind.as_str()).collect();
        assert_eq!(kinds, ["memory.write", "memory.write", "memory.retire"]);
    }
    // Put back in use before they come: that is said, and no more.
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NULL, invalid_reason = NULL, updated_at = now() \
         WHERE id = 'm12'",
    )
    .await
    .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:m12").await;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3].0.kind, "memory.restore");
    come(db).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    assert_eq!(kept_as(db, "m12").await, ("养了一只猫".to_string(), true));
    schema.drop().await;
}

/// Words taken in by an earlier version, changed here and then retired, neither
/// said yet: both stand.
#[tokio::test]
async fn words_changed_and_then_retired_before_the_upgrade_stand() {
    let Some(schema) = site("her_log_changed_retired").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words = json!({"at": 1, "kind": "fact", "text": "养了两只猫"});
    by_another(db, &root, ("memory:m13", "dev_mac"), "memory.write", words).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    db.execute_unprepared(
        "UPDATE agent_her_state_rows SET took = (SELECT id FROM agent_log_rows \
           WHERE object = 'memory:m13') WHERE object = 'memory:m13'; \
         UPDATE agent_memories SET content = '养了三只猫', invalid_at = now(), \
           invalid_reason = 'faded', updated_at = now() + interval '1 second', words_at = NULL \
         WHERE id = 'm13'",
    )
    .await
    .unwrap();
    take_in(db, &root, &owner).await.unwrap();
    assert_eq!(kept_as(db, "m13").await, ("养了三只猫".to_string(), false));
    state::sync(db, &root, OWNER).await.unwrap();
    let rows = written(db, &root, &owner.personal(), "memory:m13").await;
    let kinds: Vec<&str> = rows.iter().map(|(row, _)| row.kind.as_str()).collect();
    assert_eq!(kinds, ["memory.write", "memory.write", "memory.retire"]);
    assert_eq!(rows[1].1["text"], json!("养了三只猫"));
    schema.drop().await;
}

/// A memory deleted here and written again there: the ones deleted do not come
/// back while those words have not come, nor do those when they do. A write
/// does not put a memory back in use; a restore does.
#[tokio::test]
async fn a_memory_deleted_here_is_not_back_by_being_written_again_there() {
    let Some(schema) = site("her_log_deleted_not_back").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    kept_now(db, "gone", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    db.execute_unprepared("DELETE FROM agent_memories WHERE id = 'gone'")
        .await
        .unwrap();
    state::sync(db, &root, OWNER).await.unwrap();
    let words = json!({"at": 2, "kind": "fact", "text": "养了两只猫"});
    by_another(db, &root, ("memory:gone", "dev_mac"), "memory.write", words).await;
    hold(db, "dev_mac", true).await;
    for _ in 0..2 {
        assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
        let here = one(db, "SELECT COUNT(*)::BIGINT AS n FROM agent_memories").await;
        assert_eq!(here.try_get::<i64>("", "n").unwrap(), 0);
    }
    come(db).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let here = one(db, "SELECT COUNT(*)::BIGINT AS n FROM agent_memories").await;
    assert_eq!(here.try_get::<i64>("", "n").unwrap(), 0);
    let mac = ("memory:gone", "dev_mac");
    by_another(db, &root, mac, "memory.restore", json!({"at": 3})).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "gone").await, ("养了两只猫".to_string(), true));
    schema.drop().await;
}

/// The cues of a third end's late write are put together though another
/// end's newest words never come.
#[tokio::test]
async fn late_cues_are_taken_while_other_words_are_still_to_come() {
    let Some(schema) = site("her_log_cues_beside_missing").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let words =
        |text: &str, when: &str| json!({"at": 1, "kind": "fact", "text": text, "when": [when]});
    let third = ("memory:m11", "dev_old");
    by_another(
        db,
        &root,
        third,
        "memory.write",
        words("养了猫", "看到猫粮"),
    )
    .await;
    let win = ("memory:m11", "dev_win");
    by_another(
        db,
        &root,
        win,
        "memory.write",
        words("养了一只猫", "说起宠物"),
    )
    .await;
    let mac = ("memory:m11", "dev_mac");
    by_another(
        db,
        &root,
        mac,
        "memory.write",
        words("养了两只猫", "路过猫咖"),
    )
    .await;
    db.execute_unprepared(
        "DELETE FROM agent_log_payloads WHERE row_id IN \
         (SELECT id FROM agent_log_rows WHERE origin = 'dev_mac')",
    )
    .await
    .unwrap();
    hold(db, "dev_old", false).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    come(db).await;
    take_in(db, &root, &owner).await.unwrap();
    assert_eq!(kept_as(db, "m11").await, ("养了一只猫".to_string(), true));
    let memory = memories(db, &owner).await.unwrap().pop().unwrap();
    let mut when = memory.local.when.clone();
    when.sort();
    let mut both = vec!["看到猫粮".to_string(), "说起宠物".to_string()];
    both.sort();
    assert_eq!(when, both);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    schema.drop().await;
}

/// Her log is told of a retiring here while what another end wrote waits to
/// be taken in: what was read before that is read again, and it stays
/// retired.
#[tokio::test]
async fn what_her_log_is_told_meanwhile_is_not_undone() {
    let Some(schema) = site("her_log_meanwhile").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    kept_now(db, "m", "养了一只猫").await;
    state::sync(db, &root, OWNER).await.unwrap();
    by_another(
        db,
        &root,
        ("memory:m", "dev_mac"),
        "memory.write",
        json!({"at": 2, "kind": "fact", "text": "养了两只猫"}),
    )
    .await;

    // A comparison under way, as `state::sync` writes one.
    let txn = db.begin().await.unwrap();
    state::one_at_a_time(&txn, OWNER).await.unwrap();
    let words = state::held(&txn, OWNER, "memory:m")
        .await
        .unwrap()
        .0
        .unwrap();
    let taking = tokio::spawn({
        let (db, owner) = (db.clone(), super::super::owner(db, OWNER).await.unwrap());
        async move { take_in(&db, &TestRoot([9; 32]), &owner).await.unwrap() }
    });
    let waiting = "SELECT COUNT(*)::BIGINT AS n FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
                   WHERE l.locktype = 'advisory' AND NOT l.granted AND a.datname = current_database() \
                     AND a.query LIKE '%myriad-her-records:%'";
    for _ in 0..500 {
        if one(db, waiting).await.try_get::<i64>("", "n").unwrap() > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    txn.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'faded' WHERE id = 'm'",
    )
    .await
    .unwrap();
    store::write_row_on(
        &txn,
        &root,
        &owner,
        &personal,
        None,
        "memory:m",
        "memory.retire",
        &json!({"at": 3, "why": "faded"}),
        (Author::Owner, None),
    )
    .await
    .unwrap();
    state::keep(
        &txn,
        OWNER,
        "memory:m",
        &words.replace("memory:", "retired:"),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    assert_eq!(taking.await.unwrap(), 1);
    assert_eq!(kept_as(db, "m").await, ("养了两只猫".to_string(), false));
    let before = written(db, &root, &personal, "memory:m").await.len();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        written(db, &root, &personal, "memory:m").await.len(),
        before
    );
    assert_eq!(kept_as(db, "m").await, ("养了两只猫".to_string(), false));
    schema.drop().await;
}

/// A third end's row older than the one taken in comes only after it: its
/// words are older and stay out, when it would have the memory come to mind
/// is put together with the rest, once. So is what a memory taken in before
/// the site kept which rows it had was never put together with, its words
/// here as they are.
#[tokio::test]
async fn a_third_ends_older_row_that_came_late_is_put_together_too() {
    let Some(schema) = site("her_log_third_late").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    let object = "memory:m6";
    let said =
        |text: &str, when: &str| json!({"at": 1, "kind": "fact", "text": text, "when": [when]});
    by_another(
        db,
        &root,
        (object, "dev_old"),
        "memory.write",
        said("养了一只猫", "聊到旅行时"),
    )
    .await;
    by_another(
        db,
        &root,
        (object, "dev_mac"),
        "memory.write",
        said("养了两只猫", "说起宠物时"),
    )
    .await;
    // The older one is not here yet.
    hold(db, "dev_old", false).await;
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0);
    let here = async || {
        let row = one(
            db,
            "SELECT m.content, c.cues FROM agent_memories m \
             JOIN agent_memory_cues c ON c.memory_id = m.id WHERE m.id = 'm6'",
        )
        .await;
        (
            row.try_get::<String>("", "content").unwrap(),
            row.try_get::<String>("", "cues").unwrap(),
        )
    };
    assert_eq!(here().await, ("养了两只猫".into(), "说起宠物时".into()));
    come(db).await;
    let both = myriad_merope::cues::merge(&["说起宠物时".into()], &["聊到旅行时".into()]);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0, "once");
    assert_eq!(here().await, ("养了两只猫".into(), both.join("\n")));
    let before = written(db, &root, &personal, object).await.len();
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        take_in(db, &root, &owner).await.unwrap();
    }
    assert_eq!(
        written(db, &root, &personal, object).await.len(),
        before,
        "her log has both"
    );

    // As one taken in before: only that end's newest row kept, its cues never
    // put together, and something here her log does not have yet.
    db.execute_unprepared(
        "DELETE FROM agent_log_rows WHERE origin = 'site'; \
         UPDATE agent_her_state_rows SET took = (SELECT id FROM agent_log_rows \
           WHERE object = 'memory:m6' AND origin = 'dev_mac') WHERE object = 'memory:m6'; \
         UPDATE agent_memory_cues SET cues = '说起宠物时' WHERE memory_id = 'm6'; \
         UPDATE agent_memories SET content = '养了三只猫', words_at = NULL WHERE id = 'm6'",
    )
    .await
    .unwrap();
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 1);
    assert_eq!(take_in(db, &root, &owner).await.unwrap(), 0, "once");
    assert_eq!(here().await, ("养了三只猫".into(), both.join("\n")));
    schema.drop().await;
}

/// A memory both ends have cues for, each its own: neither's stand over the
/// other's. The site keeps both, writes them to her log once so the other end
/// has them too, and taking in what that end then says changes nothing. The
/// path that wrote it here first stays named, and its vector, of the memory
/// as it read before, goes.
#[tokio::test]
async fn two_ends_cues_are_put_together_and_said_once() {
    let Some(schema) = site("her_log_cues_merged").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
         concepts, valid_from, created_at, updated_at, written_by) VALUES \
         ('m4', {OWNER}, 'fact', '养了一只猫', 'chat', 'private', '[{OWNER}]', '[]', now(), \
          now(), now(), 'remember@1'); \
         INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
         VALUES ('m4', '说起宠物时', now()); \
         INSERT INTO agent_memory_embeddings (memory_id, model, digest, vector, created_at) \
         VALUES ('m4', 'a-model', 'd', '\\x00000000', now())"
    ))
    .await
    .unwrap();
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(written(db, &root, &personal, "memory:m4").await.len(), 1);

    let said = async |when: &Value| {
        let txn = db.begin().await.unwrap();
        store::write_row_on(
            &txn,
            &root,
            &owner,
            &personal,
            None,
            "memory:m4",
            "memory.write",
            &json!({"at": 2, "kind": "fact", "text": "养了一只猫", "when": when}),
            (Author::Owner, None),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        from_the_mac(db, &["memory:m4"]).await;
        take_in(db, &root, &owner).await.unwrap();
    };
    let here = async || {
        one(
            db,
            "SELECT m.written_by, c.cues, (SELECT COUNT(*) FROM agent_memory_embeddings e \
             WHERE e.memory_id = m.id)::BIGINT AS vectors \
             FROM agent_memories m JOIN agent_memory_cues c ON c.memory_id = m.id \
             WHERE m.id = 'm4'",
        )
        .await
    };
    said(&json!(["聊到旅行时"])).await;
    let both = myriad_merope::cues::merge(&["说起宠物时".into()], &["聊到旅行时".into()]);
    assert_eq!(both.len(), 2);
    let kept = here().await;
    assert_eq!(kept.try_get::<String>("", "cues").unwrap(), both.join("\n"));
    assert_eq!(
        kept.try_get::<Option<String>>("", "written_by").unwrap(),
        Some("remember@1".into())
    );
    assert_eq!(kept.try_get::<i64>("", "vectors").unwrap(), 0);

    // Said to the log once, whole.
    let before = written(db, &root, &personal, "memory:m4").await.len();
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &personal, "memory:m4").await;
        assert_eq!(rows.len(), before + 1);
        assert!(rows.iter().any(|(_, body)| body["when"] == json!(both)));
    }
    // That end, having put them together too, says the same: nothing more.
    let before = written(db, &root, &personal, "memory:m4").await.len();
    said(&json!(both)).await;
    state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(
        here().await.try_get::<String>("", "cues").unwrap(),
        both.join("\n")
    );
    assert_eq!(
        written(db, &root, &personal, "memory:m4").await.len(),
        before + 1
    );
    schema.drop().await;
}

/// Evidence the core would not let leave (a local path in the middle of
/// it): the memory still goes out, without it, and comparing again writes
/// nothing; the site keeps its evidence.
#[tokio::test]
async fn a_memory_whose_evidence_may_not_leave_goes_without_it() {
    let Some(schema) = site("her_log_evidence_stays").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    let evidence = r#"{"about": "照片", "quote": "放在 /Users/x/y 里了"}"#;
    assert!(!myriad_nodes::evidence::may_leave(evidence));
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, evidence, source, venue, \
             audience, concepts, valid_from, created_at, updated_at) VALUES \
             ('m2', {OWNER}, 'fact', '照片放在电脑里', $1, 'chat', 'private', '[{OWNER}]', \
              '[]', now(), now(), now())"
        ),
        [evidence.into()],
    ))
    .await
    .unwrap();
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &personal, "memory:m2").await;
        assert_eq!(rows.len(), 1, "written once");
        let body = &rows[0].1;
        assert_eq!(body["text"], "照片放在电脑里");
        assert!(body.get("evidence").is_none(), "{body}");
        assert_eq!(
            myriad_persona_log::payloads::check("memory.write", body),
            Ok(true)
        );
    }
    let kept = one(db, "SELECT evidence FROM agent_memories WHERE id = 'm2'").await;
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some(evidence.into())
    );
    schema.drop().await;
}

/// Another end's version of a memory the site has with why it is kept,
/// what it rests on and when it happened: one saying none of them changes
/// its words and leaves those; one saying them puts them in their place.
#[tokio::test]
async fn what_another_end_did_not_say_stays_as_the_site_has_it() {
    let Some(schema) = site("her_log_carried_kept").await else {
        return;
    };
    let db = &schema.db;
    let root = TestRoot([9; 32]);
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, evidence, source, venue, \
         audience, concepts, valid_from, created_at, updated_at, happened, refs) VALUES \
         ('m3', {OWNER}, 'fact', '周五有考试', '我周五考试', 'chat', 'private', '[{OWNER}]', \
          '[]', now(), now(), now(), '{{\"from\": \"2026-10\"}}', '[\"message:12\"]')"
    ))
    .await
    .unwrap();
    let owner = super::super::owner(db, OWNER).await.unwrap();
    let personal = owner.personal();
    state::sync(db, &root, OWNER).await.unwrap();
    let from_the_mac_with = async |body: Value| {
        let txn = db.begin().await.unwrap();
        store::write_row_on(
            &txn,
            &root,
            &owner,
            &personal,
            None,
            "memory:m3",
            "memory.write",
            &body,
            (Author::Owner, None),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        from_the_mac(db, &["memory:m3"]).await;
        take_in(db, &root, &owner).await.unwrap();
        one(
            db,
            "SELECT content, evidence, refs, happened FROM agent_memories WHERE id = 'm3'",
        )
        .await
    };
    let kept = from_the_mac_with(json!({"at": 2, "kind": "fact", "text": "周五考数学"})).await;
    assert_eq!(kept.try_get::<String>("", "content").unwrap(), "周五考数学");
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some("我周五考试".into())
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:12"]))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-10"}))
    );
    // Her log has them already, in an older write: nothing is said again.
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &personal, "memory:m3").await;
        let body = &rows[0].1;
        assert_eq!(body["evidence"], json!("我周五考试"));
        assert_eq!(body["refs"], json!(["message:12"]));
        assert_eq!(body["happened"], json!({"from": "2026-10"}));
        assert_eq!(rows.len(), 2);
    }

    let kept = from_the_mac_with(json!({"at": 3, "kind": "fact", "text": "周五考数学",
        "evidence": "数学在周五", "refs": ["message:a9"], "happened": {"from": "2026-10-16"}}))
    .await;
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some("数学在周五".into())
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:a9"]))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-10-16"}))
    );
    schema.drop().await;
}
