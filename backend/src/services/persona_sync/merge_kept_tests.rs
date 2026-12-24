//! What a merge keeps of the site's own where what came says nothing: why
//! a memory is kept, what it rests on and when it happened, and what stays
//! on her mind about someone the other side never hears of (isolated
//! schemas on a real database; skipped without one). Every word here is
//! made up.

use super::*;
use sea_orm::{DatabaseBackend, Statement};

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

async fn seed(db: &DatabaseConnection) {
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES ({OWNER}, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, personality, zone, visual_profile, updated_at) \
         VALUES ('site', 'Merope', '安静', 'Asia/Tokyo', \
         '{{\"activeOutfitId\":\"default\",\"wardrobe\":[{{\"id\":\"default\",\"clothingStyle\":\"everyday\",\"outfit\":{{}}}}]}}'::jsonb, \
         '2026-10-09T00:00:00Z'); \
         INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, venue, \
           audience, concepts, valid_from, created_at, updated_at, happened, refs) VALUES \
           ('m_owner', {OWNER}, 'fact', '养了一只猫叫年糕', '上周养了一只猫', 'user', 'chat', \
            'private', '[{OWNER}]', '[]', '2026-10-02Z', '2026-10-02Z', '2026-10-02Z', \
            '{{\"from\": \"2026-09\"}}', '[\"message:12\"]')"
    ))
    .await
    .unwrap();
}

/// Lands `entities` as another end's, as her log does.
async fn land(db: &DatabaseConnection, entities: Vec<EntityVersion>) {
    let writes = entities
        .iter()
        .map(|entity| merge::Write {
            kind: entity.kind,
            id: entity.id.clone(),
            replaces: true,
            from: Some(Side::Other),
        })
        .collect();
    let txn = db.begin().await.unwrap();
    land_records(
        &txn,
        OWNER,
        entities,
        writes,
        Vec::new(),
        &BTreeMap::new(),
        &BTreeSet::new(),
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
}

async fn as_sent(db: &DatabaseConnection, kind: Kind) -> Vec<EntityVersion> {
    snapshot::of_kind(db, &assets::Pictures::new(db, OWNER), OWNER, kind, None, 10)
        .await
        .unwrap()
}

/// A version of a memory that came without its evidence, refs or when it
/// happened changes its words and leaves those as the site has them; one
/// that came with them writes them.
#[tokio::test]
async fn what_came_without_saying_leaves_what_the_site_keeps() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    let mut memory = as_sent(db, Kind::Memory).await.remove(0);
    assert_eq!(memory.body["refs"], json!(["message:12"]));
    let fields = memory.body.as_object_mut().unwrap();
    for field in ["evidence", "refs", "happened"] {
        fields.remove(field);
    }
    fields.insert("content".into(), json!("养了两只猫"));
    land(db, vec![memory.clone()]).await;
    let kept = one(
        db,
        "SELECT content, evidence, refs, happened FROM agent_memories WHERE id = 'm_owner'",
    )
    .await;
    assert_eq!(kept.try_get::<String>("", "content").unwrap(), "养了两只猫");
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some("上周养了一只猫".into())
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:12"]))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-09"}))
    );

    // Said, it stands.
    let fields = memory.body.as_object_mut().unwrap();
    fields.insert("evidence".into(), json!("又养了一只"));
    fields.insert("refs".into(), json!(["message:99"]));
    fields.insert("happened".into(), json!({"from": "2026-11"}));
    land(db, vec![memory]).await;
    let kept = one(
        db,
        "SELECT evidence, refs, happened FROM agent_memories WHERE id = 'm_owner'",
    )
    .await;
    assert_eq!(
        kept.try_get::<Option<String>>("", "evidence").unwrap(),
        Some("又养了一只".into())
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "refs").unwrap(),
        Some(json!(["message:99"]))
    );
    assert_eq!(
        kept.try_get::<Option<Value>>("", "happened").unwrap(),
        Some(json!({"from": "2026-11"}))
    );
    site.close().await;
}

/// When a memory would come to mind is put together from both sides, whether
/// the version that came is taken or the site's own stands; the path that
/// wrote it here first stays named either way. One gone from here is not
/// given any.
#[tokio::test]
async fn both_sides_cues_are_kept_whichever_version_stands() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    db.execute_unprepared("UPDATE agent_memories SET written_by = 'remember@1'")
        .await
        .unwrap();
    let sent = as_sent(db, Kind::Memory).await.remove(0);
    let mut body = sent.body.clone();
    body["when"] = json!(["聊到旅行时"]);
    let memory = EntityVersion::new(
        Kind::Memory,
        &sent.id,
        sent.rev,
        &sent.origin,
        sent.state,
        &body,
    )
    .unwrap();
    // Let go here since, and the device still has it as faded.
    let gone = {
        let mut body = memory.body.clone();
        body["invalidAt"] = json!(1_790_000_000_000_000_i64);
        body["invalidReason"] = json!("faded");
        EntityVersion::new(
            Kind::Memory,
            "m_gone",
            memory.rev.clone(),
            "site",
            State::Retired,
            &body,
        )
        .unwrap()
    };
    let both = myriad_merope::cues::merge(&["说起宠物时".into()], &["聊到旅行时".into()]);
    for taken in [true, false] {
        db.execute_unprepared(
            "DELETE FROM agent_memory_cues; \
             INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
             VALUES ('m_owner', '说起宠物时', now())",
        )
        .await
        .unwrap();
        if taken {
            land(db, vec![memory.clone()]).await;
        } else {
            // The site's version stands, with what the device has beside it;
            // the one gone from here is left out.
            let (host, _) = snapshot::whole(db, &assets::Pictures::new(db, OWNER), OWNER, None)
                .await
                .unwrap();
            let persona = host
                .iter()
                .find(|entity| entity.kind == Kind::Persona)
                .unwrap()
                .clone();
            let mut plan = merge::plan(MergeInput {
                host,
                other: vec![persona, memory.clone(), gone.clone()],
                subject: None,
                same_lineage: false,
                rev: hlc::next(None, crate::clock::now().timestamp_micros(), hlc::SITE).unwrap(),
                other_end: "local".into(),
                other_end_on_host: None,
                host_end: hlc::SITE.into(),
                other_device: None,
            })
            .unwrap();
            assert!(!plan.writes.iter().any(|write| write.id == "m_gone"));
            // Only her memories are looked at here.
            plan.writes.retain(|write| write.kind == Kind::Memory);
            let device = Whole {
                origin: "dev_mac".into(),
                lineage: None,
                epoch: None,
                model: None,
                entities: vec![memory.clone(), gone.clone()],
                embeddings: Vec::new(),
                files: BTreeMap::new(),
            };
            let txn = db.begin().await.unwrap();
            super::land(&txn, OWNER, &plan, &device, &BTreeMap::new())
                .await
                .unwrap();
            txn.commit().await.unwrap();
        }
        let kept = one(
            db,
            "SELECT m.written_by, (SELECT string_agg(memory_id || ':' || cues, '|') \
             FROM agent_memory_cues) AS cues FROM agent_memories m WHERE id = 'm_owner'",
        )
        .await;
        assert_eq!(
            kept.try_get::<String>("", "cues").unwrap(),
            format!("m_owner:{}", both.join("\n")),
            "taken {taken}"
        );
        assert_eq!(
            kept.try_get::<Option<String>>("", "written_by").unwrap(),
            Some("remember@1".into())
        );
    }
    site.close().await;
}

/// What is on her mind here, at `since` (a day of December 2026), about
/// `about`.
async fn keep_on_mind(db: &DatabaseConnection, about: &str, day: u32) {
    db.execute_unprepared(&format!(
        "INSERT INTO runtime_registry (namespace, record_id, payload, expires_at, updated_at) \
         VALUES ('merope_on_mind', 'now', '{{\"what\": \"第 {day} 天的事\", \"about\": {about}, \
         \"from\": \"talk\", \"since\": \"2026-12-{day:02}T10:00:00Z\", \
         \"thoughtAt\": \"2026-12-{day:02}T10:00:00Z\", \"steps\": 0}}', 9999999999, now()) \
         ON CONFLICT (namespace, record_id) DO UPDATE SET payload = EXCLUDED.payload"
    ))
    .await
    .unwrap();
}

async fn on_mind_here(db: &DatabaseConnection) -> Option<Value> {
    db.query_one_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT payload FROM runtime_registry WHERE namespace = 'merope_on_mind' \
         AND record_id = 'now'"
            .to_string(),
    ))
    .await
    .unwrap()
    .map(|row| row.try_get("", "payload").unwrap())
}

/// The owner's, as another end would send it, from `day`.
fn came(template: &EntityVersion, day: u32) -> EntityVersion {
    let mut came = template.clone();
    let since = chrono::NaiveDate::from_ymd_opt(2026, 12, day)
        .unwrap()
        .and_hms_opt(10, 0, 0)
        .unwrap()
        .and_utc()
        .timestamp_micros();
    came.origin = "dev_mac".into();
    came.body["what"] = json!(format!("那边第 {day} 天的事"));
    came.body["since"] = json!(since);
    came.body["thoughtAt"] = json!(since);
    came
}

/// One here about someone other than the owner is weighed with the one
/// that came as the core weighs two (`entity::on_mind_now`): one that came
/// to her earlier, or as late and her own, leaves it; one as late about the
/// owner, or later, stands. (Gone on another end goes by `her_log::state`,
/// and only by its id: `state_on_mind_tests`.)
#[tokio::test]
async fn what_is_on_her_mind_about_someone_else_is_weighed_not_wiped() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    keep_on_mind(db, &OWNER.to_string(), 1).await;
    let owners = as_sent(db, Kind::OnMind).await.remove(0);
    assert_eq!(owners.id, "owner");
    let mut hers = owners.clone();
    hers.id = "own".into();
    hers.body.as_object_mut().unwrap().remove("about");

    keep_on_mind(db, "77", 5).await;
    let stays = async || {
        let here = on_mind_here(db).await.unwrap();
        assert_eq!(
            (here["what"].as_str(), here["about"].as_i64()),
            (Some("第 5 天的事"), Some(77))
        );
    };
    // Came to her earlier: it stays.
    land(db, vec![came(&owners, 3)]).await;
    stays().await;
    // As late, and her own: it stays.
    land(db, vec![came(&hers, 5)]).await;
    stays().await;
    // As late, and the owner's: the owner's stands.
    land(db, vec![came(&owners, 5)]).await;
    let here = on_mind_here(db).await.unwrap();
    assert_eq!(
        (here["what"].as_str(), here["about"].as_i64()),
        (Some("那边第 5 天的事"), Some(OWNER as i64))
    );
    // Later, and her own: it stands.
    keep_on_mind(db, "77", 8).await;
    land(db, vec![came(&hers, 9)]).await;
    let here = on_mind_here(db).await.unwrap();
    assert_eq!(
        (here["what"].as_str(), &here["about"]),
        (Some("那边第 9 天的事"), &Value::Null)
    );
    site.close().await;
}
