//! Jobs run from their records. The site's persona flow from its handler
//! through the run from the record to the end that checks the persona's
//! master; a caller's own picture checked as an untrusted upload and kept by
//! its content; an owner other than the site, with no persona at all, kept
//! to its own pictures, storage and keys; records that cannot be run
//! refused; a job run from its record cancelled; and what an older process
//! wrote read.

use std::{io::Cursor, time::Duration};

use axum::{
    body::Bytes,
    extract::{Extension, Query, State},
};
use sea_orm::{ConnectionTrait, DatabaseConnection};
use serde_json::json;

use super::super::{
    Asked, Beside, Claim, Holds, Made, Phase, Stage, Submission, TurnCache, TurnKeyformsRequest,
    archive, claim, claim_for, live, pickup, recorded, run_recorded, start_claimed, start_supplied,
    start_turn_keyforms, together::JOB_TESTS, update,
};
use super::*;
use crate::{
    db::IsolatedSchema,
    middleware::auth::Claims,
    services::{
        agent::merope,
        rig_jobs::{self, Owner},
    },
};

/// A picture with something drawn on it, unlike any other this helper
/// makes: its first row holds all sixteen bytes of a fresh random id, so two
/// pictures share a content id only if two ids do.
fn portrait() -> Vec<u8> {
    let id = *uuid::Uuid::new_v4().as_bytes();
    let mut picture = image::RgbaImage::new(512, 640);
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let seed = if y == 0 { id[x as usize % 16] } else { id[0] };
        *pixel = image::Rgba([(x * 5) as u8, (y * 3) as u8, seed, 255]);
    }
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// The pictures tests hand in as the site's media, by URL (`site_media`).
static SITE_MEDIA: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
> = std::sync::LazyLock::new(Default::default);

/// A picture a test handed in as the site's media at `url`.
pub(super) fn site_media(url: &str) -> Option<image_generation::ImageReference> {
    let bytes = SITE_MEDIA.lock().unwrap().get(url).cloned()?;
    image_generation::ImageReference::new(bytes, "image/png").ok()
}

/// A picture in the site's media, at a URL of its own, as a test has it:
/// handed to `load_picture` directly, never written to the site's media or
/// image cache.
pub(in crate::api::merope_rig::turn_keyforms) fn in_site_media(bytes: &[u8]) -> PictureRef {
    let url = format!("/media/assets/{}/portrait.png", uuid::Uuid::new_v4());
    SITE_MEDIA
        .lock()
        .unwrap()
        .insert(url.clone(), bytes.to_vec());
    PictureRef::SiteMedia { url }
}

/// The picture a test handed in at `url` (`in_site_media`) let go.
pub(in crate::api::merope_rig::turn_keyforms) fn out_of_site_media(url: &str) {
    SITE_MEDIA.lock().unwrap().remove(url);
}

/// An owner of a test's own, with a root nobody else writes to.
fn isolated(test: &str) -> Owner {
    Owner::Isolated(format!("{test}-{}", uuid::Uuid::new_v4().simple()))
}

fn generation() -> image_generation::ImageGenerationConfig {
    image_generation::ImageGenerationConfig {
        provider: "openai".into(),
        model: "m".into(),
        api_key: String::new(),
        base_url: String::new(),
    }
}

/// Providers as a test has them: nothing is asked of the Space while what it
/// would make is cached.
fn providers() -> Providers {
    Providers {
        generation: generation(),
        client: see_through::SeeThroughClient::offline(),
        space_name: "owner/space".into(),
    }
}

/// What the Space would make of `picture` as a plain split, cached in
/// `storage` as a job of it before would have left it.
async fn plain_cached(
    storage: &rig_jobs::Storage,
    picture: &[u8],
    generation: &image_generation::ImageGenerationConfig,
    space: &str,
    psd: &[u8],
) -> TurnCache {
    let cache = TurnCache::for_master(
        storage,
        picture,
        generation,
        space,
        see_through::DecomposeOptions::default(),
    );
    cache.write("decomposition-0.psd", psd).await;
    cache.write("decomposition-0.checked", b"checked").await;
    cache
}

/// A migrated schema with site accounts and no persona row at all.
async fn without_persona(prefix: &str) -> Option<IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared(
            "DELETE FROM agent_persona; \
             INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true)",
        )
        .await
        .unwrap();
    assert!(merope::get_persona(&schema.db).await.unwrap().is_none());
    Some(schema)
}

async fn ended(db: &DatabaseConnection, id: &str) -> rig_jobs::JobRow {
    for _ in 0..200 {
        let row = rig_jobs::get(db, id).await.unwrap().expect("the job");
        if row.state().ended() {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job did not end");
}

/// A claim of `make` of `picture` for `owner`, its end held to `holds`.
fn claim_of(
    owner: &Owner,
    key: Option<&str>,
    picture: &PictureRef,
    make: Make,
    holds: Holds,
) -> Claim {
    let input = JobInput::Picture {
        picture: picture.clone(),
        make,
    };
    Claim {
        owner: owner.clone(),
        idempotency_key: key.map(str::to_owned),
        request: input.to_value(),
        subject: picture.name(),
        input,
        holds,
        requires: None,
        run_spec: None,
    }
}

#[tokio::test]
async fn a_job_for_an_owner_with_no_persona_runs_from_its_record_into_its_own_storage() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_plain").await else {
        return;
    };
    let db = schema.db.clone();
    let owner = isolated("plain");
    let storage = owner.storage();
    let whole = portrait();
    let supplied = supply_picture(&storage, Bytes::from(whole.clone()))
        .await
        .unwrap();
    let picture = PictureRef::from(supplied.clone());
    plain_cached(
        &storage,
        &whole,
        &generation(),
        "owner/space",
        b"8BPS front",
    )
    .await;

    let start = || {
        start_supplied(
            db.clone(),
            owner.clone(),
            Some("plain-1".into()),
            supplied.clone(),
            Make::Plain,
            providers(),
            crate::services::rig_site::RigSite::alone(&db, Default::default()),
        )
    };
    let (id, new) = start().await.unwrap();
    assert!(new);
    let row = ended(&db, &id).await;
    assert_eq!(
        row.state(),
        rig_jobs::State::Succeeded,
        "{:?}",
        row.error_detail
    );
    // Its record says whose it is and what its steps ran from.
    assert_eq!(row.owner(), Some(owner.clone()));
    assert_eq!(
        (row.caller.as_str(), row.owner_user_id),
        (owner.caller().as_str(), None)
    );
    assert_eq!(
        row.pipeline_input,
        Some(json!({
            "from": "picture",
            "picture": {
                "kind": "supplied",
                "sha256": sha256_hex(&whole),
                "mediaType": "image/png"
            },
            "make": { "shape": "plain" }
        }))
    );
    assert_eq!(
        serde_json::from_value::<JobInput>(row.pipeline_input.clone().unwrap()).unwrap(),
        JobInput::Picture {
            picture,
            make: Make::Plain
        }
    );
    // Its owner fetches what it made; the same key gives the same job.
    let psd = pickup::fetched(&db, &owner.caller(), &id, pickup::Part::Psd)
        .await
        .unwrap();
    assert_eq!(&psd[..], b"8BPS front");
    let (again, new) = start().await.unwrap();
    assert_eq!((again.as_str(), new), (id.as_str(), false));
    // Nothing of it is in the site's storage, and the site's owner has no such job.
    let site_cache = TurnCache::for_master(
        &rig_jobs::Storage::site(),
        &whole,
        &generation(),
        "owner/space",
        see_through::DecomposeOptions::default(),
    );
    assert!(site_cache.read("decomposition-0.psd").await.is_none());
    assert!(
        pickup::status_for_its_page(&db, &rig_jobs::user_caller(7), &id)
            .await
            .is_err()
    );
    assert!(merope::get_persona(&db).await.unwrap().is_none());
    let _ = std::fs::remove_dir_all(storage.root());
    schema.drop().await;
}

#[tokio::test]
async fn two_owners_under_the_same_key_get_their_own_jobs_and_fetch_only_their_own() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_owners").await else {
        return;
    };
    let db = schema.db.clone();
    let picture = PictureRef::SiteMedia {
        url: "/media/assets/m/portrait.png".into(),
    };
    let mut jobs = Vec::new();
    for owner in [isolated("one"), isolated("two")] {
        let claim = claim_of(
            &owner,
            Some("same-key"),
            &picture,
            Make::Bust,
            Holds::AsMade,
        );
        let (id, new) = claim_for(
            &db,
            claim,
            Phase::Bust,
            Stage::Generating,
            4,
            Default::default(),
        )
        .await
        .unwrap();
        assert!(new, "a key of one owner's gives no job of another's");
        let mut made = kept_bust();
        made.files.baked = format!("8BPS {}", owner.scope()).into_bytes();
        let work = async { ApiResult::Ok(made) };
        live::run_job(db.clone(), id.clone(), work, meta_of(&picture)).await;
        jobs.push((owner, id));
    }
    // Each kept in its owner's archive, fetched from there.
    live::JOBS.lock().unwrap().clear();
    let [(one, first), (two, second)] = <[_; 2]>::try_from(jobs).unwrap();
    assert_ne!(first, second);
    for (owner, id) in [(&one, &first), (&two, &second)] {
        let mine = pickup::fetched(&db, &owner.caller(), id, pickup::Part::Psd)
            .await
            .unwrap();
        assert_eq!(&mine[..], format!("8BPS {}", owner.scope()).as_bytes());
    }
    for (caller, id) in [(one.caller(), &second), (two.caller(), &first)] {
        let refused = pickup::fetched(&db, &caller, id, pickup::Part::Psd)
            .await
            .unwrap_err();
        assert_eq!(refused.0, StatusCode::NOT_FOUND);
    }
    let _ = std::fs::remove_dir_all(one.storage().root());
    let _ = std::fs::remove_dir_all(two.storage().root());
    schema.drop().await;
}

/// A finished bust's files, as a keyed job hands them to its end.
fn kept_bust() -> Made {
    Made {
        files: ArchiveFiles {
            master: portrait(),
            turned: Default::default(),
            decompositions: Default::default(),
            keyforms: br#"{"keys":1}"#.to_vec(),
            baked: b"8BPS baked".to_vec(),
            figure: None,
        },
        master_media_type: "image/png".into(),
        redrawn: Vec::new(),
        figure: None,
        keep: true,
    }
}

fn meta_of(picture: &PictureRef) -> ArchiveMeta {
    ArchiveMeta {
        id: archive::new_id(),
        created_at: crate::clock::now(),
        outfit_id: None,
        source_master_asset_id: picture.name(),
        source_generation_fingerprint: None,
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

async fn claimed_bust(
    db: &DatabaseConnection,
    owner: &Owner,
    picture: &PictureRef,
    holds: Holds,
) -> String {
    let claim = claim_of(owner, None, picture, Make::Bust, holds);
    let (id, new) = claim_for(
        db,
        claim,
        Phase::Bust,
        Stage::Generating,
        4,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(new);
    id
}

#[tokio::test]
async fn a_finished_job_is_kept_in_its_owners_archive_and_fetched_from_it_after_a_restart() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_kept").await else {
        return;
    };
    let db = schema.db.clone();
    let owner = isolated("kept");
    let storage = owner.storage();
    let picture = PictureRef::SiteMedia {
        url: "/media/assets/m/portrait.png".into(),
    };
    let id = claimed_bust(&db, &owner, &picture, Holds::AsMade).await;
    let work = async { ApiResult::Ok(kept_bust()) };
    live::run_job(db.clone(), id.clone(), work, meta_of(&picture)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(
        row.state(),
        rig_jobs::State::Succeeded,
        "{:?}",
        row.error_detail
    );
    let archive_id = row
        .result_ref
        .as_deref()
        .and_then(archive::of_result_ref)
        .expect("kept")
        .to_owned();
    assert!(archive::archive_root(&storage).join(&archive_id).is_dir());
    assert!(!archive::site_root().join(&archive_id).exists());
    // The process restarts: its result comes from the owner's archive.
    live::JOBS.lock().unwrap().clear();
    let keys = pickup::fetched(&db, &owner.caller(), &id, pickup::Part::Keys)
        .await
        .unwrap();
    assert_eq!(&keys[..], br#"{"keys":1}"#);

    // The same job held to the site persona's master, with no persona: failed, nothing kept.
    let held = claimed_bust(&db, &owner, &picture, Holds::PersonaMaster).await;
    let work = async { ApiResult::Ok(kept_bust()) };
    live::run_job(db.clone(), held.clone(), work, meta_of(&picture)).await;
    let row = rig_jobs::get(&db, &held).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.result_ref, None);
    let _ = std::fs::remove_dir_all(storage.root());
    schema.drop().await;
}

const OWNER: i32 = 7;

#[tokio::test]
async fn jobs_finished_with_more_than_the_advised_count_already_kept_remove_none_of_the_owners() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_kept_all").await else {
        return;
    };
    let db = schema.db.clone();
    // Not a tenant: the site's rule, under a storage of the test's own.
    let owner = isolated("kept-all");
    let storage = owner.storage();
    let picture = PictureRef::SiteMedia {
        url: "/media/assets/m/kept-all.png".into(),
    };
    let mut saved = Vec::new();
    for _ in 0..=archive::ADVISED_PER_MASTER {
        saved.push(
            archive::save(&storage, meta_of(&picture), &kept_bust().files)
                .await
                .unwrap(),
        );
    }
    // Two jobs of the same portrait started and finished: each is kept beside them.
    for _ in 0..2 {
        let id = claimed_bust(&db, &owner, &picture, Holds::AsMade).await;
        let work = async { ApiResult::Ok(kept_bust()) };
        live::run_job(db.clone(), id.clone(), work, meta_of(&picture)).await;
        let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
        assert_eq!(
            row.state(),
            rig_jobs::State::Succeeded,
            "{:?}",
            row.error_detail
        );
        saved.push(
            row.result_ref
                .as_deref()
                .and_then(archive::of_result_ref)
                .expect("kept")
                .to_owned(),
        );
    }
    for id in &saved {
        assert!(
            archive::archive_root(&storage).join(id).is_dir(),
            "{id}: nothing the owner kept is removed by a job"
        );
    }
    let _ = std::fs::remove_dir_all(storage.root());
    schema.drop().await;
}

fn claims() -> Claims {
    Claims {
        sub: OWNER.to_string(),
        username: "owner".into(),
        is_admin: true,
        is_owner: true,
        exp: i64::MAX,
        iat: 0,
        tv: 0,
        subject: crate::middleware::auth::AuthSubject::from_test_sub(&OWNER.to_string()),
    }
}

/// The process's settings as they were before a test changed them, put back
/// when it is dropped: however the test ends, a panic too.
struct ConfigPutBack(Option<crate::config::DynamicConfig>);

impl ConfigPutBack {
    /// Put back now.
    async fn now(mut self) {
        if let Some(saved) = self.0.take() {
            *crate::GLOBAL_DYNAMIC_CONFIG.write().await = saved;
        }
    }
}

impl Drop for ConfigPutBack {
    fn drop(&mut self) {
        // Only where the test did not put it back itself (it panicked); the
        // test holds `DYNAMIC_CONFIG_TURN`, so nothing else holds the lock.
        if let Some(saved) = self.0.take()
            && let Ok(mut config) = crate::GLOBAL_DYNAMIC_CONFIG.try_write()
        {
            *config = saved;
        }
    }
}

/// The site's settings as a test has them: her switch on, an image source
/// that answers nowhere, and a Space token of the right shape. What they
/// were, put back when what is returned goes.
async fn site_configured() -> ConfigPutBack {
    let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
    let saved = config.clone();
    config.merope_enabled = true;
    config.pro_enabled = true;
    config.ai_image_source = "rig-input-test-images".into();
    config.ai_image_model = "test-image-model".into();
    config.ai_vendor_sources = vec![crate::config::AiVendorSource {
        slug: "rig-input-test-images".into(),
        kind: "openai".into(),
        display_name: "Test images".into(),
        enabled: true,
        credential_mode: "own".into(),
        api_key: Some("provider-test-key".into()),
        base_url: "http://127.0.0.1:9".into(),
        ..crate::config::AiVendorSource::default()
    }];
    config.see_through_hf_token = Some("hf_testtokentesttokentesttoken".into());
    ConfigPutBack(Some(saved))
}

#[tokio::test]
async fn the_sites_start_runs_from_its_record_and_ends_on_the_personas_master() {
    // The slot before the turn, as every test that takes both does: one that took them the
    // other way round would wait on a test that waits on it.
    let _slot = JOB_TESTS.lock().await;
    let _turn = super::super::super::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(schema) = without_persona("rig_input_site_start").await else {
        return;
    };
    let db = schema.db.clone();
    let whole = portrait();
    let picture = in_site_media(&whole);
    let PictureRef::SiteMedia { url } = &picture else {
        unreachable!("a picture in the site's media")
    };
    db.execute_unprepared(&format!(
        "INSERT INTO agent_persona (id, name, updated_at, portrait_asset_id) \
         VALUES ('site', 'Merope', NOW(), '{url}')"
    ))
    .await
    .unwrap();
    let saved = site_configured().await;
    let (generation, space) = {
        let config = crate::GLOBAL_DYNAMIC_CONFIG.read().await;
        (
            image_generation::config_from_dynamic(&config).unwrap(),
            see_through::configured_space(&config).name().to_owned(),
        )
    };
    let site = rig_jobs::Storage::site();
    let cache = plain_cached(&site, &whole, &generation, &space, b"8BPS site").await;

    let payload: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": url, "plain": true })).unwrap();
    let here = crate::services::rig_site::RigSite::alone(
        &db,
        crate::GLOBAL_DYNAMIC_CONFIG.read().await.clone(),
    );
    let started = start_turn_keyforms(
        State(db.clone()),
        State(here),
        Extension(claims()),
        Query(Beside::default()),
        HeaderMap::new(),
        Json(payload),
    )
    .await;
    saved.now().await;
    let id = started.unwrap().0["jobId"].as_str().unwrap().to_owned();
    let row = ended(&db, &id).await;
    assert_eq!(
        row.state(),
        rig_jobs::State::Succeeded,
        "{:?}",
        row.error_detail
    );
    assert_eq!(row.owner(), Some(Owner::Site { user_id: OWNER }));
    assert_eq!(
        row.pipeline_input,
        Some(json!({
            "from": "picture",
            "picture": { "kind": "siteMedia", "url": url },
            "make": { "shape": "plain" }
        }))
    );
    let psd = pickup::fetched(&db, &rig_jobs::user_caller(OWNER), &id, pickup::Part::Psd)
        .await
        .unwrap();
    assert_eq!(&psd[..], b"8BPS site");
    // What the job read and kept is under the test build's own data
    // directory; the site's own has nothing of it.
    assert!(site.root().starts_with(std::env::temp_dir()));
    let real = TurnCache::for_master(
        &rig_jobs::Storage::site_under(&crate::services::data_paths::paths().root),
        &whole,
        &generation,
        &space,
        see_through::DecomposeOptions::default(),
    );
    assert!(real.read("decomposition-0.psd").await.is_none());
    cache.remove();
    schema.drop().await;
}

#[tokio::test]
async fn a_run_ends_as_itself_whatever_this_process_tracks_since_under_its_jobs_id() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = super::super::live::tests::schema("rig_input_untracked").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, _) = claim(
        &db,
        &site_submission(None),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    let this = live::tests::this_run(&id);
    // Another run of the job tracked here under its id since, another owner's.
    let mut other = super::super::Job::new(
        id.clone(),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
        Owner::Site { user_id: 8 },
        Holds::AsMade,
    );
    other.epoch = 2;
    live::track(other);
    let failure = json!({ "error": "timed out", "code": "see_through_timeout" });
    live::tests::as_run(
        &this,
        super::super::finish(
            &db,
            &this,
            Err((StatusCode::GATEWAY_TIMEOUT, Json(failure))),
            meta_of(&site_picture()),
        ),
    )
    .await;
    // Its end is its own, in its record.
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.error_code.as_deref(), Some("see_through_timeout"));
    // The other run's entry is as it was.
    let other = live::with_job(&id, |job| (job.epoch, job.stage, job.error.clone()));
    assert_eq!(other, Some((2, Stage::Decomposing, None)));
    live::JOBS.lock().unwrap().remove(&id);
    schema.drop().await;
}

#[tokio::test]
async fn a_record_that_names_no_input_or_an_unknown_owner_is_refused_cleanly() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = super::super::live::tests::schema("rig_input_refused").await else {
        return;
    };
    let db = schema.db.clone();
    for broken in [
        "pipeline_input = NULL",
        "owner_scope = 'elsewhere:1'",
        "pipeline_input = '{\"from\": \"elsewhere\"}'",
    ] {
        let (id, _) = claim(
            &db,
            &site_submission(None),
            Phase::Plain,
            Stage::Decomposing,
            1,
            Default::default(),
        )
        .await
        .unwrap();
        db.execute_unprepared(&format!("UPDATE rig_jobs SET {broken} WHERE id = '{id}'"))
            .await
            .unwrap();
        assert!(recorded(&db, &id).await.is_err(), "{broken}");
        let work = run_recorded(db.clone(), id.clone(), providers());
        live::run_job(db.clone(), id.clone(), work, meta_of(&site_picture())).await;
        let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
        assert_eq!(row.state(), rig_jobs::State::Failed, "{broken}");
        assert_eq!(row.result_ref, None);
    }
    schema.drop().await;
}

#[tokio::test]
async fn a_job_run_from_its_record_is_cancelled_where_it_stands() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_cancel").await else {
        return;
    };
    let db = schema.db.clone();
    let owner = isolated("cancel");
    let storage = owner.storage();
    let whole = portrait();
    let picture = PictureRef::from(
        supply_picture(&storage, Bytes::from(whole.clone()))
            .await
            .unwrap(),
    );
    plain_cached(
        &storage,
        &whole,
        &generation(),
        "owner/space",
        b"8BPS front",
    )
    .await;
    let claim = claim_of(&owner, None, &picture, Make::Plain, Holds::AsMade);
    let (id, _) = claim_for(
        &db,
        claim,
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    // Its page cancels it as the run from its record begins: the run stops
    // where it stands, and nothing is handed out.
    let status = super::super::served::cancel(&db, &owner.caller(), &id)
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("decomposing"));
    let work = run_recorded(db.clone(), id.clone(), providers());
    live::run_job(db.clone(), id.clone(), work, meta_of(&picture)).await;
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Cancelled);
    assert!(
        pickup::fetched(&db, &owner.caller(), &id, pickup::Part::Psd)
            .await
            .is_err()
    );
    let _ = std::fs::remove_dir_all(storage.root());
    schema.drop().await;
}

const MASTER: &str = "/media/assets/m/portrait.png";

fn site_picture() -> PictureRef {
    PictureRef::SiteMedia { url: MASTER.into() }
}

fn site_submission(key: Option<&str>) -> Submission {
    let payload: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": MASTER, "plain": true })).unwrap();
    Submission {
        user_id: 7,
        idempotency_key: key.map(str::to_owned),
        outfit_id: None,
        source_master_asset_id: MASTER.into(),
        source_generation_fingerprint: None,
        asked: Asked::started(false, &payload, Beside::default()),
    }
}

/// What the site's persona page asks for a plain bust, as its record keeps it.
fn site_request() -> Value {
    json!({
        "kind": "plain",
        "outfitId": null,
        "sourceMasterAssetId": MASTER,
        "sourceGenerationFingerprint": null,
        "asked": {
            "head": false, "body": false, "plain": true, "fromArchive": null,
            "expressions": null, "arms": null
        }
    })
}

#[tokio::test]
async fn the_site_records_its_owner_and_input_beside_its_request_and_key() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = super::super::live::tests::schema("rig_input_site").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, new) = claim(
        &db,
        &site_submission(Some("site-1")),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(new);
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(
        (
            row.caller.as_str(),
            row.owner_user_id,
            row.owner_scope.as_str()
        ),
        ("user:7", Some(7), "site")
    );
    assert_eq!(row.owner(), Some(Owner::Site { user_id: 7 }));
    assert_eq!(row.owner().unwrap().storage(), rig_jobs::Storage::site());
    // What was asked, in the page's terms, and its key's digest of it.
    assert_eq!(row.input, site_request());
    let keyed = rig_jobs::by_key(&db, "user:7", "site-1")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(keyed.request_digest, rig_jobs::digest(&site_request()));
    // Beside it, what its steps run from: the master in the site's media.
    assert_eq!(
        row.pipeline_input,
        Some(json!({
            "from": "picture",
            "picture": { "kind": "siteMedia", "url": MASTER },
            "make": { "shape": "plain" }
        }))
    );
    update(&id, |job| job.stage = Stage::Done);
    super::super::end(
        &db,
        &live::tests::this_run(&id),
        rig_jobs::Ending::Cancelled,
    )
    .await;
    schema.drop().await;
}

#[tokio::test]
async fn a_job_an_older_process_claimed_is_read_joined_and_given_by_its_key() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = super::super::live::tests::schema("rig_input_older").await else {
        return;
    };
    let db = schema.db.clone();
    // Claimed and running on a process whose rows name neither owner scope
    // nor input: its row and key as that process writes them.
    db.execute_unprepared(&format!(
        "INSERT INTO rig_jobs (id, kind, caller, owner_user_id, subject, input, state, progress, \
         attempts, ledger_task_id, runner, heartbeat_at, started_at) \
         VALUES ('older', 'plain', 'user:7', 7, '|{MASTER}', '{request}', 'running', \
         '{{\"stage\": \"decomposing\", \"phase\": \"plain\", \"done\": 0, \"total\": 1}}', \
         1, 'rig-job:older', 'proc-older', NOW(), NOW()); \
         INSERT INTO rig_job_keys (caller, idempotency_key, job_id, request_digest) \
         VALUES ('user:7', 'older-1', 'older', '{digest}')",
        request = site_request(),
        digest = rig_jobs::digest(&site_request()),
    ))
    .await
    .unwrap();
    let row = rig_jobs::get(&db, "older").await.unwrap().unwrap();
    assert_eq!(row.owner(), Some(Owner::Site { user_id: 7 }));
    assert_eq!(row.pipeline_input, None);
    // Its page reads it as it is; the same submission under its key is
    // given it, and without a key joins it.
    let caller = rig_jobs::user_caller(7);
    let status = pickup::status_for_its_page(&db, &caller, "older")
        .await
        .unwrap();
    assert_eq!(status["stage"], json!("decomposing"));
    assert_eq!(status["sourceMasterAssetId"], json!(MASTER));
    assert_eq!(status["asked"], site_request()["asked"]);
    assert_eq!(
        site_submission(Some("older-1"))
            .given_before(&db, Phase::Plain)
            .await
            .unwrap()
            .as_deref(),
        Some("older")
    );
    let (joined, new) = claim(
        &db,
        &site_submission(None),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!((joined.as_str(), new), ("older", false));
    schema.drop().await;
}

#[tokio::test]
async fn a_start_of_the_same_portrait_asked_another_way_is_told_the_running_job() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = super::super::live::tests::schema("rig_input_other_way").await else {
        return;
    };
    let db = schema.db.clone();
    let (id, new) = claim(
        &db,
        &site_submission(None),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(new);
    let keyed: TurnKeyformsRequest =
        serde_json::from_value(json!({ "sourceMasterAssetId": MASTER })).unwrap();
    let bust = Submission {
        asked: Asked::started(false, &keyed, Beside::default()),
        ..site_submission(None)
    };
    let (status, body) = claim(
        &db,
        &bust,
        Phase::Bust,
        Stage::Generating,
        4,
        Default::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], json!("turn_keyforms_other_running"));
    assert_eq!(body["jobId"], json!(id));
    // Asked the same way, it is the same job.
    let (joined, new) = claim(
        &db,
        &site_submission(None),
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!((joined.as_str(), new), (id.as_str(), false));
    // Once its cancel is asked it is not handed back, the same way or another.
    rig_jobs::request_cancel(&db, &rig_jobs::user_caller(OWNER), &id)
        .await
        .unwrap()
        .unwrap();
    for (submission, phase) in [(site_submission(None), Phase::Plain), (bust, Phase::Bust)] {
        let (status, body) = claim(
            &db,
            &submission,
            phase,
            Stage::Generating,
            1,
            Default::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], json!("turn_keyforms_cancelling"));
        assert_eq!(body["jobId"], json!(id));
    }
    update(&id, |job| job.stage = Stage::Done);
    super::super::end(
        &db,
        &live::tests::this_run(&id),
        rig_jobs::Ending::Cancelled,
    )
    .await;
    schema.drop().await;
}

fn png_of(picture: image::DynamicImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    picture
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

fn grey(width: u32, height: u32) -> Vec<u8> {
    png_of(image::DynamicImage::ImageLuma8(image::GrayImage::new(
        width, height,
    )))
}

#[tokio::test]
async fn a_supplied_picture_is_taken_only_as_an_upload_may_be() {
    let owner = isolated("supplied");
    let storage = owner.storage();
    let refused = |bytes: Vec<u8>| {
        let storage = storage.clone();
        async move {
            let (status, body) = supply_picture(&storage, Bytes::from(bytes))
                .await
                .expect_err("refused");
            (
                status,
                body.0["error"].as_str().unwrap_or_default().to_owned(),
            )
        }
    };
    // Too large, not a picture, a type the pipeline does not take.
    assert_eq!(
        refused(vec![0; MAX_PORTRAIT_BYTES + 1]).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        refused(b"not a picture".to_vec()).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        refused(b"GIF89a\x01\x00\x01\x00".to_vec()).await.0,
        StatusCode::BAD_REQUEST
    );
    // Past the media library's edge, or its pixels within the edge.
    assert_eq!(refused(grey(8193, 600)).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(refused(grey(4100, 4100)).await.0, StatusCode::BAD_REQUEST);
    // Shorter than the pipeline's canvas needs on either side.
    let (status, error) = refused(grey(511, 900)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error.contains("512"), "{error}");
    // A 16-bit RGBA picture within the pixel limit whose pixels decode past
    // the decode allowance: refused as too large, as one past the edge is.
    let deep = png_of(image::DynamicImage::ImageRgba16(image::ImageBuffer::new(
        3000, 3000,
    )));
    assert!(media::validate_bytes(&deep, "image/png", MAX_PORTRAIT_BYTES).is_ok());
    let (status, error) = refused(deep).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(error.contains("exceed the supported limit"), "{error}");
    // Its header reads, its body is cut short.
    let whole = portrait();
    assert_eq!(
        refused(whole[..whole.len() - 40].to_vec()).await.0,
        StatusCode::BAD_REQUEST
    );
    assert!(!supplied_root(&storage).exists(), "nothing refused is kept");

    // Two supplying the same picture at once both have it, kept once.
    let (a, b) = tokio::join!(
        supply_picture(&storage, Bytes::from(whole.clone())),
        supply_picture(&storage, Bytes::from(whole.clone()))
    );
    let supplied = a.unwrap();
    assert_eq!(supplied, b.unwrap());
    let kept: Vec<_> = std::fs::read_dir(supplied_root(&storage))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(kept, [format!("{}.png", sha256_hex(&whole))]);
    // A file there by its name is the picture kept: supplied again, it is
    // kept as it is, its age from now.
    let path = supplied_path(&storage, &sha256_hex(&whole), "image/png").unwrap();
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    supply_picture(&storage, Bytes::from(whole.clone()))
        .await
        .unwrap();
    assert!(std::fs::metadata(&path).unwrap().modified().unwrap() > before);
    assert_eq!(std::fs::read(&path).unwrap(), whole);
    let picture = PictureRef::from(supplied);
    let loaded = load_picture(&owner, &picture).await.unwrap();
    assert_eq!(loaded.bytes.as_ref(), whole.as_slice());
    // Another owner does not have it, and a name that walks paths names nothing.
    assert!(
        load_picture(&isolated("supplied-other"), &picture)
            .await
            .is_err()
    );
    let walking = PictureRef::Supplied {
        sha256: "../../etc/passwd".into(),
        media_type: "image/png".into(),
    };
    assert!(load_picture(&owner, &walking).await.is_err());
    // A kept file that is no longer what its name says is not used.
    std::fs::write(&path, grey(600, 600)).unwrap();
    assert!(load_picture(&owner, &picture).await.is_err());
    let _ = std::fs::remove_dir_all(storage.root());
}

#[tokio::test]
async fn only_the_sites_own_jobs_read_the_sites_media() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_site_media").await else {
        return;
    };
    let db = schema.db.clone();
    let picture = in_site_media(&portrait());
    let site = Owner::Site { user_id: 7 };
    assert!(load_picture(&site, &picture).await.is_ok());
    let owner = isolated("site-media");
    let (status, _) = load_picture(&owner, &picture).await.unwrap_err();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    // A record of another owner's that names the site's media is run to a
    // failure, not to the site's picture.
    let claim = claim_of(&owner, None, &picture, Make::Plain, Holds::AsMade);
    let (id, _) = start_claimed(
        db.clone(),
        claim,
        providers(),
        Default::default(),
        crate::services::rig_site::RigSite::alone(&db, Default::default()),
    )
    .await
    .unwrap();
    let row = ended(&db, &id).await;
    assert_eq!(row.state(), rig_jobs::State::Failed);
    schema.drop().await;
}

#[tokio::test]
async fn supplied_pictures_no_job_names_go_once_they_are_old() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = without_persona("rig_input_prune").await else {
        return;
    };
    let db = schema.db.clone();
    let owner = isolated("prune");
    let storage = owner.storage();
    let named = supply_picture(&storage, Bytes::from(portrait()))
        .await
        .unwrap();
    let unnamed = supply_picture(&storage, Bytes::from(portrait()))
        .await
        .unwrap();
    let fresh = supply_picture(&storage, Bytes::from(portrait()))
        .await
        .unwrap();
    let file = |picture: &SuppliedPicture| {
        let PictureRef::Supplied { sha256, media_type } = PictureRef::from(picture.clone()) else {
            unreachable!()
        };
        supplied_path(&storage, &sha256, &media_type).unwrap()
    };
    // The first two were supplied long ago; a job names the first.
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for picture in [&named, &unnamed] {
        std::fs::File::options()
            .write(true)
            .open(file(picture))
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
    }
    let claim = claim_of(
        &owner,
        None,
        &PictureRef::from(named.clone()),
        Make::Plain,
        Holds::AsMade,
    );
    let (id, _) = claim_for(
        &db,
        claim,
        Phase::Plain,
        Stage::Decomposing,
        1,
        Default::default(),
    )
    .await
    .unwrap();
    super::super::end(
        &db,
        &live::tests::this_run(&id),
        rig_jobs::Ending::Cancelled,
    )
    .await;
    super::super::supplied::prune_supplied(&db, &owner).await;
    assert!(file(&named).exists(), "a job names it");
    assert!(
        !file(&unnamed).exists(),
        "no job names it, supplied long ago"
    );
    assert!(
        file(&fresh).exists(),
        "supplied just now, for a start yet to claim"
    );
    let _ = std::fs::remove_dir_all(storage.root());
    schema.drop().await;
}

/// EXIF that says to turn a picture a quarter clockwise (orientation 6), as
/// a big-endian TIFF block the encoders put in their own containers.
const TURN_A_QUARTER: &[u8] = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";

/// A 40x24 picture in `format` with EXIF saying to turn it a quarter.
fn turned(format: image::ImageFormat, picture: &image::RgbaImage) -> Vec<u8> {
    use image::ImageEncoder;
    let mut bytes = Vec::new();
    let (width, height) = picture.dimensions();
    match format {
        image::ImageFormat::Png => {
            let mut encoder = image::codecs::png::PngEncoder::new(&mut bytes);
            encoder.set_exif_metadata(TURN_A_QUARTER.to_vec()).unwrap();
            encoder
                .write_image(picture, width, height, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        _ => {
            let mut encoder = image::codecs::webp::WebPEncoder::new_lossless(&mut bytes);
            encoder.set_exif_metadata(TURN_A_QUARTER.to_vec()).unwrap();
            encoder
                .write_image(picture, width, height, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
    }
    bytes
}

fn noisy(alpha: impl Fn(u32, u32) -> u8) -> image::RgbaImage {
    image::RgbaImage::from_fn(40, 24, |x, y| {
        image::Rgba([
            (x * 6) as u8,
            (y * 10) as u8,
            ((x * y) % 251) as u8,
            alpha(x, y),
        ])
    })
}

#[test]
fn a_turned_png_stays_lossless_and_a_turned_webp_is_a_jpeg_only_when_it_is_opaque() {
    let upright = |bytes: Vec<u8>, media_type: &str| {
        super::upright(image_generation::ImageReference::new(bytes, media_type).unwrap()).unwrap()
    };
    // An opaque PNG: turned, still a PNG, every pixel as the turned original's.
    let picture = noisy(|_, _| 255);
    let png = upright(turned(image::ImageFormat::Png, &picture), "image/png");
    assert_eq!(png.media_type, "image/png");
    let expected = image::imageops::rotate90(&picture);
    assert_eq!(
        image::load_from_memory(&png.bytes).unwrap().to_rgba8(),
        expected
    );
    // An opaque WebP with an alpha channel: a JPEG of the turned pixels.
    let webp = upright(turned(image::ImageFormat::WebP, &picture), "image/webp");
    assert_eq!(webp.media_type, "image/jpeg");
    assert_eq!(
        image::load_from_memory(&webp.bytes)
            .unwrap()
            .into_rgb8()
            .dimensions(),
        (24, 40)
    );
    // One pixel see-through: a PNG, that pixel kept.
    let clear = noisy(|x, y| if (x, y) == (3, 5) { 0 } else { 255 });
    let webp = upright(turned(image::ImageFormat::WebP, &clear), "image/webp");
    assert_eq!(webp.media_type, "image/png");
    assert_eq!(
        image::load_from_memory(&webp.bytes).unwrap().to_rgba8(),
        image::imageops::rotate90(&clear)
    );
}
