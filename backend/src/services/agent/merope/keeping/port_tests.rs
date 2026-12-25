//! What the port takes from the site, and the lane it is asked on.

use std::time::{Duration, Instant};

use super::port::lane;
use super::{Lane, StartDeadline, TimeLeft, at_once, in_lane};

/// The lane now, before and after something else in the same task has run.
async fn seen() -> (Option<Lane>, Option<Lane>) {
    let before = lane();
    tokio::task::yield_now().await;
    (before, lane())
}

/// What runs side by side in one task asks on its own lane, however they
/// take turns; and nothing outside them is on one.
#[tokio::test]
async fn what_runs_side_by_side_is_on_a_lane_of_its_own() {
    assert_eq!(seen().await, (None, None));
    let on = |lane| (Some(lane), Some(lane));
    let (first, doubts, again, after) = in_lane(Lane::Pass, async {
        let first = seen().await;
        let (doubts, again) =
            tokio::join!(in_lane(Lane::Doubts, seen()), in_lane(Lane::Again, seen()));
        (first, doubts, again, seen().await)
    })
    .await;
    assert_eq!(first, on(Lane::Pass));
    assert_eq!(doubts, on(Lane::Doubts));
    assert_eq!(again, on(Lane::Again));
    assert_eq!(after, on(Lane::Pass));
    assert_eq!(seen().await, (None, None));
}

/// Time runs out at none left, never past it.
#[test]
fn nothing_is_left_of_a_time_that_is_past() {
    let until = Instant::now();
    assert_eq!(at_once(TimeLeft { until }), Duration::ZERO);
    let until = at_once(StartDeadline {
        after: Duration::from_secs(60),
    });
    let left = at_once(TimeLeft { until });
    assert!(left <= Duration::from_secs(60) && left > Duration::from_secs(30));
}
