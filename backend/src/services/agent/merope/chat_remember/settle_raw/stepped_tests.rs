//! A pass with both lanes busy, gone over every way: whichever is done
//! first, the same is asked, in the same order on each lane, and it comes to
//! the same. On a database of its own, the answers given here.

use sea_orm::ConnectionTrait;
use serde_json::{Value, json};

use super::super::settle_raw;
use super::*;
use crate::services::agent::merope::chat_lines::tests::{OTHER, line, schema, session};
use crate::services::agent::merope::keeping::logged_tests::Logged;
use crate::services::channel_group::g0;

fn fact(text: &str, evidence: &str, from: usize) -> Value {
    json!({
        "fact": text, "evidence": evidence, "from": [from], "concepts": [], "whenFor": [],
        "topic": {"on": "", "name": ""},
        "happened": {"from": "", "to": "", "about": false},
        "state": "", "open": null, "replaces": [],
    })
}

fn answer(lasting: &[Value], let_go: &[usize], asked: &[Value]) -> Option<String> {
    let answer = json!({
        "lasting": lasting, "tookBack": [], "moment": [], "known": [], "letGo": let_go,
        "said": [], "own": [], "putOnto": [], "notToKeep": asked,
    });
    Some(answer.to_string())
}

/// What was asked, by lane and in the order it was; its words are the
/// world's log's, which holds each.
fn on_each(asked_on: &[(&'static str, Option<Lane>)], lane: Lane) -> Vec<&'static str> {
    (asked_on.iter())
        .filter(|(_, on)| *on == Some(lane))
        .map(|(operation, _)| *operation)
        .collect()
}

#[tokio::test]
async fn two_doubted_and_a_line_asked_again_go_side_by_side_every_way() {
    let Some(schema) = schema("raw_side_by_side").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    for (text, minutes) in [
        ("我下个月要去东京出差一周", 9),
        ("我周末还要去学做陶艺课", 8),
        ("前面那两句当我没说", 7),
        ("我家的猫今天满三岁了", 6),
    ] {
        line(db, "mine", "user", text, minutes, None).await;
    }
    let now = crate::clock::now().fixed_offset();
    let (from, last) = (now - chrono::Duration::minutes(10), now);
    let first = answer(
        &[
            fact("下个月要去东京", "我下个月要去东京", 0),
            fact("周末要去学做东西", "我周末还要去学", 1),
        ],
        &[0, 1, 2],
        &[],
    );
    let again = answer(&[fact("猫今天满三岁", "我家的猫今天满三岁了", 3)], &[], &[]);
    let mut ends = Vec::new();
    // How long looking once more takes, and asking again: really waited, for
    // there is a database, and far enough apart that a slow machine leaves
    // them in their order.
    for (looks, asks) in [(0.05, 1.0), (1.0, 0.05)] {
        let mut wants = Vec::new();
        for way in Way::ALL {
            let _on = on(way);
            let mut world = g0::World::new(0.5);
            let says = |says: &str| Some(json!({ "says": says }).to_string());
            (world.models).insert("chat_settle".into(), [first.clone(), again.clone()].into());
            (world.models).insert(
                "take_back_check".into(),
                [says("takes_back"), says("neither")].into(),
            );
            (world.delays).insert("chat_settle".into(), [0.0, asks].into());
            (world.delays).insert("take_back_check".into(), [looks; 2].into());
            g0::enter(world);
            keeping::asked_on();
            keeping::answered_on();
            let present = Audience::private(OTHER);
            let logged = Logged::start();
            let came = settle_raw(db, OTHER, &present, from, last, None).await;
            logged.without(&["东京", "学做", "陶艺", "当我没说", "我家的猫", "满三岁"]);
            let world = g0::leave().unwrap();
            let asked_on = keeping::asked_on();
            assert_eq!(
                on_each(&asked_on, Lane::Doubts),
                ["take_back_check"; 2],
                "{way:?}"
            );
            assert_eq!(on_each(&asked_on, Lane::Again), ["chat_settle"], "{way:?}");
            // Which lane was over first is really the other way round.
            let answered: Vec<Lane> = (keeping::answered_on().into_iter())
                .filter_map(|(_, lane)| lane.filter(|lane| *lane != Lane::Pass))
                .collect();
            let order = match looks < asks {
                true => [Lane::Doubts, Lane::Doubts, Lane::Again],
                false => [Lane::Again, Lane::Doubts, Lane::Doubts],
            };
            assert_eq!(answered, order, "{way:?}");
            // In the same order, and the same words.
            let asked: Vec<Value> = (world.log.into_iter())
                .filter(|entry| entry["kind"] == "model")
                .map(|entry| entry["what"].clone())
                .chain(world.asked_how)
                .collect();
            wants.push((asked_on, asked));

            let seen = seen();
            let of = |one| usize::from(way == one);
            assert_eq!(
                (seen.times, seen.stepped),
                (of(Way::Taped), of(Way::Stepped)),
                "{way:?}"
            );
            if way == Way::Taped {
                let on = [(Lane::Pass, 34), (Lane::Doubts, 5), (Lane::Again, 1)];
                let on = on.map(|(lane, same)| (Some(lane), same));
                assert_eq!(seen.same, BTreeMap::from(on));
                assert_eq!(seen.beside, 1);
            }
            for told in seen.told {
                assert_eq!((told.asked_again, told.left), (1, 0));
                assert_eq!(told.from, [vec![1], vec![3]]);
                assert_eq!(told.dropped.doubts_taken_back, 1);
            }
            let Ok(Effect::SettledFromLines { updates, .. }) = &came else {
                panic!("gone over");
            };
            let facts: Vec<_> = (updates.updates.iter())
                .map(|update| update.fact.as_deref())
                .collect();
            assert_eq!(facts, [Some("周末要去学做东西"), Some("猫今天满三岁")]);
            ends.push(came);
        }
        assert!(wants[0] == wants[1], "held to a tape, the same is asked");
        assert!(
            wants[0] == wants[2],
            "by the core's steps, the same is asked"
        );
    }
    let (one, others) = ends.split_first().unwrap();
    let one = match one {
        Ok(effect) => Ok(effect.clone()),
        Err(failure) => Err(sort(failure)),
    };
    assert!(others.iter().all(|other| same_end(other, &one)));
    schema.drop().await;
}

/// What the second answer gives, when it cannot be told of what they just
/// asked not to keep, is not kept: how many and why, the same every way.
#[tokio::test]
async fn what_is_asked_again_and_cannot_be_judged_is_told_every_way() {
    let Some(schema) = schema("raw_not_judged").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    for (text, minutes) in [
        ("以后别记我花钱的事", 9),
        ("在画水彩，这个月光买颜料就花了三千多", 8),
    ] {
        line(db, "mine", "user", text, minutes, None).await;
    }
    let now = crate::clock::now().fixed_offset();
    let (from, last) = (now - chrono::Duration::minutes(10), now);
    let asked = json!({
        "fact": "不要记花钱的事", "evidence": "以后别记我花钱的事", "said": 0, "replaces": [],
    });
    let first = answer(&[], &[], &[asked]);
    let again = answer(
        &[
            fact("在画水彩", "在画水彩", 1),
            fact("买颜料花了三千多", "这个月光买颜料就花了三千多", 1),
        ],
        &[],
        &[],
    );
    let mut ends = Vec::new();
    for way in Way::ALL {
        let _on = on(way);
        let mut world = g0::World::new(0.5);
        (world.models).insert("chat_settle".into(), [first.clone(), again.clone()].into());
        (world.models).insert("not_to_keep".into(), [Some("!rejected".into())].into());
        g0::enter(world);
        let present = Audience::private(OTHER);
        let logged = Logged::start();
        let came = settle_raw(db, OTHER, &present, from, last, None).await;
        let log = logged.without(&["花钱", "水彩", "颜料", "三千"]);
        for said in ["could not be judged", "what not to keep could not be told"] {
            assert_eq!(log.matches(said).count(), 1, "{way:?}: {log}");
        }
        g0::leave().unwrap();
        let seen = seen();
        if way == Way::Here {
            assert!(seen.told.is_empty() && seen.not_judged.is_empty());
        } else {
            let not_judged = (2, "Model(Rejected)".to_string());
            assert_eq!(seen.not_judged, [not_judged], "{way:?}");
            let told: Vec<_> = (seen.told.iter())
                .map(|told| (told.asked_again, told.left))
                .collect();
            assert_eq!(told, [(1, 1)], "{way:?}");
        }
        let Ok(Effect::SettledFromLines { updates, .. }) = &came else {
            panic!("gone over");
        };
        let facts: Vec<_> = (updates.updates.iter())
            .map(|update| update.fact.as_deref())
            .collect();
        assert_eq!(facts, [Some("不要记花钱的事")], "{way:?}");
        ends.push(came);
    }
    let (one, others) = ends.split_first().unwrap();
    let one = match one {
        Ok(effect) => Ok(effect.clone()),
        Err(failure) => Err(sort(failure)),
    };
    assert!(others.iter().all(|other| same_end(other, &one)));
    schema.drop().await;
}

/// The core's steps gone astray, a stretch comes to an error that is not
/// tried again, and nothing is asked: it is left unread, for the one after.
#[tokio::test]
async fn a_pass_gone_astray_comes_to_nothing() {
    let Some(schema) = schema("raw_astray").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    line(db, "mine", "user", "我家的猫今天满三岁了", 6, None).await;
    let now = crate::clock::now().fixed_offset();
    let _on = on(Way::Stepped);
    g0::enter(g0::World::new(0.5));
    let present = Audience::private(OTHER);
    let from = now - chrono::Duration::minutes(10);
    let logged = Logged::start();
    let astray = keeping::goes_astray_after(0);
    let came = settle_raw(db, OTHER, &present, from, now, None).await;
    drop(astray);
    let log = logged.without(&["我家的猫", "三岁"]);
    let world = g0::leave().unwrap();
    assert!(
        matches!(&came, Err(Failure::Model(CallFailure::Unknown))),
        "nothing comes of it"
    );
    assert!(!CallFailure::Unknown.retryable());
    assert!(log.contains("a stretch not gone over"), "{log}");
    assert!(world.log.iter().all(|entry| entry["kind"] != "model"));
    schema.drop().await;
}

/// Astray at whichever step: nothing comes of it, it is not tried again, and
/// nothing that was said is logged.
#[tokio::test]
async fn a_pass_gone_astray_in_the_middle_comes_to_nothing() {
    let Some(schema) = schema("raw_astray_later").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    line(db, "mine", "user", "我家的猫今天满三岁了", 6, None).await;
    let now = crate::clock::now().fixed_offset();
    let from = now - chrono::Duration::minutes(10);
    let _on = on(Way::Stepped);
    let present = Audience::private(OTHER);
    let all = answer(&[fact("猫今天满三岁", "我家的猫今天满三岁了", 0)], &[], &[]);
    let mut asked = 0;
    for steps in 0.. {
        assert!(steps < 200, "never to its end");
        let mut world = g0::World::new(0.5);
        (world.models).insert("chat_settle".into(), [all.clone()].into());
        g0::enter(world);
        let logged = Logged::start();
        let astray = keeping::goes_astray_after(steps);
        let came = settle_raw(db, OTHER, &present, from, now, None).await;
        drop(astray);
        let log = logged.without(&["我家的猫", "三岁"]);
        let world = g0::leave().unwrap();
        let was = world.log.iter().any(|entry| entry["kind"] == "model");
        asked += usize::from(was);
        match came {
            Ok(Effect::SettledFromLines { updates, .. }) => {
                assert_eq!(updates.updates.len(), 1);
                break;
            }
            Err(Failure::Model(CallFailure::Unknown)) => {}
            _ => panic!("another end after {steps}"),
        }
        assert!(log.contains("a stretch not gone over"), "{steps}: {log}");
    }
    assert!(asked > 1, "never astray once it was asked");
    schema.drop().await;
}

/// What is said cannot be read: it is told so every way, and nothing that was
/// said is logged.
#[tokio::test]
async fn what_cannot_be_read_is_logged_without_a_word_every_way() {
    let Some(schema) = schema("raw_unread_db").await else {
        return;
    };
    let db = &schema.db;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    line(db, "mine", "user", "我家的猫今天满三岁了", 6, None).await;
    let now = crate::clock::now().fixed_offset();
    let from = now - chrono::Duration::minutes(10);
    let present = Audience::private(OTHER);
    for table in ["agent_messages", "agent_memories"] {
        for way in Way::ALL {
            let _on = on(way);
            let mut world = g0::World::new(0.5);
            let all = answer(&[fact("猫今天满三岁", "我家的猫今天满三岁了", 0)], &[], &[]);
            (world.models).insert("chat_settle".into(), [all].into());
            g0::enter(world);
            db.execute_unprepared(&format!("ALTER TABLE {table} RENAME TO {table}_gone"))
                .await
                .unwrap();
            let logged = Logged::start();
            let came = settle_raw(db, OTHER, &present, from, now, None).await;
            logged.without(&["我家的猫", "三岁"]);
            db.execute_unprepared(&format!("ALTER TABLE {table}_gone RENAME TO {table}"))
                .await
                .unwrap();
            g0::leave();
            assert!(matches!(came, Err(Failure::Storage)), "{table}, {way:?}");
        }
    }
    schema.drop().await;
}

/// From the queue on: a stretch whose steps go astray is tried no more, and
/// waits unread for the one after it, from where it began.
#[tokio::test]
async fn a_job_gone_astray_is_left_unread() {
    use crate::services::agent::merope::memory_jobs::{Payload, tick};
    use crate::services::agent::merope::store::memory_jobs::{Job, NAMESPACE, enqueue};
    let Some(schema) = schema("raw_astray_job").await else {
        return;
    };
    let db = &schema.db;
    let _alone = keeping::COUNTED.lock().await;
    session(db, "mine", OTHER, Some(r#"{"mode":"chat"}"#), false).await;
    line(db, "mine", "user", "我家的猫今天满三岁了", 6, None).await;
    let last = crate::clock::now().fixed_offset();
    let from = last - chrono::Duration::minutes(10);
    let data = Payload::Settle {
        present: Audience::private(OTHER),
        from,
        last,
        heard: Vec::new(),
    };
    enqueue(db, "settle", OTHER, data, None).await.unwrap();
    db.execute_unprepared(
        "UPDATE runtime_registry SET payload = jsonb_set(payload, '{ready}', '0')",
    )
    .await
    .unwrap();
    g0::enter(g0::World::new(0.5));
    let on = keeping::as_though_set(Way::Stepped);
    let astray = keeping::goes_astray_after(0);
    let logged = Logged::start();
    tick(db.clone()).await;
    let log = logged.without(&["我家的猫", "三岁"]);
    drop((astray, on));
    let world = g0::leave().unwrap();
    assert!(log.contains("a stretch not gone over"), "{log}");
    assert!(world.log.iter().all(|entry| entry["kind"] != "model"));
    let job: Option<Job> = crate::services::runtime_registry::get(db, NAMESPACE, "settle")
        .await
        .unwrap();
    let job = job.expect("kept for the one after");
    assert!(job.data.is_none(), "not tried again");
    let began = job.unread_from.expect("where it began is kept");
    assert_eq!(began.timestamp_micros(), from.timestamp_micros());
    schema.drop().await;
}
