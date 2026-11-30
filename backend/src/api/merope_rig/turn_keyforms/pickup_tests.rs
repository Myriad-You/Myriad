//! 页面接上任务：做完没取走的结果等页面来取、只交一次；失败只报一次；状态带出任务当初的选择。

use std::sync::Arc;

use axum::{extract::Query, http::Uri};
use serde_json::{Value, json};

use super::super::live::tests::this_run;
use super::super::{
    Phase, Stage, Submission, TurnKeyformsRequest, claim, end,
    live::{
        self,
        tests::{caller, schema},
    },
    together::JOB_TESTS,
    update,
};
use super::{Asked, Beside, Part, dismiss, fetched, status_for_its_page, to_pick_up};
use crate::services::rig_jobs::Ending;

const MASTER: &str = "/media/assets/m/portrait.png";

/// What a request says its page puts on the result, as the handlers read its query.
fn beside(query: &str) -> Beside {
    let uri: Uri = format!("/see-through/turn-keyforms{query}")
        .parse()
        .expect("a request's path");
    Query::<Beside>::try_from_uri(&uri)
        .expect("a readable query")
        .0
}

/// What a job started with `request` (its body, its query) says it was asked for.
fn started(standing: bool, request: Value, query: &str) -> Value {
    let payload: TurnKeyformsRequest = serde_json::from_value(request).expect("a start request");
    serde_json::to_value(Asked::started(standing, &payload, beside(query))).expect("asked as JSON")
}

#[test]
fn a_started_job_says_what_it_was_asked_for() {
    // A bust keyed, its page putting expressions on it and no gesture arms.
    assert_eq!(
        started(
            false,
            json!({ "sourceMasterAssetId": MASTER }),
            "?expressions=true&arms=false"
        ),
        json!({
            "head": true, "body": false, "plain": false, "fromArchive": null,
            "expressions": true, "arms": false
        })
    );
    // A bust split once: no keys, though the request's `head` is left at its default.
    assert_eq!(
        started(
            false,
            json!({ "sourceMasterAssetId": MASTER, "plain": true }),
            "?expressions=true"
        ),
        json!({
            "head": false, "body": false, "plain": true, "fromArchive": null,
            "expressions": true, "arms": null
        })
    );
    // A figure keyed by its head alone, by its body alone, and by both (the request's default).
    assert_eq!(
        started(
            true,
            json!({ "sourceMasterAssetId": MASTER, "head": true, "body": false }),
            "?arms=true"
        ),
        json!({
            "head": true, "body": false, "plain": false, "fromArchive": null,
            "expressions": null, "arms": true
        })
    );
    assert_eq!(
        started(
            true,
            json!({ "sourceMasterAssetId": MASTER, "head": false, "body": true }),
            ""
        ),
        json!({
            "head": false, "body": true, "plain": false, "fromArchive": null,
            "expressions": null, "arms": null
        })
    );
    assert_eq!(
        started(true, json!({ "sourceMasterAssetId": MASTER }), ""),
        json!({
            "head": true, "body": true, "plain": false, "fromArchive": null,
            "expressions": null, "arms": null
        })
    );
}

#[test]
fn a_kept_job_used_again_says_which_and_how() {
    let refit = Asked::kept("kept-1", true, beside("?expressions=false&arms=true"));
    assert_eq!(
        serde_json::to_value(refit).unwrap(),
        json!({
            "head": false, "body": false, "plain": false,
            "fromArchive": { "id": "kept-1", "refit": true },
            "expressions": false, "arms": true
        })
    );
    // Loaded as it was, by a page that says nothing of what it puts on it.
    assert_eq!(
        serde_json::to_value(Asked::kept("kept-1", false, beside(""))).unwrap(),
        json!({
            "head": false, "body": false, "plain": false,
            "fromArchive": { "id": "kept-1", "refit": false },
            "expressions": null, "arms": null
        })
    );
}

/// A job of the bust's master claimed as `start` claims one, asked as `asked`.
async fn claimed(db: &sea_orm::DatabaseConnection, outfit: Option<&str>, asked: Asked) -> String {
    let submission = Submission {
        user_id: 7,
        idempotency_key: None,
        outfit_id: outfit.map(str::to_owned),
        source_master_asset_id: MASTER.into(),
        source_generation_fingerprint: None,
        asked,
    };
    let phase = if outfit.is_some() {
        Phase::Figure
    } else {
        Phase::Bust
    };
    let (id, new) = claim(
        db,
        &submission,
        phase,
        Stage::Generating,
        4,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(new);
    id
}

/// A job's end as `finish` leaves it: its files with the job, its record ended.
async fn done(db: &sea_orm::DatabaseConnection, id: &str, psd: &[u8], keys: &[u8]) {
    let (psd, keys) = (psd.to_vec(), keys.to_vec());
    update(id, |job| {
        job.stage = Stage::Done;
        job.psd = Some(Arc::new(psd));
        job.keyforms = Some(Arc::new(keys));
    });
    end(db, &this_run(id), Ending::Succeeded { result_ref: None }).await;
}

#[tokio::test]
async fn a_status_carries_what_its_job_was_asked() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("pickup_asked").await else {
        return;
    };
    let db = &schema.db;
    let payload: TurnKeyformsRequest = serde_json::from_value(
        json!({ "sourceMasterAssetId": MASTER, "head": false, "body": true }),
    )
    .unwrap();
    let asked = Asked::started(true, &payload, beside("?arms=true"));
    let id = claimed(db, Some("pickup-asked"), asked).await;
    let asked = json!({
        "head": false, "body": true, "plain": false, "fromArchive": null,
        "expressions": null, "arms": true
    });
    // The same to a page opened now and to the one polling the job by its id.
    let waiting = to_pick_up(db, &caller())
        .await
        .unwrap()
        .expect("a running job");
    assert_eq!(waiting["asked"], asked);
    assert_eq!(waiting["outfitId"], json!("pickup-asked"));
    assert_eq!(waiting["phase"], json!("figure"));
    assert_eq!(
        status_for_its_page(db, &caller(), &id).await.unwrap()["asked"],
        asked
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_result_no_page_fetched_waits_for_one_and_is_handed_out_once() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("pickup_result").await else {
        return;
    };
    let db = &schema.db;
    let id = claimed(db, None, Asked::default()).await;
    assert_eq!(
        to_pick_up(db, &caller())
            .await
            .unwrap()
            .expect("a running job")["stage"],
        json!("generating")
    );
    // Nothing to fetch yet, and nothing counted as fetched.
    assert!(fetched(db, &caller(), &id, Part::Psd).await.is_err());
    done(db, &id, b"psd", b"null").await;
    // Done with no page there: it waits, however often a page asks what there is. The
    // page takes it by the portrait and set it shows.
    for _ in 0..2 {
        let waiting = to_pick_up(db, &caller())
            .await
            .unwrap()
            .expect("a result no page fetched");
        assert_eq!(waiting["jobId"], json!(id));
        assert_eq!(waiting["stage"], json!("done"));
        assert_eq!(waiting["sourceMasterAssetId"], json!(MASTER));
        assert_eq!(waiting["outfitId"], Value::Null);
    }
    // Its status read by id is not its result fetched.
    assert_eq!(
        status_for_its_page(db, &caller(), &id).await.unwrap()["stage"],
        json!("done")
    );
    assert!(to_pick_up(db, &caller()).await.unwrap().is_some());
    // One of its two files is not the result either: a page that got only one comes back for it.
    let psd = fetched(db, &caller(), &id, Part::Psd).await.unwrap();
    assert_eq!(psd.as_slice(), b"psd");
    assert!(to_pick_up(db, &caller()).await.unwrap().is_some());
    let keys = fetched(db, &caller(), &id, Part::Keys).await.unwrap();
    assert_eq!(keys.as_slice(), b"null");
    assert!(
        to_pick_up(db, &caller()).await.unwrap().is_none(),
        "fetched: not handed to a reloaded page again"
    );
    // The page that has its id still reads it; another caller does not.
    assert!(fetched(db, &caller(), &id, Part::Psd).await.is_ok());
    assert!(fetched(db, "user:8", &id, Part::Psd).await.is_err());
    assert_eq!(
        status_for_its_page(db, &caller(), &id).await.unwrap()["stage"],
        json!("done")
    );
    schema.drop().await;
}

#[tokio::test]
async fn an_end_without_a_result_is_shown_until_it_is_dismissed() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("pickup_failed").await else {
        return;
    };
    let db = &schema.db;
    let id = claimed(db, Some("pickup-failed"), Asked::default()).await;
    let error = json!({ "error": "timed out", "code": "see_through_timeout" });
    end(
        db,
        &this_run(&id),
        Ending::Failed {
            code: Some("see_through_timeout".into()),
            message: Some("timed out".into()),
            detail: error,
        },
    )
    .await;
    // Pages of any portrait ask what there is to pick up; the page whose job
    // it is reads it by id: neither sets it aside, however often.
    for _ in 0..2 {
        let waiting = to_pick_up(db, &caller())
            .await
            .unwrap()
            .expect("a failure the user has not dismissed");
        assert_eq!(waiting["stage"], json!("failed"));
        assert_eq!(waiting["error"]["code"], json!("see_through_timeout"));
        assert_eq!(waiting["sourceMasterAssetId"], json!(MASTER));
        assert_eq!(waiting["outfitId"], json!("pickup-failed"));
        let read = status_for_its_page(db, &caller(), &id).await.unwrap();
        assert_eq!(read["error"]["code"], json!("see_through_timeout"));
    }
    // Another caller dismisses nothing of it; another job's id is no job.
    assert!(dismiss(db, "user:8", &id).await.is_err());
    assert!(dismiss(db, &caller(), "another-job").await.is_err());
    assert!(to_pick_up(db, &caller()).await.unwrap().is_some());
    // Dismissed by the user: no page opened later shows it.
    dismiss(db, &caller(), &id).await.unwrap();
    assert!(to_pick_up(db, &caller()).await.unwrap().is_none());
    assert_eq!(
        status_for_its_page(db, &caller(), &id).await.unwrap()["stage"],
        json!("failed")
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_interrupted_while_no_page_was_there_is_shown_until_dismissed_or_another_starts() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("pickup_interrupted").await else {
        return;
    };
    let db = &schema.db;
    let id = claimed(db, None, Asked::default()).await;
    // Its process went away: the next one lets it go as interrupted.
    crate::services::rig_jobs::release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    let waiting = to_pick_up(db, &caller())
        .await
        .unwrap()
        .expect("the interrupted job, for a page opened now");
    assert_eq!(waiting["jobId"], json!(id));
    assert_eq!(waiting["stage"], json!("failed"));
    assert_eq!(
        waiting["error"]["code"],
        json!(crate::services::rig_jobs::INTERRUPTED)
    );
    // Read by its id it says interrupted, and stays to be shown.
    let polled = status_for_its_page(db, &caller(), &id).await.unwrap_err();
    assert_eq!(polled.1["code"], json!("turn_keyforms_interrupted"));
    assert!(to_pick_up(db, &caller()).await.unwrap().is_some());
    dismiss(db, &caller(), &id).await.unwrap();
    assert!(to_pick_up(db, &caller()).await.unwrap().is_none());
    // Another interrupted, then another started: the new one is what a page picks up.
    let lost = claimed(db, Some("pickup-again"), Asked::default()).await;
    crate::services::rig_jobs::release_once(db, &std::sync::atomic::AtomicBool::new(false)).await;
    assert_eq!(
        to_pick_up(db, &caller()).await.unwrap().unwrap()["jobId"],
        json!(lost)
    );
    let next = claimed(db, None, Asked::default()).await;
    assert_eq!(
        to_pick_up(db, &caller()).await.unwrap().unwrap()["jobId"],
        json!(next)
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_result_waiting_for_a_page_does_not_hold_the_slot() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("pickup_slot").await else {
        return;
    };
    let db = &schema.db;
    let id = claimed(db, None, Asked::default()).await;
    done(db, &id, b"", b"").await;
    assert!(to_pick_up(db, &caller()).await.unwrap().is_some());
    let next = claimed(db, Some("pickup-next"), Asked::default()).await;
    assert_ne!(next, id);
    // A page opened now picks up the job claimed last.
    assert_eq!(
        to_pick_up(db, &caller())
            .await
            .unwrap()
            .expect("the new job")["jobId"],
        json!(next)
    );
    assert!(
        fetched(db, &caller(), &id, Part::Psd).await.is_err(),
        "the process let the earlier result go"
    );
    assert!(live::with_job(&id, |_| ()).is_none());
    schema.drop().await;
}

/// The site's settings for a job as a test has them, put in the process's
/// settings for the site's handlers while it runs; what they were is put
/// back however the test ends.
/// What a test of the site's jobs leaves in the site's storage and media,
/// taken away when the test ends, however it ends: its job's results (each
/// run's own, nothing else of the site's), its master's cache, its master
/// as site media.
struct SiteLeftovers {
    cache: super::super::TurnCache,
    master_url: String,
    job: Option<String>,
}

impl Drop for SiteLeftovers {
    fn drop(&mut self) {
        let site = crate::services::rig_jobs::Storage::site();
        for epoch in 1..=crate::services::rig_jobs::RESUMES + 1 {
            if let Some((baked, _)) = self.job.as_deref().and_then(|id| {
                super::super::results::paths(&site, &super::super::results::name_of(id, epoch))
            }) && let Some(dir) = baked.parent()
            {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
        self.cache.remove();
        super::super::input::tests::out_of_site_media(&self.master_url);
    }
}

struct SiteSettings {
    before: Option<crate::config::DynamicConfig>,
}

impl SiteSettings {
    async fn set(config: crate::config::DynamicConfig) -> Self {
        let mut settings = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
        let before = std::mem::replace(&mut *settings, config);
        Self {
            before: Some(before),
        }
    }

    async fn put_back(mut self) {
        if let Some(before) = self.before.take() {
            *crate::GLOBAL_DYNAMIC_CONFIG.write().await = before;
        }
    }
}

impl Drop for SiteSettings {
    fn drop(&mut self) {
        if let Some(before) = self.before.take()
            && let Ok(mut settings) = crate::GLOBAL_DYNAMIC_CONFIG.try_write()
        {
            *settings = before;
        }
    }
}

/// Her on, an image provider that is never asked (a plain split draws
/// nothing) and a Space token of the right shape that is never sent (the
/// split is in the cache).
fn site_config() -> crate::config::DynamicConfig {
    crate::config::DynamicConfig {
        merope_enabled: true,
        pro_enabled: true,
        ai_image_source: "rig-test-images".into(),
        ai_image_model: "test-image-model".into(),
        ai_vendor_sources: vec![crate::config::AiVendorSource {
            slug: "rig-test-images".into(),
            kind: "openai".into(),
            display_name: "Test images".into(),
            enabled: true,
            credential_mode: "own".into(),
            api_key: Some("provider-test-key".into()),
            base_url: "http://127.0.0.1:9".into(),
            ..crate::config::AiVendorSource::default()
        }],
        see_through_hf_token: Some("hf_testtokentesttokentesttoken".into()),
        ..crate::config::DynamicConfig::default()
    }
}

fn owner_claims() -> crate::middleware::auth::Claims {
    crate::middleware::auth::Claims {
        sub: "7".into(),
        username: "owner".into(),
        is_admin: true,
        is_owner: true,
        exp: i64::MAX,
        iat: 0,
        tv: 0,
        subject: crate::middleware::auth::AuthSubject::from_test_sub("7"),
    }
}

#[tokio::test]
async fn a_sites_finished_split_is_served_from_its_record_after_a_restart() {
    use axum::{
        Extension, Json,
        extract::{Path, State},
        http::{HeaderMap, StatusCode},
    };
    use sea_orm::ConnectionTrait;

    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "rig_pickup_restart").await;
    let db = schema.db.clone();
    // Her master, a picture of the site's media as the test hands it in.
    let mut master = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(64, 80, |x, y| {
        image::Rgba([x as u8, y as u8, rand::random(), 255])
    }))
    .write_to(
        &mut std::io::Cursor::new(&mut master),
        image::ImageFormat::Png,
    )
    .unwrap();
    let super::super::PictureRef::SiteMedia { url: master_url } =
        super::super::input::tests::in_site_media(&master)
    else {
        unreachable!("a picture of the site's media");
    };
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{master_url}')"
    ))
    .await
    .unwrap();
    let config = site_config();
    let settings = SiteSettings::set(config.clone()).await;
    // Its split is in the site's cache, as an earlier job left it.
    let cache = super::super::TurnCache::for_master(
        &crate::services::rig_jobs::Storage::site(),
        &master,
        &crate::services::image_generation::config_from_dynamic(&config).unwrap(),
        crate::services::see_through::configured_space(&config).name(),
        crate::services::see_through::DecomposeOptions::default(),
    );
    let split = format!("8BPS site {}", uuid::Uuid::new_v4()).into_bytes();
    cache.write("decomposition-0.psd", &split).await;
    cache.write("decomposition-0.checked", b"checked").await;
    let mut leftovers = SiteLeftovers {
        cache,
        master_url: master_url.clone(),
        job: None,
    };

    let payload: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": master_url, "plain": true }))
            .unwrap();
    let Json(started) = super::super::start_turn_keyforms(
        State(db.clone()),
        State(crate::services::rig_site::RigSite::alone(
            &db,
            config.clone(),
            true,
        )),
        Extension(owner_claims()),
        Query(Beside::default()),
        HeaderMap::new(),
        Json(payload),
    )
    .await
    .unwrap();
    let id = started["jobId"].as_str().unwrap().to_owned();
    leftovers.job = Some(id.clone());
    let mut ended = Value::Null;
    for _ in 0..200 {
        let Json(status) = super::super::get_turn_keyforms(
            State(db.clone()),
            Extension(owner_claims()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        if status["stage"] == json!("done") || status["stage"] == json!("failed") {
            ended = status;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(ended["stage"], json!("done"), "{ended}");
    // The page's fetch as soon as it is done is served from storage: this
    // process holds no copy of a result it kept.
    assert_eq!(live::with_job(&id, |job| job.psd.is_none()), Some(true));
    let first = super::super::get_turn_keyforms_psd(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(first.as_ref(), split.as_slice());

    // The process restarts: nothing of the job is left in memory.
    live::JOBS.lock().unwrap().clear();
    let psd = super::super::get_turn_keyforms_psd(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(psd.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(psd.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), split.as_slice());
    let keys = super::super::get_turn_keyforms_keys(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(keys.status(), StatusCode::OK);
    // A plain split is not a saved package: the archive list does not show it.
    assert!(
        super::super::archive::list()
            .await
            .iter()
            .all(|kept| kept.source_master_asset_id != master_url)
    );

    settings.put_back().await;
    schema.drop().await;
}

#[tokio::test]
async fn a_sites_job_whose_process_went_away_mid_step_is_run_again_and_finishes() {
    use axum::{
        Extension, Json,
        extract::{Path, State},
        http::{HeaderMap, StatusCode},
    };
    use sea_orm::ConnectionTrait;

    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "rig_pickup_resumed").await;
    let db = schema.db.clone();
    let mut master = Vec::new();
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(64, 80, |x, y| {
        image::Rgba([x as u8, y as u8, rand::random(), 255])
    }))
    .write_to(
        &mut std::io::Cursor::new(&mut master),
        image::ImageFormat::Png,
    )
    .unwrap();
    let super::super::PictureRef::SiteMedia { url: master_url } =
        super::super::input::tests::in_site_media(&master)
    else {
        unreachable!("a picture of the site's media");
    };
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{master_url}')"
    ))
    .await
    .unwrap();
    let config = site_config();
    let settings = SiteSettings::set(config.clone()).await;
    let cache = super::super::TurnCache::for_master(
        &crate::services::rig_jobs::Storage::site(),
        &master,
        &crate::services::image_generation::config_from_dynamic(&config).unwrap(),
        crate::services::see_through::configured_space(&config).name(),
        crate::services::see_through::DecomposeOptions::default(),
    );
    let split = format!("8BPS resumed {}", uuid::Uuid::new_v4()).into_bytes();
    cache.write("decomposition-0.psd", &split).await;
    cache.write("decomposition-0.checked", b"checked").await;
    let mut leftovers = SiteLeftovers {
        cache,
        master_url: master_url.clone(),
        job: None,
    };

    let held = live::tests::hold_next_run_of(&master_url);
    let payload: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": master_url, "plain": true }))
            .unwrap();
    let Json(started) = super::super::start_turn_keyforms(
        State(db.clone()),
        State(crate::services::rig_site::RigSite::alone(
            &db,
            config.clone(),
            true,
        )),
        Extension(owner_claims()),
        Query(Beside::default()),
        HeaderMap::new(),
        Json(payload),
    )
    .await
    .unwrap();
    let id = started["jobId"].as_str().unwrap().to_owned();
    leftovers.job = Some(id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(10), held.notified())
        .await
        .expect("its run started");
    live::tests::its_process_gone(&db, &id).await;
    let running = crate::services::rig_site::RigSite::alone(&db, config.clone(), true);
    assert_eq!(super::super::resume(&running).await, 1);
    let mut ended = Value::Null;
    for _ in 0..200 {
        let Json(status) = super::super::get_turn_keyforms(
            State(db.clone()),
            Extension(owner_claims()),
            Path(id.clone()),
        )
        .await
        .unwrap();
        if status["stage"] == json!("done") || status["stage"] == json!("failed") {
            ended = status;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(ended["stage"], json!("done"), "{ended}");
    let psd = super::super::get_turn_keyforms_psd(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(psd.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(psd.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), split.as_slice());
    assert_eq!(
        crate::services::rig_jobs::get(&db, &id)
            .await
            .unwrap()
            .unwrap()
            .attempts,
        2
    );

    settings.put_back().await;
    schema.drop().await;
}

#[tokio::test]
async fn a_sites_start_with_its_place_taken_is_refused_and_never_kept_waiting() {
    use axum::{
        Extension, Json,
        extract::State,
        http::{HeaderMap, StatusCode},
    };
    use sea_orm::ConnectionTrait;

    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "rig_pickup_no_queue").await;
    let db = schema.db.clone();
    // A picture of the site's media as the test hands it in: its URL.
    let in_media = || {
        let mut picture = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(64, 80, |x, y| {
            image::Rgba([x as u8, y as u8, rand::random(), 255])
        }))
        .write_to(
            &mut std::io::Cursor::new(&mut picture),
            image::ImageFormat::Png,
        )
        .unwrap();
        let super::super::PictureRef::SiteMedia { url } =
            super::super::input::tests::in_site_media(&picture)
        else {
            unreachable!("a picture of the site's media");
        };
        (picture, url)
    };
    let (master, master_url) = in_media();
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{master_url}')"
    ))
    .await
    .unwrap();
    let config = site_config();
    let settings = SiteSettings::set(config.clone()).await;
    let mut leftovers = SiteLeftovers {
        cache: super::super::TurnCache::for_master(
            &crate::services::rig_jobs::Storage::site(),
            &master,
            &crate::services::image_generation::config_from_dynamic(&config).unwrap(),
            crate::services::see_through::configured_space(&config).name(),
            crate::services::see_through::DecomposeOptions::default(),
        ),
        master_url: master_url.clone(),
        job: None,
    };
    let start = |master_url: &str| {
        let payload: TurnKeyformsRequest =
            serde_json::from_value(json!({ "sourceMasterAssetId": master_url, "plain": true }))
                .unwrap();
        super::super::start_turn_keyforms(
            State(db.clone()),
            State(crate::services::rig_site::RigSite::alone(
                &db,
                config.clone(),
                true,
            )),
            Extension(owner_claims()),
            Query(Beside::default()),
            HeaderMap::new(),
            Json(payload),
        )
    };
    // The site's one place is taken by a job of her master, held as it starts.
    let held = live::tests::hold_next_run_of(&master_url);
    let Json(started) = start(&master_url).await.unwrap();
    let id = started["jobId"].as_str().unwrap().to_owned();
    leftovers.job = Some(id.clone());
    tokio::time::timeout(std::time::Duration::from_secs(10), held.notified())
        .await
        .expect("its run started");
    // Her master is another picture now. A start of it is refused: the
    // site's jobs never wait for a place.
    let (_, other_url) = in_media();
    db.execute_unprepared(&format!(
        "UPDATE agent_persona SET portrait_asset_id = '{other_url}' WHERE id = 'site'"
    ))
    .await
    .unwrap();
    let refused = start(&other_url).await;
    super::super::input::tests::out_of_site_media(&other_url);
    let (status, Json(refused)) = refused.unwrap_err();
    assert_eq!(
        (status, refused["code"].clone()),
        (StatusCode::CONFLICT, json!("turn_keyforms_in_progress")),
        "{refused}"
    );
    let jobs = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Postgres,
            "SELECT id, state FROM rig_jobs",
        ))
        .await
        .unwrap();
    let jobs: Vec<(String, String)> = jobs
        .iter()
        .map(|row| {
            (
                row.try_get("", "id").unwrap(),
                row.try_get("", "state").unwrap(),
            )
        })
        .collect();
    assert_eq!(jobs, vec![(id.clone(), "running".to_owned())]);
    // The held run is told to stop, and ends, before the test's schema goes.
    live::tell_cancel(&id);
    for _ in 0..100 {
        let job = crate::services::rig_jobs::get(&db, &id).await.unwrap();
        if job.is_some_and(|job| job.state().ended()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    settings.put_back().await;
    schema.drop().await;
}

#[tokio::test]
async fn a_sites_job_claimed_where_none_run_waits_for_a_worker_and_is_read_done_from_its_record() {
    use axum::{
        Extension, Json,
        extract::{Path, State},
        http::{HeaderMap, StatusCode},
    };
    use sea_orm::ConnectionTrait;

    use crate::services::rig_site::RigSite;

    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "rig_pickup_worker").await;
    let db = schema.db.clone();
    // A picture of the site's media as the test hands it in: its URL.
    let in_media = || {
        let mut picture = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(64, 80, |x, y| {
            image::Rgba([x as u8, y as u8, rand::random(), 255])
        }))
        .write_to(
            &mut std::io::Cursor::new(&mut picture),
            image::ImageFormat::Png,
        )
        .unwrap();
        let super::super::PictureRef::SiteMedia { url } =
            super::super::input::tests::in_site_media(&picture)
        else {
            unreachable!("a picture of the site's media");
        };
        (picture, url)
    };
    let (master, master_url) = in_media();
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{master_url}')"
    ))
    .await
    .unwrap();
    let config = site_config();
    let settings = SiteSettings::set(config.clone()).await;
    let cache = super::super::TurnCache::for_master(
        &crate::services::rig_jobs::Storage::site(),
        &master,
        &crate::services::image_generation::config_from_dynamic(&config).unwrap(),
        crate::services::see_through::configured_space(&config).name(),
        crate::services::see_through::DecomposeOptions::default(),
    );
    let split = format!("8BPS worker {}", uuid::Uuid::new_v4()).into_bytes();
    cache.write("decomposition-0.psd", &split).await;
    cache.write("decomposition-0.checked", b"checked").await;
    let mut leftovers = SiteLeftovers {
        cache,
        master_url: master_url.clone(),
        job: None,
    };
    // The process answering the site's pages runs no rig jobs: its
    // deployment has a rig worker.
    let claiming = RigSite::alone(&db, config.clone(), false);
    let start = |master_url: &str| {
        let payload: TurnKeyformsRequest =
            serde_json::from_value(json!({ "sourceMasterAssetId": master_url, "plain": true }))
                .unwrap();
        super::super::start_turn_keyforms(
            State(db.clone()),
            State(claiming.clone()),
            Extension(owner_claims()),
            Query(Beside::default()),
            HeaderMap::new(),
            Json(payload),
        )
    };
    let status = |id: &str| {
        super::super::get_turn_keyforms(
            State(db.clone()),
            Extension(owner_claims()),
            Path(id.to_owned()),
        )
    };
    // The site's place free: the job is claimed, waiting, and nothing of it
    // runs here. Its page reads it under way, at no stage past its first,
    // not as an error.
    let Json(started) = start(&master_url).await.unwrap();
    let id = started["jobId"].as_str().unwrap().to_owned();
    leftovers.job = Some(id.clone());
    let row = crate::services::rig_jobs::get(&db, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (row.state(), row.attempts, row.runner.clone()),
        (crate::services::rig_jobs::State::Queued, 0, None)
    );
    assert!(live::with_job(&id, |_| ()).is_none(), "no run of it here");
    let Json(waiting) = status(&id).await.unwrap();
    assert_eq!(
        (&waiting["error"], &waiting["done"]),
        (&Value::Null, &json!(0)),
        "{waiting}"
    );
    assert!(
        waiting["stage"] != json!("failed") && waiting["stage"] != json!("done"),
        "{waiting}"
    );
    // Waiting, it holds the site's place: a start of another picture is
    // refused as busy.
    let (_, other_url) = in_media();
    db.execute_unprepared(&format!(
        "UPDATE agent_persona SET portrait_asset_id = '{other_url}' WHERE id = 'site'"
    ))
    .await
    .unwrap();
    let refused = start(&other_url).await;
    super::super::input::tests::out_of_site_media(&other_url);
    db.execute_unprepared(&format!(
        "UPDATE agent_persona SET portrait_asset_id = '{master_url}' WHERE id = 'site'"
    ))
    .await
    .unwrap();
    let (refusal, Json(refused)) = refused.unwrap_err();
    assert_eq!(
        (refusal, refused["code"].clone()),
        (StatusCode::CONFLICT, json!("turn_keyforms_in_progress")),
        "{refused}"
    );
    // The tick of the process that runs none takes nothing up.
    assert_eq!(super::super::resume(&claiming).await, 0);
    // A worker over the same database takes it up and runs it to its end;
    // the process that claimed it reads it done and serves its result.
    let worker = RigSite::alone(&db, config.clone(), true);
    assert_eq!(super::super::resume(&worker).await, 1);
    let mut ended = Value::Null;
    for _ in 0..200 {
        let Json(now) = status(&id).await.unwrap();
        if now["stage"] == json!("done") || now["stage"] == json!("failed") {
            ended = now;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(ended["stage"], json!("done"), "{ended}");
    let psd = super::super::get_turn_keyforms_psd(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(psd.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(psd.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), split.as_slice());
    assert_eq!(
        crate::services::rig_jobs::get(&db, &id)
            .await
            .unwrap()
            .unwrap()
            .attempts,
        1,
        "run once"
    );
    settings.put_back().await;
    schema.drop().await;
}

#[tokio::test]
async fn a_kept_job_handed_over_again_ends_in_the_process_that_claims_it_with_no_worker_up() {
    use axum::{
        Extension, Json,
        extract::{Path, State},
        http::HeaderMap,
    };
    use sea_orm::ConnectionTrait;

    use super::super::archive::{self, ArchiveFiles, ArchiveMeta};
    use crate::services::rig_jobs;

    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = crate::db::IsolatedSchema::migrated(&url, "rig_pickup_kept_no_worker").await;
    let db = schema.db.clone();
    let master_url = format!("/media/assets/{}/portrait.png", uuid::Uuid::new_v4());
    db.execute_unprepared(&format!(
        "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
         INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{master_url}')"
    ))
    .await
    .unwrap();
    let settings = SiteSettings::set(site_config()).await;
    // A job of her master, kept in the site's archive.
    let kept = archive::save(
        &rig_jobs::Storage::site(),
        ArchiveMeta {
            id: archive::new_id(),
            created_at: crate::clock::now(),
            outfit_id: None,
            source_master_asset_id: master_url.clone(),
            source_generation_fingerprint: None,
            parent: None,
            master: String::new(),
            master_media_type: "image/png".into(),
            generation_provider: "rig-test-images".into(),
            generation_model: "test-image-model".into(),
            prompts: Vec::new(),
            space: "owner/space".into(),
            redrawn: Vec::new(),
            bytes: 0,
            figure: None,
            body_motions: None,
            picture_size: None,
            canvas: None,
        },
        &ArchiveFiles {
            master: vec![1; 3],
            turned: std::array::from_fn(|side| vec![2, side as u8]),
            decompositions: std::array::from_fn(|side| vec![3, side as u8]),
            keyforms: b"{\"canvas\":[1,1],\"keyforms\":{}}".to_vec(),
            baked: format!("8BPS kept {}", uuid::Uuid::new_v4()).into_bytes(),
            figure: None,
        },
    )
    .await
    .unwrap();
    let _gone = ResultDirGone(archive::site_root().join(&kept));
    // Handed to the importer again. Its handler is given no standing to the
    // rig jobs: a kept job runs from what its request holds, in the process
    // that claims it, whatever that process does with the others. No
    // process takes jobs up in this test, and it ends all the same.
    let Json(loaded) = super::super::load_turn_archive(
        State(db.clone()),
        Extension(owner_claims()),
        Path(kept.clone()),
        Query(Beside::default()),
        HeaderMap::new(),
    )
    .await
    .unwrap();
    let id = loaded["jobId"].as_str().unwrap().to_owned();
    let claimed = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(claimed.attempts, 1, "claimed running, never waiting");
    let mut ended = None;
    for _ in 0..200 {
        let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
        if row.state().ended() {
            ended = Some(row);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let ended = ended.expect("it ended in this process");
    assert_eq!(
        (ended.state(), ended.attempts, ended.result_ref),
        (
            rig_jobs::State::Succeeded,
            1,
            Some(archive::result_ref(&kept))
        )
    );
    settings.put_back().await;
    schema.drop().await;
}

#[tokio::test]
async fn a_result_whose_end_was_committed_but_its_answer_lost_stays_and_is_served() {
    use axum::{
        Extension,
        extract::{Path, State},
        http::StatusCode,
    };
    let _slot = JOB_TESTS.lock().await;
    let _turn = crate::api::merope_rig::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(schema) = schema("rig_pickup_answer_lost").await else {
        return;
    };
    let db = schema.db.clone();
    let settings = SiteSettings::set(site_config()).await;
    let id = claimed(&db, None, Asked::default()).await;
    let name = super::super::results::name_of(&id, 1);
    let (baked, _) =
        super::super::results::paths(&crate::services::rig_jobs::Storage::site(), &name).unwrap();
    let _gone = ResultDirGone(baked.parent().unwrap().to_owned());
    // Its end is committed and the answer to it lost: the end is tried again.
    let _lost = crate::services::rig_jobs::lose_next_answer(&id);
    let work = async {
        super::super::ApiResult::Ok(super::super::figure::plain(
            b"8BPS answered".to_vec(),
            "image/png".into(),
        ))
    };
    live::run_job(db.clone(), id.clone(), work, live::tests::meta(&db).await).await;
    let row = crate::services::rig_jobs::get(&db, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.state(), crate::services::rig_jobs::State::Succeeded);
    assert_eq!(
        row.result_ref,
        Some(super::super::results::result_ref(&name))
    );
    assert_eq!(std::fs::read(&baked).unwrap(), b"8BPS answered");
    // Served from what its record names, this process holding nothing of it.
    live::JOBS.lock().unwrap().clear();
    let psd = super::super::get_turn_keyforms_psd(
        State(db.clone()),
        Extension(owner_claims()),
        Path(id.clone()),
    )
    .await
    .unwrap();
    assert_eq!(psd.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(psd.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), b"8BPS answered");
    settings.put_back().await;
    schema.drop().await;
}

/// A job's result directory, removed when the test ends, however it ends.
struct ResultDirGone(std::path::PathBuf);

impl Drop for ResultDirGone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
