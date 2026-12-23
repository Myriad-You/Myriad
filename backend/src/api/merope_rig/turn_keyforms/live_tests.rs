//! A job run as the handlers run one, against a database: claimed, its
//! progress and steps written while it runs, ended in its record; cancelled
//! where it stands; asked for again by its key; gone with its process; its
//! drawings written to the ledger under its id.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::http::{HeaderMap, HeaderValue, StatusCode};
use sea_orm::ConnectionTrait;
use serde_json::json;

use super::super::{
    Asked, Beside, Made, Phase, Stage, Submission, TurnKeyformsRequest, archive::ArchiveMeta,
    claim, figure::plain, pickup, served, timed, together::JOB_TESTS, update,
};
use super::*;
use crate::{db::IsolatedSchema, services::rig_jobs};

const MASTER: &str = "/media/assets/m/portrait.png";

pub(in crate::api::merope_rig::turn_keyforms) async fn schema(
    prefix: &str,
) -> Option<IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared(&format!(
            "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
             INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
             VALUES ('site', 'Merope', NOW(), '{MASTER}')"
        ))
        .await
        .unwrap();
    Some(schema)
}

fn submission(key: Option<&str>, plain: bool) -> Submission {
    let payload: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": MASTER, "plain": plain })).unwrap();
    Submission {
        user_id: 7,
        idempotency_key: key.map(str::to_owned),
        outfit_id: None,
        source_master_asset_id: MASTER.into(),
        source_generation_fingerprint: None,
        asked: Asked::started(false, &payload, Beside::default()),
    }
}

pub(in crate::api::merope_rig::turn_keyforms) fn caller() -> String {
    rig_jobs::user_caller(7)
}

/// The archive meta `start` makes for the bust's master as it stands.
pub(in crate::api::merope_rig::turn_keyforms) async fn meta(
    db: &DatabaseConnection,
) -> ArchiveMeta {
    let master = super::super::super::master::current_master(db, super::super::slot_of(None))
        .await
        .unwrap()
        .expect("the bust's master");
    ArchiveMeta {
        id: super::super::archive::new_id(),
        created_at: crate::clock::now(),
        outfit_id: None,
        source_master_asset_id: master.asset_id,
        source_generation_fingerprint: master.generation_fingerprint,
        parent: None,
        master: String::new(),
        master_media_type: String::new(),
        generation_provider: "openai".into(),
        generation_model: "m".into(),
        prompts: Vec::new(),
        space: "owner/space".into(),
        redrawn: Vec::new(),
        bytes: 0,
        figure: None,
        body_motions: None,
        picture_size: None,
        canvas: None,
    }
}

fn targets() -> Targets {
    Targets {
        space: Some("owner/space".into()),
        image: Some("openai/m".into()),
    }
}

/// Dropped with the job's work: whether the work was let go.
struct Dropped(Arc<AtomicBool>);

impl Drop for Dropped {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[tokio::test]
async fn a_jobs_progress_steps_and_end_are_written_to_its_record() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_lifecycle").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, new) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    assert!(new);
    // The job goes on past its first step only once its record was read
    // while it ran, however slow the machine.
    let (go_on, told_to_go_on) = tokio::sync::oneshot::channel::<()>();
    let work = {
        let id = id.clone();
        async move {
            // A step whose call is tried once more, then the drawings, counted as they come.
            timed(&id, "whole", async {
                rig_jobs::note_backend_call(rig_jobs::Backend::Space);
                note_retry();
                rig_jobs::note_backend_call(rig_jobs::Backend::Space);
                tokio::time::sleep(Duration::from_millis(1200)).await;
                ApiResult::Ok(())
            })
            .await?;
            update(&id, |job| job.done = 1);
            told_to_go_on
                .await
                .expect("the test reads the record first");
            let calls = rig_jobs::backend_calls();
            rig_jobs::note_backend_call(rig_jobs::Backend::Image);
            super::super::took(&id, "head-drawings", Instant::now(), calls);
            ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    // While it runs, its record has its progress as last written (once a
    // second): waited for, as the job waits for this read.
    let waited_from = Instant::now();
    let row = loop {
        let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
        if row.progress["done"] == json!(1) {
            break row;
        }
        assert!(
            waited_from.elapsed() < Duration::from_secs(60),
            "its progress was not written while it ran"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(row.state(), rig_jobs::State::Running);
    assert_eq!(row.progress["stage"], json!("decomposing"));
    assert_eq!(row.progress["done"], json!(1));
    assert_eq!(row.kind, "plain");
    assert_eq!(row.input["asked"]["plain"], json!(true));
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("decomposing"));
    assert_eq!(status["phase"], json!("plain"));
    go_on.send(()).unwrap();
    running.await.unwrap();
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Succeeded);
    assert!(row.ended_at.is_some() && row.runner.is_none());
    // A plain split is not archived: its result is kept for serving apart.
    assert_eq!(
        row.result_ref,
        Some(super::super::results::result_ref(
            &super::super::results::name_of(&id, 1)
        )),
        "a plain split is not archived"
    );
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    let names: Vec<_> = steps.iter().map(|step| step.name.as_str()).collect();
    assert_eq!(names, ["whole", "head-drawings"]);
    assert_eq!(steps[0].state, rig_jobs::State::Succeeded);
    assert_eq!(steps[0].attempts, 2);
    assert_eq!(steps[0].backend, "hf_space");
    assert_eq!(steps[0].backend_target.as_deref(), Some("owner/space"));
    assert!(steps[0].wall_seconds.unwrap() >= 1.2);
    assert_eq!(steps[1].backend, "image_provider");
    assert_eq!(steps[1].backend_target.as_deref(), Some("openai/m"));
    // The page fetches the result through the same record.
    assert_eq!(
        pickup::status_for_its_page(&db, &caller(), &id)
            .await
            .unwrap()["stage"],
        json!("done")
    );
    let psd = pickup::fetched(&db, &caller(), &id, pickup::Part::Psd)
        .await
        .unwrap();
    assert_eq!(&psd[..], b"psd");
    // Its record, with its steps and what was spent under its ledger id.
    crate::services::ai_cost_ledger::record_ai_cost(
        &db,
        crate::services::ai_cost_ledger::AiCostLedgerEntry {
            subject_id: 7,
            owner_id: 7,
            tapp_id: None,
            task_id: &rig_jobs::ledger_task_id(&id),
            source: "merope",
            operation: "turn-reference",
            provider: "openai",
            model: "m",
            input_tokens: 10,
            output_tokens: 20,
            tokens_estimated: true,
            cost_micro_usd: None,
            status: "completed",
            error_code: None,
        },
    )
    .await;
    let record = served::record(&db, &caller(), &id).await.unwrap();
    assert_eq!(record["state"], json!("succeeded"));
    assert_eq!(record["kind"], json!("plain"));
    assert_eq!(record["steps"][0]["attempts"], json!(2));
    assert_eq!(record["steps"][1]["backend"], json!("image_provider"));
    assert_eq!(record["spend"]["completed"]["calls"], json!(1));
    assert_eq!(record["spend"]["completed"]["unpricedCalls"], json!(1));
    assert_eq!(record["spend"]["failed"]["calls"], json!(0));
    assert!(served::record(&db, "user:8", &id).await.is_err());
    schema.drop().await;
}

#[tokio::test]
async fn a_job_that_fails_keeps_its_error_as_the_page_reads_it() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_failed").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let work = async {
        ApiResult::<Made>::Err(super::super::see_through_error(
            crate::services::see_through::SeeThroughError::Timeout,
        ))
    };
    run_job(db.clone(), id.clone(), work, meta(&db).await).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    let detail = row.error_detail.clone().unwrap();
    assert_eq!(row.error_code.as_deref(), detail["code"].as_str());
    assert_eq!(row.error_message.as_deref(), detail["error"].as_str());
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("failed"));
    assert_eq!(status["error"], detail);
    schema.drop().await;
}

#[tokio::test]
async fn a_cancelled_job_stops_where_it_stands_and_ends_cancelled() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_cancel").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let work = {
        let id = id.clone();
        let guard = Dropped(dropped.clone());
        async move {
            let _guard = guard;
            // Waiting on a call that never answers.
            timed(
                &id,
                "head-drawings",
                std::future::pending::<ApiResult<()>>(),
            )
            .await?;
            ApiResult::<Made>::Ok(plain(Vec::new(), "image/png".into()))
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let status = served::cancel(&db, &caller(), &id).await.unwrap();
    assert_eq!(status["jobId"], json!(id));
    // Asked, not yet ended: a page polling it reads that cancel was asked.
    assert_eq!(status["cancelRequested"], json!(true));
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the job stops when cancelled")
        .unwrap();
    assert!(dropped.load(Ordering::Relaxed), "its work was let go");
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Cancelled);
    assert_eq!(
        rig_jobs::steps(&db, &id).await.unwrap()[0].state,
        rig_jobs::State::Cancelled
    );
    // A page reads it as failed, with the reason; cancelling it again changes nothing.
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("failed"));
    assert_eq!(status["error"]["code"], json!("turn_keyforms_cancelled"));
    let again = served::cancel(&db, &caller(), &id).await.unwrap();
    assert_eq!(again["error"]["code"], json!("turn_keyforms_cancelled"));
    // Another caller's job, or none, is not there to cancel.
    assert!(served::cancel(&db, "user:8", &id).await.is_err());
    assert!(served::cancel(&db, &caller(), "no-such-job").await.is_err());
    schema.drop().await;
}

#[tokio::test]
async fn a_cancel_asked_of_another_process_is_seen_at_its_next_write() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_cancel_elsewhere").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let work = {
        let id = id.clone();
        async move {
            loop {
                update(&id, |job| job.done = (job.done + 1) % 4);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Asked in the record only, as a process that does not run the job asks.
    rig_jobs::request_cancel(&db, &caller(), &id).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("seen at the next write")
        .unwrap();
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().state(),
        rig_jobs::State::Cancelled
    );
    schema.drop().await;
}

#[tokio::test]
async fn the_same_key_gives_the_same_job_and_another_request_under_it_is_refused() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_key").await else {
        return;
    };
    let db = schema.db.clone();
    let asked = submission(Some("k1"), false);
    assert_eq!(asked.given_before(&db, Phase::Bust).await.unwrap(), None);
    let (id, new) = claim(&db, &asked, Phase::Bust, Stage::Generating, 4, targets())
        .await
        .unwrap();
    assert!(new);
    super::super::end(
        &db,
        &this_run(&id),
        rig_jobs::Ending::Succeeded { result_ref: None },
    )
    .await;
    // Sent again after it ended: the same job, not a new one.
    assert_eq!(
        asked.given_before(&db, Phase::Bust).await.unwrap(),
        Some(id.clone())
    );
    let (again, new) = claim(&db, &asked, Phase::Bust, Stage::Generating, 4, targets())
        .await
        .unwrap();
    assert_eq!((again.as_str(), new), (id.as_str(), false));
    // The key with another request is refused, before and at the claim.
    let other = submission(Some("k1"), true);
    let refused = other.given_before(&db, Phase::Plain).await.unwrap_err();
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.1["code"], json!("idempotency_key_reused"));
    let refused = claim(&db, &other, Phase::Plain, Stage::Decomposing, 1, targets())
        .await
        .unwrap_err();
    assert_eq!(refused.1["code"], json!("idempotency_key_reused"));
    // A key whose job was cancelled asks anew: the same request is a new job.
    let cancelled = submission(Some("k2"), false);
    let (first, _) = claim(
        &db,
        &cancelled,
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    super::super::end(&db, &this_run(&first), rig_jobs::Ending::Cancelled).await;
    assert_eq!(
        cancelled.given_before(&db, Phase::Bust).await.unwrap(),
        None
    );
    let (second, new) = claim(
        &db,
        &cancelled,
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    assert!(new && second != first);
    super::super::end(&db, &this_run(&second), rig_jobs::Ending::Cancelled).await;
    // Without a key, a new submission is a new job.
    let (fresh, new) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    assert!(new && fresh != id);
    schema.drop().await;
}

#[test]
fn the_key_is_read_from_its_header() {
    let mut headers = HeaderMap::new();
    assert_eq!(super::super::idempotency_key(&headers).unwrap(), None);
    headers.insert("idempotency-key", HeaderValue::from_static(" k-1 "));
    assert_eq!(
        super::super::idempotency_key(&headers).unwrap().as_deref(),
        Some("k-1")
    );
    headers.insert("idempotency-key", HeaderValue::from_static(""));
    assert!(super::super::idempotency_key(&headers).is_err());
    let long = HeaderValue::from_str(&"k".repeat(256)).unwrap();
    headers.insert("idempotency-key", long);
    assert!(super::super::idempotency_key(&headers).is_err());
}

#[tokio::test]
async fn a_job_whose_process_went_away_reads_as_interrupted_and_holds_no_place() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_restart").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    // The process restarts: what it had of the job is gone, and its lease lapses.
    JOBS.lock().unwrap().clear();
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET heartbeat_at = NOW() - INTERVAL '1 hour' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    rig_jobs::interrupt_lapsed(&db).await.unwrap();
    // The page polling it reads it as interrupted, apart from a job that
    // never was; a page opened now picks up that end, to show it until the
    // user dismisses it; it is not cancelled or fetched.
    let polled = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap_err();
    assert_eq!(polled.0, StatusCode::NOT_FOUND);
    assert_eq!(polled.1["code"], json!("turn_keyforms_interrupted"));
    let unknown = pickup::status_for_its_page(&db, &caller(), "no-such-job")
        .await
        .unwrap_err();
    assert_eq!(
        (unknown.0, unknown.1["code"].clone()),
        (StatusCode::NOT_FOUND, json!("turn_keyforms_missing"))
    );
    let shown = pickup::to_pick_up(&db, &caller())
        .await
        .unwrap()
        .expect("its end, to be shown");
    assert_eq!(
        (shown["jobId"].clone(), shown["stage"].clone()),
        (json!(id), json!("failed"))
    );
    let cancelled = served::cancel(&db, &caller(), &id).await.unwrap_err();
    assert_eq!(cancelled.1["code"], json!("turn_keyforms_interrupted"));
    let fetched = pickup::fetched(&db, &caller(), &id, pickup::Part::Psd)
        .await
        .unwrap_err();
    assert_eq!(fetched.1["code"], json!("turn_keyforms_interrupted"));
    // Its record says why it ended.
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.error_code.as_deref(), Some(rig_jobs::INTERRUPTED));
    // Started again, it is a new job.
    let (again, new) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    assert!(new && again != id);
    schema.drop().await;
}

#[tokio::test]
async fn a_finished_job_survives_its_process_only_with_its_result_kept() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_restart_done").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    update(&id, |job| {
        job.stage = Stage::Done;
        job.psd = Some(axum::body::Bytes::from_static(b"psd"));
        job.keyforms = Some(axum::body::Bytes::from_static(b"null"));
    });
    super::super::end(
        &db,
        &this_run(&id),
        rig_jobs::Ending::Succeeded { result_ref: None },
    )
    .await;
    assert!(pickup::to_pick_up(&db, &caller()).await.unwrap().is_some());
    // The process restarts: a result kept nowhere else is gone with it, and
    // is not handed to a page that cannot fetch it.
    JOBS.lock().unwrap().clear();
    assert_eq!(pickup::to_pick_up(&db, &caller()).await.unwrap(), None);
    let fetched = pickup::fetched(&db, &caller(), &id, pickup::Part::Psd)
        .await
        .unwrap_err();
    assert_eq!(fetched.0, StatusCode::NOT_FOUND);
    // The page asking by its id reads it as no such job, and starts its own again.
    let polled = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap_err();
    assert_eq!(polled.0, StatusCode::NOT_FOUND);
    assert_eq!(polled.1["code"], json!("turn_keyforms_missing"));
    // Its record still says how it ended.
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().state(),
        rig_jobs::State::Succeeded
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_result_that_could_not_be_kept_is_handed_out_and_said_not_kept() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_not_kept").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let meta = meta(&db).await;
    // Where this job's archive would go is taken, as a full disk would refuse it.
    let taken = super::super::archive::site_root().join(&meta.id);
    std::fs::create_dir_all(taken.join("taken")).unwrap();
    let work = async {
        let mut made = plain(b"8BPS kept".to_vec(), "image/png".into());
        made.keep = true;
        ApiResult::<Made>::Ok(made)
    };
    run_job(db.clone(), id.clone(), work, meta).await;
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(
        (&status["stage"], &status["notKept"], &status["archiveId"]),
        (&json!("done"), &json!(true), &serde_json::Value::Null),
        "{status}"
    );
    let psd = pickup::fetched(&db, &caller(), &id, pickup::Part::Psd)
        .await
        .unwrap();
    assert_eq!(&psd[..], b"8BPS kept");
    std::fs::remove_dir_all(taken).unwrap();
    schema.drop().await;
}

/// The job's work for the tests of its keeping: counts on until `until`.
fn counting(id: &str, until: Duration) -> impl Future<Output = ApiResult<Made>> + use<> {
    let id = id.to_owned();
    async move {
        let began = Instant::now();
        while began.elapsed() < until {
            update(&id, |job| job.done = (job.done + 1) % 4);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
    }
}

/// The job taken for interrupted by another process's sweep, as after its
/// database was out of reach for longer than its lease.
async fn interrupted_elsewhere(db: &DatabaseConnection, id: &str) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET state = 'failed', error_code = '{}', runner = NULL, \
         ended_at = NOW() WHERE id = '{id}'",
        rig_jobs::INTERRUPTED
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn a_job_whose_lease_was_lost_takes_it_back_when_nothing_took_its_place() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_lost").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let running = tokio::spawn(run_job(
        db.clone(),
        id.clone(),
        counting(&id, Duration::from_millis(3000)),
        meta(&db).await,
    ));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    // This process's own sweep leaves it be; another's took it for interrupted.
    rig_jobs::interrupt_lapsed(&db).await.unwrap();
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().state(),
        rig_jobs::State::Running
    );
    interrupted_elsewhere(&db, &id).await;
    // Its keeper takes the lease back at its next write.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Running);
    assert_eq!(row.runner.as_deref(), Some(rig_jobs::this_process()));
    tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("it ends")
        .unwrap();
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Succeeded);
    assert_eq!(row.error_code, None);
    schema.drop().await;
}

#[tokio::test]
async fn a_job_whose_lease_was_lost_and_place_taken_stops() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_lost_taken").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let work = {
        let guard = Dropped(dropped.clone());
        let counting = counting(&id, Duration::from_secs(600));
        async move {
            let _guard = guard;
            counting.await
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    tokio::time::sleep(Duration::from_millis(300)).await;
    interrupted_elsewhere(&db, &id).await;
    // The page read it gone and started it again: that one holds the place.
    let again = rig_jobs::NewJob {
        id: "again".into(),
        kind: "bust".into(),
        owner: rig_jobs::Owner::Site { user_id: 7 },
        idempotency_key: None,
        request_digest: "d".into(),
        subject: Some(format!("|{MASTER}")),
        input: json!({}),
        pipeline_input: json!({}),
        progress: json!({}),
        ledger_task_id: rig_jobs::ledger_task_id("again"),
        runner: "proc-next".into(),
        requires: None,
        run_spec: None,
        deadline: std::time::Duration::from_secs(3 * 60 * 60),
    };
    assert_eq!(
        rig_jobs::claim(&db, again, 1).await.unwrap(),
        rig_jobs::Claimed::New("again".into())
    );
    // The first stops rather than run beside it; the place stays the new one's.
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("it stops")
        .unwrap();
    assert!(dropped.load(Ordering::Relaxed), "its work was let go");
    assert!(
        rig_jobs::get(&db, &id)
            .await
            .unwrap()
            .unwrap()
            .interrupted()
    );
    assert_eq!(
        rig_jobs::get(&db, "again").await.unwrap().unwrap().state(),
        rig_jobs::State::Running
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_whose_end_is_not_yet_written_is_not_done_to_a_page() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_end_pending").await else {
        return;
    };
    let db = schema.db.clone();
    // The first time the job's end is written, the database refuses it.
    db.execute_unprepared(
        "CREATE SEQUENCE end_tries; \
         CREATE FUNCTION refuse_first_end() RETURNS trigger AS $$ BEGIN \
           IF NEW.state <> 'running' AND nextval('end_tries') = 1 THEN \
             RAISE EXCEPTION 'end refused once'; \
           END IF; RETURN NEW; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER refuse_first_end BEFORE UPDATE ON rig_jobs \
           FOR EACH ROW EXECUTE FUNCTION refuse_first_end();",
    )
    .await
    .unwrap();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let running = tokio::spawn(run_job(
        db.clone(),
        id.clone(),
        counting(&id, Duration::from_millis(1100)),
        meta(&db).await,
    ));
    // Its work is done and its end waits to be tried again: the page reads it
    // at its last stage, not done, and has nothing to fetch yet.
    tokio::time::sleep(Duration::from_millis(1800)).await;
    assert!(with_job(&id, |job| job.stage == Stage::Done).unwrap());
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("decomposing"));
    let early = pickup::fetched(&db, &caller(), &id, pickup::Part::Psd)
        .await
        .unwrap_err();
    assert_eq!(early.1["code"], json!("turn_keyforms_not_ready"));
    running.await.unwrap();
    assert_eq!(
        pickup::status_for_its_page(&db, &caller(), &id)
            .await
            .unwrap()["stage"],
        json!("done")
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_past_its_deadline_fails_as_timed_out() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_deadline").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    run_job_within(
        db.clone(),
        this_run(&id),
        std::future::pending::<ApiResult<Made>>(),
        meta(&db).await,
        Duration::from_millis(500),
    )
    .await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.error_code.as_deref(), Some("turn_keyforms_timed_out"));
    // Its place is free.
    let (next, new) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    assert!(new && next != id);
    schema.drop().await;
}

#[tokio::test]
async fn a_page_reads_a_stopping_processs_job_running_until_the_process_lets_it_go() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_stopping").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    // Told to stop, the process still answers: its job reads running.
    let stopping = std::sync::atomic::AtomicBool::new(true);
    let refused = rig_jobs::claim_unless(
        &db,
        rig_jobs::NewJob {
            id: "late".into(),
            kind: "plain".into(),
            owner: rig_jobs::Owner::Site { user_id: 7 },
            idempotency_key: None,
            request_digest: "d".into(),
            subject: None,
            input: json!({}),
            pipeline_input: json!({}),
            progress: json!({}),
            ledger_task_id: rig_jobs::ledger_task_id("late"),
            runner: rig_jobs::this_process().into(),
            requires: None,
            run_spec: None,
            deadline: std::time::Duration::from_secs(3 * 60 * 60),
        },
        2,
        &stopping,
    )
    .await;
    assert!(matches!(refused, Err(rig_jobs::ClaimError::Stopping)));
    let status = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("generating"));
    // Once it no longer answers, it lets its job go: the next process reads it
    // interrupted.
    let released = std::sync::atomic::AtomicBool::new(false);
    rig_jobs::release_once(&db, &released).await;
    let polled = pickup::status_for_its_page(&db, &caller(), &id)
        .await
        .unwrap_err();
    assert_eq!(polled.0, StatusCode::NOT_FOUND);
    assert_eq!(polled.1["code"], json!("turn_keyforms_interrupted"));
    schema.drop().await;
}

#[tokio::test]
async fn a_step_that_cannot_be_written_does_not_hold_back_the_lease() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_step_fails").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    // A step the database refuses (its name is longer than the column).
    update(&id, |job| {
        let seq = job.step_began(&"x".repeat(80), Instant::now(), None);
        job.step_ended(seq, true);
    });
    let before = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    let running = tokio::spawn(run_job(
        db.clone(),
        id.clone(),
        counting(&id, Duration::from_millis(2500)),
        meta(&db).await,
    ));
    tokio::time::sleep(Duration::from_millis(1800)).await;
    // Meanwhile its progress and lease were written all the same.
    let during = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(during.state(), rig_jobs::State::Running);
    assert_ne!(during.progress, before.progress);
    running.await.unwrap();
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Succeeded);
    assert!(rig_jobs::steps(&db, &id).await.unwrap().is_empty());
    schema.drop().await;
}

#[tokio::test]
async fn a_jobs_end_refused_by_the_database_is_written_again() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_end_fails").await else {
        return;
    };
    let db = schema.db.clone();
    // The first time the job's end is written, the database refuses it.
    db.execute_unprepared(
        "CREATE SEQUENCE end_tries;          CREATE FUNCTION refuse_first_end() RETURNS trigger AS $$ BEGIN            IF NEW.state <> 'running' AND nextval('end_tries') = 1 THEN              RAISE EXCEPTION 'end refused once';            END IF; RETURN NEW; END $$ LANGUAGE plpgsql;          CREATE TRIGGER refuse_first_end BEFORE UPDATE ON rig_jobs            FOR EACH ROW EXECUTE FUNCTION refuse_first_end();",
    )
    .await
    .unwrap();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    super::super::end(
        &db,
        &this_run(&id),
        rig_jobs::Ending::Succeeded { result_ref: None },
    )
    .await;
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().state(),
        rig_jobs::State::Succeeded
    );
    let tries = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT last_value FROM end_tries",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "last_value")
        .unwrap();
    assert_eq!(tries, 2);
    schema.drop().await;
}

#[tokio::test]
async fn a_job_whose_account_is_deleted_while_it_runs_stops() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_account").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let dropped = Arc::new(AtomicBool::new(false));
    let work = {
        let guard = Dropped(dropped.clone());
        let counting = counting(&id, Duration::from_secs(600));
        async move {
            let _guard = guard;
            counting.await
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    tokio::time::sleep(Duration::from_millis(300)).await;
    db.execute_unprepared("DELETE FROM users WHERE id = 7")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("it stops")
        .unwrap();
    assert!(dropped.load(Ordering::Relaxed), "its work was let go");
    assert!(rig_jobs::get(&db, &id).await.unwrap().is_none());
    schema.drop().await;
}

#[tokio::test]
async fn a_paid_call_once_sent_is_seen_to_its_end_when_the_job_stops_waiting() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_detached").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let (began, sent) = tokio::sync::oneshot::channel();
    let (let_answer, may_answer) = tokio::sync::oneshot::channel::<()>();
    let (tell, answered) = tokio::sync::oneshot::channel();
    let call = async move {
        let _ = began.send(());
        // Answered only once nothing waits for it any more.
        let _ = may_answer.await;
        // Written to the ledger under the job and the call, as the drawing's hook does.
        let attribution = crate::services::ai_cost_ledger::current_ai_attribution();
        let _ = tell.send(attribution.map(|a| (a.task_id, a.call_id)));
        Ok::<(), ()>(())
    };
    let mut waiting = Box::pin(for_ledger(
        &db,
        &id,
        rig_jobs::Run::here(1),
        site_subject(7),
        async {
            detached(
                drawing_attribution().unwrap(),
                "turn-0",
                "openai/m",
                (10, 1000),
                Result::is_ok,
                call,
            )
            .await
        },
    ));
    // The job is cancelled while it waits, the call sent: it stops waiting.
    // Cancelled any sooner, the call would rightly not be sent at all, so the
    // test waits to be told it was. Looked at first, it is past the record and
    // waiting for the answer by the time it is let go.
    tokio::select! {
        biased;
        out = &mut waiting => panic!("it waits for the answer, not {out:?}"),
        begun = tokio::time::timeout(Duration::from_secs(10), sent) => {
            begun.expect("the call is sent").unwrap();
        }
    }
    drop(waiting);
    let_answer.send(()).unwrap();
    let (task, call_id) = tokio::time::timeout(Duration::from_secs(10), answered)
        .await
        .expect("the call went on")
        .unwrap()
        .unwrap();
    assert_eq!(task, rig_jobs::ledger_task_id(&id));
    // Recorded before it was sent, settled once it was answered.
    let mut calls = rig_jobs::calls(&db, &id).await.unwrap();
    for _ in 0..100 {
        if calls.iter().all(|call| call.state != "sent") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        calls = rig_jobs::calls(&db, &id).await.unwrap();
    }
    assert_eq!(calls.len(), 1);
    assert_eq!(Some(calls[0].id.clone()), call_id);
    assert_eq!(
        (
            calls[0].artefact.as_str(),
            calls[0].target.as_str(),
            calls[0].state.as_str()
        ),
        ("turn-0", "openai/m", "answered")
    );
    // The site's record of the job shows it, and what is unsettled apart.
    let record = served::record(&db, &caller(), &id).await.unwrap();
    assert_eq!(record["calls"][0]["id"], json!(calls[0].id));
    assert_eq!(record["calls"][0]["artefact"], json!("turn-0"));
    assert_eq!(record["calls"][0]["state"], json!("answered"));
    assert_eq!(record["calls"][0]["attempt"], json!(calls[0].attempt));
    assert_eq!(record["spend"]["unsettled"]["calls"], json!(0));
    schema.drop().await;
}

#[tokio::test]
async fn a_paid_call_that_panics_is_unsettled_with_its_estimate_unless_its_answer_is_in() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_call_panics").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    // One call panics before any answer; the other after its answer was written.
    let send = |answered_first: bool| {
        let (db, id) = (db.clone(), id.clone());
        let (ledger_db, ledger_id) = (db.clone(), id.clone());
        let call = async move {
            if answered_first {
                let calls = rig_jobs::calls(&db, &id).await.unwrap();
                let call_id = calls.last().unwrap().id.clone();
                db.execute_unprepared(&format!(
                    "INSERT INTO ai_cost_ledger (subject_id, owner_id, task_id, source, operation, \
                     provider, model, input_tokens, output_tokens, tokens_estimated, status, call_id) \
                     VALUES (7, 7, 'answered', 'merope', 'turn-reference', 'openai', 'm', 10, 20, \
                     FALSE, 'completed', '{call_id}')"
                ))
                .await
                .unwrap();
            }
            panic!("the provider's client panicked");
            #[allow(unreachable_code)]
            Ok::<(), ()>(())
        };
        async move {
            for_ledger(
                &ledger_db,
                &ledger_id,
                rig_jobs::Run::here(1),
                site_subject(7),
                async {
                    detached(
                        drawing_attribution().unwrap(),
                        "turn-0",
                        "openai/m",
                        (1000, 2000),
                        Result::is_ok,
                        call,
                    )
                    .await
                },
            )
            .await
        }
    };
    let out = send(false).await;
    assert!(matches!(out, Ok(None)), "the call's result is lost with it");
    assert!(matches!(send(true).await, Ok(None)));
    let calls = rig_jobs::calls(&db, &id).await.unwrap();
    let states: Vec<_> = calls.iter().map(|call| call.state.as_str()).collect();
    assert_eq!(
        states,
        ["unsettled", "answered"],
        "never left sent behind a task that is gone"
    );
    let rows = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT call_id, status, tokens_estimated, input_tokens FROM ai_cost_ledger ORDER BY id",
        ))
        .await
        .unwrap();
    let ledger: Vec<(String, String, bool, i32)> = rows
        .iter()
        .map(|row| {
            (
                row.try_get("", "call_id").unwrap(),
                row.try_get("", "status").unwrap(),
                row.try_get("", "tokens_estimated").unwrap(),
                row.try_get("", "input_tokens").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        ledger,
        [
            (calls[0].id.clone(), "unsettled".to_owned(), true, 1000),
            (calls[1].id.clone(), "completed".to_owned(), false, 10),
        ],
        "the lost call's estimate, and the answered one's row alone"
    );
    schema.drop().await;
}

/// No database: what is read of the ledger scope alone.
fn no_db() -> sea_orm::DatabaseConnection {
    sea_orm::DatabaseConnection::default()
}

fn site_subject(user_id: i32) -> rig_jobs::LedgerSubject {
    rig_jobs::LedgerSubject {
        subject_id: user_id,
        tenant_id: None,
    }
}

#[tokio::test]
async fn a_jobs_drawings_are_written_to_the_ledger_under_its_id_and_its_owner() {
    // Outside a job's scope a turned drawing is not sent: it would be paid for under no one.
    assert!(drawing_attribution().is_err());
    let inside = for_ledger(
        &no_db(),
        "job-1",
        rig_jobs::Run::here(1),
        site_subject(7),
        async { drawing_attribution() },
    )
    .await
    .unwrap();
    assert_eq!(inside.task_id, rig_jobs::ledger_task_id("job-1"));
    assert_eq!(
        (
            inside.subject_id,
            inside.source.as_str(),
            inside.operation.as_str()
        ),
        (7, "merope", "turn-reference")
    );
    assert_eq!(inside.tenant_id, None);
    // A tenant's job has its drawings under the job, the account keeping the
    // tenant and the tenant.
    let tenant = rig_jobs::LedgerSubject {
        subject_id: 8,
        tenant_id: Some("ten_ledger".into()),
    };
    let theirs = for_ledger(&no_db(), "job-2", rig_jobs::Run::here(1), tenant, async {
        drawing_attribution()
    })
    .await
    .unwrap();
    assert_eq!(
        (
            theirs.task_id.as_str(),
            theirs.subject_id,
            theirs.tenant_id.as_deref()
        ),
        ("rig-job:job-2", 8, Some("ten_ledger"))
    );
    // Steps run side by side within the job see the same id.
    let (a, b) = for_ledger(
        &no_db(),
        "job-1",
        rig_jobs::Run::here(1),
        site_subject(7),
        async {
            tokio::join!(async { drawing_attribution().unwrap().task_id }, async {
                tokio::task::yield_now().await;
                drawing_attribution().unwrap().task_id
            })
        },
    )
    .await;
    assert_eq!((a.as_str(), b.as_str()), ("rig-job:job-1", "rig-job:job-1"));
}

#[test]
fn one_job_runs_at_a_time_unless_configured() {
    assert_eq!(at_once_from(None), 1);
    assert_eq!(at_once_from(Some(" 3 ")), 3);
    assert_eq!(at_once_from(Some("0")), 1);
    assert_eq!(at_once_from(Some("many")), 1);
}

#[tokio::test]
async fn a_job_whose_work_panics_ends_failed_and_frees_its_place() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_panic").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    fn a_bug() -> ApiResult<Made> {
        panic!("a bug in the pipeline")
    }
    let work = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        a_bug()
    };
    run_job(db.clone(), id.clone(), work, meta(&db).await).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.error_code.as_deref(), Some("turn_keyforms_crashed"));
    let (next, new) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    assert!(new && next != id);
    schema.drop().await;
}

#[tokio::test]
async fn a_job_let_go_before_its_end_was_written_is_written_failed() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_unwound").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    // As when its run unwinds while it ends: the hold goes, the record ends failed.
    drop(Holding::new(db.clone(), &this_run(&id)));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.error_code.as_deref(), Some("turn_keyforms_crashed"));
    // A hold let go when its job ended writes nothing more.
    let (other, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    Holding::new(db.clone(), &this_run(&other)).end_reached();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        rig_jobs::get(&db, &other).await.unwrap().unwrap().state(),
        rig_jobs::State::Running
    );
    schema.drop().await;
}

/// What `tracing` writes while it is in place, as text (`Captured::text`).
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[tokio::test]
async fn a_job_let_go_as_interrupted_as_the_process_stops_ends_so_with_no_error() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_stopped_quietly").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let holding = Holding::new(db.clone(), &this_run(&id));
    let log = Captured::default();
    let writer = log.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish(),
    );
    // The process stops: its jobs are let go, then its runs dropped.
    rig_jobs::release_once(&db, &std::sync::atomic::AtomicBool::new(false)).await;
    drop(holding);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert!(row.interrupted(), "its end stays interrupted, not crashed");
    // A job its record can run again from is put back as the process stops.
    let (again, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{}}'::jsonb WHERE id = '{again}'"
    ))
    .await
    .unwrap();
    let holding = Holding::new(db.clone(), &this_run(&again));
    rig_jobs::release_once(&db, &std::sync::atomic::AtomicBool::new(false)).await;
    drop(holding);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let row = rig_jobs::get(&db, &again).await.unwrap().unwrap();
    assert_eq!(
        (row.state(), row.runner),
        (rig_jobs::State::Queued, None),
        "put back, it waits to be run again"
    );
    let text = log.text();
    assert!(!text.contains("ERROR"), "nothing went wrong: {text}");
    assert_eq!(
        text.matches("let go from it").count(),
        2,
        "both said so: {text}"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_whose_work_is_over_is_not_taken_back_by_a_stale_tick() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_stale_tick").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    interrupted_elsewhere(&db, &id).await;
    // The tick read the job still working; its work ended before the lease was found lost.
    super::super::update_quietly(&id, |job| job.ending = true);
    let mut written = super::super::keeper::Written::default();
    let keep = super::super::keeper::renew(&db, &this_run(&id), &mut written, 1, None, false).await;
    assert_eq!(keep, super::super::keeper::Keep::Go);
    assert!(
        rig_jobs::get(&db, &id)
            .await
            .unwrap()
            .unwrap()
            .interrupted()
    );
    schema.drop().await;
}

#[tokio::test]
async fn an_end_the_database_refuses_for_good_is_written_as_a_bare_failure() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_end_refused").await else {
        return;
    };
    let db = schema.db.clone();
    // Every end but a bare failure is refused, for what it says.
    db.execute_unprepared(
        "CREATE FUNCTION refuse_ends() RETURNS trigger AS $$ BEGIN \
           IF NEW.state <> 'running' \
             AND NEW.error_code IS DISTINCT FROM 'turn_keyforms_end_unwritable' THEN \
             RAISE EXCEPTION 'refused' USING ERRCODE = '22023'; \
           END IF; RETURN NEW; END $$ LANGUAGE plpgsql; \
         CREATE TRIGGER refuse_ends BEFORE UPDATE ON rig_jobs \
           FOR EACH ROW EXECUTE FUNCTION refuse_ends();",
    )
    .await
    .unwrap();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    tokio::time::timeout(
        Duration::from_secs(20),
        super::super::end(
            &db,
            &this_run(&id),
            rig_jobs::Ending::Succeeded { result_ref: None },
        ),
    )
    .await
    .expect("it gives up on the refused end");
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(
        row.error_code.as_deref(),
        Some("turn_keyforms_end_unwritable")
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_start_under_a_key_let_go_is_not_refused_for_another_request() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_start_key").await else {
        return;
    };
    let db = schema.db.clone();
    let start = |key: &'static str, plain: bool| {
        let db = db.clone();
        async move {
            let mut headers = HeaderMap::new();
            headers.insert("idempotency-key", HeaderValue::from_static(key));
            let payload: TurnKeyformsRequest =
                serde_json::from_value(json!({ "sourceMasterAssetId": MASTER, "plain": plain }))
                    .unwrap();
            let here = crate::services::rig_site::RigSite::alone(&db, Default::default());
            super::super::start_as(db, 7, None, payload, Beside::default(), &headers, here).await
        }
    };
    // A key whose job runs gives it to the same request and refuses another.
    let (running, _) = claim(
        &db,
        &submission(Some("held"), false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let again = start("held", false).await.unwrap();
    assert_eq!(again.0["jobId"], json!(running));
    let refused = start("held", true).await.unwrap_err();
    assert_eq!(refused.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused.1["code"], json!("idempotency_key_reused"));
    // Its job cancelled, the key is let go: another request under it goes on
    // past the key (here as far as the image provider, which a test leaves unset).
    super::super::end(&db, &this_run(&running), rig_jobs::Ending::Cancelled).await;
    let went_on = start("held", true).await.unwrap_err();
    assert_ne!(went_on.1["code"], json!("idempotency_key_reused"));
    schema.drop().await;
}

/// Keepers held between reading a job's steps while one runs and writing
/// them, by job: each told it is held, then let go (`between_reading_and_writing`).
static HELD_BETWEEN: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, (Arc<Notify>, Arc<Notify>)>>,
> = std::sync::LazyLock::new(Default::default);

/// A keeper's write of job `id`'s steps `rows`, held here once when a test
/// asked so and a step in them is running.
pub(in crate::api::merope_rig::turn_keyforms) async fn between_reading_and_writing(
    id: &str,
    rows: &[rig_jobs::StepRow],
) {
    if !rows.iter().any(|row| row.state == rig_jobs::State::Running) {
        return;
    }
    let held = HELD_BETWEEN.lock().unwrap().remove(id);
    if let Some((held, go)) = held {
        held.notify_one();
        go.notified().await;
    }
}

#[tokio::test]
async fn a_keepers_older_reading_of_a_step_never_lands_after_the_end_wrote_it() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_step_order").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let (held, go, step_done) = (
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
        Arc::new(Notify::new()),
    );
    HELD_BETWEEN
        .lock()
        .unwrap()
        .insert(id.clone(), (held.clone(), go.clone()));
    let work = {
        let (id, step_done) = (id.clone(), step_done.clone());
        async move {
            // A step from the cache: it asks nothing, and ends when told.
            timed(&id, "decomposition", async {
                step_done.notified().await;
                ApiResult::Ok(())
            })
            .await?;
            ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    // The keeper has read the step running, and is held before it writes it.
    tokio::time::timeout(Duration::from_secs(10), held.notified())
        .await
        .expect("the keeper read the running step");
    // Meanwhile the step ends and the job ends, its end writing its steps.
    step_done.notify_one();
    tokio::time::sleep(Duration::from_millis(800)).await;
    // The keeper's older reading goes out last.
    go.notify_one();
    running.await.unwrap();
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    assert_eq!(
        (steps[0].state, steps[0].backend.as_str()),
        (rig_jobs::State::Succeeded, "none"),
        "{steps:?}"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_step_written_while_it_ran_is_recorded_as_asking_none_when_it_asked_nothing() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_step_rewritten").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let work = {
        let id = id.clone();
        async move {
            // Long enough for its record to be written while it runs (as the
            // Space's step), then ended having asked nothing.
            timed(&id, "decomposition", async {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                ApiResult::Ok(())
            })
            .await?;
            ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    assert_eq!(
        steps
            .iter()
            .map(|step| step.backend.as_str())
            .collect::<Vec<_>>(),
        ["hf_space"],
        "written while it ran"
    );
    running.await.unwrap();
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    assert_eq!(
        (
            steps[0].backend.as_str(),
            steps[0].backend_target.as_deref(),
            steps[0].attempts
        ),
        ("none", None, 0),
        "{steps:?}"
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_step_that_asked_its_backend_nothing_is_recorded_as_asking_none() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_step_backend").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let steps = rig_jobs::counting_backend_calls(async {
        let step = |name: &'static str, call: Option<rig_jobs::Backend>| {
            let before = rig_jobs::backend_calls();
            let mut seq = 0;
            update(&id, |job| {
                seq = job.step_began(name, Instant::now(), before)
            });
            if let Some(backend) = call {
                rig_jobs::note_backend_call(backend);
            }
            update(&id, |job| job.step_ended(seq, true));
            seq
        };
        // From the cache: no call. Decomposed on the Space. Drawn, while the
        // Space was asked for something else meanwhile: no drawing asked.
        let cached = step("decomposition", None);
        let asked = step("decomposition", Some(rig_jobs::Backend::Space));
        let elsewhere = step("head-drawings", Some(rig_jobs::Backend::Space));
        let drawn = step("head-drawings", Some(rig_jobs::Backend::Image));
        with_job(&id, |job| {
            [cached, asked, elsewhere, drawn].map(|seq| {
                let row = &job.steps[seq].row;
                (
                    row.backend.clone(),
                    row.backend_target.clone(),
                    row.attempts,
                )
            })
        })
        .unwrap()
    })
    .await;
    assert_eq!(
        steps,
        [
            ("none".to_owned(), None, 0),
            ("hf_space".to_owned(), Some("owner/space".to_owned()), 1),
            ("none".to_owned(), None, 0),
            ("image_provider".to_owned(), Some("openai/m".to_owned()), 1),
        ]
    );
    update(&id, |job| job.stage = Stage::Done);
    super::super::end(&db, &this_run(&id), rig_jobs::Ending::Cancelled).await;
    schema.drop().await;
}

/// The run this process has of job `id` now, as a run starting takes it
/// (`ThisRun::of`); for a job it does not track, its first run here.
pub(in crate::api::merope_rig::turn_keyforms) fn this_run(id: &str) -> ThisRun {
    ThisRun::of(id).unwrap_or_else(|| ThisRun {
        id: id.to_owned(),
        run: rig_jobs::Run::here(1),
        owner: rig_jobs::Owner::Site { user_id: 7 },
        holds: super::super::Holds::PersonaMaster,
        cancel: cancel_notifier(),
        ending: Default::default(),
        lost: Default::default(),
        pinned: None,
        site: None,
    })
}

/// `work` run in `this` run's scope, as all of a run is (`run_job_within`).
pub(in crate::api::merope_rig::turn_keyforms) async fn as_run<T>(
    this: &ThisRun,
    work: impl Future<Output = T>,
) -> T {
    in_scope(this.clone(), work).await
}

/// Runs of a picture's job held as they start, by the picture's name: each
/// told it is held, then held for good (its future is only ever dropped),
/// as a run whose process stopped answering (`held_at_start`).
static HELD_AT_START: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Arc<Notify>>>,
> = std::sync::LazyLock::new(Default::default);

/// The next run of a job of picture `name` held as it starts; told on what
/// is returned once it is.
pub(in crate::api::merope_rig::turn_keyforms) fn hold_next_run_of(name: &str) -> Arc<Notify> {
    let held = Arc::new(Notify::new());
    HELD_AT_START
        .lock()
        .unwrap()
        .insert(name.to_owned(), held.clone());
    held
}

/// A run of a job of picture `name` as it starts: held for good when a test
/// asked so (`hold_next_run_of`), once.
pub(in crate::api::merope_rig::turn_keyforms) async fn held_at_start(name: &str) {
    let held = HELD_AT_START.lock().unwrap().remove(name);
    if let Some(held) = held {
        held.notify_one();
        std::future::pending::<()>().await;
    }
}

/// The process running job `id` gone, as the record has it then: another
/// runner's, its lease long lapsed, a step it was at left running. This
/// process lets its own run of it go, as a process that stopped would; then
/// a sweep lets the job go (put back, its back-off waited out, or failed).
pub(in crate::api::merope_rig::turn_keyforms) async fn its_process_gone(
    db: &DatabaseConnection,
    id: &str,
) {
    its_process_went_away(db, id).await;
    swept_elsewhere(db, id).await;
}

/// `its_process_gone`, its run having begun no step: its record has nothing
/// of any run of it.
pub(in crate::api::merope_rig::turn_keyforms) async fn its_process_gone_with_nothing_run(
    db: &DatabaseConnection,
    id: &str,
) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET runner = 'proc-gone', heartbeat_at = NOW() - INTERVAL '1 hour' \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let_go_here(id).await;
    swept_elsewhere(db, id).await;
}

/// Another process's sweep lets job `id` go (put back, or failed), and its
/// back-off is waited out.
async fn swept_elsewhere(db: &DatabaseConnection, id: &str) {
    rig_jobs::interrupt_lapsed(db).await.unwrap();
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET not_before = NOW() - INTERVAL '1 second' \
         WHERE id = '{id}' AND not_before IS NOT NULL"
    ))
    .await
    .unwrap();
}

/// This process's run of job `id` let go: its keeper finds no entry, stops
/// the run, and lets the job go.
async fn let_go_here(id: &str) {
    JOBS.lock().unwrap().remove(id);
    for _ in 0..100 {
        if !rig_jobs::held_here(id) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("this process's run of the job was not let go");
}

/// `its_process_gone`, with no sweep yet.
pub(in crate::api::merope_rig::turn_keyforms) async fn its_process_went_away(
    db: &DatabaseConnection,
    id: &str,
) {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET runner = 'proc-gone', heartbeat_at = NOW() - INTERVAL '1 hour' \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let gone = rig_jobs::Run {
        runner: "proc-gone".into(),
        epoch: 1,
    };
    let step = rig_jobs::StepRow {
        seq: 0,
        name: "decomposition".into(),
        state: rig_jobs::State::Running,
        attempts: 1,
        backend: "hf_space".into(),
        backend_target: None,
        started_at: crate::clock::now(),
        ended_at: None,
        wall_seconds: None,
        gpu_seconds: None,
    };
    rig_jobs::save_steps(db, id, &gone, std::slice::from_ref(&step))
        .await
        .unwrap();
    let_go_here(id).await;
}

#[tokio::test]
async fn a_paid_call_an_earlier_run_made_is_not_made_again_past_its_resends() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_resends").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // A drawing sent by the job's run at attempt `epoch`, as that run has it.
    let draw = |epoch: i32, artefact: &'static str| {
        let (db, id, sent) = (db.clone(), id.clone(), sent.clone());
        async move {
            let call = {
                let sent = sent.clone();
                async move {
                    sent.fetch_add(1, Ordering::SeqCst);
                    Ok::<(), ()>(())
                }
            };
            for_ledger(
                &db,
                &id,
                rig_jobs::Run::here(epoch),
                site_subject(7),
                async {
                    detached(
                        drawing_attribution().unwrap(),
                        artefact,
                        "openai/m",
                        (1, 1),
                        Result::is_ok,
                        call,
                    )
                    .await
                    .map(|_| ())
                    .map_err(|(_, body)| body["code"].as_str().unwrap_or_default().to_owned())
                },
            )
            .await
        }
    };
    // The first run: one drawing answered, one sent and lost with its run.
    assert_eq!(draw(1, "turn-0").await, Ok(()));
    assert_eq!(draw(1, "turn-1").await, Ok(()));
    let lose = |artefact: &str| {
        let db = db.clone();
        let sql = format!(
            "UPDATE rig_job_calls SET state = 'unsettled' WHERE job_id = '{id}' AND artefact = '{artefact}'"
        );
        async move { db.execute_unprepared(&sql).await.unwrap() }
    };
    lose("turn-1").await;
    // Its process went away; the job is run again as its next attempt.
    let again = |epoch: i32| {
        let (db, id) = (db.clone(), id.clone());
        async move {
            db.execute_unprepared(&format!(
                "UPDATE rig_jobs SET state = 'queued', runner = NULL WHERE id = '{id}'"
            ))
            .await
            .unwrap();
            let taken = rig_jobs::pick_up(&db, 1).await.unwrap().unwrap();
            assert_eq!(taken.attempts, epoch);
        }
    };
    again(2).await;
    // The answered one is never sent again; the lost one is sent once more.
    assert_eq!(
        draw(2, "turn-0").await,
        Err("rig_call_resend_refused".to_owned())
    );
    assert_eq!(draw(2, "turn-1").await, Ok(()));
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    // Lost again, it has had its one resend.
    lose("turn-1").await;
    again(3).await;
    assert_eq!(
        draw(3, "turn-1").await,
        Err("rig_call_resend_refused".to_owned())
    );
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    // A run fenced out sends nothing either.
    assert_eq!(
        draw(2, "turn-2").await,
        Err("turn_keyforms_superseded".to_owned())
    );
    assert_eq!(sent.load(Ordering::SeqCst), 3);
    update(&id, |job| job.stage = Stage::Done);
    schema.drop().await;
}

/// Job `id` taken up again by this process as its second attempt, as
/// `launch::resume` takes one: its record this process's run of attempt 2,
/// tracked as that run. The run.
async fn taken_up_again(db: &DatabaseConnection, id: &str) -> ThisRun {
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET state = 'running', attempts = 2, runner = '{}', \
         heartbeat_at = NOW() WHERE id = '{id}'",
        rig_jobs::this_process()
    ))
    .await
    .unwrap();
    let mut job = super::super::Job::new(
        id.to_owned(),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
        rig_jobs::Owner::Site { user_id: 7 },
        super::super::Holds::PersonaMaster,
    );
    job.epoch = 2;
    track(job);
    this_run(id)
}

/// The record's state and error code as they stand, read with no sweep first.
async fn state_unswept(db: &DatabaseConnection, id: &str) -> (String, Option<String>) {
    let row = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            format!("SELECT state, error_code FROM rig_jobs WHERE id = '{id}'"),
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "state").unwrap(),
        row.try_get("", "error_code").unwrap(),
    )
}

/// The record's lease and progress as they stand, to tell they did not move.
async fn lease_and_progress(db: &DatabaseConnection, id: &str) -> (String, String) {
    let row = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            format!("SELECT heartbeat_at::text AS at, progress::text AS p FROM rig_jobs WHERE id = '{id}'"),
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "at").unwrap(),
        row.try_get("", "p").unwrap(),
    )
}

#[tokio::test]
async fn a_run_whose_job_another_run_here_took_has_its_beat_steps_call_and_end_refused() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_two_runs_here").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let (held, go) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    HELD_BETWEEN
        .lock()
        .unwrap()
        .insert(id.clone(), (held.clone(), go.clone()));
    let (call_now, called) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let sent = Arc::new(AtomicBool::new(false));
    let answer = Arc::new(std::sync::Mutex::new(None::<String>));
    let work = {
        let (id, call_now, called, sent, answer) = (
            id.clone(),
            call_now.clone(),
            called.clone(),
            sent.clone(),
            answer.clone(),
        );
        async move {
            // A step of its own, its paid drawing sent when told.
            timed(&id, "head-drawings", async {
                call_now.notified().await;
                let call = async move {
                    sent.store(true, Ordering::SeqCst);
                    Ok::<(), ()>(())
                };
                let drawn = detached(
                    drawing_attribution().unwrap(),
                    "turn-0",
                    "openai/m",
                    (1, 1),
                    Result::is_ok,
                    call,
                )
                .await;
                *answer.lock().unwrap() = drawn
                    .as_ref()
                    .err()
                    .and_then(|(_, body)| body["code"].as_str().map(str::to_owned));
                called.notify_one();
                drawn.map(|_| ())
            })
            .await?;
            ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
        }
    };
    let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
    // Its keeper has read the step running, and is held before it writes it.
    tokio::time::timeout(Duration::from_secs(10), held.notified())
        .await
        .expect("the keeper read the running step");
    // The job is taken up again here, by a new run of this process.
    let new = taken_up_again(&db, &id).await;
    let before = lease_and_progress(&db, &id).await;
    // The old run's drawing, then its keeper's older reading, go out.
    call_now.notify_one();
    tokio::time::timeout(Duration::from_secs(10), called.notified())
        .await
        .expect("the old run tried its drawing");
    go.notify_one();
    tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("the old run ends")
        .unwrap();
    // Its call was refused and never sent, nor recorded.
    assert_eq!(
        answer.lock().unwrap().as_deref(),
        Some("turn_keyforms_superseded")
    );
    assert!(!sent.load(Ordering::SeqCst));
    assert!(rig_jobs::calls(&db, &id).await.unwrap().is_empty());
    // Its step landed nowhere, its beat moved nothing, its end wrote nothing.
    assert!(rig_jobs::steps(&db, &id).await.unwrap().is_empty());
    assert_eq!(lease_and_progress(&db, &id).await, before);
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(
        (row.state(), row.attempts, row.runner.as_deref()),
        (rig_jobs::State::Running, 2, Some(rig_jobs::this_process()))
    );
    // The new run's own is as it was.
    let theirs = with_job(&id, |job| {
        (job.epoch, job.stage, job.error.clone(), job.steps.len())
    });
    assert_eq!(theirs, Some((2, Stage::Generating, None, 0)));
    assert_eq!(new.run.epoch, 2);
    JOBS.lock().unwrap().remove(&id);
    schema.drop().await;
}

/// Directories a test made, removed when it ends, however it ends.
struct Cleaned(Vec<std::path::PathBuf>);

impl Drop for Cleaned {
    fn drop(&mut self) {
        for dir in &self.0 {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Two runs of one plain job, this process's first and another process's
/// second that took it from it, each finishing with its own result, the
/// second first when `second_first`; kept in the archive when `keep`.
async fn two_runs_finish(second_first: bool, keep: bool) {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_two_finish").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let first = this_run(&id);
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET attempts = 2, runner = 'proc-b' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let second = ThisRun {
        run: rig_jobs::Run {
            runner: "proc-b".into(),
            epoch: 2,
        },
        ..first.clone()
    };
    let site = rig_jobs::Storage::site();
    let (first_meta, second_meta) = (meta(&db).await, meta(&db).await);
    let dirs = |run: &ThisRun, meta: &ArchiveMeta| {
        if keep {
            super::super::archive::site_root().join(&meta.id)
        } else {
            let name = super::super::results::name_of(&id, run.run.epoch);
            let (baked, _) = super::super::results::paths(&site, &name).unwrap();
            baked.parent().unwrap().to_owned()
        }
    };
    let (first_dir, second_dir) = (dirs(&first, &first_meta), dirs(&second, &second_meta));
    let _cleaned = Cleaned(vec![first_dir.clone(), second_dir.clone()]);
    let made = |psd: &[u8]| {
        let mut made = plain(psd.to_vec(), "image/png".into());
        made.keep = keep;
        ApiResult::<Made>::Ok(made)
    };
    let finish_first = as_run(
        &first,
        super::super::finish(&db, &first, made(b"8BPS first"), first_meta),
    );
    let finish_second = as_run(
        &second,
        super::super::finish(&db, &second, made(b"8BPS second"), second_meta.clone()),
    );
    if second_first {
        finish_second.await;
        finish_first.await;
    } else {
        finish_first.await;
        finish_second.await;
    }
    // The record is the second run's, and names its result.
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Succeeded);
    let named = if keep {
        super::super::archive::result_ref(&second_meta.id)
    } else {
        super::super::results::result_ref(&super::super::results::name_of(&id, 2))
    };
    assert_eq!(row.result_ref.as_deref(), Some(named.as_str()));
    let baked = second_dir.join("baked.psd");
    assert_eq!(std::fs::read(&baked).unwrap(), b"8BPS second");
    // What the first run wrote is gone, and nothing of it is left half written.
    assert!(!first_dir.exists(), "{}", first_dir.display());
    let parent = first_dir.parent().unwrap();
    let name = first_dir.file_name().unwrap().to_string_lossy();
    assert!(!parent.join(format!(".{name}.partial")).exists());
    JOBS.lock().unwrap().remove(&id);
    schema.drop().await;
}

#[tokio::test]
async fn of_two_runs_finishing_the_later_attempt_keeps_its_result_whichever_ends_first() {
    two_runs_finish(false, false).await;
    two_runs_finish(true, false).await;
}

#[tokio::test]
async fn of_two_runs_finishing_the_later_attempt_keeps_its_archive_whichever_ends_first() {
    two_runs_finish(false, true).await;
    two_runs_finish(true, true).await;
}

#[tokio::test]
async fn a_run_taken_up_again_that_runs_out_of_time_fails_as_interrupted() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_resumed_late").await else {
        return;
    };
    let db = schema.db.clone();
    let claimed = || {
        let db = db.clone();
        async move {
            claim(
                &db,
                &submission(None, false),
                Phase::Bust,
                Stage::Generating,
                4,
                targets(),
            )
            .await
            .unwrap()
            .0
        }
    };
    let interrupted = |id: String| {
        let db = db.clone();
        async move {
            let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
            assert_eq!(row.state(), rig_jobs::State::Failed);
            assert_eq!(row.error_code.as_deref(), Some(rig_jobs::INTERRUPTED));
            assert!(rig_jobs::platform_failure(
                row.error_code.as_deref(),
                row.error_detail.as_ref()
            ));
        }
    };
    // What its interruption left it of its time runs out while it works.
    let id = claimed().await;
    let again = taken_up_again(&db, &id).await;
    run_job_within(
        db.clone(),
        again,
        std::future::pending::<ApiResult<Made>>(),
        meta(&db).await,
        Duration::from_millis(300),
    )
    .await;
    interrupted(id.clone()).await;
    // Its time ran out between its taking up and its run: its work never starts.
    let id = claimed().await;
    let again = taken_up_again(&db, &id).await;
    let started = Arc::new(AtomicBool::new(false));
    let work = {
        let started = started.clone();
        async move {
            started.store(true, Ordering::SeqCst);
            std::future::pending::<ApiResult<Made>>().await
        }
    };
    run_job_within(db.clone(), again, work, meta(&db).await, Duration::ZERO).await;
    interrupted(id.clone()).await;
    assert!(!started.load(Ordering::SeqCst));
    schema.drop().await;
}

#[tokio::test]
async fn a_run_writing_its_end_keeps_its_lease_and_its_entry_whatever_is_claimed_here_since() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_ending_kept").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let this = this_run(&id);
    // Its work is over (its entry ended) and its end is being written.
    let holding = Holding::new(db.clone(), &this);
    this.ending.store(true, Ordering::Release);
    update(&id, |job| job.stage = Stage::Done);
    // Another job claimed here meanwhile does not let its entry go.
    track(super::super::Job::new(
        "other-job".into(),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
        rig_jobs::Owner::Site { user_id: 7 },
        super::super::Holds::AsMade,
    ));
    assert!(with_job(&id, |_| ()).is_some());
    // Nor, with its entry gone all the same, does its keeper stop renewing.
    JOBS.lock().unwrap().remove(&id);
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET heartbeat_at = NOW() - INTERVAL '1 hour' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let (done, watching) = tokio::sync::watch::channel(false);
    let keeper = tokio::spawn(super::super::keeper::keep(
        db.clone(),
        this.clone(),
        watching,
    ));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let renewed = lease_and_progress(&db, &id).await.0;
    let stale = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            format!(
                "SELECT heartbeat_at < NOW() - INTERVAL '1 minute' AS stale FROM rig_jobs WHERE id = '{id}'"
            ),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<bool>("", "stale")
        .unwrap();
    assert!(!stale, "renewed: {renewed}");
    let _ = done.send(true);
    keeper.await.unwrap();
    holding.end_reached();
    JOBS.lock().unwrap().remove("other-job");
    schema.drop().await;
}

#[tokio::test]
async fn a_run_that_lost_its_job_for_good_is_aborted_and_lets_it_go_writing_nothing() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_lost_for_good").await else {
        return;
    };
    let db = schema.db.clone();
    // A run started, its keeper held in its first write of a step when
    // `hung` (as one whose database call never returns).
    let started = |submission: Submission, hung: bool| {
        let db = db.clone();
        async move {
            let (id, _) = claim(
                &db,
                &submission,
                Phase::Plain,
                Stage::Decomposing,
                1,
                targets(),
            )
            .await
            .unwrap();
            if hung {
                HELD_BETWEEN.lock().unwrap().insert(
                    id.clone(),
                    (Arc::new(Notify::new()), Arc::new(Notify::new())),
                );
            }
            let sent = Arc::new(AtomicBool::new(false));
            let work = {
                let (sent, id) = (sent.clone(), id.clone());
                async move {
                    // A run that never gets anywhere, at a step that never ends.
                    let _ = timed(&id, "decomposition", async {
                        std::future::pending::<()>().await;
                        ApiResult::Ok(())
                    })
                    .await;
                    sent.store(true, Ordering::SeqCst);
                    ApiResult::<Made>::Ok(plain(b"psd".to_vec(), "image/png".into()))
                }
            };
            let running = tokio::spawn(run_job(db.clone(), id.clone(), work, meta(&db).await));
            for _ in 0..100 {
                if rig_jobs::held_here(&id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            (id, running, sent)
        }
    };
    // A run still renewing a job that is its own is left be.
    let (id, running, sent) = started(submission(None, true), false).await;
    assert_eq!(super::super::lost::abort_lost_runs(&db).await, 0);
    assert!(rig_jobs::held_here(&id));
    // Another attempt runs the job now: the old run is aborted at once.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET attempts = 2, runner = 'proc-b' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let before = lease_and_progress(&db, &id).await;
    assert_eq!(super::super::lost::abort_lost_runs(&db).await, 1);
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the run is aborted")
        .unwrap();
    assert!(!rig_jobs::held_here(&id), "its hold is let go");
    assert!(!sent.load(Ordering::SeqCst));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(
        (row.state(), row.attempts, row.runner.as_deref()),
        (rig_jobs::State::Running, 2, Some("proc-b")),
        "it wrote nothing"
    );
    assert_eq!(lease_and_progress(&db, &id).await, before);
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET state = 'cancelled', ended_at = NOW() WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    // Its own still and its keeper coming back from its writes, but its lease
    // unrenewed far past a lease (the database was out of reach, and its
    // keeper has not reached it again yet): renewed here, not aborted.
    let (id, running, _) = started(submission(Some("outage"), true), false).await;
    let stale = |id: String| {
        let db = db.clone();
        async move {
            db.execute_unprepared(&format!(
                "UPDATE rig_jobs SET heartbeat_at = NOW() - INTERVAL '1 hour' WHERE id = '{id}'"
            ))
            .await
            .unwrap();
        }
    };
    tokio::time::sleep(Duration::from_millis(1200)).await;
    stale(id.clone()).await;
    assert_eq!(super::super::lost::abort_lost_runs(&db).await, 0);
    assert_eq!(
        rig_jobs::run_lost(&db, &id, &rig_jobs::Run::here(1), Duration::from_secs(60))
            .await
            .unwrap(),
        rig_jobs::RunLost::No,
        "renewed"
    );
    tell_cancel(&id);
    tokio::time::timeout(Duration::from_secs(10), running)
        .await
        .expect("it ends cancelled")
        .unwrap();
    // Its own still, its lease unrenewed far past a lease, and its keeper
    // hung that long: aborted, and the job is left for the sweep, not failed.
    let (id, running, _) = started(submission(Some("second"), true), true).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let this = super::super::lost::under_way(&id, 1).expect("under way");
    this.lost.keeper_hung();
    stale(id.clone()).await;
    assert_eq!(super::super::lost::abort_lost_runs(&db).await, 1);
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .expect("the run is aborted")
        .unwrap();
    assert!(!rig_jobs::held_here(&id));
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Read as it stands, with no sweep: `rig_jobs::get` sweeps first when
    // the last sweep was long enough ago, and the job, let go with its lease
    // long lapsed, is one a sweep rightly takes as interrupted.
    let (state, code) = state_unswept(&db, &id).await;
    assert_eq!(
        (state.as_str(), code),
        ("running", None),
        "not failed by its holding"
    );
    // Let go, this process's own sweep takes it as interrupted.
    rig_jobs::interrupt_lapsed(&db).await.unwrap();
    assert!(
        rig_jobs::get(&db, &id)
            .await
            .unwrap()
            .unwrap()
            .interrupted()
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_run_whose_task_is_dropped_is_under_way_no_more() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_under_way_dropped").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, true),
        Phase::Plain,
        Stage::Decomposing,
        1,
        targets(),
    )
    .await
    .unwrap();
    let running = tokio::spawn(run_job(
        db.clone(),
        id.clone(),
        std::future::pending::<ApiResult<Made>>(),
        meta(&db).await,
    ));
    let key = (id.clone(), 1);
    for _ in 0..100 {
        if super::super::lost::under_way(&key.0, key.1).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(super::super::lost::under_way(&key.0, key.1).is_some());
    // Its task goes, as one that unwinds outside its work would.
    running.abort();
    let _ = running.await;
    assert!(!super::super::lost::under_way(&key.0, key.1).is_some());
    assert!(!rig_jobs::held_here(&id));
    JOBS.lock().unwrap().remove(&id);
    schema.drop().await;
}

/// Paid calls' tasks held at a point (`recording`: before they are recorded;
/// `sending`: recorded, before they are handed on), by point and artefact,
/// then let go (`HeldCall`).
static HELD_CALLS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<(String, String), (Arc<Notify>, Arc<Notify>)>>,
> = std::sync::LazyLock::new(Default::default);

/// Paid calls' tasks that ended, by artefact (`HeldCall`).
static CALLS_ENDED: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Arc<Notify>>>,
> = std::sync::LazyLock::new(Default::default);

/// A paid call's task for `artefact` at `point`: held there once when a test asked so.
pub(in crate::api::merope_rig::turn_keyforms) async fn held_at(point: &str, artefact: &str) {
    let held = HELD_CALLS
        .lock()
        .unwrap()
        .remove(&(point.to_owned(), artefact.to_owned()));
    if let Some((held, go)) = held {
        held.notify_one();
        go.notified().await;
    }
}

/// A paid call's task for `artefact` ended, told to a test that waits on it.
pub(in crate::api::merope_rig::turn_keyforms) fn call_task_ended(artefact: &str) {
    if let Some(ended) = CALLS_ENDED.lock().unwrap().remove(artefact) {
        ended.notify_one();
    }
}

/// A paid call's task for an artefact held at a point, and its end told,
/// until this is dropped, however the test ends: nothing of it is left to
/// hold another test's call.
struct HeldCall {
    point: String,
    artefact: String,
    held: Arc<Notify>,
    go: Arc<Notify>,
    ended: Arc<Notify>,
}

impl HeldCall {
    fn at(point: &str, artefact: &str) -> Self {
        let held = Self {
            point: point.to_owned(),
            artefact: artefact.to_owned(),
            held: Arc::new(Notify::new()),
            go: Arc::new(Notify::new()),
            ended: Arc::new(Notify::new()),
        };
        HELD_CALLS.lock().unwrap().insert(
            (held.point.clone(), held.artefact.clone()),
            (held.held.clone(), held.go.clone()),
        );
        CALLS_ENDED
            .lock()
            .unwrap()
            .insert(held.artefact.clone(), held.ended.clone());
        held
    }
}

impl Drop for HeldCall {
    fn drop(&mut self) {
        HELD_CALLS
            .lock()
            .unwrap()
            .remove(&(self.point.clone(), self.artefact.clone()));
        CALLS_ENDED.lock().unwrap().remove(&self.artefact);
    }
}

/// What becomes of a run held at a point of its paid call.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    /// It goes on.
    Goes,
    /// It is dropped there.
    Dropped,
    /// It is dropped there, and a sweep takes its call for lost before it
    /// is let go.
    DroppedAndSwept,
}

#[tokio::test]
async fn a_paid_call_whose_run_is_dropped_before_it_is_handed_on_is_never_sent_nor_left_recorded() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_live_call_dropped").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &submission(None, false),
        Phase::Bust,
        Stage::Generating,
        4,
        targets(),
    )
    .await
    .unwrap();
    let sent: Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    // Artefacts of this test's own: its holds are by artefact, process-wide.
    let artefact = |n: u8| format!("turn-{id}-{n}");
    // A run sending `artefact`, held at `point`, then as `then` says.
    let run_held = |point: &'static str, artefact: String, then: Then| {
        let (db, id, sent) = (db.clone(), id.clone(), sent.clone());
        async move {
            let hold = HeldCall::at(point, &artefact);
            let run = tokio::spawn({
                let (artefact, db) = (artefact.clone(), db.clone());
                async move {
                    let call = {
                        let (sent, artefact) = (sent.clone(), artefact.clone());
                        async move {
                            sent.lock().unwrap().push(artefact);
                            Ok::<(), ()>(())
                        }
                    };
                    for_ledger(&db, &id, rig_jobs::Run::here(1), site_subject(7), async {
                        detached(
                            drawing_attribution().unwrap(),
                            &artefact,
                            "openai/m",
                            (1, 1),
                            Result::is_ok,
                            call,
                        )
                        .await
                        .map(|_| ())
                    })
                    .await
                }
            });
            tokio::time::timeout(Duration::from_secs(10), hold.held.notified())
                .await
                .expect("held at its point");
            if then == Then::Goes {
                hold.go.notify_one();
                run.await.unwrap().unwrap();
            } else {
                run.abort();
                let _ = run.await;
                if then == Then::DroppedAndSwept {
                    // This process lets go as it stops: its calls still out
                    // are taken for lost, their estimates written.
                    rig_jobs::release_once(&db, &std::sync::atomic::AtomicBool::new(false)).await;
                }
                hold.go.notify_one();
            }
            tokio::time::timeout(Duration::from_secs(10), hold.ended.notified())
                .await
                .expect("its task ended");
        }
    };
    let recorded = || {
        let (db, id) = (db.clone(), id.clone());
        async move {
            rig_jobs::calls(&db, &id)
                .await
                .unwrap()
                .into_iter()
                .map(|call| (call.artefact, call.state))
                .collect::<Vec<_>>()
        }
    };
    let ledger_rows = || {
        let (db, task) = (db.clone(), rig_jobs::ledger_task_id(&id));
        async move {
            db.query_one_raw(sea_orm::Statement::from_string(
                sea_orm::DbBackend::Postgres,
                format!(
                    "SELECT COUNT(*)::BIGINT AS n FROM ai_cost_ledger WHERE task_id = '{task}'"
                ),
            ))
            .await
            .unwrap()
            .unwrap()
            .try_get::<i64>("", "n")
            .unwrap()
        }
    };
    // Dropped before it is recorded: nothing is recorded, nothing sent.
    run_held("recording", artefact(0), Then::Dropped).await;
    // Dropped once recorded, before it is handed on: its record is withdrawn.
    run_held("sending", artefact(1), Then::Dropped).await;
    // So too when a sweep took it for lost meanwhile, with its estimate.
    run_held("sending", artefact(2), Then::DroppedAndSwept).await;
    assert!(recorded().await.is_empty(), "{:?}", recorded().await);
    assert_eq!(
        ledger_rows().await,
        0,
        "no estimate is left for a call never made"
    );
    assert!(sent.lock().unwrap().is_empty());
    // Not dropped: recorded, sent and answered.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET state = 'running', runner = '{}', ended_at = NULL, \
         error_code = NULL WHERE id = '{id}'",
        rig_jobs::this_process()
    ))
    .await
    .unwrap();
    run_held("sending", artefact(3), Then::Goes).await;
    assert_eq!(recorded().await, vec![(artefact(3), "answered".to_owned())]);
    assert_eq!(*sent.lock().unwrap(), vec![artefact(3)]);
    update(&id, |job| job.stage = Stage::Done);
    schema.drop().await;
}
