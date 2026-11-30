//! Jobs as rows against a database: claiming under the limit (also from two
//! connections at once), the caller's key, a lapsed lease, a process
//! stopping, an end after interruption, an account deleted, cancel, steps,
//! retention, and what a job's calls cost.

use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::json;

use super::*;
use crate::services::ai_cost_ledger::{AiCostLedgerEntry, record_ai_cost};
use crate::services::rig_api::admission::Refusal;

async fn schema(prefix: &str) -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared("INSERT INTO users (id, username) VALUES (7, 'owner'), (8, 'other')")
        .await
        .unwrap();
    Some(schema)
}

fn job(id: &str, subject: &str, key: Option<&str>) -> NewJob {
    let input = json!({ "sourceMasterAssetId": subject });
    NewJob {
        id: id.to_owned(),
        kind: "bust".into(),
        owner: Owner::Site { user_id: 7 },
        idempotency_key: key.map(str::to_owned),
        request_digest: digest(&input),
        subject: Some(subject.to_owned()),
        pipeline_input: json!({ "from": "picture" }),
        input,
        progress: json!({ "stage": "generating" }),
        ledger_task_id: ledger_task_id(id),
        runner: "proc-a".into(),
        run_here: true,
        requires: None,
        run_spec: None,
        deadline: std::time::Duration::from_secs(3 * 60 * 60),
    }
}

async fn lapse(db: &DatabaseConnection, id: &str) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET heartbeat_at = NOW() - INTERVAL '{} seconds' WHERE id = '{id}'",
        LEASE.as_secs() + 1
    ))
    .await
    .unwrap();
}

async fn ended(db: &DatabaseConnection, id: &str, ending: Ending) -> Ended {
    finish(db, id, &run_now(db, id).await, ending, &json!({}))
        .await
        .unwrap()
}

/// The run its record says the job is at: its runner, or this process for
/// one no run holds, at its attempt; `proc_a`'s for a job that is gone.
async fn run_now(db: &DatabaseConnection, id: &str) -> Run {
    let Some(row) = get(db, id).await.unwrap() else {
        return proc_a();
    };
    Run {
        runner: row.runner.unwrap_or_else(|| this_process().to_owned()),
        epoch: row.attempts,
    }
}

/// The id of a paid call recorded as sent.
fn sent_id(recorded: CallRecorded) -> String {
    match recorded {
        CallRecorded::Sent(id) => id,
        other => panic!("not recorded as sent: {other:?}"),
    }
}

/// The run of the jobs `job` makes: by `proc-a`, its first attempt.
fn proc_a() -> Run {
    Run {
        runner: "proc-a".into(),
        epoch: 1,
    }
}

fn failure() -> Ending {
    Ending::Failed {
        code: Some("see_through_timeout".into()),
        message: Some("timed out".into()),
        detail: json!({ "error": "timed out", "code": "see_through_timeout" }),
    }
}

/// A failure of the platform's own: the Space down.
fn outage() -> Ending {
    failed_with("see_through_space_unavailable")
}

fn failed_with(code: &str) -> Ending {
    Ending::Failed {
        code: Some(code.into()),
        message: Some("failed".into()),
        detail: json!({ "code": code }),
    }
}

fn succeeded() -> Ending {
    Ending::Succeeded {
        result_ref: Some("turn-archive:a1".into()),
    }
}

#[tokio::test]
async fn jobs_are_claimed_up_to_the_limit_and_the_same_subject_is_joined() {
    let Some(schema) = schema("rig_jobs_claim").await else {
        return;
    };
    let db = &schema.db;
    assert_eq!(
        claim(db, job("a", "m1", None), 1).await.unwrap(),
        Claimed::New("a".into())
    );
    let row = get(db, "a").await.unwrap().expect("claimed");
    assert_eq!(row.state(), State::Running);
    assert_eq!(row.attempts, 1);
    assert_eq!(row.runner.as_deref(), Some("proc-a"));
    assert_eq!(row.input["sourceMasterAssetId"], json!("m1"));
    assert_eq!(row.ledger_task_id, "rig-job:a");
    // A second tab asking for the same master joins the running job.
    assert_eq!(
        claim(db, job("b", "m1", None), 1).await.unwrap(),
        Claimed::Existing("a".into())
    );
    // Another master waits for a place.
    assert!(matches!(
        claim(db, job("c", "m2", None), 1).await,
        Err(ClaimError::Busy)
    ));
    // With two places it runs beside the first.
    assert_eq!(
        claim(db, job("c", "m2", None), 2).await.unwrap(),
        Claimed::New("c".into())
    );
    // An ended job holds no place and is not joined.
    ended(db, "a", Ending::Succeeded { result_ref: None }).await;
    assert_eq!(
        claim(db, job("d", "m1", None), 2).await.unwrap(),
        Claimed::New("d".into())
    );
    schema.drop().await;
}

#[tokio::test]
async fn two_claims_at_once_take_one_place_between_them() {
    let Some(schema) = schema("rig_jobs_race").await else {
        return;
    };
    let db = &schema.db;
    // Two connections of the pool, two masters, one place.
    for round in 0..5 {
        let (a, b) = tokio::join!(
            claim(db, job(&format!("a{round}"), "m1", None), 1),
            claim(db, job(&format!("b{round}"), "m2", None), 1),
        );
        let won = [&a, &b]
            .iter()
            .filter(|claimed| matches!(claimed, Ok(Claimed::New(_))))
            .count();
        let busy = [&a, &b]
            .iter()
            .filter(|claimed| matches!(claimed, Err(ClaimError::Busy)))
            .count();
        assert_eq!((won, busy), (1, 1), "round {round}: {a:?} {b:?}");
        db.execute_unprepared("UPDATE rig_jobs SET state = 'succeeded', ended_at = NOW()")
            .await
            .unwrap();
    }
    schema.drop().await;
}

#[tokio::test]
async fn the_same_key_gives_the_same_job_until_it_fails_or_expires() {
    let Some(schema) = schema("rig_jobs_key").await else {
        return;
    };
    let db = &schema.db;
    assert_eq!(
        claim(db, job("a", "m1", Some("k1")), 1).await.unwrap(),
        Claimed::New("a".into())
    );
    // Sent again while it runs, and after it succeeded: the same job.
    assert_eq!(
        claim(db, job("b", "m1", Some("k1")), 1).await.unwrap(),
        Claimed::Existing("a".into())
    );
    ended(db, "a", succeeded()).await;
    assert_eq!(
        claim(db, job("b", "m1", Some("k1")), 1).await.unwrap(),
        Claimed::Existing("a".into())
    );
    let keyed = by_key(db, &user_caller(7), "k1").await.unwrap().unwrap();
    assert_eq!((keyed.job_id.as_str(), keyed.holds()), ("a", true));
    // The key with something else asked is refused.
    assert!(matches!(
        claim(db, job("c", "m2", Some("k1")), 1).await,
        Err(ClaimError::KeyReused)
    ));
    // Another caller's key is its own.
    let other = NewJob {
        owner: Owner::Site { user_id: 8 },
        ..job("d", "m3", Some("k1"))
    };
    assert_eq!(claim(db, other, 2).await.unwrap(), Claimed::New("d".into()));
    ended(db, "d", Ending::Cancelled).await;

    // A key whose job failed or was cancelled is let go: the same request asks anew.
    claim(db, job("e", "m4", Some("k2")), 1).await.unwrap();
    ended(db, "e", failure()).await;
    assert!(
        !by_key(db, &user_caller(7), "k2")
            .await
            .unwrap()
            .unwrap()
            .holds()
    );
    assert_eq!(
        claim(db, job("f", "m4", Some("k2")), 1).await.unwrap(),
        Claimed::New("f".into())
    );
    assert_eq!(
        by_key(db, &user_caller(7), "k2")
            .await
            .unwrap()
            .unwrap()
            .job_id,
        "f"
    );
    // A key let go is free for another request too.
    ended(db, "f", Ending::Cancelled).await;
    assert_eq!(
        claim(db, job("g", "m5", Some("k2")), 1).await.unwrap(),
        Claimed::New("g".into())
    );
    ended(db, "g", Ending::Succeeded { result_ref: None }).await;

    // A key expires after a day: then it asks anew.
    db.execute_unprepared(&format!(
        "UPDATE rig_job_keys SET created_at = NOW() - INTERVAL '{} seconds' \
         WHERE idempotency_key = 'k1' AND caller = 'user:7'",
        KEY_TTL.as_secs() + 1
    ))
    .await
    .unwrap();
    assert_eq!(by_key(db, &user_caller(7), "k1").await.unwrap(), None);
    assert_eq!(
        claim(db, job("h", "m1", Some("k1")), 1).await.unwrap(),
        Claimed::New("h".into())
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_keyed_request_that_joins_a_running_job_keeps_its_key_on_it() {
    let Some(schema) = schema("rig_jobs_join_key").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    // Asked for the same master the same way, with a key: joined.
    let keyed = job("b", "m1", Some("k1"));
    assert_eq!(
        claim(db, keyed.clone(), 1).await.unwrap(),
        Claimed::Existing("a".into())
    );
    // Sent again with that key, it is the joined job.
    let again = NewJob {
        id: "c".into(),
        ..keyed
    };
    assert_eq!(
        claim(db, again, 1).await.unwrap(),
        Claimed::Existing("a".into())
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_running_job_whose_lease_lapsed_is_failed_as_interrupted() {
    let Some(schema) = schema("rig_jobs_lease").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let began = crate::clock::now();
    let step = StepRow {
        seq: 0,
        name: "head-drawings".into(),
        state: State::Running,
        attempts: 1,
        backend: "image_provider".into(),
        backend_target: Some("openai/m".into()),
        started_at: began,
        ended_at: None,
        wall_seconds: None,
        gpu_seconds: None,
    };
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    // Renewed: still running.
    let beat = heartbeat(db, "a", &proc_a(), Some(&json!({ "stage": "decomposing" })))
        .await
        .unwrap();
    assert_eq!(
        beat,
        Beat::Renewed {
            cancel_requested: false
        }
    );
    assert_eq!(
        get(db, "a").await.unwrap().unwrap().progress["stage"],
        json!("decomposing")
    );
    // Another process does not renew it.
    assert_eq!(
        heartbeat(
            db,
            "a",
            &Run {
                runner: "proc-b".into(),
                epoch: 1
            },
            None
        )
        .await
        .unwrap(),
        Beat::Lost
    );
    // Its process went away: the lease lapses, and the sweep finds it interrupted.
    lapse(db, "a").await;
    assert_eq!(interrupt_lapsed(db).await.unwrap(), 1);
    let row = get(db, "a").await.unwrap().unwrap();
    assert_eq!(row.state(), State::Failed);
    assert!(row.interrupted());
    assert!(row.ended_at.is_some() && row.runner.is_none());
    assert_eq!(steps(db, "a").await.unwrap()[0].state, State::Failed);
    // It holds no place, and its process, were it back, is told the lease is lost.
    assert_eq!(
        claim(db, job("b", "m2", None), 1).await.unwrap(),
        Claimed::New("b".into())
    );
    assert_eq!(
        heartbeat(db, "a", &proc_a(), None).await.unwrap(),
        Beat::Lost
    );
    // Failing or cancelling it after does not change how it ended.
    assert_eq!(ended(db, "a", failure()).await, Ended::Already);
    assert_eq!(ended(db, "a", Ending::Cancelled).await, Ended::Already);
    assert!(get(db, "a").await.unwrap().unwrap().interrupted());
    schema.drop().await;
}

#[tokio::test]
async fn a_job_that_finishes_after_it_was_taken_for_interrupted_is_recorded_as_succeeded() {
    let Some(schema) = schema("rig_jobs_reconcile").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    // Its process went on and kept the result it paid for.
    assert_eq!(ended(db, "a", succeeded()).await, Ended::Reconciled);
    let row = get(db, "a").await.unwrap().unwrap();
    assert_eq!(row.state(), State::Succeeded);
    assert_eq!(row.result_ref.as_deref(), Some("turn-archive:a1"));
    assert_eq!(row.error_code, None);
    // A success is written once: the same run's again is found written, another's refused.
    assert_eq!(ended(db, "a", succeeded()).await, Ended::WrittenBefore);
    let other = Run {
        runner: "proc-b".into(),
        epoch: 1,
    };
    assert_eq!(
        finish(db, "a", &other, succeeded(), &json!({}))
            .await
            .unwrap(),
        Ended::Already
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_stopping_process_claims_nothing_and_lets_its_jobs_go_once_at_its_exit() {
    let Some(schema) = schema("rig_jobs_release").await else {
        return;
    };
    let db = &schema.db;
    let stopping = std::sync::atomic::AtomicBool::new(false);
    let released = std::sync::atomic::AtomicBool::new(false);
    let mine = |id: &str, subject: &str| NewJob {
        runner: this_process().to_owned(),
        requires: None,
        ..job(id, subject, None)
    };
    claim_unless(db, mine("a", "m1"), 3, &stopping)
        .await
        .unwrap();
    claim(db, job("b", "m2", None), 3).await.unwrap();
    // Told to stop: nothing more is claimed, and its job still reads running.
    stopping.store(true, std::sync::atomic::Ordering::Release);
    assert!(matches!(
        claim_unless(db, mine("c", "m3"), 3, &stopping).await,
        Err(ClaimError::Stopping)
    ));
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Running);
    // At its exit its jobs are let go at once; another process's stay.
    release_once(db, &released).await;
    assert!(get(db, "a").await.unwrap().unwrap().interrupted());
    assert_eq!(get(db, "b").await.unwrap().unwrap().state(), State::Running);
    // Once: a second call (the shutdown's second stop) lets nothing more go.
    claim(db, mine("d", "m4"), 3).await.unwrap();
    release_once(db, &released).await;
    assert_eq!(get(db, "d").await.unwrap().unwrap().state(), State::Running);
    schema.drop().await;
}

#[tokio::test]
async fn a_process_never_takes_the_jobs_it_still_runs_for_interrupted() {
    let Some(schema) = schema("rig_jobs_held").await else {
        return;
    };
    let db = &schema.db;
    let id = format!("h{}", &uuid::Uuid::new_v4().simple().to_string()[..30]);
    let mine = NewJob {
        runner: this_process().to_owned(),
        requires: None,
        ..job(&id, "m1", None)
    };
    claim(db, mine, 1).await.unwrap();
    let held = Held::new(&id, Run::here(1));
    // Its database was out of reach long enough for the lease to lapse.
    lapse(db, &id).await;
    assert_eq!(interrupt_lapsed(db).await.unwrap(), 0);
    assert_eq!(get(db, &id).await.unwrap().unwrap().state(), State::Running);
    // Once it no longer runs it, a lapsed lease is an interrupted job.
    drop(held);
    assert_eq!(interrupt_lapsed(db).await.unwrap(), 1);
    schema.drop().await;
}

#[tokio::test]
async fn a_lost_lease_is_taken_back_only_when_nothing_took_the_jobs_place() {
    let Some(schema) = schema("rig_jobs_retake").await else {
        return;
    };
    let db = &schema.db;
    let interrupt_elsewhere = |id: &'static str| async move {
        db.execute_unprepared(&format!(
            "UPDATE rig_jobs SET state = 'failed', error_code = '{INTERRUPTED}', runner = NULL, \
             ended_at = NOW() WHERE id = '{id}'"
        ))
        .await
        .unwrap();
    };
    // Nothing took its place: taken back, running, this process's.
    claim(db, job("a", "m1", None), 1).await.unwrap();
    interrupt_elsewhere("a").await;
    assert!(retake(db, "a", &Run::here(1), 1).await.unwrap());
    let row = get(db, "a").await.unwrap().unwrap();
    assert_eq!(row.state(), State::Running);
    assert_eq!(row.runner.as_deref(), Some(this_process()));
    assert!(row.error_code.is_none() && row.ended_at.is_none());
    // A page started it again meanwhile: the place is taken, it stays ended.
    interrupt_elsewhere("a").await;
    claim(db, job("b", "m1", None), 1).await.unwrap();
    assert!(!retake(db, "a", &Run::here(1), 1).await.unwrap());
    assert!(get(db, "a").await.unwrap().unwrap().interrupted());
    // Another master holds the one place: the limit holds, it stays ended.
    ended(db, "b", Ending::Cancelled).await;
    claim(db, job("c", "m2", None), 1).await.unwrap();
    assert!(!retake(db, "a", &Run::here(1), 1).await.unwrap());
    assert!(get(db, "a").await.unwrap().unwrap().interrupted());
    // A job that ended otherwise is never taken back.
    assert!(!retake(db, "b", &Run::here(1), 2).await.unwrap());
    schema.drop().await;
}

#[tokio::test]
async fn a_job_whose_account_is_deleted_is_gone_to_its_runner() {
    let Some(schema) = schema("rig_jobs_account").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", Some("k1")), 1).await.unwrap();
    db.execute_unprepared("DELETE FROM users WHERE id = 7")
        .await
        .unwrap();
    assert!(get(db, "a").await.unwrap().is_none());
    assert_eq!(by_key(db, &user_caller(7), "k1").await.unwrap(), None);
    assert_eq!(
        heartbeat(db, "a", &proc_a(), None).await.unwrap(),
        Beat::Gone
    );
    assert_eq!(ended(db, "a", succeeded()).await, Ended::Already);
    schema.drop().await;
}

#[tokio::test]
async fn cancel_is_seen_at_the_next_renewal_and_ends_the_job_cancelled() {
    let Some(schema) = schema("rig_jobs_cancel").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    // Another caller cannot cancel it.
    assert!(
        request_cancel(db, &user_caller(8), "a")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        heartbeat(db, "a", &proc_a(), None).await.unwrap(),
        Beat::Renewed {
            cancel_requested: false
        }
    );
    let asked = request_cancel(db, &user_caller(7), "a")
        .await
        .unwrap()
        .unwrap();
    assert!(asked.cancel_requested_at.is_some());
    assert_eq!(asked.state(), State::Running, "the runner ends it");
    assert_eq!(
        heartbeat(db, "a", &proc_a(), None).await.unwrap(),
        Beat::Renewed {
            cancel_requested: true
        }
    );
    assert_eq!(ended(db, "a", Ending::Cancelled).await, Ended::Written);
    assert_eq!(
        get(db, "a").await.unwrap().unwrap().state(),
        State::Cancelled
    );
    // A job that ended is not cancelled after.
    claim(db, job("b", "m2", None), 1).await.unwrap();
    ended(db, "b", Ending::Succeeded { result_ref: None }).await;
    let after = request_cancel(db, &user_caller(7), "b")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after.state(), State::Succeeded);
    assert!(after.cancel_requested_at.is_none());
    schema.drop().await;
}

#[tokio::test]
async fn steps_are_written_as_they_change_and_end_with_the_job() {
    let Some(schema) = schema("rig_jobs_steps").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let began = crate::clock::now();
    let mut fit = StepRow {
        seq: 0,
        name: "head-fit".into(),
        state: State::Running,
        attempts: 1,
        backend: "hf_space".into(),
        // Longer than its column: kept cut, not refused.
        backend_target: Some(format!("owner/{}", "s".repeat(400))),
        started_at: began,
        ended_at: None,
        wall_seconds: None,
        gpu_seconds: None,
    };
    let judging = StepRow {
        seq: 1,
        name: "head-judging".into(),
        ..fit.clone()
    };
    save_steps(db, "a", &proc_a(), &[fit.clone(), judging])
        .await
        .unwrap();
    fit.state = State::Succeeded;
    fit.attempts = 3;
    fit.ended_at = Some(crate::clock::now());
    fit.wall_seconds = Some(12.5);
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&fit))
        .await
        .unwrap();
    ended(db, "a", Ending::Cancelled).await;
    let written = steps(db, "a").await.unwrap();
    assert_eq!(written.len(), 2);
    assert_eq!(written[0].state, State::Succeeded);
    assert_eq!(written[0].attempts, 3);
    assert_eq!(written[0].wall_seconds, Some(12.5));
    assert_eq!(
        written[0].backend_target.as_deref().map(str::len),
        Some(255)
    );
    assert_eq!(written[0].gpu_seconds, None);
    // The step still running when the job was cancelled ends cancelled with it.
    assert_eq!(written[1].state, State::Cancelled);
    assert!(written[1].ended_at.is_some());
    schema.drop().await;
}

/// A step as the process running its job last read it: running.
fn running_step(name: &str) -> StepRow {
    StepRow {
        seq: 0,
        name: name.into(),
        state: State::Running,
        attempts: 1,
        backend: "hf_space".into(),
        backend_target: Some("owner/space".into()),
        started_at: crate::clock::now(),
        ended_at: None,
        wall_seconds: None,
        gpu_seconds: None,
    }
}

#[tokio::test]
async fn a_reading_from_before_a_jobs_end_never_sets_its_steps_running_again() {
    let Some(schema) = schema("rig_jobs_steps_after_end").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let step = running_step("decomposition");
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    // Its end ends the step still running; the keeper's tick after it
    // writes the reading it had.
    assert_eq!(ended(db, "a", succeeded()).await, Ended::Written);
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    let written = steps(db, "a").await.unwrap();
    assert_eq!(written[0].state, State::Cancelled, "{written:?}");
    assert!(written[0].ended_at.is_some());
    // A step that ended is still written as it ended.
    let done = StepRow {
        state: State::Succeeded,
        ended_at: Some(crate::clock::now()),
        ..step
    };
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&done))
        .await
        .unwrap();
    assert_eq!(steps(db, "a").await.unwrap()[0].state, State::Succeeded);
    schema.drop().await;
}

#[tokio::test]
async fn a_reading_from_before_a_sweep_never_sets_its_steps_running_but_a_retake_does() {
    let Some(schema) = schema("rig_jobs_steps_after_sweep").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let step = running_step("decomposition");
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    // Another process's sweep takes it for interrupted and fails its steps;
    // its own process, still at it, writes back what it holds.
    lapse(db, "a").await;
    assert_eq!(interrupt_lapsed(db).await.unwrap(), 1);
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    assert_eq!(steps(db, "a").await.unwrap()[0].state, State::Failed);
    // Taken back, the job's runner is the one retaking it: its steps are
    // written again as they stand.
    assert!(retake(db, "a", &Run::here(1), 1).await.unwrap());
    save_steps(db, "a", &Run::here(1), std::slice::from_ref(&step))
        .await
        .unwrap();
    assert_eq!(steps(db, "a").await.unwrap()[0].state, State::Running);
    // The run it replaced writes nothing running any more.
    let stale = StepRow {
        attempts: 7,
        ..step
    };
    save_steps(db, "a", &proc_a(), std::slice::from_ref(&stale))
        .await
        .unwrap();
    assert_eq!(steps(db, "a").await.unwrap()[0].attempts, 1);
    schema.drop().await;
}

#[tokio::test]
async fn a_step_write_waits_for_an_end_under_way_and_then_lands_nowhere() {
    let Some(schema) = schema("rig_jobs_steps_end_under_way").await else {
        return;
    };
    let db = &schema.db;
    // An id of its own: its end is held by id, process-wide.
    let id = uuid::Uuid::new_v4().simple().to_string();
    claim(db, job(&id, "m1", None), 1).await.unwrap();
    let step = running_step("decomposition");
    save_steps(db, &id, &proc_a(), std::slice::from_ref(&step))
        .await
        .unwrap();
    // The job's end under way (`finish` itself): its row and its running
    // steps written, held before it commits.
    let held_end = hold_next_end_before_commit(&id);
    let ending = {
        let (db, id) = (db.clone(), id.clone());
        tokio::spawn(async move {
            finish(&db, &id, &proc_a(), succeeded(), &json!({}))
                .await
                .unwrap()
        })
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), held_end.held.notified())
        .await
        .expect("the end is written and held before its commit");
    // The keeper's write of the running step it read before, meanwhile.
    let writing = {
        let (db, step, id) = (db.clone(), step.clone(), id.clone());
        tokio::spawn(
            async move { save_steps(&db, &id, &proc_a(), std::slice::from_ref(&step)).await },
        )
    };
    // It waits on the end, as the database shows, and has not landed.
    let mut waited = false;
    for _ in 0..200 {
        let waiting = db
            .query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DbBackend::Postgres,
                "SELECT COUNT(*) AS n FROM pg_stat_activity \
                 WHERE wait_event_type = 'Lock' AND pid <> pg_backend_pid() \
                 AND query LIKE 'INSERT INTO rig_job_steps%'",
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap();
        if waiting > 0 {
            waited = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(waited, "the write waits on the end under way");
    assert!(!writing.is_finished());
    // The end commits; the write then reads the job's row again and lands nowhere.
    held_end.go.notify_one();
    assert_eq!(ending.await.unwrap(), Ended::Written);
    writing.await.unwrap().unwrap();
    let written = steps(db, &id).await.unwrap();
    assert_eq!(written[0].state, State::Cancelled, "{written:?}");
    schema.drop().await;
}

#[tokio::test]
async fn ended_jobs_past_their_retention_are_removed_at_a_claim() {
    let Some(schema) = schema("rig_jobs_retention").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("old", "m1", None), 1).await.unwrap();
    ended(db, "old", Ending::Succeeded { result_ref: None }).await;
    claim(db, job("recent", "m2", None), 1).await.unwrap();
    ended(db, "recent", Ending::Succeeded { result_ref: None }).await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET ended_at = NOW() - INTERVAL '{} seconds' WHERE id = 'old'",
        RETENTION.as_secs() + 1
    ))
    .await
    .unwrap();
    claim(db, job("next", "m3", None), 1).await.unwrap();
    assert!(get(db, "old").await.unwrap().is_none());
    assert!(get(db, "recent").await.unwrap().is_some());
    schema.drop().await;
}

#[tokio::test]
async fn a_jobs_spend_is_its_completed_calls_with_its_failed_and_unsettled_ones_apart() {
    let Some(schema) = schema("rig_jobs_spend").await else {
        return;
    };
    let db = &schema.db;
    // Spent under the job's id before the job was claimed is not the job's.
    db.execute_unprepared(
        "INSERT INTO ai_cost_ledger (occurred_at, subject_id, owner_id, task_id, source, \
         operation, provider, model, input_tokens, output_tokens, cost_micro_usd, status) \
         VALUES (NOW() - INTERVAL '1 hour', 7, 7, 'rig-job:a', 'merope', 'turn-reference', \
         'openai', 'm', 100, 100, 999, 'completed')",
    )
    .await
    .unwrap();
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let row = |task_id: &'static str, cost: Option<i64>, status: &'static str| AiCostLedgerEntry {
        subject_id: 7,
        owner_id: 7,
        tapp_id: None,
        task_id,
        source: "merope",
        operation: "turn-reference",
        provider: "openai",
        model: "m",
        input_tokens: 10,
        output_tokens: 1000,
        tokens_estimated: cost.is_none(),
        cost_micro_usd: cost,
        status,
        error_code: None,
    };
    record_ai_cost(db, row("rig-job:a", Some(40_000), "completed")).await;
    record_ai_cost(db, row("rig-job:a", Some(2_500), "completed")).await;
    record_ai_cost(db, row("rig-job:a", None, "completed")).await;
    record_ai_cost(db, row("rig-job:a", None, "failed")).await;
    record_ai_cost(db, row("rig-job:a", None, "unsettled")).await;
    record_ai_cost(db, row("rig-job:b", Some(70_000), "completed")).await;
    record_ai_cost(db, row("turn-reference", Some(70_000), "completed")).await;
    let job = get(db, "a").await.unwrap().unwrap();
    assert_eq!(
        spend(db, &job).await.unwrap(),
        Spend {
            completed: Calls {
                calls: 3,
                input_tokens: 30,
                output_tokens: 3000,
                priced_micro_usd: 42_500,
                unpriced_calls: 1,
            },
            failed: Calls {
                calls: 1,
                input_tokens: 10,
                output_tokens: 1000,
                priced_micro_usd: 0,
                unpriced_calls: 1,
            },
            unsettled: Calls {
                calls: 1,
                input_tokens: 10,
                output_tokens: 1000,
                priced_micro_usd: 0,
                unpriced_calls: 1,
            },
        }
    );
    schema.drop().await;
}

#[tokio::test]
async fn an_end_is_written_within_its_columns() {
    let Some(schema) = schema("rig_jobs_widths").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    let long = "c".repeat(100);
    let ending = Ending::Failed {
        code: Some(long.clone()),
        message: Some("m".repeat(5000)),
        detail: json!({ "code": long }),
    };
    assert_eq!(ended(db, "a", ending).await, Ended::Written);
    let row = get(db, "a").await.unwrap().unwrap();
    assert_eq!(row.error_code.map(|code| code.len()), Some(64));
    schema.drop().await;
}

#[tokio::test]
async fn a_table_from_before_owners_and_inputs_gets_them_and_its_rows_stay_the_sites() {
    let Some(schema) = schema("rig_jobs_heal").await else {
        return;
    };
    let db = &schema.db;
    // The table as it was, with a job running on a process that knew neither column.
    db.execute_unprepared(
        "ALTER TABLE rig_jobs DROP COLUMN owner_scope, DROP COLUMN pipeline_input; \
         INSERT INTO rig_jobs (id, kind, caller, owner_user_id, subject, input, state, \
         ledger_task_id, runner, heartbeat_at) VALUES ('old', 'bust', 'user:7', 7, 'm1', \
         '{\"sourceMasterAssetId\": \"m1\"}', 'running', 'rig-job:old', 'proc-a', NOW())",
    )
    .await
    .unwrap();
    // What the schema heal runs for these tables (`ensure_rig_jobs_tables`).
    db.execute_unprepared(include_str!("../../migrations/rig_jobs.sql"))
        .await
        .unwrap();
    let columns = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT column_name, data_type, is_nullable, column_default \
             FROM information_schema.columns WHERE table_schema = current_schema() \
             AND table_name = 'rig_jobs' AND column_name IN ('owner_scope', 'pipeline_input') \
             ORDER BY column_name",
        ))
        .await
        .unwrap()
        .iter()
        .map(|row| {
            (
                row.try_get::<String>("", "column_name").unwrap(),
                row.try_get::<String>("", "data_type").unwrap(),
                row.try_get::<String>("", "is_nullable").unwrap(),
                row.try_get::<Option<String>>("", "column_default").unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        columns,
        [
            (
                "owner_scope".into(),
                "character varying".into(),
                "NO".into(),
                Some("'site'::character varying".into())
            ),
            ("pipeline_input".into(), "jsonb".into(), "YES".into(), None),
        ]
    );
    let old = get(db, "old").await.unwrap().unwrap();
    assert_eq!(old.state(), State::Running);
    assert_eq!(old.owner(), Some(Owner::Site { user_id: 7 }));
    assert_eq!(old.pipeline_input, None);
    // A row written as such a process writes one still gets the site's scope.
    db.execute_unprepared(
        "INSERT INTO rig_jobs (id, kind, caller, owner_user_id, input, ledger_task_id) \
         VALUES ('older', 'plain', 'user:7', 7, '{}', 'rig-job:older')",
    )
    .await
    .unwrap();
    let older = get(db, "older").await.unwrap().unwrap();
    assert_eq!(older.owner_scope, "site");
    // The file runs again as it is on the healed table.
    db.execute_unprepared(include_str!("../../migrations/rig_jobs.sql"))
        .await
        .unwrap();
    schema.drop().await;
}

/// A job of `owner`'s, of its own subject.
fn owned(id: &str, owner: Owner) -> NewJob {
    NewJob {
        owner,
        ..job(id, &format!("subject-{id}"), None)
    }
}

fn tenant(id: &str) -> Owner {
    Owner::Tenant {
        tenant_id: crate::services::rig_jobs::TenantId::parse(id).unwrap(),
    }
}

/// Tenants `ids` of user 7's, each held to `own` jobs at once, and the
/// tenants' pool set to `pool`.
async fn tenants(db: &DatabaseConnection, ids: &[&str], own: i32, pool: i32) {
    for id in ids {
        db.execute_unprepared(&format!(
            "INSERT INTO rig_api_tenants (id, owner_user_id, name, max_concurrent_jobs) \
             VALUES ('{id}', 7, '{id}', {own})"
        ))
        .await
        .unwrap();
    }
    db.execute_unprepared(&format!(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_at_once', '{pool}') \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value"
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn tenants_share_a_pool_each_within_its_own_limit_and_never_take_the_sites_place() {
    let Some(schema) = schema("rig_jobs_shares").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 1, 2).await;
    // A tenant within its own limit, and no further.
    assert!(matches!(
        claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap(),
        Claimed::New(_)
    ));
    assert!(matches!(
        claim(db, owned("a2", tenant("ten_a")), 1).await,
        Err(ClaimError::Refused(Refusal::Concurrency {
            limit: 1,
            running: 1
        }))
    ));
    // Another tenant has the pool's other place; then the pool is full.
    assert!(matches!(
        claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap(),
        Claimed::New(_)
    ));
    db.execute_unprepared("UPDATE rig_api_tenants SET max_concurrent_jobs = 5")
        .await
        .unwrap();
    // The pool full, a tenant's job within its own limits waits for a place.
    assert!(matches!(
        claim(db, owned("b2", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    // With every tenant place taken, the site still has its own share.
    assert!(matches!(
        claim(db, owned("s1", Owner::Site { user_id: 7 }), 1)
            .await
            .unwrap(),
        Claimed::New(_)
    ));
    assert!(matches!(
        claim(db, owned("s2", Owner::Site { user_id: 7 }), 1).await,
        Err(ClaimError::Busy)
    ));
    // The site's jobs take none of the tenants': one ending frees a tenant
    // place. A start then does not go ahead of the job waiting for it: it
    // waits behind it, and the one that waited longer is taken up.
    ended(db, "a1", Ending::Cancelled).await;
    assert!(matches!(
        claim(db, owned("b3", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b2");
    // A disabled tenant, and one that is gone, have no room: refused as
    // their admission refuses them, never told to wait.
    db.execute_unprepared("UPDATE rig_api_tenants SET disabled_at = NOW() WHERE id = 'ten_a'")
        .await
        .unwrap();
    ended(db, "b1", Ending::Cancelled).await;
    assert!(matches!(
        claim(db, owned("a3", tenant("ten_a")), 1).await,
        Err(ClaimError::Refused(Refusal::TenantDisabled))
    ));
    assert!(matches!(
        claim(db, owned("x1", tenant("ten_missing")), 1).await,
        Err(ClaimError::Refused(Refusal::TenantMissing))
    ));
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_is_taken_back_only_while_its_tenant_has_room() {
    let Some(schema) = schema("rig_jobs_retake_room").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 1, 1).await;
    let mine = |id: &str| NewJob {
        runner: this_process().into(),
        requires: None,
        ..owned(id, tenant("ten_a"))
    };
    claim(db, mine("t1"), 1).await.unwrap();
    // Taken for interrupted elsewhere while it ran on here; meanwhile the
    // tenant's place went to another job of its own.
    let interrupted = "UPDATE rig_jobs SET state = 'failed', error_code = 'job_interrupted', \
                       runner = NULL, ended_at = NOW() WHERE id = 't1'";
    db.execute_unprepared(interrupted).await.unwrap();
    claim(db, mine("t2"), 1).await.unwrap();
    assert!(
        !retake(db, "t1", &Run::here(1), 1).await.unwrap(),
        "its tenant has no room"
    );
    // With the other job ended, it is taken back.
    ended(db, "t2", Ending::Cancelled).await;
    assert!(retake(db, "t1", &Run::here(1), 1).await.unwrap());
    // Not while its tenant is disabled.
    db.execute_unprepared(interrupted).await.unwrap();
    db.execute_unprepared("UPDATE rig_api_tenants SET disabled_at = NOW()")
        .await
        .unwrap();
    assert!(
        !retake(db, "t1", &Run::here(1), 1).await.unwrap(),
        "its tenant is disabled"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_running_job_of_the_same_subject_is_joined_only_when_asked_the_same_way() {
    let Some(schema) = schema("rig_jobs_join_request").await else {
        return;
    };
    let db = &schema.db;
    assert_eq!(
        claim(db, job("a", "m1", None), 2).await.unwrap(),
        Claimed::New("a".into())
    );
    let other = NewJob {
        input: json!({ "sourceMasterAssetId": "m1", "kind": "plain" }),
        ..job("b", "m1", Some("k-other"))
    };
    match claim(db, other, 2).await {
        Err(ClaimError::Running(id)) => assert_eq!(id, "a"),
        claimed => panic!("asked another way: {claimed:?}"),
    }
    // The key was not kept for the job refused.
    assert!(
        by_key(db, &user_caller(7), "k-other")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        claim(db, job("c", "m1", None), 2).await.unwrap(),
        Claimed::Existing("a".into())
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_being_cancelled_is_neither_joined_nor_told_as_running_but_its_key_gives_it() {
    let Some(schema) = schema("rig_jobs_join_cancelling").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", Some("k-a")), 2).await.unwrap();
    request_cancel(db, &user_caller(7), "a")
        .await
        .unwrap()
        .unwrap();
    // Asked the same way, and asked another way: refused with the job that stops.
    let other = NewJob {
        input: json!({ "sourceMasterAssetId": "m1", "kind": "plain" }),
        ..job("c", "m1", None)
    };
    for asked in [job("b", "m1", None), other] {
        match claim(db, asked, 2).await {
            Err(ClaimError::Cancelling(id)) => assert_eq!(id, "a"),
            claimed => panic!("joined a job being cancelled: {claimed:?}"),
        }
    }
    // The start whose answer was lost, sent again under its key, is told its own job.
    assert_eq!(
        claim(db, job("d", "m1", Some("k-a")), 2).await.unwrap(),
        Claimed::Existing("a".into())
    );
    // Once it has stopped, the portrait is started again.
    ended(db, "a", Ending::Cancelled).await;
    assert_eq!(
        claim(db, job("e", "m1", None), 2).await.unwrap(),
        Claimed::New("e".into())
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_places_are_counted_as_its_quotas_count_them() {
    let Some(schema) = schema("rig_jobs_tenant_counts").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 2, 4).await;
    claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    let row = get(db, "a1").await.unwrap().unwrap();
    assert_eq!(row.owner_scope, row.caller);
    assert_eq!(
        crate::services::rig_api::quota::running_jobs(db, "ten_a", None)
            .await
            .unwrap(),
        1
    );
    claim(db, owned("a2", tenant("ten_a")), 1).await.unwrap();
    assert_eq!(
        crate::services::rig_api::quota::running_jobs(db, "ten_a", None)
            .await
            .unwrap(),
        2
    );
    // At the limit by that count, and refused by it.
    assert!(matches!(
        claim(db, owned("a3", tenant("ten_a")), 1).await,
        Err(ClaimError::Refused(Refusal::Concurrency {
            limit: 2,
            running: 2
        }))
    ));
    schema.drop().await;
}

#[tokio::test]
async fn a_deadlock_is_told_apart_from_other_failures() {
    let Some(schema) = schema("rig_jobs_deadlock").await else {
        return;
    };
    use sea_orm::TransactionTrait;
    let db = &schema.db;
    let first = db.begin().await.unwrap();
    let second = db.begin().await.unwrap();
    let lock = |id: i32| {
        Statement::from_string(
            DbBackend::Postgres,
            format!("UPDATE users SET username = username WHERE id = {id}"),
        )
    };
    first.execute_raw(lock(7)).await.unwrap();
    second.execute_raw(lock(8)).await.unwrap();
    let (one, other) = tokio::join!(first.execute_raw(lock(8)), second.execute_raw(lock(7)));
    let broken = [one.err(), other.err()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(broken.len(), 1, "one side is broken off");
    assert!(deadlocked(&broken[0]), "{:?}", broken[0]);
    drop((first, second));
    let refused = db
        .execute_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT * FROM no_such_table",
        ))
        .await
        .unwrap_err();
    assert!(!deadlocked(&refused));
    schema.drop().await;
}

/// What `tenant`'s period count has today, and whether job `id` is marked given back.
async fn count_of(db: &DatabaseConnection, tenant: &str, id: &str) -> (i64, bool) {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT COALESCE((SELECT SUM(jobs) FROM rig_api_job_usage WHERE tenant_id = $1), 0)::BIGINT AS n, \
             (SELECT refunded_at IS NOT NULL FROM rig_jobs WHERE id = $2) AS refunded",
            [tenant.into(), id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "n").unwrap(),
        row.try_get::<Option<bool>>("", "refunded")
            .unwrap()
            .unwrap_or(false),
    )
}

#[tokio::test]
async fn a_tenants_job_that_fails_for_the_platform_is_given_back_once_and_one_it_caused_is_not() {
    let Some(schema) = schema("rig_jobs_refund").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    assert_eq!(count_of(db, "ten_a", "a1").await, (1, false));
    // A platform failure: given back, with the job marked, in its end's transaction.
    assert_eq!(ended(db, "a1", outage()).await, Ended::Written);
    assert_eq!(count_of(db, "ten_a", "a1").await, (0, true));
    // Its end written again gives nothing back again.
    assert_eq!(ended(db, "a1", outage()).await, Ended::Already);
    claim(db, owned("a2", tenant("ten_a")), 1).await.unwrap();
    assert_eq!(count_of(db, "ten_a", "a2").await, (1, false));
    // A failure of what the tenant handed in, and a cancel, keep their counts.
    let own = Ending::Failed {
        code: Some("see_through_invalid_input".into()),
        message: None,
        detail: json!({}),
    };
    ended(db, "a2", own).await;
    assert_eq!(count_of(db, "ten_a", "a2").await, (1, false));
    claim(db, owned("a3", tenant("ten_a")), 1).await.unwrap();
    ended(db, "a3", Ending::Cancelled).await;
    assert_eq!(count_of(db, "ten_a", "a3").await, (2, false));
    // A site job's failure touches no tenant's count.
    claim(db, owned("s1", Owner::Site { user_id: 7 }), 1)
        .await
        .unwrap();
    ended(db, "s1", failure()).await;
    assert_eq!(count_of(db, "ten_a", "s1").await, (2, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_interrupted_job_is_given_back_and_counted_again_when_it_runs_on() {
    let Some(schema) = schema("rig_jobs_refund_interrupted").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    // Interrupted at a claim, its lease lapsed: given back in the same statement.
    claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    lapse(db, "a1").await;
    claim(db, owned("a2", tenant("ten_a")), 1).await.unwrap();
    assert!(get(db, "a1").await.unwrap().unwrap().interrupted());
    assert_eq!(count_of(db, "ten_a", "a1").await, (1, true));
    // Its process went on and finished it: counted again.
    assert_eq!(ended(db, "a1", succeeded()).await, Ended::Reconciled);
    assert_eq!(count_of(db, "ten_a", "a1").await, (2, false));
    // Taken back by its own process: counted again, and given back once more
    // only if it fails again.
    lapse(db, "a2").await;
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(count_of(db, "ten_a", "a2").await, (1, true));
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET runner = '{}' WHERE id = 'a2'",
        this_process()
    ))
    .await
    .unwrap();
    assert!(retake(db, "a2", &Run::here(1), 1).await.unwrap());
    assert_eq!(count_of(db, "ten_a", "a2").await, (2, false));
    ended(db, "a2", outage()).await;
    assert_eq!(count_of(db, "ten_a", "a2").await, (1, true));
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_ledger_subject_is_the_account_keeping_it_and_none_once_it_is_gone() {
    let Some(schema) = schema("rig_jobs_ledger_subject").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 1, 1).await;
    assert_eq!(
        tenant("ten_a").ledger_subject(db).await.unwrap(),
        Some(LedgerSubject {
            subject_id: 7,
            tenant_id: Some("ten_a".into()),
        })
    );
    assert_eq!(
        Owner::Site { user_id: 8 }.ledger_subject(db).await.unwrap(),
        Some(LedgerSubject {
            subject_id: 8,
            tenant_id: None,
        })
    );
    assert_eq!(tenant("ten_gone").ledger_subject(db).await.unwrap(), None);
    schema.drop().await;
}

#[tokio::test]
async fn backend_calls_are_counted_for_the_job_whose_work_sends_them() {
    assert_eq!(backend_calls(), None);
    note_backend_call(Backend::Space);
    let counted = counting_backend_calls(async {
        let before = backend_calls().unwrap();
        note_backend_call(Backend::Space);
        note_backend_call(Backend::Image);
        note_backend_call(Backend::Image);
        (before, backend_calls().unwrap())
    })
    .await;
    assert_eq!(
        counted,
        (BackendCalls::default(), BackendCalls { space: 1, image: 2 })
    );
}

#[tokio::test]
async fn only_the_platforms_own_failures_are_given_back_and_at_most_so_many_a_period() {
    let Some(schema) = schema("rig_jobs_refund_classes").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 50, 50).await;
    let mut n = 0;
    let mut end_as = |code: &'static str| {
        n += 1;
        let id = format!("j{n}");
        async move {
            claim(db, owned(&id, tenant("ten_a")), 1).await.unwrap();
            ended(db, &id, failed_with(code)).await;
            count_of(db, "ten_a", &id).await.1
        }
    };
    // The caller's own: what it handed in, a fit of it, its deadline.
    for code in [
        "image_provider_rejected",
        "see_through_invalid_input",
        "see_through_timeout",
        "merope_rig_failed",
        "turn_keyforms_timed_out",
        "something_new",
    ] {
        assert!(!end_as(code).await, "{code} is the caller's own");
    }
    // The platform's own.
    for code in [
        "image_provider_credits",
        "see_through_quota_unavailable",
        "turn_keyforms_crashed",
    ] {
        assert!(end_as(code).await, "{code} is the platform's");
    }
    // Then no more than the tenant's refunds a period (the site's 5 by default).
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 4")
        .await
        .unwrap();
    assert!(end_as("image_provider_unauthorized").await);
    assert!(
        !end_as("see_through_space_waking").await,
        "past the tenant's refunds"
    );
    let counted = count_of(db, "ten_a", "none").await.0;
    assert_eq!(
        counted,
        11 - 4,
        "every job but the four given back is counted"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_given_back_as_interrupted_whose_process_ran_on_to_any_end_is_counted_again() {
    let Some(schema) = schema("rig_jobs_refund_reconciled").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    for (id, end, written) in [
        ("a1", failure(), Ended::Already),
        ("a2", Ending::Cancelled, Ended::Already),
        ("a3", outage(), Ended::Already),
        ("a4", succeeded(), Ended::Reconciled),
    ] {
        claim(db, owned(id, tenant("ten_a")), 1).await.unwrap();
        lapse(db, id).await;
        interrupt_lapsed(db).await.unwrap();
        assert!(
            count_of(db, "ten_a", id).await.1,
            "given back as interrupted"
        );
        // It spent: whatever it came to, it is counted again. A success is
        // written over the interruption; a failure or a cancel leaves it told.
        assert_eq!(ended(db, id, end).await, written);
        assert!(!count_of(db, "ten_a", id).await.1);
    }
    assert_eq!(count_of(db, "ten_a", "none").await.0, 4);
    schema.drop().await;
}

#[test]
fn a_space_failure_is_the_platforms_only_when_it_is_not_about_what_it_was_handed() {
    let with = |cause: &str| json!({ "code": "see_through_upstream_failed", "cause": cause });
    for cause in ["transport", "server", "endpoint", "output", "space"] {
        assert!(
            platform_failure(Some("see_through_upstream_failed"), Some(&with(cause))),
            "{cause}"
        );
    }
    for cause in ["rejected", "client", "unknown"] {
        assert!(
            !platform_failure(Some("see_through_upstream_failed"), Some(&with(cause))),
            "{cause}"
        );
    }
    assert!(
        !platform_failure(Some("see_through_upstream_failed"), None),
        "no cause told"
    );
    assert!(platform_failure(
        Some("see_through_space_unavailable"),
        None
    ));
}

#[tokio::test]
async fn ends_at_once_give_back_no_more_than_the_tenants_refunds() {
    let Some(schema) = schema("rig_jobs_refund_race").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 10, 10).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 1")
        .await
        .unwrap();
    let ids: Vec<String> = (0..6).map(|n| format!("r{n}")).collect();
    for id in &ids {
        claim(db, owned(id, tenant("ten_a")), 1).await.unwrap();
    }
    let ends = ids.iter().map(|id| ended(db, id, outage()));
    futures::future::join_all(ends).await;
    let given = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            "SELECT COUNT(*)::BIGINT AS n FROM rig_jobs WHERE refunded_at IS NOT NULL",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap();
    assert_eq!(
        given, 1,
        "one refund a period, however many ends come at once"
    );
    assert_eq!(count_of(db, "ten_a", "none").await.0, 5);
    schema.drop().await;
}

#[tokio::test]
async fn a_claim_waiting_on_its_owners_pictures_holds_up_no_other_owners_claim() {
    let Some(schema) = schema("rig_jobs_picture_lock_order").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    let path =
        std::env::temp_dir().join(format!("rig-lock-order-{}", uuid::Uuid::new_v4().simple()));
    std::fs::write(&path, b"picture").unwrap();
    // The tenant's pictures are being written: its claim waits for them.
    let uploading = pictures_held(db, &tenant("ten_a")).await.unwrap();
    let waiting = tokio::spawn({
        let db = db.clone();
        let job = NewJob {
            requires: Some(path.clone()),
            ..owned("a1", tenant("ten_a"))
        };
        async move { claim(&db, job, 2).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert!(!waiting.is_finished());
    // Another owner's claim goes through meanwhile: the waiting one holds no claim lock.
    let site = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        claim(db, owned("s1", Owner::Site { user_id: 7 }), 2),
    )
    .await
    .expect("not held up")
    .unwrap();
    assert!(matches!(site, Claimed::New(_)));
    drop(uploading);
    assert!(matches!(waiting.await.unwrap().unwrap(), Claimed::New(_)));
    let _ = std::fs::remove_file(path);
    schema.drop().await;
}

/// The backends waiting on a lock that `on` (backend pids) hold, but `not`.
async fn waiting_on(db: &DatabaseConnection, on: &[i32], not: &[i32]) -> Vec<i32> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pid FROM pg_stat_activity \
             WHERE pg_blocking_pids(pid) && $1::int[] AND NOT (pid = ANY($2::int[]))",
            [on.to_vec().into(), not.to_vec().into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| row.try_get::<i32>("", "pid").unwrap())
        .collect()
}

/// Until one more backend than `known` waits on what `on` hold: its pid.
async fn next_waiting(db: &DatabaseConnection, on: &[i32], known: &[i32]) -> i32 {
    for _ in 0..500 {
        if let Some(pid) = waiting_on(db, on, known).await.first() {
            return *pid;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("no backend came to wait on {on:?}");
}

#[tokio::test]
async fn a_tenant_removed_while_its_job_ends_in_a_refundable_failure_never_deadlocks() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("rig_jobs_remove_while_ending").await else {
        return;
    };
    let db = &schema.db;
    // Both orders: the end waiting first, then the removal; the removal first, then the end.
    for (round, end_first) in [true, false].into_iter().enumerate() {
        let tenant_id = format!("ten_end{round}");
        tenants(db, &[tenant_id.as_str()], 5, 5).await;
        let id = format!("e{round}");
        claim(db, owned(&id, tenant(&tenant_id)), 1).await.unwrap();
        // The job's row held, so that the end and the removal both come to wait on it, in turn.
        let holder = db.begin().await.unwrap();
        let pid = holder
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pg_backend_pid() AS pid FROM rig_jobs WHERE id = $1 FOR UPDATE",
                [id.clone().into()],
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i32>("", "pid")
            .unwrap();
        let ending = {
            let db = db.clone();
            let id = id.clone();
            async move {
                let run = run_now(&db, &id).await;
                finish(&db, &id, &run, outage(), &json!({})).await
            }
        };
        let removing = {
            let db = db.clone();
            let tenant_id = crate::services::rig_jobs::TenantId::parse(&tenant_id).unwrap();
            // Its rows alone, with no retry: a deadlock would be the test's failure, not retried away.
            async move { crate::api::merope_rig::remove_rig_api_tenant_rows(&db, &tenant_id).await }
        };
        let (ending, removing) = if end_first {
            let ending = tokio::spawn(ending);
            let first = next_waiting(db, &[pid], &[]).await;
            let removing = tokio::spawn(removing);
            next_waiting(db, &[pid, first], &[first]).await;
            (ending, removing)
        } else {
            let removing = tokio::spawn(removing);
            let first = next_waiting(db, &[pid], &[]).await;
            let ending = tokio::spawn(ending);
            next_waiting(db, &[pid, first], &[first]).await;
            (ending, removing)
        };
        holder.commit().await.unwrap();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(20), ending)
            .await
            .expect("the end is not held up")
            .unwrap()
            .expect("the end is never broken off as a deadlock");
        let removed = tokio::time::timeout(std::time::Duration::from_secs(20), removing)
            .await
            .expect("the removal is not held up")
            .unwrap()
            .expect("the removal is never broken off as a deadlock")
            .expect("the tenant was there");
        assert_eq!(
            removed,
            vec![id.clone()],
            "round {round}: its job went with it"
        );
        // Ended before the removal took the job, it was written; after, it was gone already.
        assert_eq!(
            ended,
            if end_first {
                Ended::Written
            } else {
                Ended::Already
            },
            "round {round}"
        );
        let left = db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT (SELECT COUNT(*) FROM rig_jobs WHERE owner_scope = $1)::BIGINT AS jobs, \
                 (SELECT COUNT(*) FROM rig_api_tenants WHERE id = $2)::BIGINT AS tenants",
                [
                    format!("tenant:{tenant_id}").into(),
                    tenant_id.clone().into(),
                ],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            left.try_get::<i64>("", "jobs").unwrap(),
            0,
            "round {round}: no job left without its tenant"
        );
        assert_eq!(left.try_get::<i64>("", "tenants").unwrap(), 0);
    }
    schema.drop().await;
}

/// A ledger row of call `id`: its status, tenant, and whether its tokens are estimates.
async fn ledger_of_call(
    db: &DatabaseConnection,
    id: &str,
) -> Option<(String, Option<String>, bool)> {
    db.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT status, tenant_id, tokens_estimated FROM ai_cost_ledger WHERE call_id = $1",
        [id.into()],
    ))
    .await
    .unwrap()
    .map(|row| {
        (
            row.try_get("", "status").unwrap(),
            row.try_get("", "tenant_id").unwrap(),
            row.try_get("", "tokens_estimated").unwrap(),
        )
    })
}

async fn state_of_call(db: &DatabaseConnection, call: &str) -> String {
    db.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT state FROM rig_job_calls WHERE id = $1",
        [call.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "state")
    .unwrap()
}

#[tokio::test]
async fn calls_still_out_are_unsettled_at_exit_and_at_the_sweep_whatever_became_of_their_jobs() {
    let Some(schema) = schema("rig_jobs_calls_out").await else {
        return;
    };
    let db = &schema.db;
    // A tenant's job, its tenant gone since (its row deleted).
    tenants(db, &["ten_gone"], 5, 5).await;
    claim(db, owned("t1", tenant("ten_gone")), 1).await.unwrap();
    let out = sent_id(
        call_sent(
            db,
            "t1",
            &proc_a(),
            "bust",
            "redraw-0",
            "openai/m",
            (10, 100),
        )
        .await
        .unwrap(),
    );
    db.execute_unprepared("DELETE FROM rig_api_tenants WHERE id = 'ten_gone'")
        .await
        .unwrap();
    // Its job ended (cancelled) while a redrawing was still out.
    ended(db, "t1", Ending::Cancelled).await;
    release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    assert_eq!(state_of_call(db, &out).await, "unsettled");
    assert_eq!(
        ledger_of_call(db, &out).await,
        Some(("unsettled".to_owned(), Some("ten_gone".to_owned()), true)),
        "its estimate, under the tenant its job names"
    );
    // Sent by a process gone without saying, longer ago than an answer can come.
    claim(db, job("s1", "m1", None), 1).await.unwrap();
    let lost = sent_id(
        call_sent(db, "s1", &proc_a(), "bust", "turn-0", "openai/m", (10, 100))
            .await
            .unwrap(),
    );
    db.execute_unprepared(&format!(
        "UPDATE rig_job_calls SET runner = 'proc-gone', sent_at = NOW() - INTERVAL '2 hours' \
         WHERE id = '{lost}'"
    ))
    .await
    .unwrap();
    // Answered, but its settling was never written: the ledger says how it went.
    let answered = sent_id(
        call_sent(db, "s1", &proc_a(), "bust", "turn-1", "openai/m", (10, 100))
            .await
            .unwrap(),
    );
    db.execute_unprepared(&format!(
        "INSERT INTO ai_cost_ledger (subject_id, owner_id, task_id, source, operation, provider, \
         model, status, call_id) VALUES (7, 7, 'rig-job:s1', 'merope', 'turn-reference', 'openai', \
         'm', 'completed', '{answered}')"
    ))
    .await
    .unwrap();
    // Just sent, and its sender here: left as it is.
    let fresh = sent_id(
        call_sent(db, "s1", &proc_a(), "bust", "turn-2", "openai/m", (10, 100))
            .await
            .unwrap(),
    );
    reconcile_calls(db).await.unwrap();
    assert_eq!(state_of_call(db, &lost).await, "unsettled");
    assert_eq!(
        ledger_of_call(db, &lost).await,
        Some(("unsettled".to_owned(), None, true))
    );
    assert_eq!(state_of_call(db, &answered).await, "answered");
    assert_eq!(state_of_call(db, &fresh).await, "sent");
    assert!(ledger_of_call(db, &fresh).await.is_none());
    schema.drop().await;
}

/// A run of a job held by this process (`hold`) until this is dropped, as a
/// test ends however it ends: no hold is left behind in the process.
struct Held(String, Run);

impl Held {
    fn new(id: &str, run: Run) -> Self {
        hold(id, &run);
        Self(id.to_owned(), run)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let_go(&self.0, &self.1);
    }
}

/// A job that can be run again (`run_spec`), its process gone: put back by
/// the sweep, waiting to be taken up.
async fn put_back(db: &DatabaseConnection, id: &str) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{}}'::jsonb WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    lapse(db, id).await;
    interrupt_lapsed(db).await.unwrap();
    let row = get(db, id).await.unwrap().unwrap();
    assert_eq!((row.state(), row.runner), (State::Queued, None), "put back");
    backoff_waited(db, id).await;
}

/// Job `id`'s back-off before it is taken up again waited out.
async fn backoff_waited(db: &DatabaseConnection, id: &str) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET not_before = NOW() - INTERVAL '1 second' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
}

/// How long from now job `id` waits before it may be taken up again, in
/// whole minutes.
async fn waits_minutes(db: &DatabaseConnection, id: &str) -> i64 {
    db.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT ROUND(EXTRACT(EPOCH FROM (not_before - NOW())) / 60)::BIGINT AS m \
         FROM rig_jobs WHERE id = $1",
        [id.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "m")
    .unwrap()
}

#[tokio::test]
async fn a_lapsed_job_is_put_back_only_with_a_record_time_and_runs_left_to_run_it_again() {
    let Some(schema) = schema("rig_jobs_requeue").await else {
        return;
    };
    let db = &schema.db;
    for id in ["again", "no-spec", "past", "capped"] {
        claim(db, owned(id, Owner::Site { user_id: 7 }), 4)
            .await
            .unwrap();
    }
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{}}'::jsonb WHERE id <> 'no-spec'; \
         UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'past'; \
         UPDATE rig_jobs SET attempts = {} WHERE id = 'capped'",
        RESUMES + 1
    ))
    .await
    .unwrap();
    for id in ["again", "no-spec", "past", "capped"] {
        lapse(db, id).await;
    }
    assert_eq!(interrupt_lapsed(db).await.unwrap(), 4);
    let again = get(db, "again").await.unwrap().unwrap();
    assert_eq!((again.state(), again.runner), (State::Queued, None));
    assert_eq!(again.attempts, 1, "taken up, it is the next attempt");
    // No record to run it from, no time left, or its runs used up: interrupted.
    for id in ["no-spec", "past", "capped"] {
        assert!(get(db, id).await.unwrap().unwrap().interrupted(), "{id}");
    }
    // One run short of the cap is put back still.
    claim(db, owned("last", Owner::Site { user_id: 7 }), 4)
        .await
        .unwrap();
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET attempts = {RESUMES} WHERE id = 'last'"
    ))
    .await
    .unwrap();
    put_back(db, "last").await;
    schema.drop().await;
}

#[tokio::test]
async fn two_pickers_at_once_take_a_job_put_back_once() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("rig_jobs_two_pickers").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    put_back(db, "a").await;
    // Both start while the claim lock is held elsewhere, so that both are
    // under way at once, each on a connection of its own.
    let blocking = db.begin().await.unwrap();
    lock_claims(&blocking).await.unwrap();
    let picker = || {
        let db = db.clone();
        tokio::spawn(async move { pick_up(&db, 1).await.unwrap() })
    };
    let (first, second) = (picker(), picker());
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!first.is_finished() && !second.is_finished(), "both wait");
    blocking.commit().await.unwrap();
    let taken: Vec<_> = [first.await.unwrap(), second.await.unwrap()]
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(taken.len(), 1, "taken once");
    // What it returns is the row as it took it.
    assert_eq!(taken[0].state(), State::Running);
    assert_eq!(taken[0].attempts, 2);
    assert_eq!(taken[0].runner.as_deref(), Some(this_process()));
    assert_eq!(get(db, "a").await.unwrap().unwrap().attempts, 2);
    schema.drop().await;
}

#[tokio::test]
async fn a_job_put_back_waits_while_its_owner_has_no_room() {
    let Some(schema) = schema("rig_jobs_pick_up_room").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    put_back(db, "a").await;
    // Another of the site's jobs holds the place meanwhile (claimed while
    // two were allowed: the one waiting holds the other).
    claim(db, job("b", "m2", None), 2).await.unwrap();
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Queued);
    // With a place for it, it is taken up.
    assert_eq!(pick_up(db, 2).await.unwrap().unwrap().id, "a");
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_put_back_holds_its_place_and_ends_once_its_tenant_is_disabled_or_gone() {
    let Some(schema) = schema("rig_jobs_pick_up_tenant").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 1, 4).await;
    claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    put_back(db, "a1").await;
    // Waiting, it holds its tenant's place: counted as its quotas count it.
    assert_eq!(
        crate::services::rig_api::quota::running_jobs(db, "ten_a", None)
            .await
            .unwrap(),
        1
    );
    assert!(matches!(
        claim(db, owned("a2", tenant("ten_a")), 1).await,
        Err(ClaimError::Refused(Refusal::Concurrency { .. }))
    ));
    // Disabled while it waits: not run again, failed where it waits, its
    // place free, given back as an interrupted job is.
    db.execute_unprepared("UPDATE rig_api_tenants SET disabled_at = NOW() WHERE id = 'ten_a'")
        .await
        .unwrap();
    assert!(pick_up(db, 1).await.unwrap().is_none());
    let a1 = get(db, "a1").await.unwrap().unwrap();
    assert!(a1.interrupted());
    assert!(a1.refunded_at.is_some());
    assert_eq!(
        crate::services::rig_api::quota::running_jobs(db, "ten_a", None)
            .await
            .unwrap(),
        0
    );
    // So too once its tenant is gone.
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    put_back(db, "b1").await;
    db.execute_unprepared("DELETE FROM rig_api_tenants WHERE id = 'ten_b'")
        .await
        .unwrap();
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert!(get(db, "b1").await.unwrap().unwrap().interrupted());
    schema.drop().await;
}

#[tokio::test]
async fn a_process_never_takes_up_again_a_job_it_still_holds_a_run_of() {
    let Some(schema) = schema("rig_jobs_held_pick_up").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    put_back(db, "a").await;
    let held = Held::new("a", Run::here(1));
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Queued);
    drop(held);
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().attempts, 2);
    schema.drop().await;
}

#[tokio::test]
async fn a_cancel_asked_of_a_job_put_back_ends_it_cancelled_and_it_never_runs_again() {
    let Some(schema) = schema("rig_jobs_cancel_waiting").await else {
        return;
    };
    let db = &schema.db;
    // Asked while it waits: cancelled at once.
    claim(db, job("a", "m1", None), 4).await.unwrap();
    put_back(db, "a").await;
    let asked = request_cancel(db, &user_caller(7), "a")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(asked.state(), State::Cancelled);
    assert!(asked.ended_at.is_some());
    // Asked while it ran, then put back before its run saw it: ended
    // cancelled where it is taken up, not run.
    claim(db, job("b", "m2", None), 4).await.unwrap();
    request_cancel(db, &user_caller(7), "b").await.unwrap();
    db.execute_unprepared(
        "UPDATE rig_jobs SET state = 'queued', runner = NULL, heartbeat_at = NULL WHERE id = 'b'",
    )
    .await
    .unwrap();
    assert!(pick_up(db, 4).await.unwrap().is_none());
    let b = get(db, "b").await.unwrap().unwrap();
    assert_eq!((b.state(), b.attempts), (State::Cancelled, 1));
    // Never taken up, and its time over: cancelled, not interrupted.
    claim(db, job("c", "m3", None), 4).await.unwrap();
    request_cancel(db, &user_caller(7), "c").await.unwrap();
    put_back(db, "c").await;
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'c'",
    )
    .await
    .unwrap();
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(
        get(db, "c").await.unwrap().unwrap().state(),
        State::Cancelled
    );
    schema.drop().await;
}

#[tokio::test]
async fn every_write_of_a_run_is_fenced_by_its_runner_and_by_its_attempt_each() {
    let Some(schema) = schema("rig_jobs_fences").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    // Its second attempt runs, by `proc-a`.
    db.execute_unprepared("UPDATE rig_jobs SET attempts = 2 WHERE id = 'a'")
        .await
        .unwrap();
    let this = Run {
        runner: "proc-a".into(),
        epoch: 2,
    };
    let earlier_attempt = Run {
        runner: "proc-a".into(),
        epoch: 1,
    };
    let other_runner = Run {
        runner: "proc-b".into(),
        epoch: 2,
    };
    let ended_step = StepRow {
        state: State::Succeeded,
        ended_at: Some(crate::clock::now()),
        ..running_step("fit")
    };
    for (fenced, name) in [(&earlier_attempt, "earlier"), (&other_runner, "other")] {
        assert_eq!(
            heartbeat(db, "a", fenced, None).await.unwrap(),
            Beat::Lost,
            "{name}"
        );
        let running = StepRow {
            name: format!("{name}-running"),
            ..running_step("fit")
        };
        let ended = StepRow {
            seq: 1,
            name: format!("{name}-ended"),
            ..ended_step.clone()
        };
        save_steps(db, "a", fenced, &[running, ended])
            .await
            .unwrap();
        assert_eq!(steps(db, "a").await.unwrap(), Vec::new(), "{name}");
        assert_eq!(
            call_sent(db, "a", fenced, "bust", "turn-0", "openai/m", (1, 1))
                .await
                .unwrap(),
            CallRecorded::Superseded,
            "{name}"
        );
        assert!(!retake(db, "a", fenced, 4).await.unwrap(), "{name}");
        assert_eq!(
            finish(db, "a", fenced, succeeded(), &json!({}))
                .await
                .unwrap(),
            Ended::Superseded,
            "{name}"
        );
    }
    assert_eq!(calls(db, "a").await.unwrap().len(), 0);
    // The run the record names writes all of them.
    assert!(matches!(
        heartbeat(db, "a", &this, None).await.unwrap(),
        Beat::Renewed { .. }
    ));
    save_steps(db, "a", &this, std::slice::from_ref(&ended_step))
        .await
        .unwrap();
    assert_eq!(steps(db, "a").await.unwrap().len(), 1);
    sent_id(
        call_sent(db, "a", &this, "bust", "turn-0", "openai/m", (1, 1))
            .await
            .unwrap(),
    );
    assert_eq!(
        finish(db, "a", &this, succeeded(), &json!({}))
            .await
            .unwrap(),
        Ended::Written
    );
    schema.drop().await;
}

#[tokio::test]
async fn an_end_tried_again_after_its_commit_lost_its_answer_is_found_written_and_settles_once() {
    let Some(schema) = schema("rig_jobs_answer_lost").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    // A failure of the platform's, and one as interrupted (a resumed run out
    // of time): given back once, never counted again by the second try.
    // Ids of their own: an answer is lost by id, process-wide.
    let unique = || uuid::Uuid::new_v4().simple().to_string();
    for (id, ending) in [
        (unique(), outage()),
        (unique(), failed_with(INTERRUPTED)),
        (unique(), Ending::Cancelled),
    ] {
        let id = id.as_str();
        claim(db, owned(id, tenant("ten_a")), 1).await.unwrap();
        let run = run_now(db, id).await;
        let before = count_of(db, "ten_a", id).await.0;
        let _lost = lose_next_answer(id);
        assert!(
            finish(db, id, &run, ending.clone(), &json!({}))
                .await
                .is_err()
        );
        let after_first = count_of(db, "ten_a", id).await;
        assert_eq!(
            finish(db, id, &run, ending.clone(), &json!({}))
                .await
                .unwrap(),
            Ended::WrittenBefore,
            "{id}"
        );
        assert_eq!(count_of(db, "ten_a", id).await, after_first, "{id}");
        let refunded = !matches!(ending, Ending::Cancelled);
        assert_eq!(
            after_first,
            (before - i64::from(refunded), refunded),
            "{id}"
        );
    }
    // Another run's end of the same attempt, or another end, is not taken for it.
    claim(db, owned("a4", tenant("ten_a")), 1).await.unwrap();
    let run = run_now(db, "a4").await;
    finish(db, "a4", &run, outage(), &json!({})).await.unwrap();
    let other = Run {
        runner: "proc-b".into(),
        epoch: run.epoch,
    };
    assert_eq!(
        finish(db, "a4", &other, outage(), &json!({}))
            .await
            .unwrap(),
        Ended::Already
    );
    assert_eq!(
        finish(db, "a4", &run, failure(), &json!({})).await.unwrap(),
        Ended::Already
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_put_back_waits_a_minute_and_once_after_a_lapse_and_at_once_up_to_three_after_a_stop()
{
    let Some(schema) = schema("rig_jobs_backoff").await else {
        return;
    };
    let db = &schema.db;
    // Its lease lapsed: put back after a minute's wait, and only once.
    claim(db, job("a", "m1", None), 4).await.unwrap();
    db.execute_unprepared("UPDATE rig_jobs SET run_spec = '{}'::jsonb WHERE id = 'a'")
        .await
        .unwrap();
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Queued);
    assert_eq!(waits_minutes(db, "a").await, 1);
    assert!(pick_up(db, 4).await.unwrap().is_none(), "it waits");
    backoff_waited(db, "a").await;
    assert_eq!(pick_up(db, 4).await.unwrap().unwrap().attempts, 2);
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    assert!(
        get(db, "a").await.unwrap().unwrap().interrupted(),
        "a second lapse is not run again"
    );
    // Let go by a process stopping (a deploy): taken up again at once, up to
    // three times, then, its runs used up, failed.
    let mine = NewJob {
        runner: this_process().to_owned(),
        ..job("b", "m2", None)
    };
    claim(db, mine, 4).await.unwrap();
    db.execute_unprepared("UPDATE rig_jobs SET run_spec = '{}'::jsonb WHERE id = 'b'")
        .await
        .unwrap();
    for _ in 0..RESUMES {
        release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
        assert_eq!(get(db, "b").await.unwrap().unwrap().state(), State::Queued);
        assert!(pick_up(db, 4).await.unwrap().is_some(), "no wait");
    }
    release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    assert!(get(db, "b").await.unwrap().unwrap().interrupted());
    schema.drop().await;
}

#[tokio::test]
async fn a_lapsed_job_whose_wait_would_outlast_its_deadline_fails_at_once() {
    let Some(schema) = schema("rig_jobs_backoff_deadline").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    db.execute_unprepared(
        "UPDATE rig_jobs SET run_spec = '{}'::jsonb, \
         deadline_at = NOW() + INTERVAL '30 seconds' WHERE id = 'a'",
    )
    .await
    .unwrap();
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    assert!(
        get(db, "a").await.unwrap().unwrap().interrupted(),
        "failed now, not left holding its place"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_taken_back_after_a_sweep_put_it_back_keeps_its_resume_after_a_lapse() {
    let Some(schema) = schema("rig_jobs_retake_lapse").await else {
        return;
    };
    let db = &schema.db;
    let mine = NewJob {
        runner: this_process().to_owned(),
        ..job("a", "m1", None)
    };
    claim(db, mine, 1).await.unwrap();
    db.execute_unprepared("UPDATE rig_jobs SET run_spec = '{}'::jsonb WHERE id = 'a'")
        .await
        .unwrap();
    // Another process's sweep puts it back while this one's run lives on,
    // and that run takes it back.
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Queued);
    assert!(retake(db, "a", &Run::here(1), 1).await.unwrap());
    // Its process then goes away for real: it is still put back once.
    lapse(db, "a").await;
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(get(db, "a").await.unwrap().unwrap().state(), State::Queued);
    schema.drop().await;
}

#[tokio::test]
async fn pick_up_tries_each_owners_longest_waiting_so_an_owner_without_room_holds_up_no_other() {
    let Some(schema) = schema("rig_jobs_one_per_owner").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 1, 1).await;
    // One of the site's runs; more of its jobs wait than were ever looked
    // at, all older than the tenant's one.
    claim(db, owned("s", Owner::Site { user_id: 7 }), 30)
        .await
        .unwrap();
    for n in 0..25 {
        let id = format!("s{n}");
        claim(db, owned(&id, Owner::Site { user_id: 7 }), 30)
            .await
            .unwrap();
        put_back(db, &id).await;
    }
    claim(db, owned("t1", tenant("ten_a")), 1).await.unwrap();
    put_back(db, "t1").await;
    // The site's share of one is taken by the one running, so it has no
    // room for any of those waiting: the tenant's is taken.
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "t1");
    schema.drop().await;
}

/// Job `id` ended as its run would end it.
async fn end_now(db: &DatabaseConnection, id: &str) {
    ended(db, id, Ending::Cancelled).await;
}

#[tokio::test]
async fn a_tenants_job_with_no_place_waits_within_its_limits_and_the_queues_bound() {
    let Some(schema) = schema("rig_jobs_queue_accept").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b", "ten_c"], 2, 1).await;
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '2')",
    )
    .await
    .unwrap();
    // The pool's one place is taken.
    assert!(matches!(
        claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap(),
        Claimed::New(_)
    ));
    // Waiting, a job is admitted as any is: counted in its period, and
    // counted among its tenant's jobs at once.
    assert!(matches!(
        claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    let a1 = get(db, "a1").await.unwrap().unwrap();
    assert_eq!(
        (a1.state(), a1.runner.clone(), a1.attempts),
        (State::Queued, None, 0)
    );
    assert_eq!(count_of(db, "ten_a", "a1").await, (2, false));
    assert!(matches!(
        claim(db, owned("a2", tenant("ten_a")), 1).await,
        Err(ClaimError::Refused(Refusal::Concurrency {
            limit: 2,
            running: 2
        }))
    ));
    // Within the queue's bound, then no further.
    assert!(matches!(
        claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    assert!(matches!(
        claim(db, owned("c1", tenant("ten_c")), 1).await,
        Err(ClaimError::QueueFull)
    ));
    // One cancelled where it waits leaves the queue, and is given back.
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, false));
    let cancelled = request_cancel(db, &Owner::tenant_caller("ten_b"), "b1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.state(), State::Cancelled);
    assert_eq!(count_of(db, "ten_b", "b1").await, (0, true));
    // The same key gives the job waiting.
    let keyed = NewJob {
        idempotency_key: Some("k-wait".into()),
        ..owned("c2", tenant("ten_c"))
    };
    assert!(matches!(
        claim(db, keyed.clone(), 1).await.unwrap(),
        Claimed::Queued(id) if id == "c2"
    ));
    assert!(matches!(
        claim(db, NewJob { id: "c3".into(), ..keyed }, 1).await.unwrap(),
        Claimed::Existing(id) if id == "c2"
    ));
    // The site never waits: with its own share taken, it is refused.
    claim(db, owned("s1", Owner::Site { user_id: 7 }), 1)
        .await
        .unwrap();
    assert!(matches!(
        claim(db, owned("s2", Owner::Site { user_id: 7 }), 1).await,
        Err(ClaimError::Busy)
    ));
    // No pool at all: refused, nothing waits.
    db.execute_unprepared(
        "UPDATE configurations SET value = '0' WHERE key = 'rig_api_jobs_at_once'",
    )
    .await
    .unwrap();
    assert!(matches!(
        claim(db, owned("c4", tenant("ten_c")), 1).await,
        Err(ClaimError::NotOffered)
    ));
    schema.drop().await;
}

/// Job `id`, waiting, as one put back after a run of it: it ran before.
async fn ran_before(db: &DatabaseConnection, id: &str) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET attempts = 1, started_at = NOW() WHERE id = '{id}'"
    ))
    .await
    .unwrap();
}

/// Job `id`'s state and error code as its row has them, with no sweep first.
async fn as_it_stands(db: &DatabaseConnection, id: &str) -> (String, Option<String>) {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT state, error_code FROM rig_jobs WHERE id = $1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "state").unwrap(),
        row.try_get("", "error_code").unwrap(),
    )
}

#[tokio::test]
async fn a_place_freed_goes_to_what_ran_before_then_the_fewest_running_then_the_longest_waiting() {
    let Some(schema) = schema("rig_jobs_queue_fair").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b", "ten_c"], 5, 2).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("c0", tenant("ten_c")), 1).await.unwrap();
    // The pool full: two of A's wait, then B's one, then C's, the newest.
    for (id, owner) in [
        ("a1", "ten_a"),
        ("a2", "ten_a"),
        ("b1", "ten_b"),
        ("c1", "ten_c"),
    ] {
        assert!(matches!(
            claim(db, owned(id, tenant(owner)), 1).await.unwrap(),
            Claimed::Queued(_)
        ));
    }
    // A place frees. None waiting ran before: A, with one running, waits
    // behind B and C, which have none; of those two, B's waited longer.
    end_now(db, "c0").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b1");
    assert!(pick_up(db, 1).await.unwrap().is_none(), "the pool is full");
    // A's newer job ran before (it was put back): it goes ahead of every
    // never-started one, C's too, though A has a job running and C none.
    ran_before(db, "a2").await;
    end_now(db, "b1").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "a2");
    // Then the never-started ones again: C, with none running, before A.
    end_now(db, "a0").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "c1");
    end_now(db, "a2").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "a1");
    schema.drop().await;
}

#[tokio::test]
async fn a_start_never_goes_ahead_of_a_job_waiting_for_a_place() {
    let Some(schema) = schema("rig_jobs_queue_no_jump").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    assert!(matches!(
        claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    // The pool grows by a place, and nothing has looked at the queue since:
    // A's next start, with room of its own and a place free, waits behind B's.
    tenants(db, &[], 5, 2).await;
    assert!(matches!(
        claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b1");
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert_eq!(as_it_stands(db, "a1").await.0, "queued");
    // Nor ahead of one put back to be run again, which holds no place of
    // the pool while it waits.
    db.execute_unprepared(
        "UPDATE rig_jobs SET state = 'queued', runner = NULL, heartbeat_at = NULL WHERE id = 'a0'",
    )
    .await
    .unwrap();
    assert!(matches!(
        claim(db, owned("b2", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    let taken = pick_up(db, 1).await.unwrap().unwrap();
    assert_eq!((taken.id.as_str(), taken.attempts), ("a0", 2));
    // The queue's bound holds a start back even with a place free, once
    // more would wait than there are places free: two wait and one place is
    // free, so with this one two would wait with no place for them.
    end_now(db, "b1").await;
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '1')",
    )
    .await
    .unwrap();
    assert!(matches!(
        claim(db, owned("b3", tenant("ten_b")), 1).await,
        Err(ClaimError::QueueFull)
    ));
    // A bound of two lets it wait.
    db.execute_unprepared(
        "UPDATE configurations SET value = '2' WHERE key = 'rig_api_jobs_queued_max'",
    )
    .await
    .unwrap();
    assert!(matches!(
        claim(db, owned("b3", tenant("ten_b")), 1).await.unwrap(),
        Claimed::Queued(_)
    ));
    schema.drop().await;
}

#[tokio::test]
async fn a_job_taken_up_for_its_first_run_has_its_whole_time_and_keeps_that_deadline_after() {
    let Some(schema) = schema("rig_jobs_queue_whole_time").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    // It waited all but ten minutes of the three hours it may wait.
    db.execute_unprepared(
        "UPDATE rig_jobs SET created_at = created_at - INTERVAL '170 minutes', \
         deadline_at = deadline_at - INTERVAL '170 minutes' WHERE id = 'b1'",
    )
    .await
    .unwrap();
    end_now(db, "a0").await;
    let taken = pick_up(db, 1).await.unwrap().unwrap();
    assert_eq!((taken.id.as_str(), taken.attempts), ("b1", 1));
    // From its first run it has the whole of its time, not what its wait left.
    let (began, deadline) = (taken.started_at.unwrap(), taken.deadline_at.unwrap());
    assert_eq!(deadline - began, chrono::Duration::hours(3));
    // Put back and taken up again, it keeps that deadline: its time is over
    // all its runs.
    put_back(db, "b1").await;
    let again = pick_up(db, 1).await.unwrap().unwrap();
    assert_eq!((again.attempts, again.deadline_at), (2, Some(deadline)));
    schema.drop().await;
}

#[tokio::test]
async fn a_job_that_never_started_is_not_started_never_interrupted() {
    let Some(schema) = schema("rig_jobs_queue_not_interrupted").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 0")
        .await
        .unwrap();
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    for id in ["b1", "b2"] {
        claim(db, owned(id, tenant("ten_b")), 1).await.unwrap();
    }
    // Past the latest it might start: the sweep of jobs whose process went
    // away leaves it, since no process ever ran it.
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'b1'",
    )
    .await
    .unwrap();
    assert_eq!(interrupt_gone(db).await.unwrap(), 0);
    assert_eq!(as_it_stands(db, "b1").await, ("queued".to_owned(), None));
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(
        as_it_stands(db, "b1").await,
        ("failed".to_owned(), Some(NOT_STARTED.to_owned()))
    );
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, true));
    // Its tenant disabled while it waits: failed where it waits as not
    // started too, given back whatever its tenant's refunds.
    db.execute_unprepared("UPDATE rig_api_tenants SET disabled_at = NOW() WHERE id = 'ten_b'")
        .await
        .unwrap();
    end_now(db, "a0").await;
    assert!(pick_up(db, 1).await.unwrap().is_none());
    let b2 = get(db, "b2").await.unwrap().unwrap();
    assert_eq!(
        (b2.state(), b2.error_code.as_deref(), b2.attempts),
        (State::Failed, Some(NOT_STARTED), 0)
    );
    assert_eq!(count_of(db, "ten_b", "b2").await, (0, true));
    schema.drop().await;
}

#[tokio::test]
async fn a_first_run_that_cannot_start_ends_not_started_only_while_nothing_of_it_ran() {
    let Some(schema) = schema("rig_jobs_queue_first_run").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 0")
        .await
        .unwrap();
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    for id in ["b1", "b2"] {
        claim(db, owned(id, tenant("ten_b")), 1).await.unwrap();
    }
    end_now(db, "a0").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b1");
    // Only the run that took it up ends it so.
    let other = Run {
        runner: "proc-other".into(),
        epoch: 1,
    };
    assert!(!fail_not_started(db, "b1", &other, "m").await.unwrap());
    assert!(
        !fail_not_started(db, "b1", &Run::here(2), "m")
            .await
            .unwrap()
    );
    assert!(
        fail_not_started(db, "b1", &Run::here(1), "could not start")
            .await
            .unwrap()
    );
    let b1 = get(db, "b1").await.unwrap().unwrap();
    assert_eq!(
        (b1.state(), b1.error_code.as_deref(), b1.started_at),
        (State::Failed, Some(NOT_STARTED), None)
    );
    assert_eq!(b1.error_message.as_deref(), Some("could not start"));
    // Given back with no refunds allowed; the one still waiting stays counted.
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, true));
    // Once a paid call of it is recorded, something of it ran: not ended so.
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b2");
    let run = Run::here(1);
    sent_id(
        call_sent(db, "b2", &run, "head-drawings", "turn-0", "p/m", (1, 1))
            .await
            .unwrap(),
    );
    assert!(!fail_not_started(db, "b2", &run, "m").await.unwrap());
    assert_eq!(as_it_stands(db, "b2").await.0, "running");
    schema.drop().await;
}

#[tokio::test]
async fn jobs_given_back_unstarted_are_none_of_the_tenants_refunds() {
    let Some(schema) = schema("rig_jobs_queue_refund_cap").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 50, 1).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 2")
        .await
        .unwrap();
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    for id in ["b1", "b2", "b3"] {
        claim(db, owned(id, tenant("ten_b")), 1).await.unwrap();
    }
    // Three of B's never start, each its own way: cancelled where it waits,
    // past the latest it might start, unable to start at its first run.
    request_cancel(db, &Owner::tenant_caller("ten_b"), "b1")
        .await
        .unwrap();
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'b2'",
    )
    .await
    .unwrap();
    interrupt_lapsed(db).await.unwrap();
    end_now(db, "a0").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b3");
    assert!(
        fail_not_started(db, "b3", &Run::here(1), "m")
            .await
            .unwrap()
    );
    for id in ["b1", "b2", "b3"] {
        assert!(count_of(db, "ten_b", id).await.1, "{id} is given back");
    }
    assert_eq!(count_of(db, "ten_b", "b1").await.0, 0);
    // As many of its jobs that ran and failed for the platform as it has
    // refunds are given back all the same, and no more.
    for (id, given_back) in [("b4", true), ("b5", true), ("b6", false)] {
        assert!(matches!(
            claim(db, owned(id, tenant("ten_b")), 1).await.unwrap(),
            Claimed::New(_)
        ));
        ended(db, id, outage()).await;
        assert_eq!(count_of(db, "ten_b", id).await.1, given_back, "{id}");
    }
    assert!(CAPPED_REFUND.contains(NOT_STARTED));
    schema.drop().await;
}

#[tokio::test]
async fn a_cancel_before_a_pick_up_ends_the_job_where_it_waits_and_one_after_is_left_to_its_run() {
    let Some(schema) = schema("rig_jobs_queue_cancel_order").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    for id in ["b1", "b2"] {
        claim(db, owned(id, tenant("ten_b")), 1).await.unwrap();
    }
    end_now(db, "a0").await;
    let caller = Owner::tenant_caller("ten_b");
    // Cancelled first: ended where it waited, given back, and the pick-up
    // takes the next one.
    let b1 = request_cancel(db, &caller, "b1").await.unwrap().unwrap();
    assert_eq!((b1.state(), b1.attempts), (State::Cancelled, 0));
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, true));
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b2");
    // Taken up first: the cancel is left for its run to see, and nothing is
    // given back.
    let b2 = request_cancel(db, &caller, "b2").await.unwrap().unwrap();
    assert_eq!((b2.state(), b2.attempts), (State::Running, 1));
    assert!(b2.cancel_requested_at.is_some());
    assert_eq!(count_of(db, "ten_b", "b2").await, (1, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_pick_up_passes_by_a_row_held_elsewhere_and_a_cancel_waits_out_a_take_not_yet_committed()
{
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("rig_jobs_queue_row_locks").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    end_now(db, "a0").await;
    // The job's row is locked by another transaction, as an end or a cancel
    // of it under way locks it: the pick-up does not wait for it, and takes
    // nothing of it.
    let holding = db.begin().await.unwrap();
    holding
        .execute_unprepared("SELECT 1 FROM rig_jobs WHERE id = 'b1' FOR UPDATE")
        .await
        .unwrap();
    assert!(pick_up(db, 1).await.unwrap().is_none(), "its row is held");
    holding.commit().await.unwrap();
    assert_eq!(as_it_stands(db, "b1").await.0, "queued");
    // A transaction here writes what a pick-up writes of the job and has not
    // committed: a cancel waits for it, then finds the job running, and is
    // left for its run to see; nothing is given back.
    let taking = db.begin().await.unwrap();
    taking
        .execute_unprepared(
            "UPDATE rig_jobs SET state = 'running', runner = 'proc-taking', \
             attempts = attempts + 1, heartbeat_at = NOW() WHERE id = 'b1'",
        )
        .await
        .unwrap();
    let asked = {
        let (db, caller) = (db.clone(), Owner::tenant_caller("ten_b"));
        tokio::spawn(async move { request_cancel(&db, &caller, "b1").await.unwrap().unwrap() })
    };
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!asked.is_finished(), "it waits for the row");
    taking.commit().await.unwrap();
    let b1 = asked.await.unwrap();
    assert_eq!((b1.state(), b1.attempts), (State::Running, 1));
    assert!(b1.cancel_requested_at.is_some());
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_waiting_jobs_start_one_by_one_when_its_limit_is_lowered_under_them() {
    let Some(schema) = schema("rig_jobs_queue_limit_lowered").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 2, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    for id in ["b1", "b2"] {
        assert!(matches!(
            claim(db, owned(id, tenant("ten_b")), 1).await.unwrap(),
            Claimed::Queued(_)
        ));
    }
    // B's limit goes down to one, with two of its jobs waiting and none
    // running. A start of its is refused by that limit, the waiting counted.
    db.execute_unprepared("UPDATE rig_api_tenants SET max_concurrent_jobs = 1 WHERE id = 'ten_b'")
        .await
        .unwrap();
    assert!(matches!(
        claim(db, owned("b3", tenant("ten_b")), 1).await,
        Err(ClaimError::Refused(Refusal::Concurrency {
            limit: 1,
            running: 2
        }))
    ));
    // With places free, its waiting jobs are held only to those of its
    // running: the first is taken up, the second once the first has ended.
    tenants(db, &[], 2, 3).await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b1");
    assert!(pick_up(db, 1).await.unwrap().is_none(), "one of B's runs");
    end_now(db, "b1").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "b2");
    schema.drop().await;
}

#[tokio::test]
async fn a_job_given_back_this_period_is_of_its_refunds_whenever_it_was_started() {
    let Some(schema) = schema("rig_jobs_refund_period_edge").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 5).await;
    db.execute_unprepared(
        "UPDATE rig_api_tenants SET max_refunds_per_period = 1; \
         INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, ledger_task_id, \
           attempts, error_code, created_at, refunded_at) \
         VALUES ('earlier', 'plain', 'tenant:ten_a', 'tenant:ten_a', '{}', 'failed', \
           'rig-job:earlier', 1, 'job_interrupted', \
           date_trunc('month', NOW()) - INTERVAL '1 day', NOW())",
    )
    .await
    .unwrap();
    // Started last period and given back in this one: it is this period's
    // one refund, so the next platform failure is not given back.
    let since = crate::services::rig_api::quota::period_use(
        db,
        "ten_a",
        crate::services::rig_api::Period::Month,
        crate::services::rig_api::quota::Clock::Database,
    )
    .await
    .unwrap()
    .start;
    assert_eq!(
        crate::services::rig_api::quota::refunds_used(db, "ten_a", since)
            .await
            .unwrap(),
        1
    );
    claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    ended(db, "a1", outage()).await;
    assert_eq!(count_of(db, "ten_a", "a1").await, (1, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_full_queue_is_told_only_to_a_job_its_quotas_let_start_and_keeps_nothing_of_it() {
    let Some(schema) = schema("rig_jobs_queue_full_order").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b", "ten_c", "ten_d"], 5, 1).await;
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '1'); \
         UPDATE rig_api_tenants SET max_jobs_per_period = 0 WHERE id = 'ten_d'",
    )
    .await
    .unwrap();
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    // The queue full: refused, with nothing counted and its key not kept.
    let keyed = |id: &str| NewJob {
        idempotency_key: Some("k-full".into()),
        ..owned(id, tenant("ten_c"))
    };
    assert!(matches!(
        claim(db, keyed("c1"), 1).await,
        Err(ClaimError::QueueFull)
    ));
    assert_eq!(count_of(db, "ten_c", "c1").await, (0, false));
    assert!(get(db, "c1").await.unwrap().is_none());
    assert!(
        by_key(db, &Owner::tenant_caller("ten_c"), "k-full")
            .await
            .unwrap()
            .is_none()
    );
    // A tenant with none left this period is told so, not to try again
    // when the queue has room.
    assert!(matches!(
        claim(db, owned("d1", tenant("ten_d")), 1).await,
        Err(ClaimError::Refused(Refusal::Period { .. }))
    ));
    // Room in the queue again: the key refused before asks anew, for
    // whatever request.
    request_cancel(db, &Owner::tenant_caller("ten_b"), "b1")
        .await
        .unwrap();
    assert!(matches!(
        claim(db, keyed("c2"), 1).await.unwrap(),
        Claimed::Queued(id) if id == "c2"
    ));
    assert_eq!(count_of(db, "ten_c", "c2").await, (1, false));
    schema.drop().await;
}

#[tokio::test]
async fn the_queue_not_set_holds_four_times_the_pool() {
    let Some(schema) = schema("rig_jobs_queue_default_bound").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 20, 1).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    let wait = |n: usize| claim(db, owned(&format!("b{n}"), tenant("ten_b")), 1);
    // A pool of one: four wait, the fifth is refused.
    for n in 1..=4 {
        assert!(matches!(wait(n).await.unwrap(), Claimed::Queued(_)), "{n}");
    }
    assert!(matches!(wait(5).await, Err(ClaimError::QueueFull)));
    // A pool of two, one of its places free: eight may wait with no place
    // for them besides the one the free place is for, the tenth is refused.
    tenants(db, &[], 20, 2).await;
    for n in 5..=9 {
        assert!(matches!(wait(n).await.unwrap(), Claimed::Queued(_)), "{n}");
    }
    assert!(matches!(wait(10).await, Err(ClaimError::QueueFull)));
    schema.drop().await;
}

#[tokio::test]
async fn a_process_stopping_lets_go_what_it_runs_and_leaves_a_job_that_never_started_waiting() {
    let Some(schema) = schema("rig_jobs_queue_release").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 5, 1).await;
    let mine = NewJob {
        runner: this_process().to_owned(),
        ..owned("a0", tenant("ten_a"))
    };
    claim(db, mine, 1).await.unwrap();
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    assert!(get(db, "a0").await.unwrap().unwrap().interrupted());
    // No process ran the one waiting: it waits on, counted, with no attempt.
    let b1 = get(db, "b1").await.unwrap().unwrap();
    assert_eq!(
        (b1.state(), b1.attempts, b1.runner),
        (State::Queued, 0, None)
    );
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_job_put_back_with_nothing_of_it_run_is_not_started_whichever_attempt_finds_it_so() {
    let Some(schema) = schema("rig_jobs_queue_nothing_ran").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 2).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 0")
        .await
        .unwrap();
    let mine = |id: &str| NewJob {
        runner: this_process().to_owned(),
        ..owned(id, tenant("ten_a"))
    };
    // Two run at their claim. The process running the first goes away before
    // anything of it ran; the second had begun a step.
    claim(db, mine("a1"), 1).await.unwrap();
    claim(db, mine("a2"), 1).await.unwrap();
    put_back(db, "a1").await;
    save_steps(db, "a2", &Run::here(1), &[running_step("decomposition")])
        .await
        .unwrap();
    put_back(db, "a2").await;
    // Taken up again and unable to start: the first never started, and is
    // given back with no refunds allowed; the second ran, and is not ended so.
    let taken = pick_up(db, 1).await.unwrap().unwrap();
    assert_eq!((taken.id.as_str(), taken.attempts), ("a1", 2));
    assert!(
        fail_not_started(db, "a1", &Run::here(2), "m")
            .await
            .unwrap()
    );
    assert_eq!(
        as_it_stands(db, "a1").await,
        ("failed".to_owned(), Some(NOT_STARTED.to_owned()))
    );
    assert_eq!(count_of(db, "ten_a", "a1").await, (1, true));
    let taken = pick_up(db, 1).await.unwrap().unwrap();
    assert_eq!((taken.id.as_str(), taken.attempts), ("a2", 2));
    assert!(
        !fail_not_started(db, "a2", &Run::here(2), "m")
            .await
            .unwrap()
    );
    assert_eq!(as_it_stands(db, "a2").await.0, "running");
    schema.drop().await;
}

#[tokio::test]
async fn jobs_waiting_follow_the_pool_as_it_shrinks_and_never_start_once_it_is_none() {
    let Some(schema) = schema("rig_jobs_queue_pool_shrinks").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b", "ten_c"], 5, 2).await;
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("b0", tenant("ten_b")), 1).await.unwrap();
    for id in ["c1", "c2"] {
        claim(db, owned(id, tenant("ten_c")), 1).await.unwrap();
    }
    // Shrunk to one place: the running ones run on, and one of them ending
    // frees no place yet.
    tenants(db, &[], 5, 1).await;
    end_now(db, "a0").await;
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert_eq!(as_it_stands(db, "b0").await.0, "running");
    // The other ended, the pool has its one place for a job waiting.
    end_now(db, "b0").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "c1");
    assert!(pick_up(db, 1).await.unwrap().is_none());
    // No pool at all: the running one runs on, a start is refused, and the
    // one waiting never starts: not started at the latest it might, given back.
    tenants(db, &[], 5, 0).await;
    assert_eq!(as_it_stands(db, "c1").await.0, "running");
    end_now(db, "c1").await;
    assert!(pick_up(db, 1).await.unwrap().is_none());
    assert!(matches!(
        claim(db, owned("c3", tenant("ten_c")), 1).await,
        Err(ClaimError::NotOffered)
    ));
    assert_eq!(as_it_stands(db, "c2").await.0, "queued");
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'c2'",
    )
    .await
    .unwrap();
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(
        as_it_stands(db, "c2").await,
        ("failed".to_owned(), Some(NOT_STARTED.to_owned()))
    );
    assert!(count_of(db, "ten_c", "c2").await.1);
    schema.drop().await;
}

#[tokio::test]
async fn a_job_that_waited_and_never_started_is_given_back_apart_from_refunds() {
    let Some(schema) = schema("rig_jobs_queue_give_back").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b"], 3, 1).await;
    // No refunds at all this period: what never ran is given back regardless.
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 0")
        .await
        .unwrap();
    claim(db, owned("a0", tenant("ten_a")), 1).await.unwrap();
    claim(db, owned("b1", tenant("ten_b")), 1).await.unwrap();
    claim(db, owned("b2", tenant("ten_b")), 1).await.unwrap();
    assert_eq!(count_of(db, "ten_b", "b1").await.0, 2);
    // Cancelled while it waits: ended at once, given back.
    let cancelled = request_cancel(db, &Owner::tenant_caller("ten_b"), "b1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cancelled.state(), State::Cancelled);
    assert_eq!(count_of(db, "ten_b", "b1").await, (1, true));
    // Past its deadline, never started: failed as not started, given back.
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = 'b2'",
    )
    .await
    .unwrap();
    interrupt_lapsed(db).await.unwrap();
    let b2 = get(db, "b2").await.unwrap().unwrap();
    assert_eq!(
        (b2.state(), b2.error_code.as_deref()),
        (State::Failed, Some(NOT_STARTED))
    );
    assert!(platform_failure(b2.error_code.as_deref(), None));
    assert_eq!(count_of(db, "ten_b", "b2").await, (0, true));
    // No run of it ever began, so nothing of it could be sent or paid for.
    assert_eq!((b2.attempts, b2.started_at), (0, None));
    // A job that started keeps its count when it is cancelled.
    end_now(db, "a0").await;
    let taken = claim(db, owned("a1", tenant("ten_a")), 1).await.unwrap();
    assert!(matches!(taken, Claimed::New(_)));
    ended(db, "a1", Ending::Cancelled).await;
    assert_eq!(count_of(db, "ten_a", "a1").await, (2, false));
    schema.drop().await;
}

#[tokio::test]
async fn a_job_its_claimant_does_not_run_waits_wherever_it_would_have_run() {
    let Some(schema) = schema("rig_jobs_run_elsewhere").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a"], 5, 2).await;
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '0')",
    )
    .await
    .unwrap();
    let elsewhere = |id: &str, owner: Owner| NewJob {
        run_here: false,
        ..owned(id, owner)
    };
    // A tenant's, with a place free and none waiting: claimed waiting, with
    // no attempt, counted as any start; not held back by the queue's bound,
    // since a place is free for it.
    assert!(matches!(
        claim(db, elsewhere("a1", tenant("ten_a")), 1)
            .await
            .unwrap(),
        Claimed::Queued(_)
    ));
    let a1 = get(db, "a1").await.unwrap().unwrap();
    assert_eq!(
        (a1.state(), a1.attempts, a1.runner.clone(), a1.started_at),
        (State::Queued, 0, None, None)
    );
    assert_eq!(count_of(db, "ten_a", "a1").await, (1, false));
    // One more while it waits has the pool's other place free for it. A
    // third would wait with no place: held to the bound.
    assert!(matches!(
        claim(db, elsewhere("a2", tenant("ten_a")), 1)
            .await
            .unwrap(),
        Claimed::Queued(_)
    ));
    assert!(matches!(
        claim(db, elsewhere("a3", tenant("ten_a")), 1).await,
        Err(ClaimError::QueueFull)
    ));
    // The site's, with its place free: claimed waiting too, holding that
    // place; with it taken, refused as busy.
    assert!(matches!(
        claim(db, elsewhere("s1", Owner::Site { user_id: 7 }), 1)
            .await
            .unwrap(),
        Claimed::Queued(_)
    ));
    assert!(matches!(
        claim(db, elsewhere("s2", Owner::Site { user_id: 7 }), 1).await,
        Err(ClaimError::Busy)
    ));
    // A process that runs jobs takes them up as any waiting job, each for
    // its first run with its whole time.
    for id in ["a1", "s1"] {
        let taken = pick_up(db, 1).await.unwrap().unwrap();
        assert_eq!((taken.id.as_str(), taken.attempts), (id, 1));
        assert_eq!(
            taken.deadline_at.unwrap() - taken.started_at.unwrap(),
            chrono::Duration::hours(3)
        );
    }
    // No process takes one up in time: a tenant's is not started and given
    // back; the site's is interrupted, as its pages tell it.
    end_now(db, "s1").await;
    assert!(matches!(
        claim(db, elsewhere("s3", Owner::Site { user_id: 7 }), 1)
            .await
            .unwrap(),
        Claimed::Queued(_)
    ));
    db.execute_unprepared(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id IN ('a2', 's3')",
    )
    .await
    .unwrap();
    interrupt_lapsed(db).await.unwrap();
    assert_eq!(
        as_it_stands(db, "a2").await,
        ("failed".to_owned(), Some(NOT_STARTED.to_owned()))
    );
    assert!(count_of(db, "ten_a", "a2").await.1, "given back");
    assert!(get(db, "s3").await.unwrap().unwrap().interrupted());
    schema.drop().await;
}

#[tokio::test]
async fn where_no_process_takes_jobs_up_as_many_are_accepted_as_the_pool_and_the_queues_bound() {
    let Some(schema) = schema("rig_jobs_bound_no_worker").await else {
        return;
    };
    let db = &schema.db;
    tenants(db, &["ten_a", "ten_b", "ten_c"], 5, 2).await;
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '0')",
    )
    .await
    .unwrap();
    let elsewhere = |id: &str, owner: &str| {
        let job = NewJob {
            run_here: false,
            ..owned(id, tenant(owner))
        };
        claim(db, job, 1)
    };
    // A pool of two and a bound of none, with no worker up: the pool's two
    // places are free for the first two, and the third has none.
    for (id, owner) in [("a1", "ten_a"), ("b1", "ten_b")] {
        assert!(
            matches!(elsewhere(id, owner).await.unwrap(), Claimed::Queued(_)),
            "{id}"
        );
    }
    assert!(matches!(
        elsewhere("c1", "ten_c").await,
        Err(ClaimError::QueueFull)
    ));
    // A bound of one: one more, and no further.
    db.execute_unprepared(
        "UPDATE configurations SET value = '1' WHERE key = 'rig_api_jobs_queued_max'",
    )
    .await
    .unwrap();
    assert!(matches!(
        elsewhere("c1", "ten_c").await.unwrap(),
        Claimed::Queued(_)
    ));
    assert!(matches!(
        elsewhere("a2", "ten_a").await,
        Err(ClaimError::QueueFull)
    ));
    // A worker takes two up: the pool is full, one waits, and the bound is
    // as many waiting as it says.
    for _ in 0..2 {
        assert!(pick_up(db, 1).await.unwrap().is_some());
    }
    assert!(pick_up(db, 1).await.unwrap().is_none(), "the pool is full");
    assert!(matches!(
        elsewhere("a2", "ten_a").await,
        Err(ClaimError::QueueFull)
    ));
    schema.drop().await;
}

#[tokio::test]
async fn the_sites_jobs_waiting_are_taken_up_one_by_one_within_the_share_of_the_process_taking_them()
 {
    let Some(schema) = schema("rig_jobs_site_share_pickup").await else {
        return;
    };
    let db = &schema.db;
    let elsewhere = |id: &str, subject: &str| NewJob {
        run_here: false,
        ..job(id, subject, None)
    };
    // Claimed by a process whose share of the site's places is two, for a
    // worker: both wait. A third is refused, the share being held by those
    // waiting too.
    for (id, subject) in [("s1", "m1"), ("s2", "m2")] {
        assert!(matches!(
            claim(db, elsewhere(id, subject), 2).await.unwrap(),
            Claimed::Queued(_)
        ));
    }
    assert!(matches!(
        claim(db, elsewhere("s3", "m3"), 2).await,
        Err(ClaimError::Busy)
    ));
    // The process taking them up reads a share of one: neither keeps the
    // other from it, and they run one after the other.
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "s1");
    assert!(pick_up(db, 1).await.unwrap().is_none(), "one runs");
    assert_eq!(as_it_stands(db, "s2").await.0, "queued");
    end_now(db, "s1").await;
    assert_eq!(pick_up(db, 1).await.unwrap().unwrap().id, "s2");
    schema.drop().await;
}

/// How many transactions wait for the claim lock now.
async fn waiting_for_the_claim_lock(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT COUNT(*)::BIGINT AS n FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
         AND ((classid::bigint << 32) | objid::bigint) \
           = hashtextextended($1 || ':' || current_schema(), 0)",
        [CLAIM_LOCK.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "n")
    .unwrap()
}

/// Waits until `n` transactions wait for the claim lock.
async fn until_waiting_for_the_claim_lock(db: &DatabaseConnection, n: i64) {
    for _ in 0..400 {
        if waiting_for_the_claim_lock(db).await >= n {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{n} did not come to wait for the claim lock");
}

#[tokio::test]
async fn told_to_stop_while_it_waits_for_the_claim_lock_a_process_claims_and_takes_up_nothing() {
    use sea_orm::TransactionTrait;
    use std::sync::{Arc, atomic::AtomicBool};
    let Some(schema) = schema("rig_jobs_stop_under_lock").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 2).await.unwrap();
    put_back(db, "a").await;
    // A take and a claim begin before the process is told to stop, and wait
    // for the claim lock, held elsewhere.
    let blocking = db.begin().await.unwrap();
    lock_claims(&blocking).await.unwrap();
    let stopping = Arc::new(AtomicBool::new(false));
    let taking = {
        let (db, stopping) = (db.clone(), stopping.clone());
        tokio::spawn(async move { pick_up_unless(&db, 2, &stopping).await.unwrap() })
    };
    let claiming = {
        let (db, stopping) = (db.clone(), stopping.clone());
        let mine = NewJob {
            runner: this_process().to_owned(),
            ..job("b", "m2", None)
        };
        tokio::spawn(async move { claim_unless(&db, mine, 2, &stopping).await })
    };
    until_waiting_for_the_claim_lock(db, 2).await;
    // Told to stop, then the lock is theirs: neither makes a job this
    // process's.
    stopping.store(true, std::sync::atomic::Ordering::Release);
    blocking.commit().await.unwrap();
    assert!(taking.await.unwrap().is_none(), "nothing taken up");
    assert!(matches!(claiming.await.unwrap(), Err(ClaimError::Stopping)));
    let a = get(db, "a").await.unwrap().unwrap();
    assert_eq!((a.state(), a.runner, a.attempts), (State::Queued, None, 1));
    assert!(get(db, "b").await.unwrap().is_none());
    schema.drop().await;
}

#[tokio::test]
async fn a_job_this_process_was_taking_up_as_it_stopped_is_let_go_with_the_rest() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("rig_jobs_release_under_lock").await else {
        return;
    };
    let db = &schema.db;
    claim(db, job("a", "m1", None), 1).await.unwrap();
    put_back(db, "a").await;
    // A take of this process's holds the claim lock and has not committed
    // when its jobs are let go.
    let taking = db.begin().await.unwrap();
    lock_claims(&taking).await.unwrap();
    taking
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE rig_jobs SET state = 'running', runner = $1, attempts = attempts + 1, \
             heartbeat_at = NOW() WHERE id = 'a'",
            [this_process().into()],
        ))
        .await
        .unwrap();
    let letting_go = {
        let db = db.clone();
        tokio::spawn(async move {
            release_once(&db, &std::sync::atomic::AtomicBool::new(false)).await;
        })
    };
    // The letting go waits for the lock, so it sees the take once that is
    // committed, and lets its job go too.
    until_waiting_for_the_claim_lock(db, 1).await;
    taking.commit().await.unwrap();
    letting_go.await.unwrap();
    let a = get(db, "a").await.unwrap().unwrap();
    assert_eq!((a.state(), a.runner, a.attempts), (State::Queued, None, 2));
    schema.drop().await;
}

#[tokio::test]
async fn a_process_stopping_lets_its_jobs_go_though_the_claim_lock_cannot_be_had() {
    use sea_orm::TransactionTrait;
    let Some(schema) = schema("rig_jobs_release_no_lock").await else {
        return;
    };
    let db = &schema.db;
    let mine = NewJob {
        runner: this_process().to_owned(),
        ..job("a", "m1", None)
    };
    claim(db, mine, 1).await.unwrap();
    // The claim lock is held elsewhere for longer than the letting go waits
    // for it: this process's jobs are let go without it.
    let blocking = db.begin().await.unwrap();
    lock_claims(&blocking).await.unwrap();
    release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    assert!(get(db, "a").await.unwrap().unwrap().interrupted());
    blocking.commit().await.unwrap();
    schema.drop().await;
}
