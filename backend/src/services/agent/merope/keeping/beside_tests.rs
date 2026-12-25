//! What is held to beside a job, and what is not: how much waits, what is
//! let go of, and that the job itself goes on whatever comes of it here.

use std::sync::Arc;

use sea_orm::DatabaseConnection;
use serde_json::{Value, json};

use super::super::check::replay;
use super::super::logged_tests::Logged;
use super::super::port::Want;
use super::super::tape::{self, Wanted, taped};
use super::super::way::as_though_set;
use super::super::{Ask, Clock, at_once, in_lane, want};
use super::*;
use crate::services::agent::merope::call;

/// What these count is the process's: one at a time.
pub(in crate::services::agent::merope) static COUNTED: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

fn round(way: Way) -> Round {
    Round::new(way)
}

fn same(_: Tape) -> Verdict {
    Verdict::default()
}

/// How much more of each there is since `before`.
fn more(before: &Counts) -> Value {
    let now = counts();
    json!({
        "jobs": now.jobs - before.jobs,
        "differs": now.differs - before.differs,
        "broke": now.broke - before.broke,
        "cutOff": now.cut_off - before.cut_off,
        "tooMuch": now.too_much - before.too_much,
        "notTaped": now.not_taped - before.not_taped,
        "notHeld": now.not_held - before.not_held,
    })
}

fn only(name: &str, times: u64) -> Value {
    let mut all = json!({
        "jobs": 0, "differs": 0, "broke": 0, "cutOff": 0, "tooMuch": 0, "notTaped": 0,
        "notHeld": 0,
    });
    all[name] = times.into();
    all
}

/// Till all that was handed over is held to.
async fn all_held_to() {
    let begun = Instant::now();
    while queue().going {
        assert!(begun.elapsed() < Duration::from_secs(30), "never over");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// One is gone over, so many wait, and what comes then is turned away.
#[test]
fn no_more_wait_than_there_is_room_for() {
    let mut queue = Queue::new();
    assert_eq!(queue.takes(round(Way::Taped)), Taken::Begins);
    assert!(queue.next().is_some());
    for _ in 0..WAITING {
        assert_eq!(queue.takes(round(Way::Taped)), Taken::Waits);
    }
    assert_eq!(queue.takes(round(Way::Taped)), Taken::Full);
    for _ in 0..WAITING {
        assert!(queue.next().is_some());
        assert!(queue.going);
    }
    assert!(queue.next().is_none());
    assert_eq!(queue.takes(round(Way::Taped)), Taken::Begins, "begun anew");
}

/// Nor more than there is room for on all of them, however few.
#[test]
fn no_more_is_on_those_that_wait_than_there_is_room_for() {
    let of = |weight| Round {
        weight,
        ..round(Way::Taped)
    };
    let mut queue = Queue::new();
    assert_eq!(queue.takes(of(ROOM)), Taken::Begins);
    assert_eq!(queue.takes(of(ROOM)), Taken::Waits);
    assert_eq!(queue.takes(of(1)), Taken::Full);
    assert!(queue.next().is_some());
    assert_eq!(queue.takes(of(1)), Taken::Waits);
}

/// Let go of before the last, as the site stops: those left are counted and
/// gone, and the next begins it anew.
#[tokio::test]
async fn those_left_as_it_stops_are_counted_and_let_go_of() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    assert_eq!(queue().takes(round(Way::Taped)), Taken::Begins);
    assert_eq!(queue().takes(round(Way::Taped)), Taken::Waits);
    drop(Going { over: false });
    assert_eq!(more(&before), only("notHeld", 2));
    assert!(queue().waiting.is_empty() && !queue().going);
    drop(Going { over: true });
    assert_eq!(more(&before), only("notHeld", 2));
}

/// Two jobs at once: what each asked is held to by itself, and once it is
/// over; one that goes as it always did is on no tape.
#[tokio::test]
async fn each_job_is_held_to_what_it_asked_once_it_is_over() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    let held = Arc::new(Mutex::new(Vec::new()));
    let job = |asks: usize| {
        let held = held.clone();
        async move {
            assert_eq!(way(), Way::Taped);
            let ((), tape) = taped(async {
                for _ in 0..asks {
                    at_once(Clock);
                    tokio::task::yield_now().await;
                }
            })
            .await;
            let kept = held.clone();
            let none = compare(Part::Pass, tape, move |tape| {
                kept.lock().unwrap().push((asks, tape.kept.len()));
                same(tape)
            });
            assert!(none.is_none());
            tokio::task::yield_now().await;
            assert!(held.lock().unwrap().iter().all(|(of, _)| *of != asks));
        }
    };
    let on = as_though_set(Way::Taped);
    tokio::join!(around(job(3)), around(job(5)));
    all_held_to().await;
    let mut held = std::mem::take(&mut *held.lock().unwrap());
    held.sort_unstable();
    assert_eq!(held, [(3, 3), (5, 5)]);
    assert_eq!(more(&before), only("jobs", 2));
    drop(on);

    let before = counts();
    around(async {
        assert_eq!(way(), Way::Here);
        assert!(!tape::taping());
    })
    .await;
    all_held_to().await;
    assert_eq!(more(&before), only("jobs", 0));
}

/// More than there is room for is not kept, nor is anything else of that job
/// held to.
#[tokio::test]
async fn a_job_with_more_than_there_is_room_for_is_not_held_to() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    let schema = json!({});
    let _on = as_though_set(Way::Taped);
    let words = "长".repeat((1 << 20) / 3);
    let asks = |times: usize| {
        let (schema, words) = (&schema, &words);
        async move {
            for _ in 0..times {
                tape::asked(&Ask {
                    how: call::Ask::new(call::Voice::Judge, 7, "a"),
                    system: "",
                    input: words,
                    schema_name: "b",
                    schema,
                });
            }
        }
    };
    let never = |_: Tape| -> Verdict { panic!("held to") };
    // All on one tape; and on two, each with room of its own.
    for parts in [&[33][..], &[20, 20], &[1, 33]] {
        around(async {
            for times in parts {
                let ((), tape) = taped(asks(*times)).await;
                compare(Part::Pass, tape, never);
            }
        })
        .await;
    }
    all_held_to().await;
    assert_eq!(more(&before), only("tooMuch", 3));
    let ((), tape) = taped(asks(33)).await;
    assert!(tape.kept.is_empty(), "nothing of it is kept");
}

/// Cut off in the middle, there is nothing to hold to.
#[tokio::test]
async fn a_job_cut_off_is_counted_and_not_held_to() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    let _on = as_though_set(Way::Taped);
    around(async {
        let never = taped(std::future::pending::<()>());
        let came = tokio::time::timeout(Duration::from_millis(5), never).await;
        assert!(came.is_err());
    })
    .await;
    all_held_to().await;
    assert_eq!(more(&before), only("cutOff", 1));
}

/// Breaks as it is put on a tape: as it is wanted, or once it came.
struct Breaks {
    as_wanted: bool,
}

impl Want for Breaks {
    type Got = u8;

    async fn met(self, _db: &DatabaseConnection) -> u8 {
        7
    }

    fn wanted(&self) -> Option<Wanted> {
        assert!(!self.as_wanted, "我家的猫今天满三岁了");
        Some(Wanted::Clock)
    }

    fn as_got(_got: &u8) -> Option<myriad_memory::keep::step::Got> {
        panic!("我家的猫今天满三岁了")
    }
}

/// The job goes on as though it were on no tape, and that one is not held to.
#[tokio::test]
async fn what_breaks_of_a_tape_does_not_break_the_job() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    let _on = as_though_set(Way::Taped);
    let db = DatabaseConnection::default();
    for as_wanted in [true, false] {
        let came = around(async {
            let (came, tape) = taped(async {
                at_once(Clock);
                let came = want(&db, Breaks { as_wanted }).await;
                at_once(Clock);
                came
            })
            .await;
            compare(Part::Pass, tape, |_| panic!("held to"));
            came
        })
        .await;
        assert_eq!(came, 7);
    }
    all_held_to().await;
    assert_eq!(more(&before), only("notTaped", 2));
}

/// What differs is counted and logged by where and what sort it is; what
/// breaks, as that. Of what was said, nothing.
#[tokio::test]
async fn what_differs_is_counted_and_nothing_said_is_logged() {
    let _alone = COUNTED.lock().await;
    let before = counts();
    let (_, tape) = taped(in_lane(Lane::Doubts, async { at_once(Clock) })).await;
    let mut round = round(Way::Taped);
    // On a lane the core is asked nothing on, more than it wants.
    round.takes(
        Part::Pass,
        tape,
        Box::new(|tape| {
            let begin = || -> (_, _) { panic!("我家的猫今天满三岁了") };
            Verdict::of(&replay(tape, Some(Lane::Doubts), None, begin))
        }),
    );
    let blank = || Tape::with_room(ROOM);
    round.takes(
        Part::Nodes,
        blank(),
        Box::new(|_| panic!("我家的猫今天满三岁了")),
    );
    round.takes(
        Part::NotToKeep,
        blank(),
        Box::new(|_| Verdict {
            told_otherwise: true,
            other_limits: 2,
            ..Verdict::default()
        }),
    );
    let logged = Logged::start();
    round.compared();
    let log = logged.without(&["我家的猫", "三岁"]);
    for said in ["broke", "toldOtherwise", "doubts", "held=3", "other=3"] {
        assert!(log.contains(said), "{said}: {log}");
    }
    let mut wanted = only("jobs", 1);
    wanted["differs"] = 2.into();
    wanted["broke"] = 1.into();
    assert_eq!(more(&before), wanted);
    let shown = serde_json::to_value(counts()).unwrap();
    assert_eq!(shown["lastParted"]["part"], "notToKeep");
    assert!(!shown.to_string().contains('猫'), "{shown}");
}

const BREAKS_ALOUD: &str = "MYRIAD_TEST_BREAKS_ALOUD";

/// Run by the one below, in a process of its own.
#[test]
fn breaks_quietly_and_then_aloud() {
    if std::env::var_os(BREAKS_ALOUD).is_none() {
        return;
    }
    assert!(quietly(|| panic!("said to her in private")).is_none());
    assert_eq!(quietly(|| 7), Some(7));
    panic!("aloud again");
}

/// Nothing is printed of what breaks as it is held to; of anything else, as
/// ever.
#[test]
fn what_breaks_beside_it_prints_nothing() {
    let name = std::thread::current().name().unwrap().to_string();
    let name = name.replace(
        "what_breaks_beside_it_prints_nothing",
        "breaks_quietly_and_then_aloud",
    );
    let ran = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads", "1"])
        .env(BREAKS_ALOUD, "1")
        .output()
        .unwrap();
    let said = [ran.stdout, ran.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert!(said.contains("aloud again"), "{said}");
    assert!(!said.contains("said to her in private"), "{said}");
}
