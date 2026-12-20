//! What a memory carries beside its words goes out in her log and comes
//! back as it went (ABI 8: `evidence`, `refs`, `happened`, with `when`; a
//! database of its own, skipped without `MYRIAD_MEDIA_TEST_DATABASE_URL`).
//! Every word here is made up.

use myriad_persona_log::{Row, row::Author};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};

use super::super::keys::test_root::TestRoot;
use super::super::{state, store};
use super::{TransactionTrait, take_in};

pub(in super::super) const OWNER: i32 = 41;
const PARTNER: &str = "partner_019b76daa80000112233445566778899";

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

async fn one(db: &DatabaseConnection, sql: &str) -> sea_orm::QueryResult {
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
/// it come to mind is not lost with it. Put together with the site's once,
/// and said to her log, so both ends come to the same.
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
        ("late_again", "content = '养了一只橘猫'"),
        (
            "late_retired",
            "invalid_at = now(), invalid_reason = 'faded'",
        ),
    ] {
        let object = format!("memory:{id}");
        // That end's row, written first and not here yet as far as this
        // comparison knows: the site has the memory and no digest of it.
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
            assert_eq!(said().await, 1, "{id}");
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
    // Her log's newest words have none of them: the site says them once.
    for _ in 0..2 {
        state::sync(db, &root, OWNER).await.unwrap();
        let rows = written(db, &root, &personal, "memory:m3").await;
        let (last, body) = rows.last().unwrap();
        assert_ne!(last.origin, "dev_mac");
        assert_eq!(body["evidence"], json!("我周五考试"));
        assert_eq!(body["refs"], json!(["message:12"]));
        assert_eq!(body["happened"], json!({"from": "2026-10"}));
        assert_eq!(rows.len(), 3);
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
