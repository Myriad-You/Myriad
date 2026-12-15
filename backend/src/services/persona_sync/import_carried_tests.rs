//! What a memory carries beside its words, and what stays on her mind, go
//! with her in a `myriad.her` file of format 4 and come back as they went
//! (isolated schemas on a real database; skipped without one). Every word
//! here is made up.

use super::*;
use sea_orm::ConnectionTrait;

const OWNER: i32 = 41;

async fn one(db: &DatabaseConnection, sql: &str) -> sea_orm::QueryResult {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        sql.to_string(),
    ))
    .await
    .unwrap()
    .unwrap()
}

/// A site with her: a memory of the owner's with when it would come to
/// mind, when it happened and the lines it rests on, one of hers with
/// none, and something on her mind about the owner.
async fn seed(db: &DatabaseConnection) {
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES ({OWNER}, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, personality, zone, visual_profile, updated_at) \
         VALUES ('site', 'Merope', '安静', 'Asia/Tokyo', \
         '{{\"activeOutfitId\":\"default\",\"wardrobe\":[{{\"id\":\"default\",\"clothingStyle\":\"everyday\",\"outfit\":{{}}}}]}}'::jsonb, \
         '2026-10-09T00:00:00Z'); \
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, venue, \
           audience, concepts, valid_from, created_at, updated_at, happened, refs, written_by) VALUES \
           ('m_owner', {OWNER}, 'fact', '养了一只猫叫年糕', '上周养了一只猫 / 叫年糕', 'user', 'chat', \
            'private', '[{OWNER}]', '[]', '2026-10-02Z', '2026-10-02Z', '2026-10-02Z', \
            '{{\"from\": \"2026-09\", \"to\": \"2026-10\"}}', '[\"message:12\", \"message:5\"]', \
            'remember@1'), \
           ('own_plain', NULL, 'knowledge', '河边的风很大', NULL, 'agent', 'own', 'own', '[]', '[]', \
            '2026-10-03Z', '2026-10-03Z', '2026-10-03Z', NULL, NULL, NULL); \
         INSERT INTO agent_memory_cues (memory_id, cues, created_at) VALUES \
           ('m_owner', E'说起宠物时\\n有人问周末做什么时', '2026-10-02Z'); \
         INSERT INTO runtime_registry (namespace, record_id, payload, expires_at, updated_at) VALUES \
           ('merope_on_mind', 'now', '{{\"what\": \"他说的那家店\", \"soFar\": \"也许是巷子里那家\", \
            \"about\": {OWNER}, \"from\": \"talk\", \"since\": \"2026-12-01T10:00:00Z\", \
            \"thoughtAt\": \"2026-12-01T11:00:00Z\", \"steps\": 1}}', 9999999999, '2026-12-01Z')"
    ))
    .await
    .unwrap();
}

/// Exported, the file is of format 4 and holds the memory's `when`,
/// `happened` and `refs` and what is on her mind as the owner's; brought
/// into an empty site, each lands where the site keeps it, written by the
/// import; exported again from there, the same entities come out.
#[tokio::test]
async fn what_a_memory_carries_and_what_is_on_her_mind_come_back_from_a_file() {
    let Some(source) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    seed(&source.db).await;
    let file = super::super::export::export(&source.db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    let opened = archive::open("雨天的伞", &file.bytes, false).unwrap();
    source.close().await;
    assert_eq!(opened.header.format_version, 4);
    let sent: Vec<&EntityVersion> = opened
        .envelopes
        .iter()
        .inspect(|page| assert_eq!(page.format_version, 4))
        .flat_map(|page| &page.entities)
        .collect();
    let of = |kind: Kind, id: &str| {
        sent.iter()
            .find(|entity| entity.kind == kind && entity.id == id)
            .map(|entity| (*entity).clone())
            .unwrap_or_else(|| panic!("{kind} {id}"))
    };
    let memory = of(Kind::Memory, "m_owner");
    assert_eq!(
        memory.body["when"],
        json!(["说起宠物时", "有人问周末做什么时"])
    );
    assert_eq!(
        memory.body["happened"],
        json!({"from": "2026-09", "to": "2026-10"})
    );
    assert_eq!(memory.body["refs"], json!(["message:12", "message:5"]));
    // One with none of them is written without them.
    let plain = of(Kind::Memory, "own_plain");
    for field in ["when", "happened", "refs"] {
        assert!(plain.body.get(field).is_none(), "{field}");
    }
    let mind = of(Kind::OnMind, "owner");
    assert_eq!(mind.state, State::Live);
    assert_eq!(mind.body["about"], "owner");
    assert_eq!(mind.body["what"], "他说的那家店");
    assert_eq!(mind.body["soFar"], "也许是巷子里那家");
    assert_eq!(mind.body["steps"], 1);

    let Some(target) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &target.db;
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES ({OWNER}, 'owner', true, true)"
    ))
    .await
    .unwrap();
    let session = begin_file(db, OWNER, file.bytes.len() as u64)
        .await
        .unwrap();
    take_piece(db, &session.id, 0, file.bytes.clone())
        .await
        .unwrap();
    let landed = open_file(db, OWNER, &session.id, "雨天的伞".into(), false)
        .await
        .unwrap();
    assert_eq!(landed.counts.get("memory"), Some(&2));
    assert_eq!(landed.counts.get("on_mind"), Some(&1));
    let kept = one(
        db,
        "SELECT m.happened, m.refs, m.written_by, c.cues FROM agent_memories m \
         JOIN agent_memory_cues c ON c.memory_id = m.id WHERE m.id = 'm_owner'",
    )
    .await;
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-09", "to": "2026-10"}))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:12", "message:5"]))
    );
    assert_eq!(
        kept.try_get::<Option<String>>("", "written_by").unwrap(),
        Some("import@1".into())
    );
    assert_eq!(
        kept.try_get::<String>("", "cues").unwrap(),
        "说起宠物时\n有人问周末做什么时"
    );
    let plain = one(
        db,
        "SELECT happened, refs, written_by, \
         (SELECT COUNT(*) FROM agent_memory_cues WHERE memory_id = 'own_plain')::BIGINT AS cues \
         FROM agent_memories WHERE id = 'own_plain'",
    )
    .await;
    assert_eq!(plain.try_get::<Option<Value>>("", "refs").unwrap(), None);
    assert_eq!(
        plain.try_get::<Option<Value>>("", "happened").unwrap(),
        None
    );
    assert_eq!(plain.try_get::<i64>("", "cues").unwrap(), 0);
    let mind_here: Value = one(
        db,
        "SELECT payload FROM runtime_registry WHERE namespace = 'merope_on_mind' \
         AND record_id = 'now'",
    )
    .await
    .try_get("", "payload")
    .unwrap();
    assert_eq!(
        (mind_here["what"].as_str(), mind_here["about"].as_i64()),
        (Some("他说的那家店"), Some(OWNER as i64))
    );

    // From here again, the same entities.
    let pictures = assets::Pictures::new(db, OWNER);
    for (kind, id) in [(Kind::Memory, "m_owner"), (Kind::OnMind, "owner")] {
        let again = snapshot::of_kind(db, &pictures, OWNER, kind, None, 10)
            .await
            .unwrap()
            .into_iter()
            .find(|entity| entity.id == id)
            .unwrap();
        assert_eq!(again.body, of(kind, id).body, "{kind} {id}");
    }
    target.close().await;
}

/// What is on her mind as the site would send it.
async fn minds(db: &DatabaseConnection) -> Vec<EntityVersion> {
    snapshot::of_kind(
        db,
        &assets::Pictures::new(db, OWNER),
        OWNER,
        Kind::OnMind,
        None,
        10,
    )
    .await
    .unwrap()
}

/// What is on her mind about someone other than the owner is not theirs to
/// take: it is left out of what the site sends.
#[tokio::test]
async fn what_is_on_her_mind_about_someone_else_stays() {
    let Some(source) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &source.db;
    seed(db).await;
    assert_eq!(minds(db).await.len(), 1);
    db.execute_unprepared(
        "UPDATE runtime_registry SET payload = jsonb_set(payload, '{about}', '77') \
         WHERE namespace = 'merope_on_mind'",
    )
    .await
    .unwrap();
    assert!(minds(db).await.is_empty());
    db.execute_unprepared(
        "UPDATE runtime_registry SET payload = jsonb_set(payload, '{about}', 'null') \
         WHERE namespace = 'merope_on_mind'",
    )
    .await
    .unwrap();
    let hers = minds(db).await;
    assert_eq!(hers.len(), 1);
    assert_eq!(hers[0].id, "own");
    assert!(hers[0].body.get("about").is_none());
    source.close().await;
}

/// Evidence the core would not let leave (a local path in it) is left out
/// of what the site sends, the memory going all the same, the same each
/// time; evidence that may leave goes; the site keeps both as they are.
#[tokio::test]
async fn evidence_that_may_not_leave_stays_out_of_the_file() {
    let Some(source) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &source.db;
    seed(db).await;
    let stays = r#"{"about": "照片", "quote": "放在 /Users/x/y 里了"}"#;
    assert!(!myriad_nodes::evidence::may_leave(stays));
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET evidence = $1 WHERE id = 'own_plain'",
        [stays.into()],
    ))
    .await
    .unwrap();
    let memories = async || {
        snapshot::of_kind(
            db,
            &assets::Pictures::new(db, OWNER),
            OWNER,
            Kind::Memory,
            None,
            10,
        )
        .await
        .unwrap()
    };
    let sent = memories().await;
    assert_eq!(sent, memories().await, "the same each time");
    let file = super::super::export::export(db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    let opened = archive::open("雨天的伞", &file.bytes, false).unwrap();
    let in_file: Vec<&EntityVersion> = opened
        .envelopes
        .iter()
        .flat_map(|page| &page.entities)
        .filter(|entity| entity.kind == Kind::Memory)
        .collect();
    for memories in [sent.iter().collect::<Vec<_>>(), in_file] {
        let of = |id: &str| {
            memories
                .iter()
                .find(|entity| entity.id == id)
                .unwrap_or_else(|| panic!("{id}"))
        };
        let plain = of("own_plain");
        assert_eq!(plain.body["content"], "河边的风很大");
        assert!(
            plain.body.get("evidence").is_none_or(Value::is_null),
            "{}",
            plain.body
        );
        assert_eq!(of("m_owner").body["evidence"], "上周养了一只猫 / 叫年糕");
    }
    let kept = one(
        db,
        "SELECT evidence FROM agent_memories WHERE id = 'own_plain'",
    )
    .await;
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some(stays.into())
    );
    source.close().await;
}
