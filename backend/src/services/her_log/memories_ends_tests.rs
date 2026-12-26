//! What the site does of its own as it keeps one of her memories in step with
//! her log (the rules are the core's, `myriad_memory::ends`, and tested
//! there): what it gives it, and that what it answers is written as it is (a
//! database of its own, skipped without `MYRIAD_MEDIA_TEST_DATABASE_URL`).
//! Every word here is made up.

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};

use super::super::keys::test_root::TestRoot;
use super::super::{state, store};
use super::carried_tests::{
    OWNER, by_another, forget_newest, kept_as, kept_now, one, site, written,
};
use super::{Owner, take_in};

const ROOT: TestRoot = TestRoot([9; 32]);

async fn run(db: &DatabaseConnection, sql: &str) {
    db.execute_unprepared(sql).await.unwrap();
}

/// `column` of the site's memory `id`, as text.
async fn cell(db: &DatabaseConnection, id: &str, column: &str) -> Option<String> {
    one(
        db,
        &format!("SELECT ({column})::text AS v FROM agent_memories WHERE id = '{id}'"),
    )
    .await
    .try_get("", "v")
    .unwrap()
}

/// What the log last had of `id`: its digest and mark.
async fn state_of(db: &DatabaseConnection, id: &str) -> (Option<String>, Option<String>) {
    state::held(db, OWNER, &format!("memory:{id}"))
        .await
        .unwrap()
}

async fn count(db: &DatabaseConnection, of: &str) -> i64 {
    one(db, &format!("SELECT COUNT(*)::BIGINT AS n FROM {of}"))
        .await
        .try_get("", "n")
        .unwrap()
}

async fn owner(db: &DatabaseConnection) -> Owner {
    super::super::owner(db, OWNER).await.unwrap()
}

async fn rows(db: &DatabaseConnection, id: &str) -> Vec<(String, String, Value)> {
    let owner = owner(db).await;
    let object = format!("memory:{id}");
    let mut out = Vec::new();
    for audience in [owner.personal(), Owner::OWN.to_string()] {
        for (row, body) in written(db, &ROOT, &audience, &object).await {
            out.push((row.kind, row.origin, body));
        }
    }
    out
}

fn says(text: &str) -> Value {
    json!({"at": 1, "kind": "fact", "text": text})
}

/// Why a memory is kept, as the site keeps it, may not leave (a local path):
/// what another end wrote of the memory changes nothing of it, whether that
/// end's words are taken or not, and no row the site writes has it.
#[tokio::test]
async fn evidence_that_may_not_leave_is_as_it_was_after_taking_in() {
    let Some(schema) = site("her_log_ends_evidence").await else {
        return;
    };
    let db = &schema.db;
    let stays = " 照片在 /Users/x/相册/a.png 里 ";
    kept_now(db, "p", "有一张海边的照片").await;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET evidence = $1 WHERE id = 'p'",
        [stays.into()],
    ))
    .await
    .unwrap();
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let owner = owner(db).await;
    let mac = ("memory:p", "dev_mac");
    for (text, evidence) in [
        ("有一张海边的照片", "她发过一张海边的照片"),
        ("有两张海边的照片", "她又发了一张"),
    ] {
        let mut body = says(text);
        body["evidence"] = json!(evidence);
        by_another(db, &ROOT, mac, "memory.write", body).await;
        take_in(db, &ROOT, &owner).await.unwrap();
        assert_eq!(kept_as(db, "p").await.0, text);
        assert_eq!(cell(db, "p", "evidence").await.as_deref(), Some(stays));
        state::sync(db, &ROOT, OWNER).await.unwrap();
    }
    for (_, origin, body) in rows(db, "p").await {
        assert!(!body.to_string().contains("/Users/"), "{origin}");
        assert_eq!(body.get("evidence").is_some(), origin == "dev_mac");
    }
    assert_eq!(rows(db, "p").await.len(), 3, "nor is it written again");
    schema.drop().await;
}

/// Every field is written as the core says it stands. Words of the site's own
/// stay as they are, their other names with them; what is not said of them is
/// not touched, when they were last touched included. A memory that reads
/// differently, by its words or by when it comes to mind, lets its vector go.
#[tokio::test]
async fn what_stands_is_written_and_nothing_else_of_it() {
    let Some(schema) = site("her_log_ends_fields").await else {
        return;
    };
    let db = &schema.db;
    let vector = |id: &str| {
        format!(
            "INSERT INTO agent_memory_embeddings (memory_id, model, digest, vector, created_at) \
             VALUES ('{id}', 'm', 'd', '\\x00000000', now()) ON CONFLICT DO NOTHING"
        )
    };
    let concepts = r#"[{"name": "猫", "aliases": ["喵"]}]"#;
    for id in ["cue", "word", "same"] {
        kept_now(db, id, "养了一只猫").await;
        run(
            db,
            &format!(
                "UPDATE agent_memories SET concepts = '{concepts}', \
                 updated_at = now() - interval '1 hour' WHERE id = '{id}'"
            ),
        )
        .await;
        run(db, &vector(id)).await;
    }
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let owner = owner(db).await;
    let mut more = says("养了一只猫");
    more["cues"] = json!(["猫", "喵"]);
    let same = more.clone();
    more["when"] = json!(["说起宠物时"]);
    by_another(db, &ROOT, ("memory:cue", "dev_mac"), "memory.write", more).await;
    by_another(db, &ROOT, ("memory:same", "dev_mac"), "memory.write", same).await;
    let mac = ("memory:word", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了两只猫")).await;
    let before = [
        cell(db, "cue", "updated_at").await,
        cell(db, "word", "updated_at").await,
        cell(db, "same", "updated_at").await,
    ];
    // The same words, written later there: only when they changed is taken.
    let words_at = cell(db, "same", "words_at").await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 3);
    assert_ne!(cell(db, "same", "words_at").await, words_at);
    assert_eq!(cell(db, "same", "updated_at").await, before[2]);

    let vectors = async |id: &str| {
        count(
            db,
            &format!("agent_memory_embeddings WHERE memory_id = '{id}'"),
        )
        .await
    };
    assert_eq!(vectors("cue").await, 0, "it reads differently");
    assert_eq!(vectors("word").await, 0, "it says something else");
    assert_eq!(vectors("same").await, 1);
    let named: Value = serde_json::from_str(concepts).unwrap();
    let kept = async |id: &str| -> Value {
        serde_json::from_str(&cell(db, id, "concepts").await.unwrap()).unwrap()
    };
    assert_eq!(kept("cue").await, named, "the other names stay");
    assert_eq!(kept("same").await, named);
    assert_eq!(cell(db, "cue", "updated_at").await, before[0]);
    assert_ne!(cell(db, "word", "updated_at").await, before[1]);
    // Said with none of the words it is found by: none of its own words' are.
    assert_eq!(kept("word").await, json!([]));

    // Its cues are what stands, not what stands with what was here.
    forget_newest(db, "memory:cue", "memory.write").await;
    run(
        db,
        "UPDATE agent_memories SET content = '养了一只橘猫', words_at = created_at \
         WHERE id = 'cue'",
    )
    .await;
    run(db, &vector("cue")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "cue").await.0, "养了一只猫");
    assert_eq!(count(db, "agent_memory_cues").await, 0);
    assert_eq!(vectors("cue").await, 0);
    schema.drop().await;
}

/// Who said a memory another end wrote without saying is the site's own
/// guess: it does not go out with the memory, and gives way to a write that
/// says.
#[tokio::test]
async fn one_another_end_wrote_without_a_speaker_goes_out_without_one() {
    let Some(schema) = site("her_log_ends_speaker").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    let mac = ("memory:g", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了一只猫")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(cell(db, "g", "speaker").await.as_deref(), Some("user"));
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(rows(db, "g").await.len(), 1);
    // Changed here: said without the guess.
    run(
        db,
        "UPDATE agent_memories SET content = '养了两只猫', words_at = now(), updated_at = now() \
         WHERE id = 'g'",
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let said = rows(db, "g").await;
    assert_eq!(said.len(), 2);
    assert_eq!(said[1].2["text"], "养了两只猫");
    assert_eq!(said[1].2.get("speaker"), None);
    // Said there: written over the guess, on a memory already here.
    let mut body = says("养了两只猫");
    body["speaker"] = json!("her");
    by_another(db, &ROOT, mac, "memory.write", body).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(cell(db, "g", "speaker").await.as_deref(), Some("agent"));
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(rows(db, "g").await.len(), 3);
    schema.drop().await;
}

/// A memory of the site's own that is no longer here and comes back from her
/// log, written without saying who said it: nobody is guessed, and nobody is
/// said.
#[tokio::test]
async fn one_the_site_wrote_without_a_speaker_comes_back_unsaid() {
    let Some(schema) = site("her_log_ends_own_speaker").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    by_another(
        db,
        &ROOT,
        ("memory:own", super::NODE),
        "memory.write",
        says("养了一只猫"),
    )
    .await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(cell(db, "own", "speaker").await.as_deref(), Some("import"));
    assert_eq!(
        cell(db, "own", "origin").await.as_deref(),
        Some(super::NODE)
    );
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(rows(db, "own").await.len(), 1);
    schema.drop().await;
}

/// Forgotten here while her log was off, or before the log had it: a write
/// of another end's that comes after does not bring it back.
#[tokio::test]
async fn one_forgotten_here_does_not_come_back_with_a_later_write() {
    let Some(schema) = site("her_log_ends_forgotten").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "f", "养了一只猫").await;
    assert!(
        crate::services::agent::memory::manage::forget_any(db, "f")
            .await
            .unwrap()
    );
    for n in 0..2 {
        let mac = ("memory:f", "dev_mac");
        by_another(
            db,
            &ROOT,
            mac,
            "memory.write",
            says(&format!("养了{n}只猫")),
        )
        .await;
        assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
        assert_eq!(count(db, "agent_memories").await, 0);
        assert_eq!(state_of(db, "f").await, (None, None));
    }
    schema.drop().await;
}

/// Retired here with no reason kept, for none, for one that is not here, or
/// for one here that does not go with her log (a group's): the log is told
/// the reason both ends read that as, and the name only of the one not here
/// (a name of one here that does not go with her log is not told); its words
/// go out with it.
#[tokio::test]
async fn a_retiring_without_a_reason_goes_out_with_its_words() {
    let Some(schema) = site("her_log_ends_reason").await else {
        return;
    };
    let db = &schema.db;
    for (id, by) in [("none", "NULL"), ("away", "'mem_gone'"), ("grp", "'g1'")] {
        kept_now(db, id, "养了一只猫").await;
        run(
            db,
            &format!(
                "UPDATE agent_memories SET invalid_at = now(), invalid_reason = {}, \
                 superseded_by = {by} WHERE id = '{id}'",
                if id == "none" { "''" } else { "NULL" }
            ),
        )
        .await;
    }
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
             created_at, updated_at) VALUES ('g1', {OWNER}, 'fact', '群里说的', 'chat', \
             'group:telegram:-100', now(), now(), now())"
        ),
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    for id in ["none", "away", "grp"] {
        let said = rows(db, id).await;
        let kinds: Vec<&str> = said.iter().map(|(kind, _, _)| kind.as_str()).collect();
        assert_eq!(kinds, ["memory.write", "memory.retire"], "{id}");
        assert_eq!(said[1].2["why"], "faded", "{id}");
        let by = (id == "away").then(|| json!("memory:mem_gone"));
        assert_eq!(said[1].2.get("by"), by.as_ref(), "{id}");
    }
    // What is here stays as it was.
    assert_eq!(
        cell(db, "away", "superseded_by").await.as_deref(),
        Some("mem_gone")
    );
    schema.drop().await;
}

/// A memory everything was taken in of is not opened again: with a body that
/// opens no more, being looked at would show. One the site has none of is
/// looked at each time.
#[tokio::test]
async fn a_memory_with_nothing_new_is_not_opened() {
    let Some(schema) = site("her_log_ends_seen").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    let mac = ("memory:s", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了一只猫")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    let had = state_of(db, "s").await;
    assert!(had.1.as_deref().is_some_and(|mark| mark.starts_with("3|")));
    run(db, "UPDATE agent_log_payloads SET sealed = '\\x00'").await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(state_of(db, "s").await, had);
    // The site's own row of it is nothing to take in either.
    by_another(
        db,
        &ROOT,
        ("memory:s", super::NODE),
        "memory.retire",
        json!({"at": 2, "why": "faded"}),
    )
    .await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(state_of(db, "s").await, had);
    // Something new of another end's is.
    by_another(db, &ROOT, mac, "memory.write", says("养了两只猫")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "s").await.0, "养了两只猫");
    schema.drop().await;
}

/// What nearly every memory on the site is: only the site ever wrote of it.
/// Read for the first time under these rules, with no mark, its digest is
/// byte for byte what it was, no row is written, and when its words changed
/// is kept with it as her log has it, nothing else of it touched.
#[tokio::test]
async fn one_only_the_site_wrote_is_left_as_it_was() {
    let Some(schema) = site("her_log_ends_first_read").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    // As a version before this one kept it: the row, its digest, no mark and
    // no word of when its words changed.
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, evidence, speaker, source, \
             venue, audience, concepts, valid_from, created_at, updated_at, happened, refs, \
             invalid_at, invalid_reason) VALUES \
             ('used', {OWNER}, 'fact', ' 养了一只猫叫年糕 ', '上周养了一只猫', 'user', 'chat', \
              'private', '[{OWNER}]', '[{{\"name\": \"年糕\", \"aliases\": [\"猫\"]}}]', \
              now() - interval '9 days', now() - interval '9 days', now() - interval '2 days', \
              '{{\"from\": \"2026-10\"}}', '[\"message:12\", \"message:5\"]', NULL, NULL), \
             ('gone', {OWNER}, 'fact', '周五有考试', NULL, 'agent', 'said', 'private', \
              '[{OWNER}]', '[]', now(), now(), now(), NULL, NULL, now(), 'faded'), \
             ('hers', NULL, 'knowledge', '听了一首慢歌', '{{\"about\": \"歌\"}}', 'agent', \
              'doing', 'own', '[]', '[]', now(), now(), now(), NULL, NULL, NULL, NULL); \
             INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
             VALUES ('used', E'说起宠物时\\n路过猫咖', now())"
        ),
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    // The digests as the version before this one made them, of the same
    // parts in the same shape.
    let before = |retired: bool, words: Value| {
        format!(
            "{}:{}",
            if retired { "retired" } else { "memory" },
            myriad_persona_sync::digest(&words)
        )
    };
    let had = [
        (
            "used",
            before(
                false,
                json!({"kind": "fact", "text": "养了一只猫叫年糕", "cues": ["年糕", "猫"],
                    "speaker": "partner", "source": "chat", "when": ["说起宠物时", "路过猫咖"],
                    "evidence": "上周养了一只猫", "refs": ["message:12", "message:5"],
                    "happened": {"from": "2026-10"}}),
            ),
        ),
        (
            "gone",
            before(
                true,
                json!({"kind": "fact", "text": "周五有考试", "cues": [], "speaker": "her",
                    "source": "said"}),
            ),
        ),
        (
            "hers",
            before(
                false,
                json!({"kind": "knowledge", "text": "听了一首慢歌", "cues": [], "speaker": "her",
                    "source": "doing", "evidence": "{\"about\": \"歌\"}"}),
            ),
        ),
    ];
    for (id, digest) in &had {
        assert_eq!(state_of(db, id).await.0.as_ref(), Some(digest), "{id}");
    }
    run(db, "UPDATE agent_memories SET words_at = NULL").await;
    let whole = async || {
        one(
            db,
            "SELECT string_agg((to_jsonb(m) - 'words_at')::text, '|' ORDER BY id) AS v \
             FROM agent_memories m",
        )
        .await
        .try_get::<String>("", "v")
        .unwrap()
    };
    let (was, rows_before) = (whole().await, count(db, "agent_log_rows").await);

    for _ in 0..2 {
        assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
        state::sync(db, &ROOT, OWNER).await.unwrap();
        for (id, digest) in &had {
            let (kept, mark) = state_of(db, id).await;
            assert_eq!(kept.as_ref(), Some(digest), "{id}");
            assert!(mark.is_some_and(|mark| mark.starts_with("3|")), "{id}");
            assert!(cell(db, id, "words_at").await.is_some(), "{id}");
        }
        assert_eq!(count(db, "agent_log_rows").await, rows_before);
        assert_eq!(whole().await, was);
    }
    schema.drop().await;
}

/// Changed here, and before her log is told another end writes the memory
/// again as it was, only to say more of it: the site's words stand, what
/// that end said beside them is taken, and both are what the log has then.
#[tokio::test]
async fn words_changed_here_outlive_a_write_back() {
    let Some(schema) = site("her_log_ends_write_back").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "w", "养了一只猫").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let first = rows(db, "w").await[0].2["wordsAt"].clone();
    assert!(
        crate::services::agent::memory::manage::update_any(db, "w", "养了两只猫")
            .await
            .unwrap()
    );
    let mut old = says("养了一只猫");
    old["wordsAt"] = first;
    old["evidence"] = json!("她说养了一只猫");
    by_another(db, &ROOT, ("memory:w", "dev_mac"), "memory.write", old).await;
    // Whichever comes first.
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "w").await, ("养了两只猫".to_string(), true));
    assert_eq!(
        cell(db, "w", "evidence").await.as_deref(),
        Some("她说养了一只猫")
    );
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let said = rows(db, "w").await;
    assert_eq!(said.len(), 3);
    assert_eq!(said[2].2["text"], "养了两只猫");
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    schema.drop().await;
}

/// Retired and put back here, then retired again: when the site last touched
/// a memory moves, when its words changed does not, so another end's change
/// made before that stands.
#[tokio::test]
async fn a_restore_does_not_make_old_words_newer() {
    let Some(schema) = site("her_log_ends_restore").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "r", "养了一只猫").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let words_at = cell(db, "r", "words_at").await;
    let mac = ("memory:r", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了两只猫")).await;
    use crate::services::agent::memory::unified;
    let ids = ["r".to_string()];
    unified::retire(db, OWNER, &ids, "superseded")
        .await
        .unwrap();
    run(
        db,
        "UPDATE agent_memories SET invalid_at = NULL, invalid_reason = NULL, \
         updated_at = now() + interval '1 second' WHERE id = 'r'",
    )
    .await;
    assert_eq!(cell(db, "r", "words_at").await, words_at);
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(kept_as(db, "r").await, ("养了两只猫".to_string(), true));
    schema.drop().await;
}

/// Her own memory, brought by a merge before 2026-12-22 under the owner's
/// account: what another end writes of it is taken like any other's, words
/// and retiring both. The row stays under that account.
#[tokio::test]
async fn her_own_memory_a_merge_brought_takes_words_written_elsewhere() {
    let Some(schema) = site("her_log_ends_own").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, speaker, valid_from, created_at, updated_at) VALUES \
             ('o', {OWNER}, 'knowledge', '听了一首慢歌', 'doing', 'own', '[]', '[]', 'agent', \
              now(), now(), now())"
        ),
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let write = async |kind: &str, body: Value| {
        let txn = sea_orm::TransactionTrait::begin(db).await.unwrap();
        let row = store::write_row_on(
            &txn,
            &ROOT,
            &owner,
            Owner::OWN,
            None,
            "memory:o",
            kind,
            &body,
            (myriad_persona_log::row::Author::Owner, None),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        run(
            db,
            &format!(
                "UPDATE agent_log_rows SET origin = 'dev_mac', \
                 envelope = jsonb_set(envelope, '{{origin}}', '\"dev_mac\"') WHERE id = '{}'",
                row.id
            ),
        )
        .await;
        take_in(db, &ROOT, &owner).await.unwrap()
    };
    let mut body = says("听了两首慢歌");
    body["kind"] = json!("knowledge");
    assert_eq!(write("memory.write", body).await, 1);
    assert_eq!(kept_as(db, "o").await, ("听了两首慢歌".to_string(), true));
    let retire = json!({"at": 3, "why": "faded"});
    assert_eq!(write("memory.retire", retire).await, 1);
    assert_eq!(kept_as(db, "o").await, ("听了两首慢歌".to_string(), false));
    assert_eq!(
        cell(db, "o", "user_id").await,
        Some(OWNER.to_string()),
        "the row is not moved"
    );
    schema.drop().await;
}

/// Under an id the site has something else by (a group's): what another end
/// wrote is not written over it, and nothing is kept of it, so the next
/// comparison does not say it is gone.
#[tokio::test]
async fn one_under_anothers_id_is_neither_written_nor_said_gone() {
    let Some(schema) = site("her_log_ends_other_id").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
             created_at, updated_at) VALUES ('x', {OWNER}, 'fact', '群里说的', 'chat', \
             'group:telegram:-100', now(), now(), now())"
        ),
    )
    .await;
    let mac = ("memory:x", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了一只猫")).await;
    for _ in 0..2 {
        assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
        assert_eq!(state_of(db, "x").await, (None, None));
        state::sync(db, &ROOT, OWNER).await.unwrap();
    }
    assert_eq!(kept_as(db, "x").await.0, "群里说的");
    assert_eq!(rows(db, "x").await.len(), 1);
    schema.drop().await;
}

/// Its cues as another end put them together while the site's own row is
/// being given some: both are kept, whichever is first.
#[tokio::test]
async fn cues_given_meanwhile_are_not_lost() {
    let Some(schema) = site("her_log_ends_cues_race").await else {
        return;
    };
    let db = &schema.db;
    kept_now(db, "c", "养了一只猫").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let mut body = says("养了一只猫");
    body["when"] = json!(["聊到旅行时"]);
    by_another(db, &ROOT, ("memory:c", "dev_mac"), "memory.write", body).await;
    let giving = sea_orm::TransactionTrait::begin(db).await.unwrap();
    crate::services::agent::memory::unified::keep_cues(&giving, "c", &["说起宠物时".into()])
        .await
        .unwrap();
    let taking = tokio::spawn({
        let (db, owner) = (db.clone(), owner(db).await);
        async move { take_in(&db, &ROOT, &owner).await.unwrap() }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    giving.commit().await.unwrap();
    assert_eq!(taking.await.unwrap(), 1);
    let kept = one(
        db,
        "SELECT cues FROM agent_memory_cues WHERE memory_id = 'c'",
    )
    .await;
    let both = myriad_merope::cues::merge(&["说起宠物时".into()], &["聊到旅行时".into()]);
    assert_eq!(kept.try_get::<String>("", "cues").unwrap(), both.join("\n"));
    schema.drop().await;
}

/// Why a memory is kept, put back here to what an older write said (by
/// hand, as a restore from a copy would): comparing writes nothing for it
/// and lets its mark go, and what another end wrote last is taken in again
/// then and there, not at the next batch. Once.
#[tokio::test]
async fn beside_put_back_to_an_older_write_is_taken_again_at_once() {
    let Some(schema) = site("her_log_ends_put_back").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    let (older, newer) = ("他说养了猫", "他说家里有只橘猫");
    let put = |evidence: &str| {
        format!("UPDATE agent_memories SET evidence = '{evidence}' WHERE id = 'm'")
    };
    kept_now(db, "m", "养了一只猫").await;
    run(db, &put(older)).await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let mut body = says("养了一只猫");
    body["evidence"] = json!(newer);
    by_another(db, &ROOT, ("memory:m", "dev_mac"), "memory.write", body).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    assert_eq!(cell(db, "m", "evidence").await.as_deref(), Some(newer));
    let marked = state_of(db, "m").await.1;
    assert!(marked.is_some());

    run(db, &put(older)).await;
    let synced = state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(synced.memories.to_look_at, 1);
    assert_eq!(cell(db, "m", "evidence").await.as_deref(), Some(newer));
    assert_eq!(state_of(db, "m").await.1, marked);
    let synced = state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(synced.memories.to_look_at, 0);
    assert_eq!(rows(db, "m").await.len(), 2);
    schema.drop().await;
}

/// A memory here no comparison has kept a state of, retired by another end:
/// comparing keeps a state of it and says only then that what her log has is
/// to be taken in. With more to compare than one transaction holds, and the
/// last of it refused, it is taken in all the same at the next comparison.
#[tokio::test]
async fn what_is_to_be_taken_in_is_not_lost_when_a_later_transaction_fails() {
    let Some(schema) = site("her_log_ends_later_fails").await else {
        return;
    };
    let db = &schema.db;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    kept_now(db, "m", "养了一只猫").await;
    let mac = ("memory:m", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了一只猫")).await;
    let retire = json!({"at": 2, "why": "superseded"});
    by_another(db, &ROOT, mac, "memory.retire", retire).await;
    for n in 0..state::AT_ONCE {
        kept_now(db, &format!("n{n}"), &format!("第{n}件事")).await;
    }
    // Once one transaction is kept, the next is refused.
    run(
        db,
        &format!(
            "CREATE FUNCTION refuse_later() RETURNS trigger LANGUAGE plpgsql AS \
               $$ BEGIN IF (SELECT COUNT(*) FROM agent_her_state_rows \
                            WHERE object LIKE 'memory:n%') >= {} \
                  THEN RAISE EXCEPTION 'not now'; END IF; RETURN NEW; END $$; \
             CREATE TRIGGER refuse_later BEFORE INSERT ON agent_her_state_rows FOR EACH ROW \
               WHEN (NEW.object LIKE 'memory:n%') EXECUTE FUNCTION refuse_later();",
            state::AT_ONCE - 1
        ),
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap_err();
    assert!(state_of(db, "m").await.0.is_some(), "kept in the first");
    assert_eq!(kept_as(db, "m").await, ("养了一只猫".to_string(), true));
    run(db, "DROP TRIGGER refuse_later ON agent_her_state_rows").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(kept_as(db, "m").await, ("养了一只猫".to_string(), false));
    schema.drop().await;
}

/// The owner has her forget `id` here, with every version of it, as
/// `memory::manage::forget_any` does (her log on, for the site owner).
async fn forget_here(db: &DatabaseConnection, id: &str) {
    super::super::test_settings::set(super::super::Settings {
        enabled: true,
        ..super::super::Settings::default()
    });
    let txn = sea_orm::TransactionTrait::begin(db).await.unwrap();
    crate::services::agent::merope::api::store::lock_persona_on(&txn)
        .await
        .unwrap();
    let ids = [id.to_string()];
    let cascade = crate::services::agent::memory::manage::gather(&txn, &ids, Vec::new())
        .await
        .unwrap();
    crate::services::agent::memory::manage::finish(&txn, Some(OWNER), &cascade, &[])
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// Another end's `id`, written as `text`, and replaced by `by` when given.
async fn written_there(db: &DatabaseConnection, id: &str, text: &str, by: Option<&str>) {
    let object = format!("memory:{id}");
    let mac = (object.as_str(), "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says(text)).await;
    if let Some(by) = by {
        let retire = json!({"at": 2, "why": "superseded", "by": format!("memory:{by}")});
        by_another(db, &ROOT, mac, "memory.retire", retire).await;
    }
}

/// The newest of a memory forgotten here, and older versions of it come from
/// another end after: none of them is kept, whether they come one batch at a
/// time (each names the one after it, the last the one forgotten) or in one.
#[tokio::test]
async fn older_versions_of_one_forgotten_here_are_not_kept_when_they_come() {
    let Some(schema) = site("her_log_ends_older_of_forgotten").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    // One batch at a time.
    written_there(db, "c", "养了三只猫", None).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    forget_here(db, "c").await;
    written_there(db, "b", "养了两只猫", Some("c")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    written_there(db, "a", "养了一只猫", Some("b")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(count(db, "agent_memories").await, 0);
    // In one.
    written_there(db, "z", "学了钢琴", None).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    forget_here(db, "z").await;
    written_there(db, "x", "学了吉他", Some("y")).await;
    written_there(db, "y", "学了小提琴", Some("z")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(count(db, "agent_memories").await, 0);
    // And not at the next batch either.
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(count(db, "agent_memories").await, 0);
    schema.drop().await;
}

/// Older versions of a memory come after another was forgotten here, one
/// they have nothing to do with: kept, replaced as they were, whether what
/// replaced them is here or has not come.
#[tokio::test]
async fn older_versions_come_as_ever_when_another_was_forgotten() {
    let Some(schema) = site("her_log_ends_older_of_other").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "u", "喜欢下雨天").await;
    kept_now(db, "here", "养了两只猫").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    forget_here(db, "u").await;
    written_there(db, "a", "养了一只猫", Some("here")).await;
    written_there(db, "p", "学了吉他", Some("not_come")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 2);
    assert_eq!(kept_as(db, "a").await, ("养了一只猫".to_string(), false));
    assert_eq!(
        cell(db, "a", "superseded_by").await.as_deref(),
        Some("here")
    );
    assert_eq!(kept_as(db, "p").await, ("学了吉他".to_string(), false));
    assert_eq!(
        cell(db, "p", "superseded_by").await.as_deref(),
        Some("not_come")
    );
    schema.drop().await;
}

/// A memory replaced, then put back in use, by another end, and what
/// replaced it forgotten here: it and an older version naming it come in one
/// batch, and both are kept, the older one replaced by it. A line of
/// replacing stops at one put back.
#[tokio::test]
async fn older_versions_of_one_put_back_are_kept_though_what_replaced_it_was_forgotten() {
    let Some(schema) = site("her_log_ends_by_put_back").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    written_there(db, "c", "养了三只猫", None).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 1);
    forget_here(db, "c").await;
    written_there(db, "b", "养了两只猫", Some("c")).await;
    let mac = ("memory:b", "dev_mac");
    by_another(db, &ROOT, mac, "memory.restore", json!({"at": 3})).await;
    written_there(db, "a", "养了一只猫", Some("b")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 2);
    assert_eq!(kept_as(db, "a").await, ("养了一只猫".to_string(), false));
    assert_eq!(cell(db, "a", "superseded_by").await.as_deref(), Some("b"));
    assert_eq!(kept_as(db, "b").await, ("养了两只猫".to_string(), true));
    schema.drop().await;
}

/// What replaced a memory, never here, forgotten by another end (every row
/// her log has of it forgotten), and an older version naming it comes in
/// the same batch: it is not kept, as if it had been forgotten here.
#[tokio::test]
async fn older_versions_of_one_forgotten_elsewhere_are_not_kept_when_they_come() {
    let Some(schema) = site("her_log_ends_by_forgotten_there").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    written_there(db, "c", "养了三只猫", None).await;
    store::forget(db, &owner, &owner.personal(), "memory:c")
        .await
        .unwrap();
    written_there(db, "a", "养了一只猫", Some("c")).await;
    take_in(db, &ROOT, &owner).await.unwrap();
    assert_eq!(count(db, "agent_memories").await, 0);
    schema.drop().await;
}

/// What replaced a memory is here, and an old mark of one forgotten here is
/// under its id too (an earlier one of that id): an older version naming it
/// comes, and is kept, replaced by it, with no mark of its own. One here is
/// asked of before one forgotten here.
#[tokio::test]
async fn older_versions_of_one_here_are_kept_though_its_id_was_forgotten_before() {
    let Some(schema) = site("her_log_ends_by_here_first").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "c", "养了三只猫").await;
    run(
        db,
        &format!(
            "INSERT INTO agent_forgotten (user_id, what, mark, forgotten_at) \
             VALUES ({OWNER}, 'memory', 'c', now() - interval '1 day')"
        ),
    )
    .await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    written_there(db, "a", "养了一只猫", Some("c")).await;
    take_in(db, &ROOT, &owner).await.unwrap();
    assert_eq!(kept_as(db, "a").await, ("养了一只猫".to_string(), false));
    assert_eq!(cell(db, "a", "superseded_by").await.as_deref(), Some("c"));
    assert_eq!(kept_as(db, "c").await, ("养了三只猫".to_string(), true));
    assert_eq!(
        count(db, "agent_forgotten WHERE what = 'memory' AND mark = 'a'").await,
        0
    );
    schema.drop().await;
}

/// Three versions of one memory another end wrote, the first two replaced,
/// come in one batch, none of them ever here: all three are kept, the
/// replaced ones as replaced (by what, and why), so the line is whole; and
/// forgetting the newest here forgets all three, here and in her log.
#[tokio::test]
async fn versions_that_come_replaced_are_kept_and_go_with_the_newest() {
    let Some(schema) = site("her_log_ends_replaced_come").await else {
        return;
    };
    super::super::test_settings::set(super::super::Settings {
        enabled: true,
        ..super::super::Settings::default()
    });
    let db = &schema.db;
    let owner = owner(db).await;
    for (id, text, by) in [
        ("a", "养了一只猫", Some("b")),
        ("b", "养了两只猫", Some("c")),
        ("c", "养了三只猫", None),
    ] {
        let object = format!("memory:{id}");
        let mac = (object.as_str(), "dev_mac");
        by_another(db, &ROOT, mac, "memory.write", says(text)).await;
        if let Some(by) = by {
            let retire = json!({"at": 2, "why": "superseded", "by": format!("memory:{by}")});
            by_another(db, &ROOT, mac, "memory.retire", retire).await;
        }
    }
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 3);
    for (id, by) in [("a", Some("b")), ("b", Some("c")), ("c", None)] {
        assert_eq!(cell(db, id, "superseded_by").await.as_deref(), by, "{id}");
        assert_eq!(
            cell(db, id, "invalid_reason").await.as_deref(),
            by.map(|_| "superseded"),
            "{id}"
        );
        assert_eq!(
            cell(db, id, "invalid_at IS NOT NULL").await.as_deref(),
            Some(if by.is_some() { "true" } else { "false" }),
            "{id}"
        );
    }
    for _ in 0..2 {
        state::sync(db, &ROOT, OWNER).await.unwrap();
        assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    }
    for id in ["a", "b", "c"] {
        assert_eq!(
            rows(db, id).await.len(),
            if id == "c" { 1 } else { 2 },
            "{id}"
        );
    }

    forget_here(db, "c").await;
    assert_eq!(count(db, "agent_memories").await, 0);
    assert_eq!(
        count(
            db,
            "agent_log_rows WHERE object LIKE 'memory:%' AND kind <> 'forget' AND NOT forgotten"
        )
        .await,
        0
    );
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(count(db, "agent_memories").await, 0);
    schema.drop().await;
}

/// A taking in that did not all go through (one memory refused, once) is
/// done again at the next comparison, with no batch from another end; the
/// rest went through the first time. The first comparison after the server
/// starts takes in too.
#[tokio::test]
async fn a_taking_in_that_failed_is_done_again_at_the_next_comparison() {
    let Some(schema) = site("her_log_ends_again").await else {
        return;
    };
    let db = &schema.db;
    written_there(db, "m", "养了一只猫", None).await;
    written_there(db, "n", "学了钢琴", None).await;
    run(
        db,
        "CREATE SEQUENCE refuse_once; \
         CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN IF nextval('refuse_once') = 1 THEN RAISE EXCEPTION 'not now'; END IF; \
              RETURN NEW; END $$; \
         CREATE TRIGGER refuse_once BEFORE INSERT ON agent_memories FOR EACH ROW \
           WHEN (NEW.id = 'm') EXECUTE FUNCTION refuse_once();",
    )
    .await;
    super::super::again::start();
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'm'").await, 0);
    assert_eq!(count(db, "agent_memories WHERE id = 'n'").await, 1);
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'm'").await, 1);
    // Done: the next comparison takes nothing in.
    written_there(db, "o", "学了吉他", None).await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'o'").await, 0);
    schema.drop().await;
}

/// So with a record another end wrote: one not taken in the first time is
/// at the next comparison, with no batch come since.
#[tokio::test]
async fn a_record_that_was_not_taken_in_is_at_the_next_comparison() {
    let Some(schema) = site("her_log_records_again").await else {
        return;
    };
    let db = &schema.db;
    let at = crate::clock::now().timestamp_millis();
    let entry = json!({
        "at": at,
        "format": myriad_persona_sync::FORMAT_VERSION,
        "kind": "diary",
        "id": "d9",
        "state": "live",
        "body": {"content": "下雨的那天", "source": "chat", "createdAt": at, "subject": "owner"},
    });
    by_another(
        db,
        &ROOT,
        ("state:diary:d9", "dev_mac"),
        "state.write",
        entry,
    )
    .await;
    run(
        db,
        "CREATE SEQUENCE refuse_once; \
         CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN IF nextval('refuse_once') = 1 THEN RAISE EXCEPTION 'not now'; END IF; \
              RETURN NEW; END $$; \
         CREATE TRIGGER refuse_once BEFORE INSERT ON agent_diary FOR EACH ROW \
           EXECUTE FUNCTION refuse_once();",
    )
    .await;
    super::super::again::start();
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_diary WHERE id = 'd9'").await, 0);
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_diary WHERE id = 'd9'").await, 1);
    schema.drop().await;
}

/// While her mind is on another end nothing here is compared, and what was
/// not taken in is still tried again every minute, with no batch come since;
/// what is here meanwhile is not written.
#[tokio::test]
async fn what_was_not_taken_in_is_tried_again_while_her_mind_is_elsewhere() {
    use super::super::{NODE, Settings, again, lease, pen};
    let _minds = lease::minds_go_to_devices_in_test(true);
    let Some(schema) = site("her_log_again_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    pen::reset_for_test();
    let held = lease::current(db).await.unwrap();
    assert!(held.held_by(NODE));
    let issued = store::next_rev(db).await.unwrap();
    run(
        db,
        &format!(
            "INSERT INTO agent_lease_grants (epoch, holder, issued, how, from_holder, created_at) \
             VALUES ({}, 'dev_mac', '{issued}', 'handover', '{NODE}', now())",
            held.epoch + 1
        ),
    )
    .await;
    let settings = Settings {
        enabled: true,
        ..Settings::default()
    };
    pen::settle_for(db, &settings, Some(OWNER)).await.unwrap();
    assert!(!pen::here());

    written_there(db, "m", "养了一只猫", None).await;
    // The owner's to write wherever her mind is.
    run(
        db,
        r#"INSERT INTO agent_persona
             (id, name, personality, zone, field_revs, persona_json, visual_profile, updated_at)
           VALUES ('site', 'Merope', '安静', 'Asia/Tokyo', '{}', '{}'::jsonb,
             '{"activeOutfitId":"default","wardrobe":[
               {"id":"default","clothingStyle":"everyday","outfit":{"top":"白衬衫"}}]}'::jsonb,
             now())"#,
    )
    .await;
    let written_here = format!("agent_log_rows WHERE origin = '{NODE}'");
    run(
        db,
        "CREATE SEQUENCE refuse_once; \
         CREATE FUNCTION refuse_once() RETURNS trigger LANGUAGE plpgsql AS \
           $$ BEGIN IF nextval('refuse_once') = 1 THEN RAISE EXCEPTION 'not now'; END IF; \
              RETURN NEW; END $$; \
         CREATE TRIGGER refuse_once BEFORE INSERT ON agent_memories FOR EACH ROW \
           EXECUTE FUNCTION refuse_once();",
    )
    .await;
    again::start();
    state::each_minute(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'm'").await, 0);
    state::each_minute(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'm'").await, 1);
    // Done: nothing is taken in, nor was anything compared.
    written_there(db, "o", "学了钢琴", None).await;
    state::each_minute(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(count(db, "agent_memories WHERE id = 'o'").await, 0);
    assert_eq!(count(db, &written_here).await, 0);
    pen::reset_for_test();
    state::each_minute(db, &ROOT, OWNER).await.unwrap();
    assert!(
        count(db, &written_here).await > 0,
        "compared once she is here"
    );
    schema.drop().await;
}

/// A memory the site keeps as replaced by one not here, and another end's
/// retiring of it that names nothing in its place (one written before the
/// name went out): taken in, the name stays, while it is the same retiring.
/// Put back in use on another end, then retired again naming nothing, it is
/// another: the name goes.
#[tokio::test]
async fn a_name_of_one_not_here_stays_when_a_retiring_without_one_comes() {
    let Some(schema) = site("her_log_ends_by_kept_here").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    replaced_by(db, "old", "not_here").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let retire = json!({"at": 2, "why": "superseded"});
    by_another(
        db,
        &ROOT,
        ("memory:old", "dev_mac"),
        "memory.retire",
        retire,
    )
    .await;
    take_in(db, &ROOT, &owner).await.unwrap();
    assert_eq!(
        cell(db, "old", "superseded_by").await.as_deref(),
        Some("not_here")
    );
    assert_eq!(kept_as(db, "old").await, ("养了一只猫".to_string(), false));

    let mac = ("memory:old", "dev_mac");
    let at = crate::clock::now().timestamp_millis();
    by_another(db, &ROOT, mac, "memory.restore", json!({"at": at - 1})).await;
    let retire = json!({"at": at, "why": "superseded"});
    by_another(db, &ROOT, mac, "memory.retire", retire).await;
    take_in(db, &ROOT, &owner).await.unwrap();
    assert_eq!(cell(db, "old", "superseded_by").await, None);
    assert_eq!(kept_as(db, "old").await, ("养了一只猫".to_string(), false));
    schema.drop().await;
}

/// The site's `id`, replaced by `by` (which may not be here).
async fn replaced_by(db: &DatabaseConnection, id: &str, by: &str) {
    kept_now(db, id, "养了一只猫").await;
    run(
        db,
        &format!(
            "UPDATE agent_memories SET invalid_at = now(), invalid_reason = 'superseded', \
             superseded_by = '{by}' WHERE id = '{id}'"
        ),
    )
    .await;
}

/// What the site's retiring of `id` in her log says replaced it.
async fn retired_by(db: &DatabaseConnection, id: &str) -> Value {
    let retired = rows(db, id)
        .await
        .into_iter()
        .find(|(kind, ..)| kind == "memory.retire")
        .expect("retired in her log");
    retired.2.get("by").cloned().unwrap_or(Value::Null)
}

/// What took its place is not here (not come yet, or forgotten here): it is
/// named all the same, or another end would read it as surely taken back.
#[tokio::test]
async fn a_memory_replaced_by_one_not_here_goes_out_naming_it() {
    let Some(schema) = site("her_log_ends_by_missing").await else {
        return;
    };
    let db = &schema.db;
    replaced_by(db, "old", "not_here").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(retired_by(db, "old").await, json!("memory:not_here"));
    schema.drop().await;
}

/// What took its place is one her log keeps too: named.
#[tokio::test]
async fn a_memory_replaced_by_one_her_log_keeps_goes_out_naming_it() {
    let Some(schema) = site("her_log_ends_by_kept").await else {
        return;
    };
    let db = &schema.db;
    kept_now(db, "new", "养了两只猫").await;
    replaced_by(db, "old", "new").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(retired_by(db, "old").await, json!("memory:new"));
    schema.drop().await;
}

/// What took its place is here but not her log's to tell (a group's): not
/// named, as before.
#[tokio::test]
async fn a_memory_replaced_by_one_not_its_to_tell_goes_out_without_it() {
    let Some(schema) = site("her_log_ends_by_group").await else {
        return;
    };
    let db = &schema.db;
    run(
        db,
        &format!(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
             concepts, valid_from, created_at, updated_at) VALUES ('in_group', {OWNER}, 'fact', \
             '群里说养了两只猫', 'chat', 'group:7', '[{OWNER}]', '[]', now(), now(), now())"
        ),
    )
    .await;
    replaced_by(db, "old", "in_group").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    assert_eq!(retired_by(db, "old").await, Value::Null);
    schema.drop().await;
}

/// Her log, taken in and compared by several at once while something else is
/// at her memories (`persona_sync::lease::order`).
pub(crate) mod racing {
    use super::*;

    /// Her log of `user`'s, with four memories another end forgot since.
    pub(crate) async fn start(db: &DatabaseConnection, user: i32) -> Owner {
        for n in 0..4 {
            db.execute_unprepared(&format!(
                "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, audience, \
                 concepts, valid_from, created_at, updated_at) VALUES ('gone_{n}', {user}, 'fact', \
                 '要忘掉的第 {n} 条', 'chat', 'private', '[{user}]', '[]', now(), now(), now())"
            ))
            .await
            .unwrap();
        }
        store::start(db, user).await.unwrap();
        super::super::super::test_partner::give(db, user, super::super::carried_tests::PARTNER)
            .await;
        let owner = super::super::super::owner(db, user).await.unwrap();
        state::sync(db, &ROOT, user).await.unwrap();
        for n in 0..4 {
            store::forget(db, &owner, &owner.personal(), &format!("memory:gone_{n}"))
                .await
                .unwrap();
        }
        owner
    }

    /// `body`, a `memory.write` of `object` another end (`dev_mac`) wrote in
    /// the site owner's (41) talk with her.
    pub(crate) async fn from_another_end(db: &DatabaseConnection, object: &str, body: Value) {
        by_another(db, &ROOT, (object, "dev_mac"), "memory.write", body).await;
    }

    pub(crate) async fn round(db: &DatabaseConnection, owner: &Owner) {
        take_in(db, &ROOT, owner).await.unwrap();
        state::sync(db, &ROOT, owner.user).await.unwrap();
    }
}

/// She is cleared from the site, or lives elsewhere and was: her log, with
/// another end's rows of her memories in it, does not bring them back.
#[tokio::test]
async fn her_log_does_not_bring_back_one_she_was_cleared_of() {
    let Some(schema) = site("her_log_ends_cleared").await else {
        return;
    };
    let db = &schema.db;
    let owner = owner(db).await;
    kept_now(db, "here", "养了一只猫").await;
    state::sync(db, &ROOT, OWNER).await.unwrap();
    let mac = ("memory:there", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了两只猫")).await;
    let mac = ("memory:here", "dev_mac");
    by_another(db, &ROOT, mac, "memory.write", says("养了三只猫")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 2);
    run(db, "DELETE FROM agent_memories").await;
    for _ in 0..2 {
        assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
        assert_eq!(count(db, "agent_memories").await, 0);
    }
    // Not when another end says something of them since, either.
    by_another(db, &ROOT, mac, "memory.write", says("养了四只猫")).await;
    assert_eq!(take_in(db, &ROOT, &owner).await.unwrap(), 0);
    assert_eq!(count(db, "agent_memories").await, 0);
    schema.drop().await;
}
