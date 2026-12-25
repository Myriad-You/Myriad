//! Placing the stretch a pass is of on her nodes, gone over every way: what
//! is asked, what is written, what is placed later, and when her mind is
//! held are the same. On a database of its own, the answers given here.

use std::time::Duration;

use myriad_nodes::place::Fallback;
use sea_orm::{ConnectionTrait, TransactionTrait};
use serde_json::{Value, json};

use super::super::settle_raw;
use super::*;
use crate::services::agent::merope::asked::tests::asks;
use crate::services::agent::merope::chat_lines::tests::{OTHER, count, line, schema, session};
use crate::services::agent::merope::memory_nodes::{self, Author, RowIn, audience, inbox};
use crate::services::channel_group::g0;
use crate::services::her_log::pen;
use crate::services::runtime_registry as registry;

const PLACE: &str = "memory_node_place";
/// Nothing in them is to be left out.
const NONE: (&str, &str) = ("not_to_keep", r#"{"drop":[]}"#);
const PLACED: (&str, &str) = (
    PLACE,
    r#"{"spans":[{"start":1,"node":null,"gist":"学陶艺"},{"start":2,"node":null,"gist":"下雨"}]}"#,
);
/// The first of what is new on the node there is.
const ON_IT: (&str, &str) = (
    PLACE,
    r#"{"spans":[{"start":1,"node":"n1","gist":"学陶艺"},{"start":2,"node":null,"gist":"下雨"}]}"#,
);
/// How long placing has where it is cut off: long enough to come to what is
/// slow.
const SOON: Duration = Duration::from_secs(2);
const SLOW: f64 = 20.0;
/// The node the first line is on: a task, so shown beside the talk only
/// where placing says it is used.
const NODE: &str = "搬家";

fn talk() -> String {
    audience::private_talk(OTHER, Some(1))
}

/// Three lines, and something they asked her not to keep.
async fn three_lines(db: &DatabaseConnection) -> Vec<i32> {
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    asks(db, OTHER, "不要记和房东吵架的事").await;
    let mut ids = Vec::new();
    for (text, minutes) in [
        ("月底要搬家了", 9),
        ("今天去学了陶艺", 8),
        ("明天可能下雨", 7),
    ] {
        ids.push(line(db, "mine", "user", text, minutes, None).await);
    }
    ids
}

/// When the line `id` was said, in microseconds.
async fn said(db: &DatabaseConnection, id: i32) -> i64 {
    let sql = format!(
        "SELECT (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS n \
         FROM agent_messages WHERE id = {id}"
    );
    count(db, &sql).await
}

/// The first line on a node of hers, as placed before; and there, by the
/// name a span from the second line on would go by, another row.
async fn on_a_node(db: &DatabaseConnection, ids: &[i32]) {
    let made = myriad_nodes::entries::fact_rows(
        serde_json::from_value(json!({
            "audience": talk(), "start": { "name": NODE },
            "facts": [{ "memory": "m1", "text": "月底搬家", "saidBy": ["partner"] }],
        }))
        .unwrap(),
    )
    .unwrap();
    let (node, reference) = (made.node, format!("message:{}", ids[0]));
    let at = said(db, ids[0]).await;
    let row = |id, kind, body| RowIn {
        id,
        node: node.clone(),
        kind,
        body,
        author: Author::Her,
    };
    let mut rows: Vec<RowIn> = (made.rows.into_iter())
        .map(|one| row(one.id, one.kind, one.body))
        .collect();
    for id in &ids[..2] {
        let first = format!("message:{id}");
        rows.push(row(
            myriad_nodes::entries::row_id_from("node.span", &node, &first, ""),
            "node.span".into(),
            json!({
                "version": myriad_nodes::BODY_VERSION, "sync": "shared", "saidBy": ["partner"],
                "audience": talk(), "text": "月底搬家", "refs": [reference],
                "from": at, "to": at,
            }),
        ));
    }
    let thought = pen::think().unwrap();
    memory_nodes::write(db, OTHER, &talk(), &rows, Some(&thought))
        .await
        .unwrap();
    db.execute_unprepared("UPDATE agent_node_heads SET kind = 'task'")
        .await
        .unwrap();
}

/// The model answers so, by operation; the first of some after so long.
fn world(answers: &[(&str, &str)], slow: &[(&str, f64)]) {
    let mut world = g0::World::new(0.5);
    let settled = json!({
        "lasting": [], "tookBack": [], "moment": [0, 1, 2], "known": [], "letGo": [],
        "said": [], "own": [], "putOnto": [], "notToKeep": [],
    });
    let settled = settled.to_string();
    let settled = ("chat_settle", settled.as_str());
    for (operation, answer) in answers.iter().chain([&settled]) {
        (world.models.entry(operation.to_string()).or_default())
            .push_back(Some(answer.to_string()));
    }
    for (operation, seconds) in slow {
        (world.delays).insert(operation.to_string(), [*seconds].into());
    }
    g0::enter(world);
}

async fn settles(db: &DatabaseConnection) -> Result<Effect, Failure> {
    let last = crate::clock::now().fixed_offset();
    let from = last - chrono::Duration::hours(1);
    settle_raw(db, OTHER, &Audience::private(OTHER), from, last, None).await
}

/// What a pass gone over one way came to, and did.
#[derive(Debug, PartialEq)]
struct Came {
    settled: bool,
    /// What was asked of a model, and with what words.
    asked: Vec<Value>,
    counted: Tally,
    /// From when until when what was said is placed later.
    later: Option<(i64, i64)>,
    /// In the inbox: what cites which.
    waiting: Vec<(String, Vec<String>)>,
    /// How often her mind was held as something was put off.
    held: Vec<usize>,
}

impl Came {
    /// What was asked of `operation`.
    fn asks<'a>(&'a self, operation: &'a str) -> impl Iterator<Item = &'a Value> {
        (self.asked.iter()).filter(move |asked| asked["operation"] == operation)
    }

    /// The names of the topics the stretch was gone over beside.
    fn shown(&self) -> Vec<String> {
        let asked = self.asks("chat_settle").next().unwrap();
        let input: Value = serde_json::from_str(asked["input"].as_str().unwrap()).unwrap();
        (input["topics"].as_array().unwrap().iter())
            .map(|topic| topic["name"].as_str().unwrap().to_string())
            .collect()
    }
}

/// Gone over `way`, and what that wrote taken away again; `locked`, nothing
/// can be written in the inbox meanwhile, and what does waits.
async fn came(db: &DatabaseConnection, way: Way, locked: bool) -> (Came, Vec<NotPlaced>) {
    let _on = on(way);
    keeping::held_as_put_off();
    let lock = db.begin().await.unwrap();
    if locked {
        let sql = "LOCK TABLE agent_node_inbox IN SHARE MODE";
        lock.execute_unprepared(sql).await.unwrap();
    }
    let (settled, counted) = asked::tallied(settles(db)).await;
    if locked {
        let sql = "SELECT count(*) AS n FROM pg_locks \
                   WHERE NOT granted AND relation = 'agent_node_inbox'::regclass";
        let waits = count(db, sql).await;
        assert!(waits > 0, "{way:?}: cut off, and not in writing");
    }
    lock.rollback().await.unwrap();
    let log = g0::leave().unwrap().log;
    assert_eq!(pen::thinking(), 0, "{way:?}: her mind is held no more");
    let namespace = placing::backlog::NAMESPACE;
    let later: Option<Value> = registry::get(db, namespace, &OTHER.to_string())
        .await
        .unwrap();
    let waiting = inbox::waiting(db, OTHER, &talk(), 10).await;
    let came = Came {
        settled: settled.is_ok(),
        asked: (log.into_iter())
            .filter(|entry| entry["kind"] == "model")
            .map(|entry| entry["what"].clone())
            .collect(),
        counted,
        later: later.map(|later| {
            let at = |of: &str| later[of].as_i64().unwrap();
            (at("from"), at("until"))
        }),
        waiting: (waiting.unwrap_or_default().into_iter())
            .map(|item| (item.text, item.refs))
            .collect(),
        held: keeping::held_as_put_off(),
    };
    registry::delete(db, namespace, &OTHER.to_string())
        .await
        .unwrap();
    // Gone, in one of what follows.
    let _ = db.execute_unprepared("DELETE FROM agent_node_inbox").await;
    let seen = seen();
    let of = |one| usize::from(way == one);
    assert_eq!(
        (seen.times, seen.stepped),
        (of(Way::Taped), of(Way::Stepped))
    );
    (came, seen.not_placed)
}

/// What it is to come to, whichever way.
struct Case<'a> {
    of: &'a str,
    /// Done to the database before; and after, or it is left so.
    breaks: Option<&'a str>,
    mends: Option<&'a str>,
    answers: &'a [(&'a str, &'a str)],
    slow: &'a [(&'a str, f64)],
    /// Sooner than placing is cut off else.
    limit: Option<Duration>,
    locked: bool,
    /// Whether what is not to be kept was asked, and her placing.
    told: bool,
    asked: bool,
    /// The first and the last line of what is placed later.
    later: Option<(usize, usize)>,
    why: Option<NotPlaced>,
    waiting: usize,
}

const NEW: Option<(usize, usize)> = Some((1, 2));
const ALL: Option<(usize, usize)> = Some((0, 2));

fn case(of: &str) -> Case<'_> {
    Case {
        of,
        breaks: None,
        mends: None,
        answers: &[NONE, PLACED],
        slow: &[],
        limit: None,
        locked: false,
        told: true,
        asked: true,
        later: ALL,
        why: None,
        waiting: 0,
    }
}

/// `cases` in turn, each gone over every way, on a database of their own:
/// the first line is on a node of hers already.
async fn go_every_way(prefix: &str, cases: Vec<Case<'_>>) {
    let Some(schema) = schema(prefix).await else {
        return;
    };
    let db = &schema.db;
    let ids = three_lines(db).await;
    on_a_node(db, &ids).await;
    let mut at = Vec::new();
    for id in &ids {
        at.push(said(db, *id).await);
    }
    for case in cases {
        let of = case.of;
        if let Some(sql) = case.breaks {
            db.execute_unprepared(sql).await.unwrap();
        }
        let mut ends = Vec::new();
        for way in Way::ALL {
            world(case.answers, case.slow);
            let _sooner = case.limit.map(keeping::let_go_after);
            let (came, not_placed) = came(db, way, case.locked).await;
            assert!(came.settled, "{of}, {way:?}");
            let told = came.asks("not_to_keep").count() > 0;
            let asked = came.asks(PLACE).count();
            assert_eq!(told, case.told, "{of}, {way:?}");
            assert_eq!(asked, usize::from(case.asked), "{of}, {way:?}");
            let later = case.later.map(|(first, last)| (at[first], at[last]));
            assert_eq!(came.later, later, "{of}, {way:?}");
            // All of it later, and no node is said to be used.
            let used: &[&str] = if case.later == ALL { &[] } else { &[NODE] };
            assert_eq!(came.shown(), used, "{of}, {way:?}");
            assert_eq!(came.waiting.len(), case.waiting, "{of}, {way:?}");
            let held = vec![0; usize::from(later.is_some())];
            assert_eq!(came.held, held, "{of}, {way:?}: let go of before");
            let why = case.why.clone().filter(|_| way != Way::Here);
            assert_eq!(not_placed, Vec::from_iter(why), "{of}, {way:?}");
            ends.push(came);
            assert_eq!(ends.last(), ends.first(), "{of}, {way:?}");
        }
        if let Some(sql) = case.mends {
            db.execute_unprepared(sql).await.unwrap();
        }
    }
    schema.drop().await;
}

/// What only was not answered leaves be what is on her nodes, and places
/// later what is new; what failed, or was cut off, places all of it later.
#[tokio::test]
async fn a_stretch_is_placed_or_put_off_the_same_every_way() {
    let cases = vec![
        Case {
            later: None,
            waiting: 2,
            ..case("placed")
        },
        Case {
            answers: &[NONE],
            later: NEW,
            ..case("not answered")
        },
        Case {
            answers: &[NONE, (PLACE, "一时说不好")],
            later: NEW,
            why: Some(NotPlaced::Unread(Fallback::NotJson)),
            ..case("not read")
        },
        Case {
            answers: &[("not_to_keep", "!rejected"), PLACED],
            asked: false,
            later: NEW,
            ..case("not told what they asked not to keep")
        },
        Case {
            slow: &[("not_to_keep", SLOW)],
            limit: Some(SOON),
            asked: false,
            why: Some(NotPlaced::OutOfTime),
            ..case("cut off as that is told")
        },
        Case {
            slow: &[(PLACE, SLOW)],
            limit: Some(SOON),
            why: Some(NotPlaced::OutOfTime),
            ..case("cut off as she is asked")
        },
        Case {
            breaks: Some(
                "ALTER TABLE agent_node_inbox ADD CONSTRAINT takes_none CHECK (false) NOT VALID",
            ),
            why: Some(NotPlaced::Failed),
            ..case("not written")
        },
        Case {
            breaks: Some("ALTER TABLE agent_node_inbox RENAME TO agent_node_inbox_gone"),
            told: false,
            asked: false,
            why: Some(NotPlaced::Failed),
            ..case("not read from her nodes")
        },
    ];
    go_every_way("raw_placed", cases).await;
}

/// Refused by a rule: as it is written, that is a write that failed, for the
/// core is told no more; by the core, it is told which. Either way all of it
/// is placed later.
#[tokio::test]
async fn what_a_rule_refuses_is_put_off_the_same_every_way() {
    let why = "a node's kind is not one the core reads";
    let cases = vec![
        Case {
            answers: &[NONE, ON_IT],
            why: Some(NotPlaced::Failed),
            ..case("another row is there by its name")
        },
        Case {
            breaks: Some("UPDATE agent_node_heads SET kind = 'place'"),
            mends: Some("UPDATE agent_node_heads SET kind = 'task'"),
            asked: false,
            why: Some(NotPlaced::Refused(why.into())),
            ..case("a kind the core does not know")
        },
        // Neither of them was for anything else.
        Case {
            later: None,
            waiting: 2,
            ..case("placed")
        },
    ];
    go_every_way("raw_placed_refused", cases).await;
}

/// The time is for all of it: each ask alone would have been in time. Only
/// longer, on a slow machine, are they together past it.
#[tokio::test]
async fn the_time_is_for_all_of_placing_every_way() {
    let cases = vec![Case {
        slow: &[("not_to_keep", 2.0), (PLACE, 2.0)],
        limit: Some(Duration::from_millis(3500)),
        why: Some(NotPlaced::OutOfTime),
        ..case("each in time, and not both")
    }];
    go_every_way("raw_placed_in_all", cases).await;
}

/// Cut off in the middle of writing it on her nodes: her mind is let go of,
/// and it is as though none was written.
#[tokio::test]
async fn cut_off_as_it_is_written_all_of_it_is_put_off_every_way() {
    let cases = vec![Case {
        locked: true,
        limit: Some(SOON),
        why: Some(NotPlaced::OutOfTime),
        ..case("cut off as it is written")
    }];
    go_every_way("raw_placed_written", cases).await;
}

/// Her mind on another device: nothing is asked of placing, and nothing is
/// put off, for it is placed there.
#[tokio::test]
async fn with_her_mind_elsewhere_nothing_is_placed_every_way() {
    let Some(schema) = schema("raw_placed_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    three_lines(db).await;
    pen::reset_for_test();
    assert!(pen::quiet("dev_mac", 1, Duration::ZERO).await);
    let mut ends = Vec::new();
    for way in Way::ALL {
        world(&[NONE, PLACED], &[]);
        let (came, not_placed) = came(db, way, false).await;
        assert!(came.later.is_none() && came.waiting.is_empty(), "{way:?}");
        assert_eq!(came.asks(PLACE).count(), 0, "{way:?}");
        let why = (way != Way::Here).then_some(NotPlaced::MindElsewhere);
        assert_eq!(not_placed, Vec::from_iter(why), "{way:?}");
        ends.push(came);
    }
    pen::reset_for_test();
    assert!(ends.iter().all(|end| *end == ends[0]));
    schema.drop().await;
}

/// The whole pass let go of in the middle of placing: her mind is held no
/// more, and nothing is put off, whichever way it went.
#[tokio::test]
async fn a_pass_let_go_of_lets_go_of_her_mind_every_way() {
    let Some(schema) = schema("raw_placed_dropped").await else {
        return;
    };
    let db = &schema.db;
    three_lines(db).await;
    for way in Way::ALL {
        let _on = on(way);
        keeping::held_as_put_off();
        keeping::asked_on();
        world(&[NONE, PLACED], &[(PLACE, SLOW)]);
        let mut going = Box::pin(settles(db));
        // Till she is asked where it goes, however slow the machine.
        let mut asked = Vec::new();
        for _ in 0..1200 {
            let came = tokio::time::timeout(Duration::from_millis(50), &mut going).await;
            assert!(came.is_err(), "{way:?}");
            asked.extend(keeping::asked_on());
            if asked.last().is_some_and(|(operation, _)| *operation == PLACE) {
                break;
            }
        }
        assert_eq!(asked.last(), Some(&(PLACE, Some(Lane::Pass))), "{way:?}");
        assert!(pen::thinking() > 0, "{way:?}: held as she is asked");
        drop(going);
        assert_eq!(pen::thinking(), 0, "{way:?}");
        assert!(keeping::held_as_put_off().is_empty(), "{way:?}");
        g0::leave().unwrap();
    }
    schema.drop().await;
}
