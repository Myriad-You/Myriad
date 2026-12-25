//! The core's steps beside the way it is gone over here: the same asked,
//! waited for and come to; and what is not the same, seen. No database: what
//! they asked is given.

use std::time::Duration;

use myriad_memory::keep::step;

use super::*;
use crate::services::agent::merope::keeping::logged_tests::Logged;
use crate::services::agent::merope::keeping::{How, StartDeadline, at_once, in_lane};
use crate::services::channel_group::g0;

const NONE: &str = r#"{"drop":[]}"#;
const FIRST: &str = r#"{"drop":[0]}"#;
/// Nothing that reads.
const ODD: &str = "没有";

fn asked() -> Vec<String> {
    vec!["不要记和房东吵架的事".to_string()]
}

fn many(count: usize) -> Vec<String> {
    (0..count).map(|nth| format!("第{nth}件")).collect()
}

fn answering<'a>(answers: impl IntoIterator<Item = &'a str>, delays: &[f64]) {
    let mut world = g0::World::new(0.5);
    let answers = answers.into_iter().map(|answer| Some(answer.to_string()));
    (world.models).insert("not_to_keep".into(), answers.collect());
    (world.delays).insert("not_to_keep".into(), delays.iter().copied().collect());
    g0::enter(world);
}

/// What it came to, the way it goes now, what was asked, in order, with how,
/// and what was counted.
async fn goes(by: &By<'_>, of: Of, items: &[String]) -> (String, Vec<serde_json::Value>, Tally) {
    let asked = asked();
    let gone = async {
        match of {
            Of::Held => match held(7, &asked, by, items) {
                Some(another) => format!("{:?}", another.await),
                None => {
                    let mut round = round::Round::of(7, &asked, by, items);
                    round.gone_over().await;
                    format!("{:?}", round.told())
                }
            },
            _ => format!("{:?}", super::super::told_among(7, &asked, by, items).await),
        }
    };
    let (came, counts) = tallied(gone).await;
    let world = g0::leave().unwrap();
    let asks = (world.log.into_iter()).filter(|entry| entry["kind"] == "model");
    let asks = asks.map(|entry| entry["what"].clone());
    (came, asks.chain(world.asked_how).collect(), counts)
}

/// So often gone over `way`, and no other.
fn went(way: Way, times: usize) {
    let of = |one| if way == one { times } else { 0 };
    let seen = seen();
    assert_eq!(
        (seen.times, seen.stepped),
        (of(Way::Taped), of(Way::Stepped)),
        "{way:?}"
    );
}

/// Numbers in no order, the same each time.
struct Rolls(u64);

impl Rolls {
    fn below(&mut self, most: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % most
    }
}

/// Whatever the judge answers and however many there are, whichever way it
/// is gone over the same is asked in the same order, it comes to the same,
/// and the same is counted.
#[tokio::test]
async fn whatever_is_answered_every_way_comes_to_the_same() {
    let answers = [
        NONE,
        NONE,
        FIRST,
        FIRST,
        r#"{"drop":[0,1]}"#,
        r#"{"drop":[1,2]}"#,
        "!refused",
        "!refused",
        "!refused",
        ODD,
        ODD,
        "!rejected",
        "!quota",
        "!rateLimited",
    ];
    let mut ended = [0; 2];
    let mut counted = Tally::default();
    for seed in 0..150 {
        let mut rolls = Rolls(seed);
        let mut items = many([1, 2, 2, 3, 3, 4, 25, 26, 49][rolls.below(9)]);
        if rolls.below(4) == 0 {
            let blank = rolls.below(items.len());
            items[blank] = "  ".into();
        }
        let of = [Of::Again, Of::Now, Of::Held][rolls.below(3)];
        // Often what will do, or hardly ever.
        let from = [0, 0, 4, 6][rolls.below(4)];
        let given: Vec<&str> = (0..200)
            .map(|_| answers[from + rolls.below(answers.len() - from)])
            .collect();
        let until = (rolls.below(2) == 0).then(|| {
            at_once(StartDeadline {
                after: Duration::from_secs(3_600),
            })
        });
        let who = (rolls.below(3) == 0).then_some("阿澄");
        let cut_off = rolls.below(3) as u32;
        let by = By {
            who,
            until,
            only_now: of == Of::Now,
            ..By::default()
        };
        let mut came = Vec::new();
        for way in Way::ALL {
            let _on = way.on();
            answering(given.iter().copied(), &[]);
            g0::with(|world| world.cut_off.insert("not_to_keep".into(), cut_off));
            came.push(goes(&by, of, &items).await);
            went(way, 1);
        }
        assert_eq!(came[0], came[1], "{seed}");
        assert_eq!(came[0], came[2], "{seed}");
        ended[usize::from(came[0].0.starts_with("Err"))] += 1;
        for (all, more) in counted.iter_mut().zip(came[0].2) {
            *all += more;
        }
    }
    assert!(ended[0] > 20 && ended[1] > 20, "{ended:?}");
    assert!(counted.iter().all(|count| *count > 0), "{counted:?}");
}

/// Asked, failed, waited, and only then how long is left: with less than
/// two seconds then, it is not asked again, though there was more before the
/// wait. Really waited, on a paused clock both go by.
#[tokio::test(start_paused = true)]
async fn how_long_is_left_is_seen_once_the_wait_is_over() {
    for way in Way::ALL {
        for (left, asks, waited) in [(3_900, 1, 2), (4_100, 2, 6), (60_000, 3, 6), (1_900, 0, 0)] {
            let _on = way.on();
            let _waiting = keeping::really_waiting();
            answering([ODD; 3], &[]);
            let began = tokio::time::Instant::now();
            let until = at_once(StartDeadline {
                after: Duration::from_millis(left),
            });
            let by = By {
                until: Some(until),
                ..By::default()
            };
            let (came, asked, _) = goes(&by, Of::Again, &many(1)).await;
            went(way, 1);
            // Each ask twice: its words, and how it was asked.
            assert_eq!(asked.len(), 2 * asks, "{way:?} {left}");
            assert!(came.starts_with("Err"), "{way:?} {left}");
            assert_eq!(began.elapsed().as_secs(), waited, "{way:?} {left}");
        }
    }
}

/// Some of it not told of is said in the log, how much of how much, every
/// way; nothing of what it is, or of what they asked.
#[tokio::test]
async fn what_could_not_be_told_is_logged_every_way() {
    for way in Way::ALL {
        let _on = way.on();
        answering([], &[]);
        let logged = Logged::start();
        goes(&By::default(), Of::Held, &many(3)).await;
        let log = logged.without(&["第0件", "第1件", "第2件", "房东", "吵架"]);
        let said = "what not to keep could not be told of all of it";
        assert_eq!(log.matches(said).count(), 1, "{way:?}: {log}");
        assert!(log.contains("untold=3 of=3"), "{way:?}: {log}");
    }
}

/// Where the core's steps go astray, nothing is told of: what comes is an
/// error, and no panic.
#[tokio::test]
async fn steps_that_do_not_fit_come_to_an_error() {
    let begun = |timed| {
        not_to_keep(NotToKeep {
            owner: 7,
            asked: asked(),
            who: None,
            items: many(1),
            of: Of::Now,
            timed,
        })
    };
    answering([], &[]);
    // Timed, and not told by when.
    assert!(run(7, || begun(true), None).await.is_err());
    // What it gets is not what was wanted.
    let (state, mut next) = begun(false);
    next.wants = vec![step::Want::Wait {
        long: Duration::ZERO,
    }];
    assert!(run(7, || (state, next), None).await.is_err());
    // It breaks where it begins: so too, and not what on.
    let logged = Logged::start();
    let broken = run(7, || panic!("我家的猫今天满三岁了"), None).await;
    assert!(broken.is_err());
    let log = logged.without(&["我家的猫", "三岁"]);
    assert!(
        log.contains("a step broke") && log.contains("stepped_tests.rs:"),
        "{log}"
    );
    g0::leave();
}

/// Gone astray, it is gone over the old way: it comes to the same as there,
/// and what waits on it is not asked for ever.
#[tokio::test]
async fn gone_astray_it_is_gone_over_the_old_way() {
    for of in [Of::Now, Of::Again, Of::Held] {
        let by = By {
            only_now: matches!(of, Of::Now),
            ..By::default()
        };
        let mut ends = Vec::new();
        // The old way; astray before anything is asked, and once it was; and
        // a step breaking then.
        for nth in 0..4 {
            let way = if nth == 0 { Way::Here } else { Way::Stepped };
            let _on = way.on();
            let gone = match nth {
                0 => None,
                3 => Some(keeping::breaks_after(0)),
                _ => Some(keeping::goes_astray_after(nth - 1)),
            };
            let before = usize::from(nth > 1);
            answering(std::iter::repeat_n(FIRST, before + 1), &[]);
            let logged = Logged::start();
            let (told, mut asked, tally) = goes(&by, of, &many(3)).await;
            // Asked over again, in the same words and as it was: each ask is
            // there twice, by its words and by how it was asked.
            assert_eq!(asked.len(), 2 * (before + 1));
            let how = asked.split_off(before + 1);
            for all in [&asked, &how] {
                assert!(all.iter().all(|one| *one == all[0]));
            }
            asked.truncate(1);
            asked.push(how[0].clone());
            ends.push((told, asked, tally));
            drop(gone);
            let log = logged.without(&["第0件", "房东", "我家的猫"]);
            assert_eq!(log.contains("gone over the old way"), nth > 0, "{log}");
            assert_eq!(log.contains("a step broke"), nth == 3, "{log}");
            went(way, 1);
        }
        assert!(ends[0].0.contains('0'), "told of: {}", ends[0].0);
        assert!(ends.iter().all(|end| *end == ends[0]));
    }
}

/// What asking about `items` puts on a tape.
async fn tape_of(items: &[String], until: Option<Instant>, answers: &[&str]) -> Tape {
    answering(answers.iter().copied(), &[]);
    let by = By {
        until,
        ..By::default()
    };
    let asked = asked();
    let (_, tape) = keeping::taped(super::super::told_among(7, &asked, &by, items)).await;
    g0::leave();
    tape
}

fn from(items: &[String], until: Option<Instant>) -> (State, Next) {
    let by = By {
        until,
        ..By::default()
    };
    begun(7, &asked(), &by, items, Of::Again)
}

/// Every sort of difference is seen where it is, and told with nothing of
/// what was said.
#[tokio::test]
async fn what_differs_is_seen_and_not_quoted() {
    let one = ["又跟房东闹翻".to_string()];
    let until = at_once(StartDeadline {
        after: Duration::from_secs(60),
    });
    let on = |nth, how| {
        Some(Differs {
            lane: None,
            nth,
            how,
        })
    };
    let same = keeping::replay(tape_of(&one, None, &[NONE]).await, None, None, || {
        from(&one, None)
    });
    assert_eq!((same.differs, same.same), (None, 2));
    assert!(same.done.is_some() && !same.cut && same.other_limits == 0);

    // A word of it another.
    let another = ["又跟房东闹僵".to_string()];
    let tape = tape_of(&one, None, &[NONE]).await;
    let differs = keeping::replay(tape, None, None, || from(&another, None)).differs;
    assert_eq!(differs, on(1, How::AskedOtherwise));
    let told = format!("{differs:?}");
    assert!(!told.contains("房东"), "{told}");
    // One part more than was asked about, and one less.
    let (whole, more) = (many(24), many(25));
    let tape = tape_of(&whole, None, &[NONE]).await;
    let differs = keeping::replay(tape, None, None, || from(&more, None)).differs;
    assert_eq!(differs, on(3, How::More));
    let tape = tape_of(&more, None, &[NONE, NONE]).await;
    let differs = keeping::replay(tape, None, None, || from(&whole, None)).differs;
    assert_eq!(differs, on(3, How::Less));
    // The time left was seen, and is not wanted; or another time's.
    let tape = tape_of(&one, Some(until), &[NONE]).await;
    let differs = keeping::replay(tape, None, None, || from(&one, None)).differs;
    assert_eq!(differs, on(1, How::AnotherKind));
    let tape = tape_of(&one, Some(until), &[NONE]).await;
    let later = Some(until + Duration::from_secs(1));
    let differs = keeping::replay(tape, None, later, || from(&one, later)).differs;
    assert_eq!(differs, on(1, How::AskedOtherwise));
    // Broken.
    let tape = tape_of(&one, None, &[NONE]).await;
    let differs = keeping::replay(tape, None, None, || panic!("as a test has it")).differs;
    assert_eq!(differs, on(1, How::Broke));
    // Asked on a lane where the core wants nothing.
    let tape = in_lane(Lane::Pass, tape_of(&one, None, &[NONE])).await;
    let differs = keeping::replay(tape, None, None, || from(&[], None)).differs;
    let elsewhere = Differs {
        lane: Some(Lane::Pass),
        nth: 1,
        how: How::Less,
    };
    assert_eq!(differs, Some(elsewhere));
}

/// Cut off as it was asked, there is no more to compare, and no difference.
#[tokio::test(start_paused = true)]
async fn a_tape_cut_off_is_compared_that_far() {
    let two = many(2);
    answering([ODD, NONE], &[0.0, 9.0]);
    let (asked, by) = (asked(), By::default());
    let work = super::super::told_among(7, &asked, &by, &two);
    let (came, tape) = keeping::taped(tokio::time::timeout(Duration::from_secs(1), work)).await;
    g0::leave();
    assert!(came.is_err());
    let replayed = keeping::replay(tape, None, None, || from(&two, None));
    // Asked, waited, asked again.
    assert_eq!((replayed.differs, replayed.same), (None, 3));
    assert!(replayed.cut && replayed.done.is_none());
}

/// Two at once in one task, taking turns: each on a tape of its own.
#[tokio::test(start_paused = true)]
async fn two_at_once_are_on_tapes_of_their_own() {
    let one = ["甲"; 2].map(str::to_string);
    let other = ["乙"; 3].map(str::to_string);
    let asked = asked();
    let by = By::default();
    let both = || {
        let answers = std::iter::repeat_n("!refused", 3).chain([NONE; 20]);
        answering(answers, &[1.0; 23]);
        (
            super::super::told_among(7, &asked, &by, &one),
            super::super::told_among(7, &asked, &by, &other),
        )
    };
    let (first, second) = both();
    let ((_, first), (_, second)) = tokio::join!(keeping::taped(first), keeping::taped(second));
    g0::leave();
    for (tape, items) in [(first, &one[..]), (second, &other[..])] {
        let replayed = keeping::replay(tape, None, None, || from(items, None));
        assert_eq!(replayed.differs, None);
        assert!(replayed.same > 2 && replayed.done.is_some());
    }
    // As the tests that go so have it.
    let _on = Way::Taped.on();
    let (first, second) = both();
    let _ = tokio::join!(first, second);
    g0::leave();
    assert_eq!((seen().times, seen().differs.len(), seen().ends), (2, 0, 0));
}
