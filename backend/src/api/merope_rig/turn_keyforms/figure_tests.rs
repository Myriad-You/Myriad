//! Unit tests for `figure.rs`: the Space's light steps tried again, and the enlargement's way out.

use std::sync::atomic::{AtomicU32, Ordering};

use super::super::drawing::{TRANSIENT_RETRIES, retried, retry_delay};
use super::{enlarging_for, enlarging_turn, upscaled};
use crate::services::see_through::SeeThroughError;

/// How long the tries before the last wait between them when all are used.
fn all_delays() -> std::time::Duration {
    (1..=TRANSIENT_RETRIES).map(retry_delay).sum()
}

#[tokio::test(start_paused = true)]
async fn a_passing_failure_is_tried_again_and_the_step_then_succeeds() {
    let started = tokio::time::Instant::now();
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let out = retried("stitch", || async move {
        match calls.fetch_add(1, Ordering::Relaxed) {
            0 => Err(SeeThroughError::Transport("connection reset".into())),
            1 => Err(SeeThroughError::Upstream {
                stage: "upload",
                status: 503,
            }),
            _ => Ok(b"stitched".to_vec()),
        }
    })
    .await;
    assert_eq!(out.ok(), Some(b"stitched".to_vec()));
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    assert_eq!(started.elapsed(), retry_delay(1) + retry_delay(2));
}

#[tokio::test(start_paused = true)]
async fn a_passing_failure_past_its_tries_is_the_steps_own() {
    let started = tokio::time::Instant::now();
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let out = retried("plan", || async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Err::<(), _>(SeeThroughError::Timeout)
    })
    .await;
    assert!(matches!(out, Err(SeeThroughError::Timeout)));
    assert_eq!(calls.load(Ordering::Relaxed), TRANSIENT_RETRIES + 1);
    assert_eq!(started.elapsed(), all_delays());
}

#[tokio::test(start_paused = true)]
async fn quota_a_refusal_and_bad_input_are_not_tried_again() {
    let started = tokio::time::Instant::now();
    let failures = [
        SeeThroughError::Quota,
        SeeThroughError::Rejected(Some("ZeroGPU quota exceeded".into())),
        SeeThroughError::InvalidInput("not a decomposition".into()),
        SeeThroughError::Upstream {
            stage: "upload",
            status: 404,
        },
    ];
    for failure in failures {
        let calls = AtomicU32::new(0);
        let calls = &calls;
        let mut failure = Some(failure);
        let out = retried("keys", || {
            let failure = failure.take();
            async move {
                calls.fetch_add(1, Ordering::Relaxed);
                Err::<(), _>(failure.expect("asked once"))
            }
        })
        .await;
        assert!(out.is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
    assert_eq!(started.elapsed(), std::time::Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn an_enlargement_that_keeps_failing_leaves_the_figure_as_drawn() {
    // A passing failure every time: tried as often as any step, then given up.
    let started = tokio::time::Instant::now();
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let enlarged = upscaled(|| async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(SeeThroughError::Transport("connection reset".into()))
    })
    .await;
    assert_eq!(enlarged, None);
    assert_eq!(calls.load(Ordering::Relaxed), TRANSIENT_RETRIES + 1);
    assert_eq!(started.elapsed(), all_delays());

    // A failure that will not pass is not tried again.
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let enlarged = upscaled(|| async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(SeeThroughError::Quota)
    })
    .await;
    assert_eq!(enlarged, None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    // A Space without the endpoint is asked once.
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let enlarged = upscaled(|| async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(None)
    })
    .await;
    assert_eq!(enlarged, None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[tokio::test(start_paused = true)]
async fn an_enlargement_that_fails_in_passing_is_made_on_the_next_try() {
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let enlarged = upscaled(|| async move {
        match calls.fetch_add(1, Ordering::Relaxed) {
            0 => Err(SeeThroughError::Transport("connection reset".into())),
            _ => Ok(Some(b"enlarged".to_vec())),
        }
    })
    .await;
    assert_eq!(enlarged, Some(b"enlarged".to_vec()));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

#[tokio::test(start_paused = true)]
async fn an_enlargement_that_timed_out_is_not_waited_out_again() {
    let started = tokio::time::Instant::now();
    let calls = AtomicU32::new(0);
    let calls = &calls;
    let enlarged = upscaled(|| async move {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(SeeThroughError::Timeout)
    })
    .await;
    assert_eq!(enlarged, None);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(started.elapsed(), std::time::Duration::ZERO);
}

/// One owner's picture enlarging holds up neither another owner's of the
/// same picture nor another picture, and its failure is remembered for it
/// alone; the same owner's same picture waits its turn.
#[tokio::test]
async fn enlarging_takes_turns_by_owner_and_picture() {
    use crate::services::rig_jobs::Owner;
    let site = Owner::Site { user_id: 7 }.storage();
    let other = Owner::Isolated(format!("enlarge-{}", uuid::Uuid::new_v4().simple())).storage();
    let picture = format!("picture {}", uuid::Uuid::new_v4()).into_bytes();
    let turn = enlarging_turn(&site, &picture);
    let mut failed_at = turn.lock().await;
    *failed_at = Some(std::time::Instant::now());
    // The same owner's same picture waits behind it.
    assert!(enlarging_turn(&site, &picture).try_lock().is_err());
    // Another owner's same picture, and the same owner's other picture, go
    // on, with nothing remembered against them.
    for (storage, bytes) in [(&other, &picture[..]), (&site, &b"another picture"[..])] {
        let theirs = enlarging_turn(storage, bytes);
        let free = theirs.try_lock().expect("a turn of its own");
        assert_eq!(*free, None);
    }
    drop(failed_at);
    // Its failure stays its own once it is let go.
    let again = enlarging_turn(&site, &picture);
    assert!(again.lock().await.is_some());
}

#[tokio::test]
async fn an_owner_enlarges_one_picture_at_a_time_and_another_owner_alongside() {
    use crate::services::rig_jobs::Owner;
    let mine = Owner::Isolated(format!("enlarge-{}", uuid::Uuid::new_v4().simple())).storage();
    let other = Owner::Isolated(format!("enlarge-{}", uuid::Uuid::new_v4().simple())).storage();
    let turn = enlarging_for(&mine);
    let enlarging = turn.lock().await;
    // Any other picture of the same owner waits for the Space behind it.
    assert!(enlarging_for(&mine).try_lock().is_err());
    // Another owner's goes on.
    assert!(enlarging_for(&other).try_lock().is_ok());
    drop(enlarging);
    assert!(enlarging_for(&mine).try_lock().is_ok());
}
