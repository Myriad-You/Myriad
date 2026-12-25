//! What is put on a tape, and how the core's asks are made here.

use std::time::{Duration, Instant};

use myriad_memory::keep::step;
use serde_json::json;

use super::tape::{Wanted, taped, taping};
use super::{Clock, Lane, StartDeadline, TimeLeft, Wait, at_once, host, in_lane, wait};
use crate::services::agent::merope::call;
use crate::services::analyzer::{CachedSystem, Kept};

/// How long each wait on it was, and on which lane.
fn waits(tape: &super::Tape) -> Vec<(Option<Lane>, u64)> {
    (tape.kept.iter())
        .filter_map(|kept| match kept.wanted {
            Wanted::Wait { long } => Some((kept.lane, long.as_secs())),
            _ => None,
        })
        .collect()
}

/// What is asked while something is taped is on its tape, in order, with
/// what came of it; before, after and beside it, on none.
#[tokio::test(start_paused = true)]
async fn what_is_asked_is_on_the_tape_of_what_asks_it() {
    assert!(!taping());
    let until = at_once(StartDeadline {
        after: Duration::from_secs(60),
    });
    let (left, tape) = taped(async {
        at_once(Clock);
        let long = Duration::from_secs(1);
        in_lane(Lane::Pass, wait(Wait { long })).await;
        at_once(TimeLeft { until })
    })
    .await;
    assert!(!taping());
    let [clock, waited, seen] = &tape.kept[..] else {
        panic!("{} on it", tape.kept.len());
    };
    assert!(matches!(clock.wanted, Wanted::Clock));
    assert!(clock.lane.is_none());
    assert!(matches!(clock.got, Some(step::Got::Read(_))));
    assert_eq!(waited.lane, Some(Lane::Pass));
    assert!(matches!(waited.got, Some(step::Got::Waited)));
    assert!(matches!(seen.wanted, Wanted::TimeLeft { until: by } if by == until));
    assert!(matches!(seen.got, Some(step::Got::Left(on)) if on == left));

    // Two side by side in one task, taking turns.
    let each = |lane: Lane, long: u64| {
        in_lane(lane, async move {
            for nth in 0..3 {
                let long = Duration::from_secs(long + nth);
                wait(Wait { long }).await;
            }
        })
    };
    let ((_, one), (_, other)) =
        tokio::join!(taped(each(Lane::Doubts, 10)), taped(each(Lane::Again, 20)));
    let on = |lane, longs: [u64; 3]| longs.map(|long| (Some(lane), long)).to_vec();
    assert_eq!(waits(&one), on(Lane::Doubts, [10, 11, 12]));
    assert_eq!(waits(&other), on(Lane::Again, [20, 21, 22]));

    // Cut off while it waits: nothing came of that.
    let (_, tape) = taped(tokio::time::timeout(
        Duration::from_secs(1),
        wait(Wait {
            long: Duration::from_secs(9),
        }),
    ))
    .await;
    assert!(tape.kept.len() == 1 && tape.kept[0].got.is_none());
}

/// What people said is on a tape: it is never shown, written or logged.
#[test]
fn a_tape_prints_nothing() {
    let code = include_str!("tape.rs");
    for shows in ["Debug", "Display", "Serialize", "tracing", "print", "fs::"] {
        assert!(!code.contains(shows), "{shows}");
    }
}

/// All the core says of how to ask is how the site asks.
#[test]
fn an_ask_of_the_cores_is_made_as_it_says() {
    let schema = json!({ "type": "object" });
    let ask = |shape, cached: Option<step::Cached>| step::Ask {
        operation: "a",
        voice: step::Voice::Judge,
        owner: 7,
        source: "b",
        shape,
        read_by_asker: cached.is_none(),
        cached,
        output_at_most: cached.map(|_| 9),
        within: Duration::from_secs(3),
        cut_after: None,
        system: String::new(),
        input: String::new(),
        schema_name: "c",
        schema: json!({ "type": "object" }),
    };
    let site = call::Ask::new(call::Voice::Judge, 7, "a")
        .billed_as("b")
        .within(Duration::from_secs(3));
    let same = |ask: step::Ask, site: call::Ask| {
        let how = host::how(&ask);
        assert_eq!(how.how("c", &schema), site.how("c", &schema));
        assert_eq!(how.at_most(), site.at_most());
    };
    same(ask(step::Shape::ByProvider, None), site.read_by_asker());
    let shape = step::Shape::InPrompt;
    same(ask(shape, None), site.read_by_asker().shape_in_prompt());
    for (core, kept) in [
        (step::Kept::Minutes, Kept::Minutes),
        (step::Kept::Hour, Kept::Hour),
    ] {
        let cached = step::Cached {
            until: Some("d"),
            session: "e",
            kept: core,
        };
        let on_site = site.strict().output_at_most(9).cached(CachedSystem {
            until: Some("d"),
            session: "e",
            kept,
        });
        same(ask(step::Shape::Strict, Some(cached)), on_site);
    }
}

/// Really waiting, how long is left goes by the clock it waits on; and as
/// before once that is over.
#[tokio::test(start_paused = true)]
async fn a_test_that_really_waits_sees_the_time_go() {
    let after = Duration::from_secs(60);
    let waiting = super::really_waiting();
    let until = at_once(StartDeadline { after });
    assert!(super::waits(Duration::from_secs(20)));
    wait(Wait {
        long: Duration::from_secs(20),
    })
    .await;
    let left = at_once(TimeLeft { until }).as_secs_f64();
    assert!((39.9..=40.0).contains(&left), "{left}");
    drop(waiting);
    assert!(!super::waits(Duration::from_secs(20)));
    let until = at_once(StartDeadline { after });
    assert!(until <= Instant::now() + after);
}
