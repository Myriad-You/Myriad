//! Her memories as a merge or an import leaves them on the site: what is
//! written is what the plan says, in the shape the site's own paths write
//! them, and what her log said of them is looked at again after (isolated
//! schemas on a real database; skipped without one). Every word here is
//! made up.

use super::super::merge;
use super::tests::{mac_her, one, owner_only, seed};
use super::*;
use myriad_persona_sync::hlc::Rev;
use sea_orm::ConnectionTrait;

const OWNER: i32 = 41;
/// 2026-10-02T00:00:00Z, when the site's `m_owner` is from, in microseconds.
const SEEDED: i64 = 1_790_899_200_000_000;
const DAY: i64 = 86_400_000_000;

/// The Mac's memory `id`, last touched at `rev` (microseconds).
fn memory(id: &str, device: &str, rev: i64, body: Value) -> EntityVersion {
    let mut whole = json!({
        "kind": "fact", "speaker": "user", "source": "chat", "importance": 0.5,
        "audience": {"venue": "private", "members": ["owner"]}, "concepts": [],
        "validFrom": SEEDED, "createdAt": SEEDED,
    });
    for (field, value) in body.as_object().unwrap() {
        whole[field] = value.clone();
    }
    let body: MemoryBody = serde_json::from_value(whole).unwrap();
    let state = if body.invalid_at.is_some() {
        State::Retired
    } else {
        State::Live
    };
    let rev = Rev::new((rev / 1000) as u64, 0, device).unwrap();
    EntityVersion::new(Kind::Memory, id, rev, device, state, &body).unwrap()
}

fn hers(mut body: Value) -> Value {
    body["audience"] = json!({"venue": "own", "members": []});
    body["speaker"] = json!("agent");
    body["source"] = json!("doing");
    body
}

/// A merge the owner agreed to, all of it here and nothing landed yet: what
/// `commit` is given.
pub(in crate::services::persona_sync) struct Ready {
    pub id: String,
    pub device: String,
    pub digest: String,
    /// All the device sent.
    pub entities: Vec<EntityVersion>,
}

impl Ready {
    pub(in crate::services::persona_sync) async fn of(
        db: &DatabaseConnection,
        memories: impl Fn(&str) -> Vec<EntityVersion>,
    ) -> Self {
        let (mac, _) = super::super::devices::add(db, OWNER, "书房的 Mac")
            .await
            .unwrap();
        let mut page = mac_her("0b1e3f6a-mac-born", &mac.id);
        page.entities.retain(|entity| entity.kind != Kind::Memory);
        let memories = memories(&mac.id);
        page.entities.extend(memories);
        let page = myriad_persona_sync::canonicalize_envelope(page).unwrap();
        let entities = page.entities.clone();
        let manifest = Manifest::of_envelopes(std::slice::from_ref(&page)).unwrap();
        let preview = page
            .entities
            .iter()
            .filter(|entity| matches!(entity.kind, Kind::Persona | Kind::Outfit | Kind::Wearing))
            .cloned()
            .collect();
        let proposal = Proposal {
            lineage: "0b1e3f6a-mac-born".into(),
            epoch: 1,
            name: Some("Luna".into()),
            manifest: manifest.clone(),
            kind: Some("merge".into()),
            subject: Some("device".into()),
            preview,
        };
        let asked = propose(db, OWNER, &mac.id, proposal).await.unwrap();
        confirm(db, OWNER, &asked.id, Some("合并前".into()), false)
            .await
            .unwrap();
        take_page(db, &asked.id, &mac.id, page).await.unwrap();
        Self {
            id: asked.id,
            device: mac.id,
            digest: manifest.digest,
            entities,
        }
    }

    pub(in crate::services::persona_sync) async fn land(&self, db: &DatabaseConnection) {
        commit(db, OWNER, &self.id, &self.device, &self.digest)
            .await
            .unwrap();
        merge::forget_retired(&self.id).await;
    }
}

/// Some of the Mac's: `m_owner` as the site has it, and one of its own.
pub(in crate::services::persona_sync) fn some(device: &str) -> Vec<EntityVersion> {
    vec![
        memory(
            "m_owner",
            device,
            SEEDED + DAY,
            json!({"content": "她喜欢雨天", "when": ["下雨时"]}),
        ),
        memory(
            "m_mac",
            device,
            SEEDED + DAY,
            json!({"content": "他周末去爬山"}),
        ),
    ]
}

async fn run(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap();
}

async fn as_sent(db: &DatabaseConnection) -> Vec<EntityVersion> {
    snapshot::of_kind(
        db,
        &assets::Pictures::new(db, OWNER),
        OWNER,
        Kind::Memory,
        None,
        100,
    )
    .await
    .unwrap()
}

async fn cell(db: &DatabaseConnection, id: &str, column: &str) -> Option<String> {
    one(
        db,
        &format!("SELECT ({column})::text AS v FROM agent_memories WHERE id = '{id}'"),
        "v",
    )
    .await
}

/// Another of the site's own (`m_owner` is one), whose words changed `days`
/// after 2026-10-02 and which was last touched `touched` days after.
async fn kept(db: &DatabaseConnection, id: &str, content: &str, days: i64, touched: i64) {
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, speaker, source, venue, \
             audience, concepts, valid_from, created_at, updated_at, words_at) VALUES \
             ('{id}', {OWNER}, 'fact', '{content}', 'user', 'chat', 'private', '[{OWNER}]', '[]', \
              '2026-10-02Z', '2026-10-02Z', '2026-10-02Z'::timestamptz + interval '{touched} days', \
              '2026-10-02Z'::timestamptz + interval '{days} days')"
        ),
    )
    .await;
}

/// The site has of her memories after a merge what the plan says, field by
/// field: whose words stand goes by when they changed, not by which side
/// touched the memory last, and what only one side has beside them is kept.
/// Evidence that may not leave the site goes into no plan and stays.
#[tokio::test]
async fn a_merge_lands_what_the_plan_says() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    // Changed here late and there early, touched there last; and the other
    // way round.
    kept(db, "ours", "养了两只猫", 5, 5).await;
    kept(db, "theirs", "养了一只狗", 1, 6).await;
    kept(db, "path", "有一张海边的照片", 1, 1).await;
    let stays = "照片在 /Users/x/相册/a.png 里";
    run(
        db,
        &format!(
            "UPDATE agent_memories SET evidence = '{stays}' WHERE id = 'path'; \
             INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
             VALUES ('ours', '说起宠物时', now())"
        ),
    )
    .await;
    let ready = Ready::of(db, |mac| {
        vec![
            memory(
                "ours",
                mac,
                SEEDED + 8 * DAY,
                json!({"content": "养了一只猫", "wordsAt": SEEDED + DAY, "evidence": "她说养了一只猫",
                       "when": ["聊到旅行时"], "refs": ["message:5"], "happened": {"from": "2026-09"}}),
            ),
            memory(
                "theirs",
                mac,
                SEEDED + 3 * DAY,
                json!({"content": "养了两只狗", "wordsAt": SEEDED + 3 * DAY}),
            ),
            memory(
                "path",
                mac,
                SEEDED + 9 * DAY,
                json!({"content": "有一张海边的照片", "evidence": "她发过一张照片"}),
            ),
            memory(
                "new",
                mac,
                SEEDED + 9 * DAY,
                json!({"content": "他周末去爬山", "wordsAt": SEEDED + 9 * DAY + 123,
                       "invalidAt": SEEDED + 9 * DAY, "invalidReason": "superseded",
                       "supersededBy": "not_sent"}),
            ),
        ]
    })
    .await;
    let (host, _) = snapshot::whole(db, &assets::Pictures::new(db, OWNER), OWNER, None)
        .await
        .unwrap();
    let plan = myriad_persona_sync::merge::plan(myriad_persona_sync::merge::MergeInput {
        host,
        other: ready.entities.clone(),
        subject: Some(myriad_persona_sync::merge::Side::Other),
        same_lineage: false,
        rev: Rev::new(
            crate::clock::now().timestamp_millis() as u64,
            0,
            myriad_persona_sync::hlc::SITE,
        )
        .unwrap(),
        other_end: "local".into(),
        other_end_on_host: None,
        host_end: myriad_persona_sync::hlc::SITE.into(),
        other_device: None,
    })
    .unwrap();
    ready.land(db).await;

    let bodies = |of: &[EntityVersion]| -> BTreeMap<String, Value> {
        of.iter()
            .filter(|entity| entity.kind == Kind::Memory)
            .map(|entity| (entity.id.clone(), entity.body.clone()))
            .collect()
    };
    let (landed, mut planned) = (bodies(&as_sent(db).await), bodies(&plan.entities));
    // What the site keeps to itself is in neither: the plan has the Mac's.
    planned.get_mut("path").unwrap()["evidence"] = Value::Null;
    assert_eq!(landed, planned);
    // And as the rules say.
    assert_eq!(landed["ours"]["content"], "养了两只猫");
    assert_eq!(landed["ours"]["wordsAt"], json!(SEEDED + 5 * DAY));
    assert_eq!(landed["ours"]["evidence"], "她说养了一只猫");
    assert_eq!(landed["ours"]["refs"], json!(["message:5"]));
    assert_eq!(landed["ours"]["when"].as_array().unwrap().len(), 2);
    assert_eq!(landed["theirs"]["content"], "养了两只狗");
    assert_eq!(landed["theirs"]["wordsAt"], json!(SEEDED + 3 * DAY));
    assert_eq!(landed["new"]["wordsAt"], json!(SEEDED + 9 * DAY + 123));
    assert_eq!(cell(db, "path", "evidence").await.as_deref(), Some(stays));
    // What neither side said of when, is not made up.
    assert_eq!(cell(db, "m_owner", "words_at").await, None);
    site.close().await;
}

/// Whether `id`, as her nodes read it, is held, was taken back, was
/// replaced, and whether that it was taken back is sure.
async fn named(db: &DatabaseConnection, id: &str) -> (bool, bool, bool, bool) {
    let named = crate::services::agent::merope::memory_nodes::known::named(db, vec![id.into()])
        .await
        .unwrap()[id];
    (named.held, named.taken_back, named.replaced, named.sure)
}

/// What took a memory's place and does not come with a merge or an import,
/// forgotten here, is still named by what does: a name of nothing reads as
/// taken back, and as surely so, as forgetting kept its mark
/// (`memory_nodes::known`); none would read as never replaced.
#[tokio::test]
async fn what_did_not_land_is_still_named() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    kept(db, "newer", "养了两只猫", 1, 1).await;
    kept(db, "stays", "养了三只猫", 1, 1).await;
    let gone = async |id: &str, by: &str| {
        kept(db, id, "养了一只猫", 0, 0).await;
        run(
            db,
            &format!(
                "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'superseded', \
                 superseded_by = '{by}' WHERE id = '{id}'"
            ),
        )
        .await;
    };
    gone("older", "newer").await;
    gone("other", "stays").await;
    let file = super::super::export::export(db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    crate::services::agent::memory::forgotten::keep(
        db,
        OWNER,
        crate::services::agent::memory::forgotten::MEMORY,
        &["newer".to_string()],
    )
    .await
    .unwrap();
    run(db, "DELETE FROM agent_memories WHERE id = 'newer'").await;

    // A merge that writes both again, with their evidence.
    let sent = as_sent(db).await;
    let ready = Ready::of(db, |mac| {
        ["older", "other"]
            .iter()
            .map(|id| {
                let here = sent.iter().find(|entity| entity.id == *id).unwrap();
                let mut body = here.body.clone();
                body["evidence"] = json!("她说的");
                memory(id, mac, SEEDED + DAY, body)
            })
            .collect()
    })
    .await;
    ready.land(db).await;
    assert_eq!(
        cell(db, "older", "evidence").await.as_deref(),
        Some("她说的")
    );
    assert_eq!(
        cell(db, "older", "superseded_by").await.as_deref(),
        Some("newer")
    );
    assert_eq!(
        cell(db, "older", "invalid_reason").await.as_deref(),
        Some("superseded")
    );
    assert_eq!(named(db, "older").await, (false, true, true, true));
    assert_eq!(
        cell(db, "other", "superseded_by").await.as_deref(),
        Some("stays")
    );
    assert_eq!(named(db, "other").await, (false, false, true, true));

    site.close().await;

    // The same from a file, into a site that forgot `newer` too.
    let Some(empty) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &empty.db;
    owner_only(db).await;
    crate::services::agent::memory::forgotten::keep(
        db,
        OWNER,
        crate::services::agent::memory::forgotten::MEMORY,
        &["newer".to_string()],
    )
    .await
    .unwrap();
    from_file(db, &file.bytes).await;
    let count: i64 = one(
        db,
        "SELECT COUNT(*)::BIGINT AS n FROM agent_memories WHERE id = 'newer'",
        "n",
    )
    .await;
    assert_eq!(count, 0);
    assert_eq!(
        cell(db, "older", "superseded_by").await.as_deref(),
        Some("newer")
    );
    assert_eq!(named(db, "older").await, (false, true, true, true));
    assert_eq!(
        cell(db, "other", "superseded_by").await.as_deref(),
        Some("stays")
    );
    empty.close().await;
}

/// What took a memory's place and has not come yet (not forgotten anywhere
/// here) is named still: taken back until it comes, not surely; once it
/// comes the line is whole again, and forgetting the newest of it forgets
/// the version it replaced as well.
#[tokio::test]
async fn one_whose_next_has_not_come_is_joined_to_it_when_it_does() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    kept(db, "older", "养了一只猫", 0, 0).await;
    run(
        db,
        "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'superseded', \
         superseded_by = 'newer' WHERE id = 'older'",
    )
    .await;
    let file = super::super::export::export(db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    site.close().await;

    let Some(empty) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &empty.db;
    owner_only(db).await;
    from_file(db, &file.bytes).await;
    assert_eq!(
        cell(db, "older", "superseded_by").await.as_deref(),
        Some("newer")
    );
    assert_eq!(named(db, "older").await, (false, true, true, false));
    // It comes (from another end, as her log brings it).
    kept(db, "newer", "养了两只猫", 1, 1).await;
    assert_eq!(named(db, "older").await, (false, false, true, true));
    let txn = db.begin().await.unwrap();
    crate::services::agent::merope::api::store::lock_persona_on(&txn)
        .await
        .unwrap();
    let ids = ["newer".to_string()];
    let cascade = crate::services::agent::memory::manage::gather(&txn, &ids, Vec::new())
        .await
        .unwrap();
    crate::services::agent::memory::manage::finish(&txn, Some(OWNER), &cascade, &[])
        .await
        .unwrap();
    txn.commit().await.unwrap();
    let left: i64 = one(
        db,
        "SELECT COUNT(*)::BIGINT AS n FROM agent_memories WHERE id IN ('older', 'newer')",
        "n",
    )
    .await;
    assert_eq!(left, 0);
    let kept_forgotten: i64 = one(
        db,
        "SELECT COUNT(*)::BIGINT AS n FROM agent_forgotten \
         WHERE what = 'memory' AND mark IN ('older', 'newer')",
        "n",
    )
    .await;
    assert_eq!(kept_forgotten, 2);
    empty.close().await;
}

/// A Mac whose clock is ahead: nothing it says is kept as from later than
/// now, or it would stand over whatever is changed here until then.
#[tokio::test]
async fn no_time_ahead_of_now_lands() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    // Two minutes: one a little ahead is believed as far as now.
    let ahead = crate::clock::now().timestamp_micros() + 120_000_000;
    let ready = Ready::of(db, |mac| {
        vec![
            memory(
                "m_owner",
                mac,
                ahead,
                json!({"content": "她喜欢晴天", "wordsAt": ahead}),
            ),
            memory(
                "m_mac",
                mac,
                ahead,
                json!({"content": "他周末去爬山", "wordsAt": ahead}),
            ),
        ]
    })
    .await;
    ready.land(db).await;
    for id in ["m_owner", "m_mac"] {
        let late: bool = one(
            db,
            &format!(
                "SELECT words_at > clock_timestamp() OR updated_at > clock_timestamp() AS late \
                 FROM agent_memories WHERE id = '{id}'"
            ),
            "late",
        )
        .await;
        assert!(!late, "{id}");
    }
    assert_eq!(
        cell(db, "m_owner", "content").await.as_deref(),
        Some("她喜欢晴天")
    );
    site.close().await;
}

/// Her own memories land as the site writes them, under no account, from a
/// merge and from a file; one a merge left under the owner's account before
/// stays there, once, and is the same memory to the next.
#[tokio::test]
async fn her_own_memory_lands_with_no_account() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    kept(db, "old_own", "看了一天雨", 0, 0).await;
    run(
        db,
        "UPDATE agent_memories SET venue = 'own', audience = '[]', speaker = 'agent', \
         source = 'doing' WHERE id = 'old_own'",
    )
    .await;
    let ready = Ready::of(db, |mac| {
        let of = |id: &str, content: &str| {
            let words = SEEDED + DAY;
            memory(
                id,
                mac,
                words,
                hers(json!({"content": content, "wordsAt": words})),
            )
        };
        vec![of("own_mac", "听了一首慢歌"), of("old_own", "看了两天雨")]
    })
    .await;
    ready.land(db).await;
    assert_eq!(cell(db, "own_mac", "user_id").await, None);
    assert_eq!(cell(db, "own_mac", "venue").await.as_deref(), Some("own"));
    assert_eq!(cell(db, "m_owner", "user_id").await.as_deref(), Some("41"));
    assert_eq!(cell(db, "old_own", "user_id").await.as_deref(), Some("41"));
    assert_eq!(
        cell(db, "old_own", "content").await.as_deref(),
        Some("看了两天雨")
    );
    let file = super::super::export::export(db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    site.close().await;

    let Some(empty) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &empty.db;
    owner_only(db).await;
    from_file(db, &file.bytes).await;
    for id in ["own_mac", "old_own"] {
        assert_eq!(cell(db, id, "user_id").await, None, "{id}");
    }
    assert_eq!(cell(db, "m_owner", "user_id").await.as_deref(), Some("41"));
    empty.close().await;
}

async fn from_file(db: &DatabaseConnection, bytes: &[u8]) {
    let session = begin_file(db, OWNER, bytes.len() as u64).await.unwrap();
    take_piece(db, &session.id, 0, bytes.to_vec())
        .await
        .unwrap();
    open_file(db, OWNER, &session.id, "雨天的伞".into(), false)
        .await
        .unwrap();
}

/// When a memory's words changed goes out with her and comes back as it was,
/// to the microsecond; one it was never kept of comes back without.
#[tokio::test]
async fn when_words_changed_goes_and_comes_back_to_the_microsecond() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    kept(db, "said", "养了一只猫", 0, 3).await;
    run(
        db,
        "UPDATE agent_memories SET words_at = '2026-10-03T01:02:03.456789Z' WHERE id = 'said'",
    )
    .await;
    let sent = as_sent(db).await;
    let file = super::super::export::export(db, OWNER, "雨天的伞".into())
        .await
        .unwrap();
    site.close().await;
    let Some(empty) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &empty.db;
    owner_only(db).await;
    from_file(db, &file.bytes).await;
    let micros: i64 = one(
        db,
        "SELECT (extract(epoch FROM words_at) * 1000000)::bigint AS v FROM agent_memories \
         WHERE id = 'said'",
        "v",
    )
    .await;
    assert_eq!(micros, 1_790_989_323_456_789);
    assert_eq!(cell(db, "m_owner", "words_at").await, None);
    let back = as_sent(db).await;
    assert_eq!(back, sent);
    let said = back.iter().find(|entity| entity.id == "said").unwrap();
    assert_eq!(said.body["wordsAt"], json!(1_790_989_323_456_789_i64));
    empty.close().await;
}

/// What a merge wrote of a memory is taken in again from her log after the
/// next comparison, with nothing new come from another end meanwhile.
#[tokio::test]
async fn what_a_merge_wrote_is_taken_in_again_after_the_next_comparison() {
    use crate::services::her_log;
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    her_log::store::start(db, OWNER).await.unwrap();
    her_log::test_partner::give(db, OWNER, "partner_019b76daa80000112233445566778899").await;
    let root = her_log::keys::test_root::TestRoot([9; 32]);
    let owner = her_log::owner(db, OWNER).await.unwrap();
    her_log::state::sync(db, &root, OWNER).await.unwrap();
    her_log::merging_tests::from_another_end(
        db,
        "memory:m_owner",
        json!({"at": 1, "kind": "fact", "text": "她喜欢雨天", "evidence": "她说下雨天最好"}),
    )
    .await;
    her_log::memories::take_in(db, &root, &owner).await.unwrap();
    let took = async || -> Option<String> {
        one(
            db,
            "SELECT took FROM agent_her_state_rows WHERE object = 'memory:m_owner'",
            "took",
        )
        .await
    };
    let taken = took().await;
    assert!(taken.is_some());
    Ready::of(db, some).await.land(db).await;
    assert_eq!(took().await, None);
    her_log::state::sync(db, &root, OWNER).await.unwrap();
    assert_eq!(took().await, taken);
    site.close().await;
}

/// What a merge wrote of a memory is looked at beside her log again, however
/// much of it was taken in before; what the log was last told of it stays.
/// One the merge wrote nothing of is left alone.
#[tokio::test]
async fn what_landed_is_looked_at_again_in_her_log() {
    let Some(site) = crate::federation::test_db::SchemaDb::new_or_media().await else {
        return;
    };
    let db = &site.db;
    seed(db).await;
    kept(db, "same", "养了一只猫", 0, 0).await;
    run(
        db,
        "INSERT INTO agent_her_state_rows (user_id, object, digest, took) VALUES \
         (41, 'memory:m_owner', 'memory:d1', '3|a|1'), (41, 'memory:same', 'memory:d2', '3|b|1'), \
         (41, 'memory:elsewhere', 'memory:d3', '3|c|1')",
    )
    .await;
    Ready::of(db, some).await.land(db).await;
    let states: String = one(
        db,
        "SELECT string_agg(object || ' ' || digest || ' ' || COALESCE(took, '-'), ', ' \
         ORDER BY object) AS v FROM agent_her_state_rows WHERE object LIKE 'memory:%'",
        "v",
    )
    .await;
    assert_eq!(
        states,
        "memory:elsewhere memory:d3 3|c|1, memory:m_owner memory:d1 -, memory:same memory:d2 3|b|1"
    );
    site.close().await;
}
