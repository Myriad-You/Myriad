//! When the words of a memory changed (`words_at`) is kept by every path
//! that writes them and by no other: whose words stand between her ends goes
//! by it, so one that says so for nothing makes old words read as new ones
//! (temporary tables on a real database; skipped without one).

use super::super::manage;
use super::db_tests::{fact, temp_db};
use super::*;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};

type At = Option<chrono::DateTime<chrono::FixedOffset>>;

/// When its words changed, and when it was last touched.
async fn of(db: &DatabaseConnection, id: &str) -> (At, At) {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT words_at, updated_at FROM agent_memories WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "words_at").unwrap(),
        Some(row.try_get("", "updated_at").unwrap()),
    )
}

/// Every path that makes a memory says when, and an edit says when again:
/// later than before though the clock is behind, and not for a save that
/// changed nothing.
#[tokio::test]
async fn whatever_writes_words_says_when() {
    let Some(db) = temp_db().await else {
        return;
    };
    let learned = remember(&db, fact(7, "喜欢藏红花茶"))
        .await
        .unwrap()
        .unwrap();
    let own = remember_own(&db, "听了一首慢歌", "歌", Vec::new(), OWN_EXPERIENCE)
        .await
        .unwrap()
        .unwrap();
    let group = remember_in_venue(&db, "group:telegram:-100", "他爱拼模型", "他说的", "group")
        .await
        .unwrap()
        .unwrap();
    for id in [&learned, &own, &group] {
        let (words, touched) = of(&db, id).await;
        assert_eq!(words, touched, "{id}");
        assert!(words.is_some(), "{id}");
    }
    // Of a day gone by: when it was written, not the day.
    let day = chrono::NaiveDate::from_ymd_opt(2026, 10, 2).unwrap();
    assert!(write_own_day(&db, day, "看了一天雨").await.unwrap());
    let (day_at, _) = of(&db, "day_2026-10-02").await;
    assert!(crate::clock::now().fixed_offset() - day_at.unwrap() < chrono::Duration::minutes(1));

    // Saved as it was, down to the spaces around it.
    let before = of(&db, &learned).await;
    assert!(
        manage::update_any(&db, &learned, " 喜欢藏红花茶 \n")
            .await
            .unwrap()
    );
    assert_eq!(of(&db, &learned).await.0, before.0);
    // Changed.
    assert!(
        manage::update_any(&db, &learned, "喜欢薄荷茶")
            .await
            .unwrap()
    );
    let changed = of(&db, &learned).await;
    assert!(changed.0 > before.0);
    assert_eq!(changed.0, changed.1);
    // Changed again by a clock that is behind.
    db.execute_unprepared("UPDATE agent_memories SET words_at = NOW() + INTERVAL '2 hours'")
        .await
        .unwrap();
    let ahead = of(&db, &learned).await.0.unwrap();
    assert!(manage::update_any(&db, &learned, "喜欢绿茶").await.unwrap());
    assert_eq!(
        of(&db, &learned).await.0,
        Some(ahead + chrono::Duration::milliseconds(1))
    );
    // One from before that was never said: said from now on, when changed.
    db.execute_unprepared("UPDATE agent_memories SET words_at = NULL")
        .await
        .unwrap();
    assert!(manage::update_any(&db, &learned, "喜欢绿茶").await.unwrap());
    assert_eq!(of(&db, &learned).await.0, None);
    assert!(manage::update_any(&db, &learned, "喜欢红茶").await.unwrap());
    assert!(of(&db, &learned).await.0.is_some());
}

/// Coming up again, retired, and given the words it is found by: touched, its
/// words are as old as they were.
#[tokio::test]
async fn what_only_touches_one_does_not_say_its_words_changed() {
    let Some(db) = temp_db().await else {
        return;
    };
    let id = remember(&db, fact(7, "喜欢藏红花茶"))
        .await
        .unwrap()
        .unwrap();
    let words = of(&db, &id).await.0;
    let found_by = vec![Concept {
        name: "茶".into(),
        aliases: vec!["藏红花".into()],
    }];
    assert!(refresh(&db, 7, &id).await.unwrap());
    let refreshed = of(&db, &id).await;
    assert_eq!(refreshed.0, words, "it came up again");
    assert!(refreshed.1 > words);
    fill_concepts(&db, 7, &id, found_by).await.unwrap();
    assert_eq!(of(&db, &id).await.0, words, "found by more words");
    retire(&db, 7, std::slice::from_ref(&id), "superseded")
        .await
        .unwrap();
    assert_eq!(of(&db, &id).await.0, words, "retired");
}

/// Every place in the source that writes the words of a memory is one of
/// these, each of which says when they changed. One more must say so too,
/// and be named here.
#[test]
fn every_place_that_writes_words_is_known_to_say_when() {
    const KNOWN: [(&str, usize); 6] = [
        ("services/agent/memory/manage.rs", 1),
        ("services/agent/memory/unified.rs", 1),
        ("services/agent/memory/unified/own.rs", 2),
        ("services/agent/memory/unified/venue.rs", 1),
        ("services/her_log/memories.rs", 2),
        ("services/persona_sync/import.rs", 1),
    ];
    // A merge writes and rewrites in one statement.
    const MERGE: (&str, usize) = ("services/persona_sync/merge.rs", 1);
    fn sources(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut found = std::collections::BTreeMap::new();
    for path in files {
        let at = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let test = |part: &str| part.ends_with("tests.rs") || part == "tests";
        if at.split('/').any(test) || at.contains("memory_bench") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // What the tests at the end of a file write is not the site's.
        let many = writes(text.split("#[cfg(test)]\nmod tests {").next().unwrap());
        if many > 0 {
            found.insert(at, many);
        }
    }
    let known: std::collections::BTreeMap<String, usize> = KNOWN
        .into_iter()
        .chain([MERGE])
        .map(|(at, many)| (at.to_string(), many))
        .collect();
    assert_eq!(found, known);
}

/// How many places in `text` write the words of a memory: a statement of SQL
/// or a model of the entity that names them.
fn writes(text: &str) -> usize {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut many = 0;
    for at in flat.match_indices("INSERT INTO agent_memories (") {
        let columns = flat[at.0..].split(')').next().unwrap_or_default();
        many += usize::from(columns.contains("content"));
    }
    for at in flat.match_indices("UPDATE agent_memories") {
        let statement = flat[at.0..].split('"').next().unwrap_or_default();
        let set = statement.split(" WHERE ").next().unwrap_or_default();
        many += usize::from(set.contains("content =") || set.contains(" kind ="));
    }
    // The entity's: filled in where it is made, or a column at a time.
    for at in flat.match_indices("agent_memories::ActiveModel") {
        let body = &flat[at.0..];
        let body = body.split(".exec").next().unwrap_or_default();
        many += usize::from(body.contains("content: Set(") || body.contains(".content = Set("));
    }
    many
}
