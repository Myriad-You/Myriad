//! Her nodes written from private talk (placing a stretch, what going over
//! it keeps, sorting, her upkeep, forgetting), on a database of their own
//! (`MYRIAD_MEDIA_TEST_DATABASE_URL`, an isolated schema each), with the
//! model's answers given by the test (`channel_group::g0`).

use std::collections::VecDeque;

use chrono::Duration;
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::{Value, json};

use super::facts::GoesUnder;
use super::placing::{self, Line};
use super::{Author, RowIn, audience, facts, forget, heads, inbox, read, sorting, upkeep, write};
use crate::services::agent::memory::unified::Audience;
use crate::services::agent::merope::chat_remember::{ChatMemoryUpdate, ChatMemoryUpdates};
use crate::services::agent::merope::keeping;
use crate::services::agent::merope::store::{self, Keep};
use crate::services::channel_group::g0;
use crate::services::her_log::pen;

pub(super) const OTHER: i32 = 7;

pub(super) async fn schema(prefix: &str) -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared("INSERT INTO users (id, username) VALUES (1, 'one'), (7, 'seven')")
        .await
        .unwrap();
    Some(schema)
}

pub(super) async fn count(db: &DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap()
}

/// A world whose model gives `answers`, by operation, in order.
pub(super) fn answering(answers: &[(&str, &str)]) {
    let mut world = g0::World::new(0.5);
    for (operation, answer) in answers {
        world
            .models
            .entry(operation.to_string())
            .or_default()
            .push_back(Some(answer.to_string()));
    }
    g0::enter(world);
}

/// The model calls the world was asked, by operation.
pub(super) fn asked(operation: &str) -> usize {
    let world = g0::leave().expect("a world");
    world
        .log
        .iter()
        .filter(|line| line["kind"] == "model" && line["what"]["operation"] == operation)
        .count()
}

pub(super) fn talk() -> String {
    audience::private_talk(OTHER, None)
}

/// A topic she keeps in account 7's talk, with facts on it.
pub(super) async fn topic(db: &DatabaseConnection, name: &str, facts: &[(&str, &str)]) -> String {
    let made = myriad_nodes::entries::fact_rows(
        serde_json::from_value(json!({
            "audience": talk(),
            "start": {"name": name},
            "facts": facts.iter().map(|(memory, text)| json!({"memory": memory, "text": text, "saidBy": ["partner"]})).collect::<Vec<_>>(),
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
    let thought = pen::think().unwrap();
    write::write(db, OTHER, &talk(), &rows, Some(&thought))
        .await
        .unwrap();
    made.node
}

pub(super) fn line(id: i32, theirs: bool, text: &str, minutes: i64) -> Line {
    Line {
        id,
        theirs,
        text: text.into(),
        at: (crate::clock::now() - Duration::minutes(60 - minutes)).fixed_offset(),
    }
}

pub(super) fn update(
    text: &str,
    supersedes: &[&str],
    topic: Option<GoesUnder>,
) -> ChatMemoryUpdate {
    ChatMemoryUpdate {
        standing: Default::default(),
        fact: Some(text.into()),
        supersedes: supersedes.iter().map(|old| old.to_string()).collect(),
        evidence: Some(text.into()),
        concepts: Vec::new(),
        cues: Vec::new(),
        topic,
    }
}

/// What going over a stretch kept, written as it is today, then put on her
/// nodes as it is after.
pub(super) async fn settle(db: &DatabaseConnection, updates: Vec<ChatMemoryUpdate>) {
    let present = Audience::private(OTHER);
    let transaction = db.begin().await.unwrap();
    for update in &updates {
        store::apply_chat_memory_update_on(
            &transaction,
            OTHER,
            crate::clock::now().fixed_offset(),
            update,
            &present,
            Keep::Lasting,
        )
        .await
        .unwrap();
    }
    transaction.commit().await.unwrap();
    let updates = ChatMemoryUpdates {
        updates,
        ..ChatMemoryUpdates::default()
    };
    facts::settled(db, OTHER, None, &present, &updates).await;
}

pub(super) async fn memory_id(db: &DatabaseConnection, content: &str) -> String {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT id FROM agent_memories WHERE content = $1",
        [content.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "id")
    .unwrap()
}

/// Where a memory was put: how, and the name of its node.
pub(super) async fn placed(
    db: &DatabaseConnection,
    content: &str,
) -> Option<(String, Option<String>)> {
    let id = memory_id(db, content).await;
    let placement = super::placements::placement(db, &id).await.unwrap()?;
    let name = match &placement.node_id {
        Some(node) => read::heads(db, OTHER, &talk(), None)
            .await
            .unwrap()
            .into_iter()
            .find(|head| &head.node_id == node)
            .and_then(|head| head.name),
        None => None,
    };
    Some((placement.how.as_str().to_string(), name))
}

/// The old topic tables, as names: each topic, and each memory's topic.
pub(super) async fn old_tables(
    db: &DatabaseConnection,
) -> (Vec<String>, Vec<(String, Option<String>)>) {
    let topics = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT name FROM agent_topic_nodes ORDER BY name",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| row.try_get("", "name").unwrap())
        .collect();
    let under = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT m.content, t.name FROM agent_memory_topics p \
             JOIN agent_memories m ON m.id = p.memory_id \
             LEFT JOIN agent_topic_nodes t ON t.user_id = p.user_id AND t.id = p.topic_id \
             ORDER BY m.content",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get("", "content").unwrap(),
                row.try_get("", "name").unwrap(),
            )
        })
        .collect();
    (topics, under)
}

pub(super) fn kept_today() -> Vec<ChatMemoryUpdate> {
    vec![
        update(
            "has a snake plant",
            &[],
            Some(GoesUnder::New {
                name: "their plants".into(),
                aliases: Vec::new(),
            }),
        ),
        update(
            "bought a fern",
            &[],
            Some(GoesUnder::New {
                name: "Their  Plants".into(),
                aliases: vec!["greenery".into()],
            }),
        ),
        update("lives in Austin", &[], Some(GoesUnder::AboutThem)),
        update("had a long day", &[], Some(GoesUnder::Nowhere)),
    ]
}

#[tokio::test]
async fn a_stretch_is_cut_into_spans_on_her_nodes_and_the_inbox() {
    let Some(schema) = schema("memory_nodes_placing").await else {
        return;
    };
    let db = &schema.db;
    let plants = topic(db, "houseplants", &[("m0", "has a fern")]).await;
    let stretch = vec![
        line(101, true, "my fern got new leaves", 0),
        line(102, false, "that's lovely", 1),
        line(103, true, "also I'm off to Kyoto next week", 2),
        line(104, false, "have a good trip!", 3),
    ];
    answering(&[(
        "memory_node_place",
        r#"{"spans":[{"start":1,"node":"n1","gist":"their fern grows"},{"start":3,"node":null,"gist":"a trip to Kyoto"}]}"#,
    )]);
    let used = placing::place(db, OTHER, None, &stretch).await;
    assert_eq!(asked("memory_node_place"), 1);
    assert_eq!(used, vec![plants.clone()]);
    let spans = read::node(db, OTHER, &talk(), &plants)
        .await
        .unwrap()
        .unwrap()["spans"]
        .clone();
    assert_eq!(spans.as_array().unwrap().len(), 1);
    assert_eq!(spans[0]["text"], "their fern grows");
    assert_eq!(spans[0]["refs"], json!(["message:101", "message:102"]));
    assert_eq!(spans[0]["saidBy"], json!(["her", "partner"]));
    let waiting = inbox::waiting(db, OTHER, &talk(), 10).await.unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].id, "message:103");
    assert_eq!(waiting[0].text, "a trip to Kyoto");
    assert_eq!(waiting[0].refs, ["message:103", "message:104"]);

    // Gone over again (a retry): nothing new, no call, the same nodes.
    answering(&[]);
    assert_eq!(
        placing::place(db, OTHER, None, &stretch).await,
        vec![plants.clone()]
    );
    assert_eq!(asked("memory_node_place"), 0);

    // An answer that does not read writes nothing.
    let rows = "SELECT COUNT(*) AS n FROM agent_node_rows";
    let before = count(db, rows).await;
    answering(&[("memory_node_place", "I would put it with the plants")]);
    let more = vec![line(105, true, "the cactus is fine too", 4)];
    assert!(placing::place(db, OTHER, None, &more).await.is_empty());
    assert_eq!(asked("memory_node_place"), 1);
    assert_eq!(count(db, rows).await, before);
    assert_eq!(
        inbox::waiting(db, OTHER, &talk(), 10).await.unwrap().len(),
        1
    );
    schema.drop().await;
}

#[tokio::test]
async fn what_going_over_keeps_goes_on_her_nodes() {
    let Some(schema) = schema("memory_nodes_settled").await else {
        return;
    };
    let db = &schema.db;
    settle(db, kept_today()).await;
    let plants = Some(("node".to_string(), Some("their plants".to_string())));
    assert_eq!(placed(db, "has a snake plant").await, plants);
    assert_eq!(
        placed(db, "bought a fern").await,
        plants,
        "one name, one node"
    );
    assert_eq!(
        placed(db, "lives in Austin").await,
        Some(("about".into(), Some("seven".into())))
    );
    assert_eq!(
        placed(db, "had a long day").await,
        Some(("nowhere".into(), None))
    );
    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    assert_eq!(heads.len(), 2, "their plants and 「关于你」");
    let topic = heads
        .iter()
        .find(|head| head.kind.as_deref() == Some("topic"))
        .unwrap();
    assert_eq!(topic.aliases, ["greenery"]);
    let entries = read::entries(db, OTHER, &talk(), &topic.node_id)
        .await
        .unwrap();
    let memories: Vec<String> = entries
        .iter()
        .flat_map(|entry| entry.memories.clone())
        .collect();
    assert_eq!(
        memories,
        [
            memory_id(db, "has a snake plant").await,
            memory_id(db, "bought a fern").await
        ]
    );
    assert!(entries.iter().all(|entry| entry.said_by == ["partner"]));
    let person = heads
        .iter()
        .find(|head| head.kind.as_deref() == Some("person"))
        .unwrap();
    assert_eq!(person.node_key.as_deref(), Some("person:7"));

    // What replaces a fact goes where it was, whatever was decided for it.
    settle(
        db,
        vec![update(
            "has two snake plants",
            &["has a snake plant"],
            Some(GoesUnder::Nowhere),
        )],
    )
    .await;
    assert_eq!(placed(db, "has two snake plants").await, plants);
    // The old tables are no longer written.
    let (topics, under) = old_tables(db).await;
    assert!(topics.is_empty() && under.is_empty());
    schema.drop().await;
}

#[tokio::test]
async fn what_she_knew_before_is_sorted_onto_her_nodes() {
    let Some(schema) = schema("memory_nodes_sorting").await else {
        return;
    };
    let db = &schema.db;
    topic(db, "their plants", &[("m0", "has a cactus")]).await;
    db.execute_unprepared(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
         created_at, updated_at) VALUES \
         ('s1', 7, 'fact', 'bought a fern', 'chat', 'private', now(), now() - interval '3 day', now()), \
         ('s2', 7, 'fact', 'sees Dr. Lee', 'chat', 'private', now(), now() - interval '2 day', now()), \
         ('s3', 7, 'fact', 'cannot eat mango', 'import', 'private', now(), now() - interval '1 day', now()), \
         ('s4', 7, 'fact', 'a note', 'chat_note', 'private', now(), now(), now())",
    )
    .await
    .unwrap();
    answering(&[(
        "memory_node_sort",
        r#"{"facts":[{"fact":1,"topic":{"on":"t1","name":"","aliases":[]}},{"fact":2,"topic":{"on":"","name":"seeing doctors","aliases":[]}},{"fact":3,"topic":{"on":"","name":"","aliases":[]}}]}"#,
    )]);
    assert_eq!(sorting::sort_for(db, OTHER, None, 3).await, 3);
    assert_eq!(
        asked("memory_node_sort"),
        1,
        "the next batch has nothing left"
    );
    let names = |how: &str, name: &str| Some((how.to_string(), Some(name.to_string())));
    assert_eq!(
        placed(db, "bought a fern").await,
        names("node", "their plants")
    );
    assert_eq!(
        placed(db, "sees Dr. Lee").await,
        names("node", "seeing doctors")
    );
    assert_eq!(
        placed(db, "cannot eat mango").await,
        names("about", "seven")
    );
    assert_eq!(
        placed(db, "a note").await,
        None,
        "a short note is not sorted"
    );
    schema.drop().await;
}

/// A batch whose answer could not be read failed: the next batch is still
/// sorted, and the failed one is asked of again at a later upkeep.
#[tokio::test]
async fn a_batch_not_read_leaves_the_next_to_be_sorted() {
    let Some(schema) = schema("memory_nodes_sort_unread").await else {
        return;
    };
    let db = &schema.db;
    topic(db, "their plants", &[("m0", "has a cactus")]).await;
    let first = myriad_merope::topics::SORT_BATCH;
    let values: Vec<String> = (0..=first)
        .map(|n| {
            format!(
                "('u{n}', 7, 'fact', 'bought plant number {n}', 'chat', 'private', now(), \
                 now() - interval '{} minute', now())",
                first + 1 - n
            )
        })
        .collect();
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
         created_at, updated_at) VALUES {}",
        values.join(", ")
    ))
    .await
    .unwrap();
    answering(&[
        (
            "memory_node_sort",
            "Here is where they go, though not as JSON",
        ),
        (
            "memory_node_sort",
            r#"```json
{"facts":[{"fact":1,"topic":{"on":"t1","name":"","aliases":[]}}]}
```"#,
        ),
    ]);
    assert_eq!(sorting::sort_for(db, OTHER, None, 3).await, 1);
    assert_eq!(
        asked("memory_node_sort"),
        2,
        "the batch after the failed one"
    );
    assert_eq!(
        placed(db, &format!("bought plant number {first}")).await,
        Some(("node".to_string(), Some("their plants".to_string())))
    );
    assert_eq!(
        placed(db, "bought plant number 0").await,
        None,
        "the failed batch is still to sort"
    );
    schema.drop().await;
}

/// A fact a readable answer leaves out is put nowhere, decided: it is not
/// asked of again at the next upkeep.
#[tokio::test]
async fn a_fact_a_readable_answer_leaves_out_is_put_nowhere() {
    let Some(schema) = schema("memory_nodes_sort_left_out").await else {
        return;
    };
    let db = &schema.db;
    topic(db, "their plants", &[("m0", "has a cactus")]).await;
    db.execute_unprepared(
        "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
         created_at, updated_at) VALUES \
         ('a1', 7, 'fact', 'bought a fern', 'chat', 'private', now(), now() - interval '2 minute', now()), \
         ('a2', 7, 'fact', 'the weather was nice', 'chat', 'private', now(), now() - interval '1 minute', now())",
    )
    .await
    .unwrap();
    answering(&[(
        "memory_node_sort",
        r#"{"facts":[{"fact":1,"topic":{"on":"t1","name":"","aliases":[]}}]}"#,
    )]);
    assert_eq!(sorting::sort_for(db, OTHER, None, 3).await, 2);
    assert_eq!(
        placed(db, "bought a fern").await,
        Some(("node".to_string(), Some("their plants".to_string())))
    );
    assert_eq!(
        placed(db, "the weather was nice").await,
        Some(("nowhere".to_string(), None))
    );
    answering(&[]);
    assert_eq!(sorting::sort_for(db, OTHER, None, 3).await, 0);
    assert_eq!(asked("memory_node_sort"), 0, "nothing left to ask of");
    schema.drop().await;
}

#[tokio::test]
async fn when_it_happened_and_where_it_stands_go_on_its_entry() {
    let Some(schema) = schema("memory_nodes_standing").await else {
        return;
    };
    let db = &schema.db;
    let goes = || {
        Some(GoesUnder::New {
            name: "their laundry".into(),
            aliases: Vec::new(),
        })
    };
    let mut shirt = update("left a shirt at the cleaner's", &[], goes());
    shirt.standing = myriad_merope::happened::Standing {
        happened: Some(myriad_merope::happened::Happened {
            from: "2026-10-03".into(),
            to: None,
            about: false,
        }),
        state: Some("待取".into()),
        open: Some(true),
    };
    let coat = update("got a coat back", &[], goes());
    settle(db, vec![shirt, coat]).await;
    let body = |like: &str| {
        let sql = format!(
            "SELECT body FROM agent_node_rows WHERE kind = 'node.entry' AND body LIKE '%{like}%'"
        );
        async move {
            let row = db
                .query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
                .await
                .unwrap()
                .unwrap();
            serde_json::from_str::<Value>(&row.try_get::<String>("", "body").unwrap()).unwrap()
        }
    };
    let shirt = body("shirt").await;
    assert_eq!(shirt["happened"], json!({"from": "2026-10-03"}));
    assert_eq!(shirt["state"], "待取");
    assert_eq!(shirt["open"], true);
    // None given: none kept, the entry as it was before.
    let coat = body("coat").await;
    assert!(coat.get("happened").is_none() && coat.get("state").is_none());
    schema.drop().await;
}

/// The node.standing rows of the talk, oldest first: item, text, whether
/// it ended, its sync, and its base.
async fn standing_rows(db: &DatabaseConnection) -> Vec<(String, String, bool, Value, Value)> {
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        "SELECT body FROM agent_node_rows WHERE kind = 'node.standing' ORDER BY at, hlc",
    ))
    .await
    .unwrap()
    .iter()
    .map(|row| {
        let body: Value =
            serde_json::from_str(&row.try_get::<String>("", "body").unwrap()).unwrap();
        (
            body["item"].as_str().unwrap().to_string(),
            body["text"].as_str().unwrap().to_string(),
            body["ended"] == true,
            body["sync"].clone(),
            body["base"].clone(),
        )
    })
    .collect()
}

#[tokio::test]
async fn what_a_kept_fact_does_to_how_their_life_stands_is_written_where_it_stands() {
    let Some(schema) = schema("memory_nodes_standing_step").await else {
        return;
    };
    let db = &schema.db;
    let running = || {
        Some(GoesUnder::New {
            name: "跑步".into(),
            aliases: Vec::new(),
        })
    };
    // Something it starts: on the topic asked, theirs, kept on the site.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"跑步","text":"每周三晚上夜跑"}]}"#,
    )]);
    keeping::asked_on();
    settle(db, vec![update("每周三晚上夜跑", &[], running())]).await;
    assert_eq!(asked("memory_standing_step"), 1);
    let asked_on = keeping::asked_on();
    let on_nodes = Some(keeping::Lane::Nodes);
    assert!(asked_on.contains(&("memory_standing_step", on_nodes)));
    assert!(asked_on.iter().all(|(_, lane)| *lane == on_nodes));
    let rows = standing_rows(db).await;
    assert_eq!(rows.len(), 1);
    let (item, text, ended, sync, base) = rows[0].clone();
    assert!(item.starts_with("them-"));
    assert_eq!((text.as_str(), ended), ("每周三晚上夜跑", false));
    assert_eq!(sync, json!({"local": crate::services::her_log::NODE}));
    assert_eq!(base, json!([]));
    // Someone else's news never ends their own item.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"男朋友","set":[{"item":1,"text":"男朋友不跑了"}],"end":[1],"add":[]}"#,
    )]);
    settle(db, vec![update("男朋友说他不跑步了", &[], running())]).await;
    assert_eq!(asked("memory_standing_step"), 1);
    assert_eq!(standing_rows(db).await.len(), 1);
    // Theirs ending: in the fact's own words, on the row it stood on.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[1],"add":[]}"#,
    )]);
    settle(db, vec![update("膝盖伤了，不夜跑了", &[], running())]).await;
    assert_eq!(asked("memory_standing_step"), 1);
    let rows = standing_rows(db).await;
    assert_eq!(rows.len(), 2);
    let (ended_item, text, ended, _, base) = rows[1].clone();
    assert_eq!(ended_item, item);
    assert_eq!((text.as_str(), ended), ("膝盖伤了，不夜跑了", true));
    assert_eq!(base.as_array().map(Vec::len), Some(1));
    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    let node = heads
        .iter()
        .find(|head| head.name.as_deref() == Some("跑步"))
        .unwrap();
    let head = read::node(db, OTHER, &talk(), &node.node_id)
        .await
        .unwrap()
        .unwrap();
    let now = &head["standing"][&item];
    assert_eq!(now["value"]["ended"], true);
    assert!(now.get("bothChanged").is_none());
    // An ended item is not shown again.
    assert!(myriad_nodes::stands::shown_on(&node.node_id, &head).is_empty());
    schema.drop().await;
}

/// Kept on the site's side while a side of theirs would refuse it; written
/// to go once every side reads it, and what was kept before goes then too
/// (`share_kept`, as when a side comes), under its own id.
#[tokio::test]
async fn how_their_life_stands_goes_to_their_sides_once_every_side_reads_it() {
    let Some(schema) = schema("memory_nodes_standing_shared").await else {
        return;
    };
    let db = &schema.db;
    let topic = |name: &str| {
        Some(GoesUnder::New {
            name: name.into(),
            aliases: Vec::new(),
        })
    };
    let local = json!({"local": crate::services::her_log::NODE});
    // A side of theirs still on log2: kept on the site.
    crate::services::her_log::relay::remember_side(db, OTHER, "dev_mac", 2)
        .await
        .unwrap();
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"跑步","text":"每周三晚上夜跑"}]}"#,
    )]);
    settle(db, vec![update("每周三晚上夜跑", &[], topic("跑步"))]).await;
    let rows = standing_rows(db).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].3, local);
    // Every side reads log3: written to go.
    crate::services::her_log::relay::remember_side(db, OTHER, "dev_mac", 3)
        .await
        .unwrap();
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"游泳","text":"周末去游泳"}]}"#,
    )]);
    settle(db, vec![update("周末去游泳", &[], topic("游泳"))]).await;
    let rows = standing_rows(db).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].3.clone(), rows[1].3.clone()),
        (local, json!("shared"))
    );
    // The one kept before goes too, once.
    let shared = super::share::share_kept(db, OTHER).await.unwrap();
    assert_eq!(shared, 1);
    let rows = standing_rows(db).await;
    assert!(rows.iter().all(|row| row.3 == json!("shared")), "{rows:?}");
    assert_eq!(super::share::share_kept(db, OTHER).await.unwrap(), 0);
    schema.drop().await;
}

/// How things stand on 「跑步」 in account 7's talk, as shown.
async fn running_stands(db: &DatabaseConnection) -> Vec<String> {
    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    let Some(node) = heads
        .iter()
        .find(|head| head.name.as_deref() == Some("跑步"))
    else {
        return Vec::new();
    };
    let Some(head) = read::node(db, OTHER, &talk(), &node.node_id).await.unwrap() else {
        return Vec::new();
    };
    myriad_nodes::stands::shown_on(&node.node_id, &head)
        .into_iter()
        .map(|item| item.text)
        .collect()
}

#[tokio::test]
async fn how_their_life_stands_goes_with_the_memory_it_rests_on() {
    let Some(schema) = schema("memory_nodes_standing_forget").await else {
        return;
    };
    let db = &schema.db;
    let running = || {
        Some(GoesUnder::New {
            name: "跑步".into(),
            aliases: Vec::new(),
        })
    };
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"跑步","text":"每周三晚上夜跑"}]}"#,
    )]);
    settle(db, vec![update("每周三晚上夜跑", &[], running())]).await;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[{"item":1,"text":"每周五晚上夜跑"}],"end":[],"add":[]}"#,
    )]);
    settle(db, vec![update("夜跑改到周五了", &[], running())]).await;
    assert_eq!(running_stands(db).await, vec!["每周五晚上夜跑".to_string()]);
    // The change forgotten: it stands as it did before it.
    let changed = memory_id(db, "夜跑改到周五了").await;
    forget::forget(db, &[changed], &[]).await.unwrap();
    assert_eq!(running_stands(db).await, vec!["每周三晚上夜跑".to_string()]);
    // What it began with forgotten too: nothing of it stands.
    let began = memory_id(db, "每周三晚上夜跑").await;
    forget::forget(db, &[began], &[]).await.unwrap();
    assert!(running_stands(db).await.is_empty());
    let left = count(
        db,
        "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.standing' AND body <> ''",
    )
    .await;
    assert_eq!(left, 0);
    schema.drop().await;
}

#[tokio::test]
async fn what_she_knew_before_stands_first_and_a_new_fact_ends_it() {
    let Some(schema) = schema("memory_nodes_standing_built").await else {
        return;
    };
    let db = &schema.db;
    let running = || {
        Some(GoesUnder::New {
            name: "跑步".into(),
            aliases: Vec::new(),
        })
    };
    // Kept before anything stood: nothing to build from but itself, and
    // the step starts nothing.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[]}"#,
    )]);
    let mut first = update("每周三晚上夜跑", &[], running());
    first.standing.happened = Some(myriad_merope::happened::Happened {
        from: "2026-08-21".into(),
        to: None,
        about: false,
    });
    settle(db, vec![first]).await;
    assert_eq!(asked("memory_standing_build"), 0);
    assert!(standing_rows(db).await.is_empty());
    // A rule's 「现在」 (where a session is now) in the same talk is not
    // hers: it does not count as built.
    let node = read::heads(db, OTHER, &talk(), None)
        .await
        .unwrap()
        .into_iter()
        .find(|head| head.name.as_deref() == Some("跑步"))
        .unwrap()
        .node_id;
    let session = json!({
        "version": myriad_nodes::BODY_VERSION,
        "sync": myriad_nodes::Sync::Local(crate::services::her_log::NODE.to_string()),
        "saidBy": ["third_party"],
        "base": [],
        "item": "now",
        "text": "quiet for long, its tests still running",
        "because": ["session:s0123456789abcdef01234567"],
    });
    write::write(
        db,
        OTHER,
        &talk(),
        &[RowIn {
            id: myriad_nodes::entries::row_id_from("node.standing", &node, "now", "rule"),
            node,
            kind: "node.standing".into(),
            body: session,
            author: Author::Rule,
        }],
        None,
    )
    .await
    .unwrap();
    let rule_rows = standing_rows(db).await.len();
    assert_eq!(rule_rows, 1);
    // The next stretch: first how things stood (from what she knew, not
    // from what it kept), then what it does to that.
    answering(&[
        (
            "memory_standing_build",
            r#"{"items":[{"whose":"them","text":"每周三晚上夜跑","because":[1]}]}"#,
        ),
        (
            "memory_standing_step",
            r#"{"whose":"them","set":[],"end":[1],"add":[]}"#,
        ),
    ]);
    settle(db, vec![update("膝盖伤了，不夜跑了", &[], running())]).await;
    // The day she was told, read in the zone it was written in: the world's
    // (+08:00), not the site's after it is left (an hour apart in Tokyo, so
    // they differ from midnight to one there).
    let today = crate::clock::now()
        .with_timezone(&crate::services::agent::merope::clock::zone())
        .format("%Y-%m-%d")
        .to_string();
    let world = g0::leave().expect("a world");
    let built: Vec<&Value> = world
        .log
        .iter()
        .filter(|line| {
            line["kind"] == "model" && line["what"]["operation"] == "memory_standing_build"
        })
        .collect();
    assert_eq!(built.len(), 1);
    let input = built[0]["what"]["input"].as_str().unwrap();
    assert!(input.contains("每周三晚上夜跑") && !input.contains("膝盖"));
    // Each memory with when it happened, not when it was put on the node.
    assert!(input.contains("2026-08-21"), "{input}");
    let rows: Vec<_> = standing_rows(db)
        .await
        .into_iter()
        .filter(|row| row.0 != "now")
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1, "每周三晚上夜跑");
    assert_eq!(rows[0].4, json!([]));
    assert_eq!(rows[1].0, rows[0].0, "the same item, ended");
    assert_eq!(
        (rows[1].1.as_str(), rows[1].2),
        ("膝盖伤了，不夜跑了", true)
    );
    assert_eq!(rows[1].4.as_array().map(Vec::len), Some(1));
    // Since: what it rests on happened then; the news, with no day of its
    // own, the day she was told.
    let sinces: Vec<Value> = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT body FROM agent_node_rows WHERE kind = 'node.standing' AND author = 'her' \
             ORDER BY at, hlc",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| {
            serde_json::from_str::<Value>(&row.try_get::<String>("", "body").unwrap()).unwrap()
                ["since"]
                .clone()
        })
        .collect();
    assert_eq!(sinces, vec![json!("2026-08-21"), json!(today)]);
    schema.drop().await;
}

/// What she knew on a node goes first, by node: one built elsewhere in the
/// talk does not stand for a node a new fact is put on; a node one of hers
/// stood on is not built again; and one built to nothing is gone over again
/// the next time a fact is put on it.
#[tokio::test]
async fn what_she_knew_on_a_node_stands_first_whatever_stands_elsewhere() {
    let Some(schema) = schema("memory_nodes_standing_by_node").await else {
        return;
    };
    let db = &schema.db;
    let under = |name: &str| {
        Some(GoesUnder::New {
            name: name.into(),
            aliases: Vec::new(),
        })
    };
    let step_nothing = r#"{"whose":"them","set":[],"end":[],"add":[]}"#;
    let batch_nothing = r#"{"whose":[{"fact":1,"whose":"them"},{"fact":2,"whose":"them"}],"set":[],"end":[],"add":[]}"#;
    // One of hers stands on 跑步; 咖啡 holds a memory, none of hers.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":[{"fact":1,"whose":"them"},{"fact":2,"whose":"them"}],"set":[],"end":[],"add":[{"fact":1,"whose":"them","topic":"跑步","text":"每周三晚上夜跑"}]}"#,
    )]);
    settle(
        db,
        vec![
            update("每周三晚上夜跑", &[], under("跑步")),
            update("常去春山咖啡看书", &[], under("咖啡")),
        ],
    )
    .await;
    assert_eq!(asked("memory_standing_build"), 0, "nothing on them before");
    assert_eq!(standing_rows(db).await.len(), 1);
    // A fact on 咖啡: built first though 跑步 stands; built to nothing.
    answering(&[
        ("memory_standing_build", r#"{"items":[]}"#),
        ("memory_standing_step", step_nothing),
    ]);
    settle(db, vec![update("春山咖啡周末人很多", &[], under("咖啡"))]).await;
    assert_eq!(asked("memory_standing_build"), 1, "by node, not by talk");
    assert_eq!(standing_rows(db).await.len(), 1);
    // Built to nothing, so gone over again: this time something stands.
    answering(&[
        (
            "memory_standing_build",
            r#"{"items":[{"whose":"them","text":"常去春山咖啡看书","because":[1]}]}"#,
        ),
        ("memory_standing_step", step_nothing),
    ]);
    settle(db, vec![update("春山咖啡换了新的店长", &[], under("咖啡"))]).await;
    assert_eq!(asked("memory_standing_build"), 1, "built to nothing: again");
    assert_eq!(standing_rows(db).await.len(), 2);
    // Both now hold one of hers: neither is built again.
    answering(&[("memory_standing_step", batch_nothing)]);
    settle(
        db,
        vec![
            update("夜跑改到周四了", &[], under("跑步")),
            update("春山咖啡要搬家", &[], under("咖啡")),
        ],
    )
    .await;
    assert_eq!(asked("memory_standing_build"), 0, "stood on: not again");
    schema.drop().await;
}

#[tokio::test]
async fn multi_fact_stretch_batches_step_includes_nowhere_and_notes_still_so() {
    let Some(schema) = schema("memory_nodes_standing_batch").await else {
        return;
    };
    let db = &schema.db;
    let under = |name: &str| {
        Some(GoesUnder::New {
            name: name.into(),
            aliases: Vec::new(),
        })
    };
    // Setup: two items on 跑步 ("每周三夜跑" and "穿飞马跑鞋") and a node 咖啡.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":[{"fact":1,"whose":"them"},{"fact":2,"whose":"them"}],"set":[],"end":[],"add":[{"fact":1,"whose":"them","topic":"跑步","text":"每周三夜跑"},{"fact":2,"whose":"them","topic":"跑步","text":"穿飞马跑鞋"}]}"#,
    )]);
    settle(
        db,
        vec![
            update("每周三夜跑", &[], under("跑步")),
            update("穿飞马40跑鞋", &[], under("跑步")),
        ],
    )
    .await;
    assert_eq!(asked("memory_standing_step"), 1);
    let node = read::heads(db, OTHER, &talk(), None)
        .await
        .unwrap()
        .into_iter()
        .find(|head| head.name.as_deref() == Some("跑步"))
        .unwrap()
        .node_id;
    let shown = myriad_nodes::stands::shown_on(
        &node,
        &read::node(db, OTHER, &talk(), &node)
            .await
            .unwrap()
            .unwrap(),
    );
    assert_eq!(shown.len(), 2);
    // Batch 1: Fact 1 is Placement::Nowhere; Fact 2 is on an unrelated node 咖啡.
    // Neither fact is placed on 跑步, so Fact 1 can ONLY end "每周三夜跑" via `known`.
    let end_idx = shown.iter().position(|s| s.text == "每周三夜跑").unwrap() + 1;
    let batch1_reply = json!({
        "whose": [{"fact": 1, "whose": "them"}, {"fact": 2, "whose": "them"}],
        "set": [],
        "end": [{"fact": 1, "whose": "them", "item": end_idx}],
        "add": []
    })
    .to_string();
    answering(&[("memory_standing_step", batch1_reply.as_str())]);
    settle(
        db,
        vec![
            update("因为伤病不再去夜跑了", &[], Some(GoesUnder::Nowhere)),
            update("常去春山咖啡看书", &[], under("咖啡")),
        ],
    )
    .await;
    assert_eq!(
        asked("memory_standing_step"),
        1,
        "multi-fact stretch issues one batched step call"
    );
    let rows = standing_rows(db).await;
    assert!(
        rows.iter()
            .any(|(_, text, ended, _, _)| text == "因为伤病不再去夜跑了" && *ended),
        "Placement::Nowhere fact ended item on un-placed node via known: {rows:?}"
    );
    // Batch 2: placed fact on 跑步 adds a new item while leaving 穿飞马跑鞋 untouched -> still_so recorded.
    let batch2_reply = json!({
        "whose": [{"fact": 1, "whose": "them"}, {"fact": 2, "whose": "them"}],
        "set": [],
        "end": [],
        "add": [{"fact": 1, "whose": "them", "topic": "跑步", "text": "周末沿着锦江散步"}]
    })
    .to_string();
    answering(&[("memory_standing_step", batch2_reply.as_str())]);
    settle(
        db,
        vec![
            update("周末沿着锦江散步", &[], under("跑步")),
            update("春山咖啡换了咖啡豆", &[], under("咖啡")),
        ],
    )
    .await;
    assert_eq!(asked("memory_standing_step"), 1);
    let kept = super::kept::of_node(db, OTHER, &talk(), &node)
        .await
        .unwrap();
    let shoe_item = &shown.iter().find(|s| s.text == "穿飞马跑鞋").unwrap().item;
    assert!(
        kept.iter().any(|(item, _, _)| item == shoe_item),
        "batch still_so recorded in agent_node_kept: {kept:?}"
    );
    schema.drop().await;
}

/// What the step was shown of each fact since the world was entered.
fn step_inputs() -> Vec<String> {
    let world = g0::leave().expect("a world");
    world
        .log
        .iter()
        .filter(|line| {
            line["kind"] == "model" && line["what"]["operation"] == "memory_standing_step"
        })
        .filter_map(|line| line["what"]["input"].as_str().map(str::to_string))
        .collect()
}

/// On 「工作」: 「在趣养做运营」, then rewritten on what `then` says as
/// `rewritten`, each kept as a fact of its own.
async fn work_stands(db: &DatabaseConnection, then: &str, rewritten: &str) {
    let work = || {
        Some(GoesUnder::New {
            name: "工作".into(),
            aliases: Vec::new(),
        })
    };
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"工作","text":"在趣养做运营"}]}"#,
    )]);
    settle(db, vec![update("在趣养做运营", &[], work())]).await;
    let set =
        json!({"whose": "them", "set": [{"item": 1, "text": rewritten}], "end": [], "add": []});
    answering(&[("memory_standing_step", set.to_string().as_str())]);
    settle(db, vec![update(then, &[], work())]).await;
}

/// How things stand on 「工作」, as shown.
async fn work_now(db: &DatabaseConnection) -> Vec<String> {
    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    let node = heads
        .iter()
        .find(|head| head.name.as_deref() == Some("工作"))
        .unwrap();
    let head = read::node(db, OTHER, &talk(), &node.node_id)
        .await
        .unwrap()
        .unwrap();
    myriad_nodes::stands::shown_on(&node.node_id, &head)
        .into_iter()
        .map(|item| item.text)
        .collect()
}

/// A fact on 「工作」 with nothing to change: what the step was shown.
async fn shown_next(db: &DatabaseConnection, text: &str) -> String {
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[]}"#,
    )]);
    settle(
        db,
        vec![update(
            text,
            &[],
            Some(GoesUnder::New {
                name: "工作".into(),
                aliases: Vec::new(),
            }),
        )],
    )
    .await;
    step_inputs().join("\n")
}

/// A memory forgotten goes from how their life stands with every version
/// written on what rests on it: v1 [m1] → v2 on v1 [m2] → v3 on v2 [m3];
/// m2 forgotten, v2 and v3 are stubs and v1 stands again, and nothing of
/// m2 is shown to the step after.
#[tokio::test]
async fn what_was_written_on_a_forgotten_memory_goes_with_it() {
    let Some(schema) = schema("memory_nodes_standing_written_on").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[{"item":1,"text":"在趣养做主管，同事小王在追她"}],"end":[],"add":[]}"#,
    )]);
    settle(
        db,
        vec![update(
            "升职做了主管",
            &[],
            Some(GoesUnder::New {
                name: "工作".into(),
                aliases: Vec::new(),
            }),
        )],
    )
    .await;
    assert_eq!(work_now(db).await, vec!["在趣养做主管，同事小王在追她"]);
    let wooed = memory_id(db, "同事小王在追她").await;
    forget::forget(db, &[wooed.clone()], &[]).await.unwrap();
    // The memory itself goes too, as forgetting does.
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'deleted' WHERE id = $1",
        [wooed.into()],
    ))
    .await
    .unwrap();
    let stubs = count(
        db,
        "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.standing' AND body = ''",
    )
    .await;
    assert_eq!(stubs, 2, "v2 and v3");
    assert_eq!(work_now(db).await, vec!["在趣养做运营"]);
    let shown = shown_next(db, "趣养搬了新办公室").await;
    assert!(
        shown.contains("在趣养做运营") && !shown.contains("小王"),
        "{shown}"
    );
    schema.drop().await;
}

/// A version resting on a memory taken back where forgetting never reached
/// it (taken back on another of her ends, or before forgetting reached
/// 「现在」) is forgotten before the next fact is read: it stands as it
/// did before, and nothing of it is shown to the step.
#[tokio::test]
async fn what_rests_on_a_memory_taken_back_elsewhere_is_not_shown_again() {
    for (name, taken_back) in [
        (
            "memory_nodes_standing_taken_back_elsewhere",
            // Put aside with nothing in its place, as a taking back comes in.
            "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded', \
             superseded_by = NULL WHERE content = '同事小王在追她'",
        ),
        (
            "memory_nodes_standing_deleted_before",
            // Deleted, as before forgetting reached 「现在」.
            "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'deleted' \
             WHERE content = '同事小王在追她'",
        ),
    ] {
        let Some(schema) = schema(name).await else {
            return;
        };
        let db = &schema.db;
        work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
        db.execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            taken_back,
        ))
        .await
        .unwrap();
        // Its rows are still here, whole.
        assert_eq!(work_now(db).await, vec!["在趣养做运营，同事小王在追她"]);
        let shown = shown_next(db, "升职做了主管").await;
        assert!(
            shown.contains("在趣养做运营") && !shown.contains("小王"),
            "{name}: {shown}"
        );
        assert_eq!(work_now(db).await, vec!["在趣养做运营"], "{name}");
        schema.drop().await;
    }
}

/// A memory taken back as a stretch is gone over (put aside with nothing in
/// its place) goes from her nodes in that same writing, as when it is
/// forgotten: v1 [m1] → v2 on v1 [m2] → v3 on v2 [m3]; m2 taken back, v2
/// and v3 are stubs before anything else is read, v1 stands again, and
/// nothing of m2 is shown to the step after.
#[tokio::test]
async fn what_was_written_on_a_memory_taken_back_goes_with_it() {
    let Some(schema) = schema("memory_nodes_standing_taken_back_here").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[{"item":1,"text":"在趣养做主管，同事小王在追她"}],"end":[],"add":[]}"#,
    )]);
    settle(
        db,
        vec![update(
            "升职做了主管",
            &[],
            Some(GoesUnder::New {
                name: "工作".into(),
                aliases: Vec::new(),
            }),
        )],
    )
    .await;
    assert_eq!(work_now(db).await, vec!["在趣养做主管，同事小王在追她"]);
    assert!(take_back(db, "同事小王在追她").await, "taken back");
    let stubs = count(
        db,
        "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.standing' AND body = ''",
    )
    .await;
    assert_eq!(stubs, 2, "v2 and v3, before anything else is read");
    assert_eq!(work_now(db).await, vec!["在趣养做运营"]);
    let shown = shown_next(db, "趣养搬了新办公室").await;
    assert!(
        shown.contains("在趣养做运营") && !shown.contains("小王"),
        "{shown}"
    );
    schema.drop().await;
}

/// What her upkeep wrote resting on an entry of a memory taken back or
/// forgotten (a summary sentence names its evidence by row, `entry:<row>`)
/// goes with it at once: before upkeep writes the summary again, it is in
/// no head she is shown.
#[tokio::test]
async fn a_summary_resting_on_what_goes_goes_with_it() {
    for (name, taken_back) in [
        ("memory_nodes_summary_taken_back", true),
        ("memory_nodes_summary_forgotten", false),
    ] {
        let Some(schema) = schema(name).await else {
            return;
        };
        let db = &schema.db;
        let (wooed, node, _) = summed_up(db).await;
        let before = read::node(db, OTHER, &talk(), &node)
            .await
            .unwrap()
            .unwrap();
        assert!(
            before["summary"]["value"].to_string().contains("小王"),
            "{name}"
        );
        if taken_back {
            db.execute_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded', \
                 superseded_by = NULL WHERE content = '同事小王在追她'",
            ))
            .await
            .unwrap();
            forget::taken_back_here(db, OTHER, &talk()).await.unwrap();
        } else {
            forget::forget(db, &[wooed], &[]).await.unwrap();
        }
        let after = read::node(db, OTHER, &talk(), &node)
            .await
            .unwrap()
            .unwrap();
        assert!(!after.to_string().contains("小王"), "{name}: {after}");
        schema.drop().await;
    }
}

/// 「工作」 as [`work_stands`] leaves it, and a summary her upkeep wrote on
/// it resting on the entry of 「同事小王在追她」: that memory, the node,
/// the entry's row.
pub(super) async fn summed_up(db: &DatabaseConnection) -> (String, String, String) {
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    let wooed = memory_id(db, "同事小王在追她").await;
    let entry: String = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT row_id FROM agent_node_rows WHERE kind = 'node.entry' AND body LIKE $1",
            [format!("%memory:{wooed}%").into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "row_id")
        .unwrap();
    let node = read::heads(db, OTHER, &talk(), None)
        .await
        .unwrap()
        .into_iter()
        .find(|head| head.name.as_deref() == Some("工作"))
        .unwrap()
        .node_id;
    let summary = json!({
        "version": myriad_nodes::BODY_VERSION,
        "sync": {"local": crate::services::her_log::NODE},
        "saidBy": ["her"],
        "base": [],
        "field": "summary",
        "value": [{"text": "在趣养做运营，同事小王在追她。", "because": [format!("entry:{entry}")]}],
    });
    let thought = pen::think().unwrap();
    write::write(
        db,
        OTHER,
        &talk(),
        &[RowIn {
            id: myriad_nodes::entries::row_id_from("node.revised", &node, "summary", "1"),
            node: node.clone(),
            kind: "node.revised".into(),
            body: summary,
            author: Author::Her,
        }],
        Some(&thought),
    )
    .await
    .unwrap();
    (wooed, node, entry)
}

/// What a forgetting before upkeep's evidence was followed left (a summary
/// resting on an entry it took, whole) goes the next time a stretch's
/// facts are read there.
#[tokio::test]
async fn what_an_earlier_forgetting_left_goes_at_the_next_stretch() {
    let Some(schema) = schema("memory_nodes_summary_left_before").await else {
        return;
    };
    let db = &schema.db;
    let (_, node, entry) = summed_up(db).await;
    // Forgotten as before: the entry alone, its summary left.
    let kept = heads::rows_of(db, OTHER, &talk()).await.unwrap();
    let row = kept
        .iter()
        .find(|kept| kept.row.id == entry)
        .unwrap()
        .row
        .clone();
    forget::forget_one(db, OTHER, &talk(), &node, forget::Forgets::Row(&row.id))
        .await
        .unwrap();
    forget::stub(db, OTHER, &[row]).await.unwrap();
    let folded = heads::fold_rows(&heads::rows_of(db, OTHER, &talk()).await.unwrap()).unwrap();
    heads::refresh(db, OTHER, &talk(), &folded).await.unwrap();
    let left = read::node(db, OTHER, &talk(), &node)
        .await
        .unwrap()
        .unwrap();
    assert!(left["summary"]["value"].to_string().contains("小王"));
    shown_next(db, "趣养搬了新办公室").await;
    let after = read::node(db, OTHER, &talk(), &node)
        .await
        .unwrap()
        .unwrap();
    assert!(after["summary"].is_null(), "{}", after["summary"]);
    schema.drop().await;
}

/// `content` taken back as a stretch is gone over (「当我没说」): put aside
/// with nothing in its place. Whether it was.
async fn take_back(db: &DatabaseConnection, content: &str) -> bool {
    let taken_back = ChatMemoryUpdate {
        fact: None,
        evidence: None,
        ..update("", &[content], None)
    };
    let transaction = db.begin().await.unwrap();
    let applied = store::apply_chat_memory_update_on(
        &transaction,
        OTHER,
        crate::clock::now().fixed_offset(),
        &taken_back,
        &Audience::private(OTHER),
        Keep::Lasting,
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    // As if the second look agreed (`take_back_check`).
    super::take_back_check::confirmed_now(db, OTHER).await;
    applied
}

/// What was let go as taken back here, the second look agreeing
/// (`take_back_check`), then swept: forgotten for good.
pub(super) async fn confirmed(db: &DatabaseConnection) {
    db.execute_unprepared(
        "INSERT INTO agent_takeback_check (user_id, memory_id, state, at) \
         SELECT user_id, id, 'confirmed', now() FROM agent_memories \
         WHERE invalid_reason = 'superseded' AND superseded_by IS NULL AND user_id IS NOT NULL \
         ON CONFLICT (user_id, memory_id) DO UPDATE SET state = 'confirmed', at = now()",
    )
    .await
    .unwrap();
    forget::taken_back_here(db, OTHER, &talk()).await.unwrap();
}

/// The versions of how their life stands forgotten (stubs).
async fn standing_stubs(db: &DatabaseConnection) -> i64 {
    count(
        db,
        "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.standing' AND body = ''",
    )
    .await
}

/// How things stand on the topic `name`, as shown; nothing when no such
/// topic stands.
async fn now_on(db: &DatabaseConnection, name: &str) -> Vec<String> {
    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    let Some(node) = heads.iter().find(|head| head.name.as_deref() == Some(name)) else {
        return Vec::new();
    };
    let Some(head) = read::node(db, OTHER, &talk(), &node.node_id).await.unwrap() else {
        return Vec::new();
    };
    myriad_nodes::stands::shown_on(&node.node_id, &head)
        .into_iter()
        .map(|item| item.text)
        .collect()
}

fn teeth() -> Option<GoesUnder> {
    Some(GoesUnder::New {
        name: "看牙".into(),
        aliases: Vec::new(),
    })
}

/// Taking back the last word on something takes back what it corrected:
/// 「周五去看牙」 (v1), corrected to 「改到周六看牙」 (v2 on v1), then the
/// correction taken back: v1 and v2 are stubs, nothing of either stands,
/// and neither day is shown to the step after.
#[tokio::test]
async fn a_memory_taken_back_goes_with_what_it_replaced() {
    let Some(schema) = schema("memory_nodes_taken_back_line").await else {
        return;
    };
    let db = &schema.db;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"看牙","text":"周五去看牙"}]}"#,
    )]);
    settle(db, vec![update("周五去看牙", &[], teeth())]).await;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[{"item":1,"text":"周六去看牙"}],"end":[],"add":[]}"#,
    )]);
    settle(db, vec![update("改到周六看牙", &["周五去看牙"], teeth())]).await;
    assert_eq!(now_on(db, "看牙").await, vec!["周六去看牙"]);
    assert!(take_back(db, "改到周六看牙").await, "taken back");
    assert_eq!(standing_stubs(db).await, 2, "v1 and v2");
    assert!(now_on(db, "看牙").await.is_empty());
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[]}"#,
    )]);
    settle(db, vec![update("牙医诊所换了地址", &[], teeth())]).await;
    let shown = step_inputs().join("\n");
    assert!(
        shown.contains("牙医诊所换了地址") && !shown.contains("周五") && !shown.contains("周六"),
        "{shown}"
    );
    schema.drop().await;
}

/// Her nodes in this test's schema refuse every row written, or take them
/// again.
async fn refuse_node_rows(db: &DatabaseConnection, refuse: bool) {
    let here: String = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT current_schema() AS here",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "here")
        .unwrap();
    assert_ne!(here, "public", "only in the test's own schema");
    let sql = if refuse {
        format!(
            "CREATE FUNCTION \"{here}\".refuse_node_rows() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN RAISE EXCEPTION 'refused in this test'; END $$; \
             CREATE TRIGGER refuse_node_rows BEFORE INSERT OR UPDATE ON \"{here}\".agent_node_rows \
             FOR EACH ROW EXECUTE FUNCTION \"{here}\".refuse_node_rows()"
        )
    } else {
        format!("DROP TRIGGER refuse_node_rows ON \"{here}\".agent_node_rows")
    };
    db.execute_unprepared(&sql).await.unwrap();
}

/// A memory taken back is let go even when her nodes cannot be written
/// then: what rests on it is left to the sweep and counted; a sweep that
/// stops is counted, and the next one forgets it.
#[tokio::test]
async fn a_memory_taken_back_is_let_go_when_her_nodes_fail() {
    let Some(schema) = schema("memory_nodes_taken_back_nodes_fail").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    refuse_node_rows(db, true).await;
    let before = forget::failures();
    assert!(take_back(db, "同事小王在追她").await, "taken back");
    let let_go = count(
        db,
        "SELECT count(*) AS n FROM agent_memories WHERE content = '同事小王在追她' \
         AND invalid_reason = 'superseded' AND superseded_by IS NULL",
    )
    .await;
    assert_eq!(let_go, 1, "let go whatever her nodes did");
    let wooed = memory_id(db, "同事小王在追她").await;
    assert!(forget::left_to_sweep_holds(&wooed), "left to the sweep");
    assert_eq!(standing_stubs(db).await, 0, "her nodes as they were");
    assert!(forget::taken_back_here(db, OTHER, &talk()).await.is_err());
    assert!(forget::failures().sweep_errors > before.sweep_errors);
    refuse_node_rows(db, false).await;
    forget::taken_back_here(db, OTHER, &talk()).await.unwrap();
    assert!(forget::failures().swept > before.swept);
    assert!(!forget::left_to_sweep_holds(&wooed), "swept");
    assert_eq!(standing_stubs(db).await, 1, "v2");
    assert_eq!(work_now(db).await, vec!["在趣养做运营"]);
    schema.drop().await;
}

/// A correction taken back on another of her ends (put aside with nothing
/// in its place, as it comes in) takes back what it corrected here too:
/// before the next fact is read, what rests on either is forgotten.
#[tokio::test]
async fn a_correction_taken_back_elsewhere_takes_back_what_it_corrected() {
    let Some(schema) = schema("memory_nodes_taken_back_line_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"看牙","text":"周五去看牙"}]}"#,
    )]);
    settle(db, vec![update("周五去看牙", &[], teeth())]).await;
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[{"item":1,"text":"周六去看牙"}],"end":[],"add":[]}"#,
    )]);
    settle(db, vec![update("改到周六看牙", &["周五去看牙"], teeth())]).await;
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded', \
         superseded_by = NULL WHERE content = '改到周六看牙'",
    )
    .await
    .unwrap();
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[]}"#,
    )]);
    settle(db, vec![update("牙医诊所换了地址", &[], teeth())]).await;
    let shown = step_inputs().join("\n");
    assert!(
        !shown.contains("周五") && !shown.contains("周六"),
        "{shown}"
    );
    // Hidden only, nothing forgotten, until the second look agrees.
    assert_eq!(standing_stubs(db).await, 0, "only hidden");
    confirmed(db).await;
    assert_eq!(standing_stubs(db).await, 2, "v1 and v2");
    schema.drop().await;
}

/// A memory forgotten here before forgetting reached her nodes (its row
/// deleted, its mark kept) leaves what rests on it to the next stretch,
/// which forgets it; one only not here, with no mark, may not have come
/// from another end yet: it is hidden where she reads, and nothing is
/// forgotten for it.
#[tokio::test]
async fn a_memory_deleted_before_goes_from_her_nodes_and_one_not_here_yet_stays() {
    let Some(schema) = schema("memory_nodes_deleted_before").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    let wooed = memory_id(db, "同事小王在追她").await;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "DELETE FROM agent_memories WHERE id = $1",
        [wooed.clone().into()],
    ))
    .await
    .unwrap();
    // Not here, no mark: hidden, not forgotten.
    let named = super::known::named(db, vec![wooed.clone()]).await.unwrap();
    assert!(named[&wooed].taken_back && !named[&wooed].sure);
    forget::taken_back_here(db, OTHER, &talk()).await.unwrap();
    assert_eq!(standing_stubs(db).await, 0, "nothing forgotten for it");
    // Its mark kept, as forgetting does: forgotten at the next stretch.
    crate::services::agent::memory::forgotten::keep(
        db,
        OTHER,
        crate::services::agent::memory::forgotten::MEMORY,
        std::slice::from_ref(&wooed),
    )
    .await
    .unwrap();
    let shown = shown_next(db, "趣养搬了新办公室").await;
    assert!(
        shown.contains("在趣养做运营") && !shown.contains("小王"),
        "{shown}"
    );
    assert_eq!(standing_stubs(db).await, 1, "v2");
    assert_eq!(work_now(db).await, vec!["在趣养做运营"]);
    schema.drop().await;
}

/// A version written from what was read before a memory went (the model's
/// answer in flight as m2 was forgotten): v3 on v2, written after v2 is a
/// stub, is left out alone and counted; how things stand is v1.
#[tokio::test]
async fn a_version_written_on_one_that_went_is_left_out() {
    let Some(schema) = schema("memory_nodes_written_on_what_went").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    let v2 = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT row_id, node_id, body FROM agent_node_rows \
             WHERE kind = 'node.standing' AND body LIKE '%小王%'",
        ))
        .await
        .unwrap()
        .unwrap();
    let (v2_id, node, body): (String, String, String) = (
        v2.try_get("", "row_id").unwrap(),
        v2.try_get("", "node_id").unwrap(),
        v2.try_get("", "body").unwrap(),
    );
    let held = memory_id(db, "在趣养做运营").await;
    let wooed = memory_id(db, "同事小王在追她").await;
    forget::forget(db, &[wooed.clone()], &[]).await.unwrap();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'deleted' WHERE id = $1",
        [wooed.into()],
    ))
    .await
    .unwrap();
    let mut v3: Value = serde_json::from_str(&body).unwrap();
    v3["text"] = json!("在趣养做主管，同事小王在追她");
    v3["base"] = json!([v2_id]);
    v3["because"] = json!([format!("memory:{held}")]);
    let row = RowIn {
        id: myriad_nodes::entries::row_id_from("node.standing", &node, "in-flight", ""),
        node,
        kind: "node.standing".into(),
        body: v3,
        author: Author::Her,
    };
    let before = forget::failures().left_out;
    let pen = pen::think().expect("her mind is here in tests");
    write::write(db, OTHER, &talk(), &[row], Some(&pen))
        .await
        .unwrap();
    assert!(forget::failures().left_out > before, "counted");
    assert_eq!(
        count(
            db,
            "SELECT count(*) AS n FROM agent_node_rows WHERE body LIKE '%主管%'"
        )
        .await,
        0,
        "left out"
    );
    assert_eq!(work_now(db).await, vec!["在趣养做运营"]);
    schema.drop().await;
}

/// A device's grant removed takes the rows naming it (`forget_named`). Her
/// line written since on one of them under another grant (a repository's
/// progress: no one's life) is written, and stays as a memory they took
/// back is forgotten and swept; what rested on that memory goes.
#[tokio::test]
async fn a_line_written_on_what_a_removed_grant_took_stays() {
    let Some(schema) = schema("memory_nodes_removed_grant_line").await else {
        return;
    };
    let db = &schema.db;
    work_stands(db, "同事小王在追她", "在趣养做运营，同事小王在追她").await;
    let v2 = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT node_id, body FROM agent_node_rows \
             WHERE kind = 'node.standing' AND body LIKE '%小王%'",
        ))
        .await
        .unwrap()
        .unwrap();
    let (node, body): (String, String) = (
        v2.try_get("", "node_id").unwrap(),
        v2.try_get("", "body").unwrap(),
    );
    let pen = pen::think().expect("her mind is here in tests");
    let line = |seed: &str, text: &str, base: Vec<String>, grant: &str| {
        let mut body: Value = serde_json::from_str(&body).unwrap();
        body["item"] = json!("progress");
        body["text"] = json!(text);
        body["base"] = json!(base);
        body["because"] = json!([grant]);
        RowIn {
            id: myriad_nodes::entries::row_id_from("node.standing", &node, "progress", seed),
            node: node.clone(),
            kind: "node.standing".into(),
            body,
            author: Author::Her,
        }
    };
    let removed = myriad_nodes::sessions::grant_ref("mac", "g_removed");
    let other = myriad_nodes::sessions::grant_ref("mac", "g_other");
    let first = line("1", "进度一", Vec::new(), &removed);
    let first_id = first.id.clone();
    write::write(db, OTHER, &talk(), &[first], Some(&pen))
        .await
        .unwrap();
    forget::forget_named(db, OTHER, &talk(), &removed, |key| {
        key.starts_with("no-such-key/")
    })
    .await
    .unwrap();
    let progress = "SELECT count(*) AS n FROM agent_node_rows WHERE body LIKE '%进度二%'";
    write::write(
        db,
        OTHER,
        &talk(),
        &[line("2", "进度二", vec![first_id], &other)],
        Some(&pen),
    )
    .await
    .unwrap();
    assert_eq!(
        count(db, progress).await,
        1,
        "written on the stub, not left out"
    );
    let wooed = memory_id(db, "同事小王在追她").await;
    forget::forget(db, &[wooed.clone()], &[]).await.unwrap();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'deleted' WHERE id = $1",
        [wooed.into()],
    ))
    .await
    .unwrap();
    forget::taken_back_here(db, OTHER, &talk()).await.unwrap();
    assert_eq!(count(db, progress).await, 1, "her line stays");
    assert_eq!(
        work_now(db).await,
        vec!["在趣养做运营"],
        "what rested on it went"
    );
    schema.drop().await;
}

/// An intent waiting written while a memory it rests on was being taken
/// back is left out as it is written, as is one settled on a row of it
/// already forgotten (its words would come back); one settled on its own
/// row is not, nor a version of no one's life written on a version gone
/// before.
#[tokio::test]
async fn an_intent_resting_on_a_memory_taken_back_is_left_out_as_it_is_written() {
    let Some(schema) = schema("memory_nodes_intent_left_out").await else {
        return;
    };
    let db = &schema.db;
    assert!(kept(db, &update("看牙在周五", &[], None), Keep::Lasting).await);
    let went = memory_id(db, "看牙在周五").await;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'deleted' WHERE id = $1",
        [went.clone().into()],
    ))
    .await
    .unwrap();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_node_rows (user_id, audience, node_id, row_id, kind, body, author, \
         at, hlc, origin, envelope) \
         VALUES (7, $1, 'n', 'v-stub', 'node.standing', '', 'her', NOW(), '', 'test', '{}')",
        [talk().into()],
    ))
    .await
    .unwrap();
    let intent = json!({"status": "waiting", "because": [format!("memory:{went}")]}).to_string();
    let said = json!({"status": "said", "because": [format!("memory:{went}")]}).to_string();
    let revived = json!({"status": "done", "base": ["v-stub"], "because": []}).to_string();
    let line = json!({"item": "progress", "base": ["v-stub"], "because": []}).to_string();
    let life = json!({"item": "them-0123456789", "base": ["v-stub"], "because": []}).to_string();
    let fresh = [
        ("i", "node.intent", intent.as_str()),
        ("s", "node.intent", said.as_str()),
        ("r", "node.intent", revived.as_str()),
        ("l", "node.standing", line.as_str()),
        ("v", "node.standing", life.as_str()),
    ];
    let went = super::forget::resting_on_what_went(db, OTHER, &talk(), &fresh)
        .await
        .unwrap();
    assert_eq!(
        went,
        ["i", "r", "v"].into_iter().map(str::to_string).collect(),
        "the waiting intent, a settled one written on a row forgotten and the life's version \
         go; an intent settled on its own row and her line on a repository stay"
    );
    schema.drop().await;
}

/// `update` kept as `keep` says, in a transaction of its own: whether it
/// was.
async fn kept(db: &DatabaseConnection, update: &ChatMemoryUpdate, keep: Keep) -> bool {
    let transaction = db.begin().await.unwrap();
    let applied = store::apply_chat_memory_update_on(
        &transaction,
        OTHER,
        crate::clock::now().fixed_offset(),
        update,
        &Audience::private(OTHER),
        keep,
    )
    .await
    .unwrap();
    transaction.commit().await.unwrap();
    applied
}

/// A long line of corrections whose last word is taken back is taken back
/// to its start (seventeen steps, so the walk has to go well past the first few).
#[tokio::test]
async fn a_long_line_of_corrections_taken_back_is_taken_back_to_its_start() {
    let Some(schema) = schema("memory_nodes_taken_back_long_line").await else {
        return;
    };
    let db = &schema.db;
    let said = |day: usize| format!("看牙改到第{day}天");
    assert!(kept(db, &update(&said(0), &[], None), Keep::Lasting).await);
    for day in 1..=17 {
        let before = said(day - 1);
        assert!(
            kept(
                db,
                &update(&said(day), &[before.as_str()], None),
                Keep::Lasting
            )
            .await
        );
    }
    let first = memory_id(db, &said(0)).await;
    let named = super::known::named(db, vec![first.clone()]).await.unwrap();
    assert!(
        !named[&first].held && !named[&first].taken_back,
        "only replaced"
    );
    assert!(take_back(db, &said(17)).await, "taken back");
    let named = super::known::named(db, vec![first.clone()]).await.unwrap();
    assert!(
        named[&first].taken_back && named[&first].sure,
        "{:?}",
        named[&first]
    );
    schema.drop().await;
}

/// A line whose next row is not here counts as taken back: known to be,
/// when forgetting kept that row's mark; hidden only, when it may not have
/// come yet. A line is followed only among one person's rows.
#[tokio::test]
async fn a_line_whose_next_is_not_here_counts_as_taken_back() {
    let Some(schema) = schema("memory_nodes_taken_back_dangling").await else {
        return;
    };
    let db = &schema.db;
    assert!(kept(db, &update("周五去看牙", &[], None), Keep::Lasting).await);
    assert!(
        kept(
            db,
            &update("改到周六看牙", &["周五去看牙"], None),
            Keep::Lasting
        )
        .await
    );
    let friday = memory_id(db, "周五去看牙").await;
    let saturday = memory_id(db, "改到周六看牙").await;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "DELETE FROM agent_memories WHERE id = $1",
        [saturday.clone().into()],
    ))
    .await
    .unwrap();
    let named = super::known::named(db, vec![friday.clone()]).await.unwrap();
    assert!(
        !named[&friday].held && named[&friday].taken_back && !named[&friday].sure,
        "not come yet: hidden, {:?}",
        named[&friday]
    );
    crate::services::agent::memory::forgotten::keep(
        db,
        OTHER,
        crate::services::agent::memory::forgotten::MEMORY,
        std::slice::from_ref(&saturday),
    )
    .await
    .unwrap();
    let named = super::known::named(db, vec![friday.clone()]).await.unwrap();
    assert!(
        named[&friday].taken_back && named[&friday].sure,
        "forgotten"
    );

    // What replaced it is another person's row, deleted: not followed.
    assert!(kept(db, &update("周日去爬山", &[], None), Keep::Lasting).await);
    assert!(
        kept(
            db,
            &update("改到下周爬山", &["周日去爬山"], None),
            Keep::Lasting
        )
        .await
    );
    let sunday = memory_id(db, "周日去爬山").await;
    db.execute_unprepared(
        "UPDATE agent_memories SET user_id = 1, invalid_at = NOW(), invalid_reason = 'deleted' \
         WHERE content = '改到下周爬山'",
    )
    .await
    .unwrap();
    let named = super::known::named(db, vec![sunday.clone()]).await.unwrap();
    assert!(
        named[&sunday].taken_back && !named[&sunday].sure,
        "{:?}",
        named[&sunday]
    );
    schema.drop().await;
}

/// What rests on a memory taken back where forgetting did not reach her
/// nodes (on another end, or as it failed here) is forgotten before her
/// nodes are read for her turn, not only at the next stretch: a summary
/// sentence resting on its entry is in no head she is shown.
#[tokio::test]
async fn what_rests_on_a_memory_taken_back_goes_before_she_reads() {
    let Some(schema) = schema("memory_nodes_taken_back_before_reading").await else {
        return;
    };
    let db = &schema.db;
    let (_, node, _) = summed_up(db).await;
    // Later than any sweep another test here ran for the same account and
    // audience (when each was last swept is kept for the site, not by
    // schema).
    db.execute_unprepared(
        "UPDATE agent_memories SET invalid_at = NOW(), invalid_reason = 'superseded', \
         superseded_by = NULL, updated_at = NOW() + INTERVAL '1 hour' \
         WHERE content = '同事小王在追她'",
    )
    .await
    .unwrap();
    let left = read::node(db, OTHER, &talk(), &node)
        .await
        .unwrap()
        .unwrap();
    assert!(left["summary"]["value"].to_string().contains("小王"));
    forget::before_reading(db, OTHER, &talk()).await.unwrap();
    let after = read::node(db, OTHER, &talk(), &node)
        .await
        .unwrap()
        .unwrap();
    assert!(!after.to_string().contains("小王"), "{after}");
    schema.drop().await;
}

/// A line that corrects a short note with a new fact beside it
/// (「周五去看牙」 → 「改到周六看牙」, the correction going first on its
/// own, as a line's answer is read) replaces the note and takes nothing
/// back on her nodes; a line that only takes the note back forgets what
/// rests on it. (Her nodes hold only what is kept for good; the note is
/// put on one here so that what would go can be seen.)
#[tokio::test]
async fn a_correction_in_a_line_is_no_taking_back() {
    for (name, corrected, stubs) in [
        ("memory_nodes_line_correction", true, 0),
        ("memory_nodes_line_let_go", false, 1),
    ] {
        let Some(schema) = schema(name).await else {
            return;
        };
        let db = &schema.db;
        assert!(kept(db, &update("周五去看牙", &[], None), Keep::Note).await);
        let note = memory_id(db, "周五去看牙").await;
        topic(db, "看牙", &[(note.as_str(), "周五去看牙")]).await;
        let mut updates = vec![ChatMemoryUpdate {
            fact: None,
            evidence: None,
            ..update("", &["周五去看牙"], None)
        }];
        if corrected {
            updates.push(update("改到周六看牙", &[], None));
        }
        let updates = ChatMemoryUpdates {
            updates,
            ..ChatMemoryUpdates::default()
        };
        let transaction = db.begin().await.unwrap();
        assert!(
            store::apply_chat_memory_updates_on(
                &transaction,
                OTHER,
                crate::clock::now().fixed_offset(),
                &updates,
                &Audience::private(OTHER),
                Keep::Note,
            )
            .await
            .unwrap(),
            "{name}"
        );
        transaction.commit().await.unwrap();
        for (content, held) in [("周五去看牙", 0), ("改到周六看牙", i64::from(corrected))]
        {
            let sql = format!(
                "SELECT count(*) AS n FROM agent_memories WHERE content = '{content}' \
                 AND invalid_at IS NULL"
            );
            assert_eq!(count(db, &sql).await, held, "{name}: {content}");
        }
        let entries = count(
            db,
            "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.entry' AND body = ''",
        )
        .await;
        // Hidden only until the second look agrees (`take_back_check`).
        assert_eq!(entries, 0, "{name}: only hidden");
        super::take_back_check::confirmed_now(db, OTHER).await;
        let entries = count(
            db,
            "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.entry' AND body = ''",
        )
        .await;
        assert_eq!(entries, stubs, "{name}");
        schema.drop().await;
    }
}

/// What a line does to what she knows for good, by what it said beside
/// what it let go of: only what she already had replaces it by that, at
/// once, nothing taken back on her nodes; a new fact leaves it to the
/// stretch being gone over; nothing new takes it back, and what rests on
/// it goes.
#[tokio::test]
async fn a_line_lets_go_of_what_she_knows_for_good_as_what_it_said() {
    use crate::services::agent::merope::chat_remember::SaidNew;
    for (name, said_new, friday_held, stubs) in [
        (
            "memory_nodes_line_what_she_had",
            SaidNew::WhatSheHad,
            false,
            0,
        ),
        (
            "memory_nodes_line_something_new",
            SaidNew::Something,
            true,
            0,
        ),
        ("memory_nodes_line_nothing_new", SaidNew::Nothing, false, 1),
    ] {
        let Some(schema) = schema(name).await else {
            return;
        };
        let db = &schema.db;
        assert!(kept(db, &update("周五去看牙", &[], None), Keep::Lasting).await);
        assert!(kept(db, &update("改到周六看牙", &[], None), Keep::Lasting).await);
        let friday = memory_id(db, "周五去看牙").await;
        let saturday = memory_id(db, "改到周六看牙").await;
        topic(db, "看牙", &[(friday.as_str(), "周五去看牙")]).await;
        // As `already` leaves it: the new fact, one she had, in the
        // correction's place; otherwise the correction alone.
        let fact = (said_new == SaidNew::WhatSheHad).then(|| "改到周六看牙".to_string());
        let updates = ChatMemoryUpdates {
            updates: vec![ChatMemoryUpdate {
                fact,
                evidence: Some("不是周五".into()),
                ..update("", &["周五去看牙"], None)
            }],
            said_new,
            ..ChatMemoryUpdates::default()
        };
        let transaction = db.begin().await.unwrap();
        store::apply_chat_memory_updates_on(
            &transaction,
            OTHER,
            crate::clock::now().fixed_offset(),
            &updates,
            &Audience::private(OTHER),
            Keep::Note,
        )
        .await
        .unwrap();
        transaction.commit().await.unwrap();
        let named = super::known::named(db, vec![friday.clone()]).await.unwrap();
        assert_eq!(named[&friday].held, friday_held, "{name}");
        let replaced = count(
            db,
            &format!(
                "SELECT count(*) AS n FROM agent_memories WHERE id = '{friday}' \
                 AND superseded_by = '{saturday}'"
            ),
        )
        .await;
        assert_eq!(
            replaced,
            i64::from(said_new == SaidNew::WhatSheHad),
            "{name}"
        );
        assert_eq!(
            named[&friday].taken_back,
            said_new == SaidNew::Nothing,
            "{name}"
        );
        let entries = count(
            db,
            "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.entry' AND body = ''",
        )
        .await;
        // Hidden only until the second look agrees (`take_back_check`).
        assert_eq!(entries, 0, "{name}: only hidden");
        super::take_back_check::confirmed_now(db, OTHER).await;
        let entries = count(
            db,
            "SELECT count(*) AS n FROM agent_node_rows WHERE kind = 'node.entry' AND body = ''",
        )
        .await;
        assert_eq!(entries, stubs, "{name}");
        schema.drop().await;
    }
}

#[tokio::test]
async fn a_fact_on_one_topic_can_end_what_stands_on_another_topic_via_elsewhere() {
    let Some(schema) = schema("memory_nodes_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    let under = |name: &str| {
        Some(GoesUnder::New {
            name: name.into(),
            aliases: Vec::new(),
        })
    };
    // 1. Seed topic 兴趣社团 (with an active standing item) and unrelated topic 搬迁.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"兴趣社团","text":"每周五晚上去鹿角桌游馆"}]}"#,
    )]);
    settle(
        db,
        vec![update("每周五晚上去鹿角桌游馆", &[], under("兴趣社团"))],
    )
    .await;
    // Seed 9 newer memories on 搬迁 sharing "海滨分公司" so recall fills all stands::KNOWN (8)
    // slots from 搬迁 without pulling 兴趣社团 into `known`.
    let move_updates: Vec<_> = (1..=9)
        .map(|i| update(&format!("海滨分公司办妥调动第{i}项"), &[], under("搬迁")))
        .collect();
    let whose_all: Vec<_> = (1..=9)
        .map(|i| json!({"fact": i, "whose": "them"}))
        .collect();
    let move_reply = json!({
        "whose": whose_all,
        "set": [],
        "end": [],
        "add": [{"fact": 1, "whose": "them", "topic": "搬迁", "text": "张三常驻本地总部"}],
    })
    .to_string();
    answering(&[("memory_standing_step", move_reply.as_str())]);
    settle(db, move_updates).await;

    let heads = read::heads(db, OTHER, &talk(), None).await.unwrap();
    let club_id = heads
        .iter()
        .find(|h| h.name.as_deref() == Some("兴趣社团"))
        .unwrap()
        .node_id
        .clone();
    let move_id = heads
        .iter()
        .find(|h| h.name.as_deref() == Some("搬迁"))
        .unwrap()
        .node_id
        .clone();

    // 2. Verify batch read::nodes handles empty slice and fetches both nodes together.
    assert!(
        read::nodes(db, OTHER, &talk(), &[])
            .await
            .unwrap()
            .is_empty()
    );
    let batched = read::nodes(db, OTHER, &talk(), &[club_id.clone(), move_id.clone()])
        .await
        .unwrap();
    assert_eq!(batched.len(), 2);

    // 3. New fact placed ONLY on 搬迁 with zero lexical overlap with 兴趣社团:
    //    兴趣社团 reaches step_single purely as `elsewhere: true` (#194).
    //    Item 1 is 搬迁's own item, Item 2 is 兴趣社团's elsewhere item.
    answering(&[(
        "memory_standing_step",
        r#"{"whose":"them","set":[],"end":[2],"add":[]}"#,
    )]);
    settle(
        db,
        vec![update(
            "昨天已经办完调动手续并搬到海滨分公司",
            &[],
            under("搬迁"),
        )],
    )
    .await;

    let inputs = step_inputs();
    assert_eq!(inputs.len(), 1);
    let parsed: Value = serde_json::from_str(&inputs[0]).unwrap();
    assert_eq!(parsed["topics"], serde_json::json!(["搬迁"]));
    let list = parsed["list"].as_array().unwrap();
    assert!(
        list.iter()
            .any(|item| item["topic"] == serde_json::json!("兴趣社团")
                && item["text"] == serde_json::json!("每周五晚上去鹿角桌游馆")
                && item["elsewhere"] == serde_json::json!(true)),
        "{list:?}"
    );

    let club_folded = read::node(db, OTHER, &talk(), &club_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        myriad_nodes::stands::shown_on(&club_id, &club_folded).is_empty(),
        "elsewhere item should be ended after settle: {club_folded}"
    );
    schema.drop().await;
}
