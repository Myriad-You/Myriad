//! What a stretch kept put on her nodes, and how their life stands by it,
//! gone over every way: what is asked, what is written, what is told and
//! counted, and when her mind is held are the same. Each way on a database
//! of its own, the ids pinned, the answers given here.

use std::collections::VecDeque;
use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde_json::{Value, json};

use super::super::talk_tests::{OTHER, memory_id, placed, schema, settle, talk, topic, update};
use super::super::{Author, RowIn, forget, placements, read, unbuilt, write};
use super::*;
use crate::services::agent::merope::chat_remember::ChatMemoryUpdate;
use crate::services::agent::merope::keeping::Lane;
use crate::services::agent::merope::keeping::logged_tests::Logged;
use crate::services::channel_group::{g0, g0_pins};
use crate::services::her_log::pen;
use crate::services::runtime_registry as registry;
use myriad_merope::topics::GoesUnder;

const BUILD: &str = "memory_standing_build";
const STEP: &str = "memory_standing_step";
const SORT: &str = "memory_node_sort";
const NOTHING: &str = r#"{"whose":"them","set":[],"end":[],"add":[]}"#;
const NOTHING_OF_TWO: &str =
    r#"{"whose":[{"fact":1,"whose":"them"},{"fact":2,"whose":"them"}],"set":[],"end":[],"add":[]}"#;
const UNREAD: &str = "一时说不好";
/// How long coming to what is asked may take at most, on a slow machine too.
const AT_MOST: Duration = Duration::from_secs(60);
const SLOW: f64 = 20.0;

/// The model answers so, by operation, in turn; none, it could not. The
/// world's clock stands still: what comes to mind, in what order, goes by how
/// many whole seconds apart two memories were kept, and that is to be alike
/// each way however fast the machine is. One is still kept after another, for
/// the pins tell them apart.
fn world(answers: &[(&str, &[Option<&str>])]) {
    let mut world = g0::World::new(0.5);
    world.stands_still = true;
    world.pins = Some(g0_pins::Pins::default());
    for (operation, all) in answers {
        let all: VecDeque<Option<String>> = all.iter().map(|one| one.map(str::to_string)).collect();
        world.models.insert(operation.to_string(), all);
    }
    g0::enter(world);
}

fn under(name: &str) -> Option<GoesUnder> {
    Some(GoesUnder::New {
        name: name.into(),
        aliases: Vec::new(),
    })
}

fn kept(text: &str, topic: Option<GoesUnder>) -> ChatMemoryUpdate {
    update(text, &[], topic)
}

/// The key a topic is started under by its name, and its node.
fn by_name(name: &str) -> (String, String) {
    let key = myriad_nodes::entries::topic_key(&talk(), name).unwrap();
    let node = myriad_nodes::node_id(&talk(), &key).unwrap();
    (key, node)
}

/// The topic `name` forgotten whole, as a node is.
async fn forgotten(db: &DatabaseConnection, name: &str) {
    let (_, node) = by_name(name);
    let txn = db.begin().await.unwrap();
    forget::forget_nodes(&txn, OTHER, &talk(), &[node].into())
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// The topic `name` gone into the topic `whole`, as her upkeep merges two.
async fn merged(db: &DatabaseConnection, name: &str, whole: &str) {
    let went = RowIn {
        id: "went".into(),
        node: by_name(name).1,
        kind: "node.absorbed".into(),
        body: json!({ "version": 1, "sync": "shared", "saidBy": ["her"], "into": by_name(whole).0,
                      "how": "merged", "reason": "一回事", "because": ["message:502"] }),
        author: Author::Her,
    };
    let pen = pen::think().unwrap();
    write::write(db, OTHER, &talk(), &[went], Some(&pen))
        .await
        .unwrap();
}

/// What is told, but for the ids.
fn said(told: &Told) -> String {
    match told {
        Told::NotPut { .. } => "not put".into(),
        Told::AskedAgain { operation, asked } => format!("again {operation} {asked}"),
        Told::Unanswered { operation, asked } => format!("unanswered {operation} {asked}"),
        Told::NoAnswer { building } => format!("no answer, building: {building}"),
        Told::Unreadable { building } => format!("unreadable, building: {building}"),
        Told::ItemsLeftOut { kept, dropped, .. } => format!("left out {dropped:?}, kept {kept}"),
        Told::LeftAsItIs { memory, left } => {
            format!("left as it is {}, of one: {}", left.len(), memory.is_some())
        }
        Told::NotWritten { .. } => "not written".into(),
    }
}

/// Each as text, in the order it is asked for.
async fn all(db: &DatabaseConnection, sql: &str) -> Vec<String> {
    let rows = Statement::from_string(DatabaseBackend::Postgres, sql);
    let rows = db.query_all_raw(rows).await.unwrap();
    let one = |row: &sea_orm::QueryResult| row.try_get("", "one").unwrap();
    rows.iter().map(one).collect()
}

/// What it left behind, gone one way: what was asked of the model, with what
/// words; the rows on her nodes, in order; where each memory is put; what is
/// seen to stand still; and which nodes were built to nothing.
#[derive(Debug, PartialEq)]
struct Left {
    asked: Vec<Value>,
    rows: Vec<String>,
    placements: Vec<String>,
    seen: Vec<String>,
    empty: Vec<(String, Option<Value>)>,
    counted: Tally,
}

impl Left {
    fn asks(&self, operation: &str) -> usize {
        let of = |asked: &&Value| asked["operation"] == operation;
        self.asked.iter().filter(of).count()
    }
}

async fn left(db: &DatabaseConnection, counted: Tally) -> Left {
    let asked = (g0::leave().unwrap().log.into_iter())
        .filter(|entry| entry["kind"] == "model")
        .map(|entry| entry["what"].clone())
        .collect();
    // When is by a clock that goes on as it is gone over: only their order.
    let rows = "SELECT jsonb_build_array(row_id, node_id, kind, author, audience, said_by, body)\
                ::text AS one FROM agent_node_rows ORDER BY hlc, row_id";
    let placements = "SELECT jsonb_build_array(memory_id, user_id, audience, node_id, how)::text \
                      AS one FROM agent_node_placements ORDER BY memory_id";
    let seen = "SELECT jsonb_build_array(audience, node_id, item, by_memory)::text AS one \
                FROM agent_node_kept ORDER BY 1";
    let mut empty = Vec::new();
    for head in read::heads(db, OTHER, &talk(), None).await.unwrap() {
        let key = format!("{OTHER}:{}:{}", talk(), head.node_id);
        let kept: Option<Value> = registry::get(db, unbuilt::NAMESPACE, &key).await.unwrap();
        empty.push((head.node_id, kept));
    }
    Left {
        asked,
        rows: all(db, rows).await,
        placements: all(db, placements).await,
        seen: all(db, seen).await,
        empty,
        counted,
    }
}

/// That it went `way`, so many `times`, and to its end.
fn went(way: Way, times: usize) -> Seen {
    assert_eq!(pen::thinking(), 0, "{way:?}: her mind is held no more");
    let seen = seen();
    let of = |one: Way| if way == one { times } else { 0 };
    assert_eq!(
        (seen.times, seen.stepped),
        (of(Way::Taped), of(Way::Stepped))
    );
    assert_eq!(seen.same > 0, way == Way::Taped, "held to nothing");
    assert!(seen.differs.is_empty() && seen.ends == 0, "{way:?}");
    let ended = of(Way::Taped) + of(Way::Stepped);
    assert_eq!(seen.came.len(), ended, "{way:?}");
    seen
}

fn came(placed: usize, written: usize) -> Outcome {
    Ok(Came {
        placed,
        written: Ok(written),
    })
}

/// One stretch after another, by all that can come of asking.
#[tokio::test]
async fn stretches_go_on_her_nodes_the_same_every_way() {
    let starts = json!({
        "whose": [{ "fact": 1, "whose": "them" }, { "fact": 2, "whose": "them" }],
        "set": [], "end": [],
        "add": [{ "fact": 1, "whose": "them", "topic": "跑步", "text": "每周三晚上夜跑" }],
    })
    .to_string();
    // It rests on none of what is there.
    let on_nothing = r#"{"items":[{"whose":"them","text":"常去春山咖啡看书","because":[9]}]}"#;
    let builds = r#"{"items":[{"whose":"them","text":"常去春山咖啡看书","because":[1]}]}"#;
    let of_another = r#"{"whose":"男朋友","set":[],"end":[1],"add":[]}"#;
    let mut ends = Vec::new();
    for way in Way::ALL {
        let Some(schema) = schema("nodes_every_way").await else {
            return;
        };
        let db = &schema.db;
        world(&[
            (
                BUILD,
                &[
                    Some(on_nothing),
                    None,
                    None,
                    None,
                    Some(UNREAD),
                    Some(builds),
                ],
            ),
            (
                STEP,
                &[
                    None,
                    Some(&starts),
                    Some(NOTHING),
                    None,
                    None,
                    None,
                    Some(UNREAD),
                    Some(NOTHING),
                    Some(NOTHING),
                    Some(of_another),
                    Some(NOTHING_OF_TWO),
                    Some(NOTHING_OF_TWO),
                    Some(NOTHING),
                    Some(NOTHING),
                ],
            ),
        ]);
        let _on = on(way);
        let logged = Logged::start();
        let stretches = vec![
            vec![
                kept("每周三晚上夜跑", under("跑步")),
                kept("常去春山咖啡看书", under("咖啡")),
            ],
            // Built from what was there before it, each time to nothing.
            vec![kept("春山咖啡周末人很多", under("咖啡"))],
            vec![kept("春山咖啡换了新的店长", under("咖啡"))],
            vec![kept("春山咖啡多了露台", under("咖啡"))],
            vec![kept("春山咖啡要搬家", under("咖啡"))],
            // Where the one it takes the place of was, whatever is said.
            vec![update(
                "夜跑改到周四了",
                &["每周三晚上夜跑"],
                Some(GoesUnder::Nowhere),
            )],
            vec![kept("男朋友说他不跑步了", under("跑步"))],
            // Told no place: left to be sorted.
            vec![kept("今天有点累", None)],
            vec![
                kept("住在上海", Some(GoesUnder::AboutThem)),
                kept("今天过得很长", Some(GoesUnder::Nowhere)),
            ],
            vec![
                kept("报了陶艺班", under("陶艺")),
                kept("在学做司康", under("烘焙")),
            ],
        ];
        let times = stretches.len() + 2;
        let ((), counted) = tallied(async {
            for stretch in stretches {
                settle(db, stretch).await;
            }
            // Under the name of one forgotten since, and of one gone into
            // another.
            forgotten(db, "陶艺").await;
            settle(db, vec![kept("买了一套陶艺工具", under("陶艺"))]).await;
            merged(db, "烘焙", "咖啡").await;
            settle(db, vec![kept("烤了一炉司康", under("烘焙"))]).await;
        })
        .await;
        logged.without(&["跑", "咖啡", "春山", "男朋友", "累", "上海", "陶艺", "司康"]);
        let left = left(db, counted).await;
        let seen = went(way, times);
        assert_eq!((left.asks(BUILD), left.asks(STEP)), (6, 14), "{way:?}");
        assert_eq!(left.counted, [5, 2, 2, 0], "{way:?}");
        assert!(!left.rows.is_empty() && !left.seen.is_empty(), "{way:?}");
        let node = |name: &str| Some(("node".to_string(), Some(name.to_string())));
        assert_eq!(placed(db, "夜跑改到周四了").await, node("跑步"), "{way:?}");
        assert_eq!(placed(db, "今天有点累").await, None, "{way:?}");
        assert_eq!(
            placed(db, "今天过得很长").await,
            Some(("nowhere".into(), None))
        );
        // Started again, under a key of its own.
        assert_eq!(placed(db, "买了一套陶艺工具").await, node("陶艺"));
        let again = memory_id(db, "买了一套陶艺工具").await;
        let again = placements::placement(db, &again).await.unwrap().unwrap();
        assert_ne!(again.node_id, Some(by_name("陶艺").1), "{way:?}");
        // Where the other went.
        let there = memory_id(db, "烤了一炉司康").await;
        let there = placements::placement(db, &there).await.unwrap().unwrap();
        assert_eq!(there.node_id, Some(by_name("咖啡").1), "{way:?}");
        if way != Way::Here {
            let ends = [
                came(2, 1),
                came(1, 0),
                came(1, 0),
                came(1, 0),
                came(1, 1),
                // In its own words, for the answer says nothing of it.
                came(1, 1),
                came(1, 0),
                came(0, 0),
                came(2, 0),
                came(2, 0),
                came(1, 0),
                came(1, 0),
            ];
            assert_eq!(seen.came, ends, "{way:?}");
            let told: Vec<String> = seen.told.iter().map(said).collect();
            let want = [
                "again memory_standing_step 1",
                r#"left out {"rests_on_nothing": 1}, kept 0"#,
                "again memory_standing_build 1",
                "again memory_standing_build 2",
                "unanswered memory_standing_build 3",
                "no answer, building: true",
                "again memory_standing_step 1",
                "again memory_standing_step 2",
                "unanswered memory_standing_step 3",
                "no answer, building: false",
                "unreadable, building: true",
                "unreadable, building: false",
                "left as it is 1, of one: true",
            ];
            assert_eq!(told, want, "{way:?}");
        }
        ends.push(left);
        assert_eq!(ends.last(), ends.first(), "{way:?}");
        schema.drop().await;
    }
}

/// What is not written: of one node, the rest goes on; what is put nowhere,
/// or cannot be read, ends it there, and her mind is let go of.
#[tokio::test]
async fn what_is_not_written_or_read_goes_the_same_every_way() {
    let starts =
        r#"{"whose":"them","set":[],"end":[],"add":[{"topic":"跑步","text":"每周三晚上夜跑"}]}"#;
    let refuse = |table: &str, but: &str| {
        format!("ALTER TABLE {table} ADD CONSTRAINT takes_none CHECK ({but}) NOT VALID")
    };
    let again = |table: &str| format!("ALTER TABLE {table} DROP CONSTRAINT takes_none");
    const ROWS: &str = "agent_node_rows";
    const PUT: &str = "agent_node_placements";
    let mut ends = Vec::new();
    for way in Way::ALL {
        let Some(schema) = schema("nodes_not_written").await else {
            return;
        };
        let db = &schema.db;
        world(&[(STEP, &[Some(starts)])]);
        let _on = on(way);
        let logged = Logged::start();
        let ((), counted) = tallied(async {
            // Where nothing goes, it is not written; nor is anything after it.
            db.execute_unprepared(&refuse(PUT, "how <> 'nowhere'"))
                .await
                .unwrap();
            let two = vec![
                kept("常去春山咖啡看书", under("咖啡")),
                kept("今天过得很长", Some(GoesUnder::Nowhere)),
            ];
            settle(db, two).await;
            assert_eq!(placed(db, "常去春山咖啡看书").await, None, "{way:?}");
            assert_eq!(pen::thinking(), 0, "{way:?}");
            db.execute_unprepared(&again(PUT)).await.unwrap();
            // How things stand is not; the fact is on its node.
            db.execute_unprepared(&refuse(ROWS, "kind <> 'node.standing'"))
                .await
                .unwrap();
            settle(db, vec![kept("每周三晚上夜跑", under("跑步"))]).await;
            assert!(placed(db, "每周三晚上夜跑").await.is_some(), "{way:?}");
            db.execute_unprepared(&again(ROWS)).await.unwrap();
            // Her nodes are not read.
            let away = "ALTER TABLE agent_node_heads RENAME TO agent_node_heads_gone";
            db.execute_unprepared(away).await.unwrap();
            settle(db, vec![kept("春山咖啡要搬家", under("咖啡"))]).await;
            let back = "ALTER TABLE agent_node_heads_gone RENAME TO agent_node_heads";
            db.execute_unprepared(back).await.unwrap();
        })
        .await;
        let log = logged.without(&["跑", "咖啡", "春山", "今天过得"]);
        for said in ["not put on nodes", "how things stand not written"] {
            assert!(log.contains(said), "{way:?}: {log}");
        }
        let left = left(db, counted).await;
        let seen = went(way, 3);
        assert_eq!((left.asks(BUILD), left.asks(STEP)), (0, 1), "{way:?}");
        assert_eq!(left.counted, [0, 0, 0, 1], "{way:?}");
        if way != Way::Here {
            let ends = [Err(Why::Failed), came(1, 0), Err(Why::Failed)];
            assert_eq!(seen.came, ends, "{way:?}");
            let told: Vec<String> = seen.told.iter().map(said).collect();
            assert_eq!(told, ["not written"], "{way:?}");
        }
        ends.push(left);
        assert_eq!(ends.last(), ends.first(), "{way:?}");
        schema.drop().await;
    }
}

/// A node that takes no rows leaves the one after it: the facts of that one
/// are put.
#[tokio::test]
async fn a_node_that_takes_nothing_leaves_the_others_every_way() {
    let mut ends = Vec::new();
    for way in Way::ALL {
        let Some(schema) = schema("nodes_one_not_put").await else {
            return;
        };
        let db = &schema.db;
        world(&[(STEP, &[Some(NOTHING_OF_TWO)])]);
        let (_, coffee) = by_name("咖啡");
        db.execute_unprepared(&format!(
            "ALTER TABLE agent_node_rows ADD CONSTRAINT takes_none \
             CHECK (node_id <> '{coffee}') NOT VALID"
        ))
        .await
        .unwrap();
        let _on = on(way);
        let two = vec![
            kept("常去春山咖啡看书", under("咖啡")),
            kept("每周三晚上夜跑", under("跑步")),
        ];
        let ((), counted) = tallied(settle(db, two)).await;
        assert_eq!(placed(db, "常去春山咖啡看书").await, None, "{way:?}");
        assert!(placed(db, "每周三晚上夜跑").await.is_some(), "{way:?}");
        let left = left(db, counted).await;
        let seen = went(way, 1);
        assert_eq!(left.asks(STEP), 1, "{way:?}");
        if way != Way::Here {
            assert_eq!(seen.came, [came(1, 0)], "{way:?}");
            let not_put = Told::NotPut {
                node: coffee.clone(),
            };
            assert_eq!(seen.told, [not_put], "{way:?}");
        }
        ends.push(left);
        assert_eq!(ends.last(), ends.first(), "{way:?}");
        schema.drop().await;
    }
}

/// Her mind on another device: nothing is read, and nothing is put.
#[tokio::test]
async fn with_her_mind_elsewhere_nothing_is_put_every_way() {
    pen::reset_for_test();
    assert!(pen::quiet("dev_mac", 1, Duration::ZERO).await);
    for way in Way::ALL {
        let Some(schema) = schema("nodes_elsewhere").await else {
            break;
        };
        let db = &schema.db;
        world(&[]);
        let _on = on(way);
        settle(db, vec![kept("每周三晚上夜跑", under("跑步"))]).await;
        let left = left(db, Tally::default()).await;
        assert!(left.asked.is_empty() && left.rows.is_empty(), "{way:?}");
        assert!(left.placements.is_empty(), "{way:?}");
        let seen = went(way, 1);
        if way != Way::Here {
            assert_eq!(seen.came, [Err(Why::MindElsewhere)], "{way:?}");
        }
        schema.drop().await;
    }
    pen::reset_for_test();
}

/// Let go of as how things stand is asked: her mind is held no more, and
/// what was put before it stays.
#[tokio::test]
async fn let_go_of_as_it_is_asked_it_lets_go_of_her_mind_every_way() {
    for way in Way::ALL {
        let Some(schema) = schema("nodes_dropped").await else {
            return;
        };
        let db = &schema.db;
        world(&[(STEP, &[Some(NOTHING)])]);
        g0::with(|world| world.delays.insert(STEP.into(), [SLOW].into()));
        let _on = on(way);
        keeping::asked_on();
        let mut going = Box::pin(settle(db, vec![kept("每周三晚上夜跑", under("跑步"))]));
        let mut asked = Vec::new();
        let asks = async {
            while asked.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
                asked.extend(keeping::asked_on());
            }
        };
        tokio::select! {
            () = &mut going => panic!("{way:?}: over before it was let go of"),
            came = tokio::time::timeout(AT_MOST, asks) => came.expect("asked by now"),
        }
        assert_eq!(asked, [(STEP, Some(Lane::Nodes))], "{way:?}");
        assert!(keeping::answered_on().is_empty(), "{way:?}");
        assert_eq!(pen::thinking(), 1, "{way:?}: held as it is asked");
        drop(going);
        assert_eq!(pen::thinking(), 0, "{way:?}");
        g0::leave().unwrap();
        assert!(placed(db, "每周三晚上夜跑").await.is_some(), "{way:?}");
        schema.drop().await;
    }
}

/// What a stretch never read kept, sorted here and then gone over for how
/// their life stands alone: with her mind held by the one who asks, and what
/// ends it given back.
#[tokio::test]
async fn what_is_on_her_nodes_already_goes_the_same_every_way() {
    let sorted = r#"{"facts":[{"fact":1,"topic":{"on":"","name":"生活","aliases":[]}},{"fact":2,"topic":{"on":"","name":"生活","aliases":[]}}]}"#;
    let mut ends = Vec::new();
    for way in Way::ALL {
        let Some(schema) = schema("nodes_put_already").await else {
            return;
        };
        let db = &schema.db;
        db.execute_unprepared(
            "INSERT INTO agent_memories (id, user_id, kind, content, source, venue, valid_from, \
             created_at, updated_at) VALUES \
             ('s1', 7, 'fact', '周末要搬家', 'chat', 'private', '2026-10-10', '2026-10-10', now()), \
             ('s2', 7, 'fact', '在学吉他', 'chat', 'private', '2026-10-11', '2026-10-11', now())",
        )
        .await
        .unwrap();
        world(&[
            (SORT, &[Some(sorted)]),
            (STEP, &[None, Some(NOTHING_OF_TWO)]),
        ]);
        let _on = on(way);
        let texts = ["周末要搬家".to_string(), "在学吉他".to_string()];
        let present = Audience::private(OTHER);
        let sorts = facts::kept_as_they_were(db, OTHER, None, &present, &texts);
        let ((), counted) = tallied(sorts).await;
        let left = left(db, counted).await;
        let seen = went(way, 1);
        assert_eq!(seen.put, usize::from(way != Way::Here), "{way:?}");
        assert_eq!((left.asks(SORT), left.asks(STEP)), (1, 2), "{way:?}");
        assert_eq!(left.placements.len(), 2, "{way:?}");
        assert_eq!(left.counted, [1, 0, 0, 0], "{way:?}");
        if way != Way::Here {
            assert_eq!(seen.came, [came(0, 0)], "{way:?}");
        }
        ends.push(left);
        assert_eq!(ends.last(), ends.first(), "{way:?}");

        // Where each is put cannot be read: that is given back, her mind
        // still held by the one who asked.
        let _on = on(way);
        let pen = pen::think().unwrap();
        let fact = facts::Fact {
            memory: "s1".into(),
            text: texts[0].clone(),
            said_by: myriad_nodes::SaidBy::Partner,
            placement: myriad_nodes::entries::Placement::AboutThem,
            standing: Default::default(),
        };
        let away = "ALTER TABLE agent_node_placements RENAME TO agent_node_placements_gone";
        db.execute_unprepared(away).await.unwrap();
        let (home, only) = (talk(), [fact]);
        let gone = super::super::standing::after_settled(
            db,
            OTHER,
            OTHER,
            &present,
            &home,
            &only,
            &[],
            &pen,
        );
        let gone = keeping::in_lane(Lane::Nodes, gone).await;
        assert!(matches!(gone, Err(Error::Db(_))), "{way:?}");
        assert_eq!(pen::thinking(), 1, "{way:?}: held by who asked");
        drop(pen);
        let seen = went(way, 1);
        if way != Way::Here {
            let failed = Ok(Came {
                placed: 0,
                written: Err(Why::Failed),
            });
            assert_eq!(seen.came, [failed], "{way:?}");
        }
        schema.drop().await;
    }
}

/// A group's goes as here, whichever way is said.
#[tokio::test]
async fn a_groups_goes_as_here_whichever_way_is_said() {
    let Some(schema) = schema("nodes_of_a_group").await else {
        return;
    };
    let db = &schema.db;
    for way in Way::ALL {
        world(&[]);
        let _on = on(way);
        let present = Audience::group("qq:5", OTHER);
        let updates = ChatMemoryUpdates::default();
        facts::settled(db, OTHER, Some(1), &present, &updates).await;
        assert_eq!(seen(), Seen::default(), "{way:?}");
        g0::leave().unwrap();
    }
    schema.drop().await;
}

/// Which entries a node built to nothing held is told alike here and by the
/// core, or it would be built again for nothing.
#[tokio::test]
async fn what_a_node_held_is_told_as_the_core_tells_it() {
    let given = [
        json!({}),
        json!({ "entries": [] }),
        json!({ "entries": [{ "row": "b", "text": "看书" }, { "row": "a" }, { "text": "无名" }] }),
    ];
    for folded in &given {
        assert_eq!(unbuilt::seen(folded), myriad_nodes::stands::seen(folded));
    }
    let Some(schema) = schema("nodes_seen").await else {
        return;
    };
    let db = &schema.db;
    let node = topic(db, "咖啡", &[("m2", "看书"), ("m1", "常去")]).await;
    let folded = read::node(db, OTHER, &talk(), &node).await.unwrap();
    let folded = folded.unwrap();
    assert_eq!(read::entries_of(&folded).len(), 2);
    assert_eq!(unbuilt::seen(&folded), myriad_nodes::stands::seen(&folded));
    schema.drop().await;
}

/// Astray at whichever step: it ends there and that is logged, her mind is
/// let go of, and what was put before it stays; so too of what is on her
/// nodes already.
#[tokio::test]
async fn gone_astray_what_was_put_stays() {
    let mut put = Vec::new();
    for steps in 0.. {
        assert!(steps < 200, "never to its end");
        let Some(schema) = schema("nodes_astray").await else {
            return;
        };
        let db = &schema.db;
        world(&[(STEP, &[Some(NOTHING)])]);
        let _on = on(Way::Stepped);
        let logged = Logged::start();
        let astray = keeping::goes_astray_after(steps);
        settle(db, vec![kept("每周三晚上夜跑", under("跑步"))]).await;
        drop(astray);
        let log = logged.without(&["跑"]);
        assert_eq!(pen::thinking(), 0, "{steps}: her mind is held no more");
        g0::leave().unwrap();
        let seen = seen();
        assert_eq!((seen.times, seen.stepped), (0, 1));
        let on_it = placed(db, "每周三晚上夜跑").await.is_some();
        schema.drop().await;
        if seen.came == [came(1, 0)] {
            assert!(on_it);
            break;
        }
        assert!(matches!(seen.came[..], [Err(Why::Refused(_))]), "{steps}");
        assert!(log.contains("not put on nodes"), "{steps}: {log}");
        put.push(on_it);
    }
    assert!(put.contains(&false) && put.contains(&true), "{put:?}");
    assert!(put.is_sorted(), "once put, it stays: {put:?}");

    let Some(schema) = schema("nodes_astray_put").await else {
        return;
    };
    let _on = on(Way::Stepped);
    let _astray = keeping::goes_astray_after(0);
    let pen = pen::think().unwrap();
    let present = Audience::private(OTHER);
    let home = talk();
    let gone = super::super::standing::after_settled(
        &schema.db,
        OTHER,
        OTHER,
        &present,
        &home,
        &[],
        &[],
        &pen,
    );
    let gone = keeping::in_lane(Lane::Nodes, gone).await;
    assert!(matches!(gone, Err(Error::Refused(_))));
    drop(pen);
    schema.drop().await;
}

/// Not their own talk with her: gone over as here, and nothing breaks.
#[tokio::test]
async fn anothers_goes_as_here_whichever_way_is_said() {
    let db = DatabaseConnection::default();
    let pen = pen::think().unwrap();
    for way in Way::ALL {
        let _on = on(way);
        let present = Audience::private(OTHER);
        let gone = after_settled(&db, OTHER, 1, &present, "", &[], &[], &pen);
        assert!(gone.is_none(), "{way:?}");
    }
}
