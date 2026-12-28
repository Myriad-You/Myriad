//! Unit tests for `finer.rs`, and its routes through the site's own
//! (`create_routes`) on a real database (an isolated schema; skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`). Nothing here asks the Space: where a
//! picture is enlarged, `see_through::stand_in` answers for it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use axum::{
    Router,
    http::{Method, Request},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use tower::ServiceExt;

use super::{super::figure::enlarging_turn, *};
use crate::{
    config::settings_turn::SettingsTurn,
    db::IsolatedSchema,
    middleware::auth::{encode_session_token, mint_session_claims, with_test_session_secret},
    services::see_through::{SeeThroughError, stand_in},
    state::AppState,
};

#[test]
fn a_portrait_fine_enough_is_its_own_finer_picture_and_a_wide_one_has_none() {
    // As the image models draw: enlarged.
    assert_eq!(finer_of((1024, 1536)), Finer::Enlarged);
    assert_eq!(finer_of((1536, 2048)), Finer::Enlarged);
    // Three by four fills the canvas's width, 1088 px of it: 1.8 times that.
    assert_eq!(finer_of((1958, 2611)), Finer::Enlarged);
    assert_eq!(finer_of((1959, 2612)), Finer::Portrait);
    assert_eq!(finer_of((3072, 4096)), Finer::Portrait);
    // Two by three is held by the canvas's width too.
    assert_eq!(finer_of((2048, 3072)), Finer::Portrait);
    // Square, enlarged it is the most the site's media holds; wider, it is more.
    assert_eq!(finer_of((1024, 1024)), Finer::Enlarged);
    assert_eq!(finer_of((1536, 1024)), Finer::None);
    assert_eq!(finer_of((2400, 1600)), Finer::Portrait);
    assert_eq!(finer_of((0, 10)), Finer::None);
    assert_eq!(finer_for(b"not a picture"), Finer::None);
}

#[tokio::test(start_paused = true)]
async fn an_enlargement_has_ten_minutes_in_all_however_often_it_is_tried_again() {
    // A Space that will not wake: eight minutes to each try.
    let calls = std::sync::atomic::AtomicU32::new(0);
    let calls = &calls;
    let asleep = || async move {
        calls.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(8 * 60)).await;
        Err(SeeThroughError::Waking)
    };
    let started = tokio::time::Instant::now();
    assert_eq!(in_time(upscaled(asleep)).await, None);
    assert_eq!(started.elapsed(), LONGEST);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(in_time(async { Some(vec![1]) }).await, Some(vec![1]));
}

/// Work that waits to be let go, and says when it is done.
fn held() -> (Making, tokio::sync::oneshot::Sender<()>, Arc<AtomicBool>) {
    let (go, wait) = tokio::sync::oneshot::channel::<()>();
    let done = Arc::new(AtomicBool::new(false));
    let ended = done.clone();
    let making = Box::pin(async move {
        if wait.await.is_ok() {
            ended.store(true, Ordering::SeqCst);
        }
    });
    (making, go, done)
}

#[tokio::test]
async fn the_job_does_not_wait_for_its_finer_picture_which_is_finished_on_its_own() {
    let (making, go, done) = held();
    assert_eq!(beside(Some(making), async { "made" }).await, "made");
    assert!(!done.load(Ordering::SeqCst));
    go.send(()).expect("it is still under way");
    for _ in 0..400 {
        if done.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("it was not finished");
}

#[tokio::test]
async fn the_job_goes_on_when_its_finer_picture_is_done_first_or_panics() {
    let later = || async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        "made"
    };
    assert_eq!(beside(Some(Box::pin(async {})), later()).await, "made");
    let broken: Making = Box::pin(async { panic!("broken") });
    assert_eq!(beside(Some(broken), later()).await, "made");
    assert_eq!(beside(None, later()).await, "made");
}

#[tokio::test]
async fn a_cancelled_job_takes_its_finer_picture_with_it() {
    let (making, go, _) = held();
    let job = tokio::spawn(beside(Some(making), std::future::pending::<()>()));
    tokio::task::yield_now().await;
    job.abort();
    assert!(job.await.unwrap_err().is_cancelled());
    assert!(go.send(()).is_err(), "nothing waits for it any more");
}

/// A package of a wide garment and front hair of `texels` to a canvas px, its
/// atlas 1000 px wide.
fn package(texels: f64) -> Value {
    json!({ "layers": [
        { "name": "topwear", "role": "topwear", "w": 500.0, "atlas": { "w": 0.5 } },
        { "name": "front-hair", "role": "front-hair", "w": 200.0, "atlas": { "w": 0.2 * texels } },
        { "name": "objects:pin", "role": "objects", "w": 20.0, "atlas": { "w": 0.02 * texels } },
    ] })
}

fn record(steps: Value) -> EditRecord {
    serde_json::from_value(json!({
        "recordVersion": 1, "basis": { "sourceMasterAssetId": "m" }, "steps": steps
    }))
    .unwrap()
}

#[test]
fn a_head_painted_over_is_told_by_the_package_it_was_painted_on() {
    let hash = "a".repeat(64);
    let paint =
        |target: &str| json!({ "op": "replace", "target": target, "of": hash, "image": hash });
    let hair = record(json!([paint("front-hair")]));
    let painted = |texels, record| painted_head(&package(texels), 1000, record);
    assert_eq!(painted(1.0, &hair), Painted::AsDrawn);
    assert_eq!(painted(2.0, &hair), Painted::Fine);
    // A garment is never fine; other changes hold at any size.
    let garment = record(json!([paint("topwear"), { "op": "remove", "target": "front-hair" }]));
    assert_eq!(painted(1.0, &garment), Painted::No);
    assert_eq!(painted(2.0, &garment), Painted::No);
    // A pin taken out of the hair has the hair's pixels.
    let pin = record(json!([
        { "op": "assign", "target": "objects:pin", "label": "Pin", "from": "front-hair",
          "mask": hash, "x": 0.0, "y": 0.0 },
        paint("objects:pin"),
    ]));
    assert_eq!(painted(1.0, &pin), Painted::AsDrawn);
    assert_eq!(painted(2.0, &pin), Painted::Fine);
}

const OWNER: i32 = 7;
const VISITOR: i32 = 8;
const SECRET: &str = "finer-picture-test-secret-0123456789abcdef";
const PATH: &str = "/see-through/finer-picture";

fn png(width: u32, height: u32) -> Vec<u8> {
    // Another picture each time: the turns at enlarging are the process's.
    let id = *uuid::Uuid::new_v4().as_bytes();
    let picture = image::RgbaImage::from_fn(width, height, |x, _| {
        image::Rgba([id[x as usize % 16], id[0], id[1], 255])
    });
    let mut bytes = Cursor::new(Vec::new());
    picture
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

struct Site {
    schema: IsolatedSchema,
    app: Router,
    owner: String,
    visitor: String,
}

impl Site {
    async fn open(settings: &mut SettingsTurn) -> Option<Self> {
        let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
        let schema = IsolatedSchema::migrated(&url, "finer_picture").await;
        for sql in [
            "INSERT INTO users (id, username, is_admin, is_owner) \
             VALUES (7, 'owner', true, true), (8, 'visitor', false, false)",
            "INSERT INTO agent_persona (id, name, personality, updated_at) \
             VALUES ('site', 'Nova', '', NOW())",
        ] {
            schema.db.execute_unprepared(sql).await.unwrap();
        }
        settings.her_on().await;
        let state = AppState::new(
            schema.db.clone(),
            crate::config::AppConfig::default(),
            crate::GLOBAL_DYNAMIC_CONFIG.read().await.clone(),
        );
        let (owner, visitor) = with_test_session_secret(SECRET, async {
            let token = |id, name, own| {
                encode_session_token(&mint_session_claims(id, name, own, own, 0)).unwrap()
            };
            (
                token(OWNER, "owner", true),
                token(VISITOR, "visitor", false),
            )
        })
        .await;
        let app = crate::api::merope_rig::create_routes(state.clone()).with_state(state);
        Some(Self {
            schema,
            app,
            owner,
            visitor,
        })
    }

    /// The worn bust's portrait is `picture` from now on: its address.
    async fn portrait(&self, picture: &[u8]) -> String {
        let PictureRef::SiteMedia { url } = input::tests::in_site_media(picture) else {
            unreachable!()
        };
        self.schema
            .db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE agent_persona SET portrait_asset_id = $1",
                vec![url.clone().into()],
            ))
            .await
            .unwrap();
        url
    }

    async fn send(
        &self,
        session: &str,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, Vec<u8>) {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, format!("Bearer {session}"))
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 24)
            .await
            .unwrap();
        (status, bytes.to_vec())
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let (status, body) = self.send(&self.owner, Method::POST, path, body).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// How the finer picture of the portrait at `url` stands, none asked for.
    async fn stands(&self, url: &str) -> (StatusCode, Value) {
        let body = json!({ "sourceMasterAssetId": url, "make": false });
        self.post(PATH, body).await
    }

    /// The same, made when it is not kept and may be.
    async fn asked_for(&self, url: &str) -> (StatusCode, Value) {
        let body = json!({ "sourceMasterAssetId": url, "make": true });
        self.post(PATH, body).await
    }

    /// The finer picture of the portrait at `url` once it is there.
    async fn once_made(&self, url: &str) -> Vec<u8> {
        for _ in 0..400 {
            if self.stands(url).await == is("ready") {
                let (status, picture) = self.picture(url).await;
                assert_eq!(status, StatusCode::OK);
                return picture;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no finer picture was made of {url}");
    }

    /// Waits for the job `started` to end.
    async fn job_ended(&self, started: &Value) {
        let id = started["jobId"].as_str().expect("a job's id");
        let path = format!("/see-through/turn-keyforms/{id}");
        for _ in 0..400 {
            let (_, job) = self
                .send(&self.owner, Method::GET, &path, Value::Null)
                .await;
            let job: Value = serde_json::from_slice(&job).unwrap();
            if job["stage"] == "failed" || job["stage"] == "done" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the job {id} did not end");
    }

    /// The site's record of a job of `kind` that had the portrait at `url`
    /// decomposed, by `backend`.
    async fn job_done(&self, (kind, outfit): (&str, Option<&str>), url: &str, backend: &str) {
        let id = uuid::Uuid::new_v4().simple().to_string();
        let input = json!({ "kind": kind, "outfitId": outfit, "sourceMasterAssetId": url });
        for (sql, values) in [
            (
                "INSERT INTO rig_jobs (id, kind, caller, input, state, ledger_task_id, ended_at) \
                 VALUES ($1, $2, 'user:7', $3, 'succeeded', $1, NOW())",
                vec![id.clone().into(), kind.into(), input.into()],
            ),
            (
                "INSERT INTO rig_job_steps (job_id, seq, name, state, backend, started_at) \
                 VALUES ($1, 0, 'decomposition', 'succeeded', $2, NOW())",
                vec![id.into(), backend.into()],
            ),
        ] {
            let sql = Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, values);
            self.schema.db.execute_raw(sql).await.unwrap();
        }
    }

    /// The addresses of the finer pictures kept, the newest first.
    async fn kept(&self) -> Vec<String> {
        let sql = "SELECT url FROM media_assets WHERE state = 'ready' \
                   AND producer_key LIKE 'merope-finer-picture:%' ORDER BY created_at DESC, id DESC";
        let rows = self
            .schema
            .db
            .query_all_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
            .await
            .unwrap();
        rows.iter()
            .map(|row| row.try_get("", "url").unwrap())
            .collect()
    }

    /// The finer pictures kept deleted, their files with them.
    async fn clear(&self) {
        let media = MediaService::from_data_paths(data_paths::paths());
        for url in self.kept().await {
            let id = resolve_asset_id(&self.schema.db, &url).await.unwrap();
            media.delete(&self.schema.db, id.unwrap()).await.unwrap();
        }
    }

    async fn picture(&self, url: &str) -> (StatusCode, Vec<u8>) {
        let path = format!("{PATH}?sourceMasterAssetId={url}");
        self.send(&self.owner, Method::GET, &path, Value::Null)
            .await
    }
}

fn is(state: &str) -> (StatusCode, Value) {
    (StatusCode::OK, json!({ "state": state }))
}

/// An image provider that is never asked, and a Space `stand_in` answers for,
/// enlarging any picture to `enlarged`: its token.
async fn standing_in(settings: &mut SettingsTurn, enlarged: &[u8]) -> String {
    let token = stand_in::enlarging_to(enlarged.to_vec());
    settings
        .set(
            |config| &mut config.see_through_hf_token,
            Some(token.clone()),
        )
        .await;
    let source = crate::config::AiVendorSource {
        slug: "rig-test-images".into(),
        kind: "openai".into(),
        display_name: "Test images".into(),
        enabled: true,
        credential_mode: "own".into(),
        api_key: Some("provider-test-key".into()),
        base_url: "http://127.0.0.1:9".into(),
        ..crate::config::AiVendorSource::default()
    };
    settings
        .set(|config| &mut config.ai_vendor_sources, vec![source])
        .await;
    settings
        .set(
            |config| &mut config.ai_image_source,
            "rig-test-images".into(),
        )
        .await;
    settings
        .set(
            |config| &mut config.ai_image_model,
            "test-image-model".into(),
        )
        .await;
    token
}

/// Runs `test` on a thread with the stack the site's own have, as the debug
/// build of a whole job from its route needs: a test's thread has 2 MiB.
fn on_a_site_thread<T: Future<Output = ()> + 'static>(test: fn() -> T) {
    let run = move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(test());
    };
    let thread = std::thread::Builder::new()
        .stack_size(crate::RUNTIME_THREAD_STACK)
        .spawn(run)
        .unwrap();
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

#[test]
fn a_portrait_that_went_to_the_space_before_is_enlarged_when_asked_kept_and_given() {
    on_a_site_thread(enlarged_when_asked);
}

async fn enlarged_when_asked() {
    let mut settings = SettingsTurn::take().await;
    let enlarged = png(192, 256);
    let token = standing_in(&mut settings, &enlarged).await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    with_test_session_secret(SECRET, async {
        let url = site.portrait(&png(96, 128)).await;
        // Nothing says it left the server before: a saved enhancement may
        // have been uploaded. Nor does what asked the Space nothing, a
        // full-body set's job, or another portrait's.
        assert_eq!(site.asked_for(&url).await, is("none"));
        site.job_done(("load", None), &url, "none").await;
        site.job_done(("figure", Some("dress")), &url, "hf_space")
            .await;
        site.job_done(("bust", None), "/media/assets/other/p.png", "hf_space")
            .await;
        assert_eq!(site.asked_for(&url).await, is("none"));
        assert_eq!(stand_in::enlarged(&token), 0);

        // It was decomposed there: enlarged now, kept, and given.
        site.job_done(("bust", None), &url, "hf_space").await;
        assert_eq!(site.stands(&url).await, is("none"), "only when asked for");
        assert_eq!(site.asked_for(&url).await, is("making"));
        assert_eq!(site.once_made(&url).await, enlarged);
        assert_eq!(site.asked_for(&url).await, is("ready"));
        assert_eq!(stand_in::enlarged(&token), 1, "it is made once");

        // Its file is lost: there is none, and it is made again.
        let lost = site.kept().await;
        let public_id = lost[0].split('/').nth(3).unwrap().parse().unwrap();
        let actor = MediaActor::admin(OWNER).unwrap();
        let media = MediaService::from_data_paths(data_paths::paths());
        let name = lost[0].rsplit('/').next().unwrap();
        let found = resolve_private_asset(&site.schema.db, media.store(), public_id, name, &actor)
            .await
            .unwrap();
        let ServeOutcome::File(file) = found else {
            panic!("the finer picture is an asset");
        };
        std::fs::remove_file(&file.path).unwrap();
        assert_eq!(site.picture(&url).await.0, StatusCode::NOT_FOUND);
        assert!(site.kept().await.is_empty(), "its record goes with it");
        assert_eq!(site.asked_for(&url).await, is("making"));
        assert_eq!(site.once_made(&url).await, enlarged);
        assert_eq!(stand_in::enlarged(&token), 2);
        assert_ne!(site.kept().await, lost);

        site.clear().await;
        input::tests::out_of_site_media(&url);
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[test]
fn a_job_and_a_refit_of_the_worn_bust_have_its_portrait_enlarged() {
    on_a_site_thread(enlarged_beside_jobs);
}

async fn enlarged_beside_jobs() {
    let _slot = together::JOB_TESTS.lock().await;
    let mut settings = SettingsTurn::take().await;
    let enlarged = png(192, 256);
    let token = standing_in(&mut settings, &enlarged).await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    with_test_session_secret(SECRET, async {
        // The jobs themselves fail, the Space standing in for nothing else:
        // the portrait's finer picture is there all the same.
        let split = site.portrait(&png(96, 128)).await;
        let asked = json!({ "sourceMasterAssetId": split, "plain": true });
        let (status, body) = site.post("/see-through/turn-keyforms", asked).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        site.job_ended(&body).await;
        assert_eq!(site.once_made(&split).await, enlarged);
        assert_eq!(stand_in::enlarged(&token), 1);

        let portrait = png(96, 128);
        let kept = site.portrait(&portrait).await;
        let meta = ArchiveMeta {
            id: archive::new_id(),
            created_at: crate::clock::now(),
            outfit_id: None,
            source_master_asset_id: kept.clone(),
            source_generation_fingerprint: None,
            parent: None,
            master: String::new(),
            master_media_type: "image/png".into(),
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
        };
        let files = ArchiveFiles {
            master: portrait,
            turned: Default::default(),
            decompositions: Default::default(),
            keyforms: b"{}".to_vec(),
            baked: b"8BPS".to_vec(),
            figure: None,
        };
        let id = archive::save(&rig_jobs::Storage::site(), meta, &files)
            .await
            .unwrap();
        let path = format!("/see-through/turn-archives/{id}/refit");
        let (status, body) = site.post(&path, Value::Null).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        site.job_ended(&body).await;
        assert_eq!(site.once_made(&kept).await, enlarged);
        assert_eq!(stand_in::enlarged(&token), 2);

        archive::delete(&id).await.unwrap();
        site.clear().await;
        for url in [split, kept] {
            input::tests::out_of_site_media(&url);
        }
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn a_finer_picture_that_cannot_be_looked_at_now_is_none_this_time_and_stays_kept() {
    let mut settings = SettingsTurn::take().await;
    let token = stand_in::enlarging_to(png(16, 16));
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    let space = see_through::Space::parse("owner/space").unwrap();
    let client = see_through::SeeThroughClient::new(token.clone(), space)
        .await
        .unwrap();
    let portrait = image_generation::ImageReference::new(png(8, 8), "image/png").unwrap();
    // Media of its own: its directories are moved about.
    let root = std::env::temp_dir().join(format!("finer-{}", uuid::Uuid::new_v4().simple()));
    let kept = Kept {
        media: MediaService::new(root.clone()),
        ..Kept::of(site.schema.db.clone(), OWNER, ("", &portrait.bytes))
    };
    let asset = made(&kept, &client, &portrait).await.expect("made");
    assert_eq!(stand_in::enlarged(&token), 1);
    let (path, _) = kept.file(&asset).await.unwrap().expect("its file");
    let (directory, away) = (path.parent().unwrap(), root.join("away"));

    // The directory is away for now, then something that is none is in its
    // place (not a file that is missing: another error).
    std::fs::rename(directory, &away).unwrap();
    for in_its_place in [false, true] {
        if in_its_place {
            std::fs::write(directory, b"none").unwrap();
        }
        assert!(kept.asset().await.is_err());
        assert!(made(&kept, &client, &portrait).await.is_none());
        assert_eq!(site.kept().await, [asset.url.clone()]);
    }
    std::fs::remove_file(directory).unwrap();
    std::fs::rename(&away, directory).unwrap();
    let back = kept.asset().await.unwrap().expect("back again");
    assert_eq!(back.id, asset.id);
    assert_eq!(stand_in::enlarged(&token), 1, "it was not made again");

    // Cut short, it is no picture: let go, and made again.
    std::fs::write(&path, b"cut").unwrap();
    assert!(kept.asset().await.unwrap().is_none());
    assert!(site.kept().await.is_empty());
    assert!(made(&kept, &client, &portrait).await.is_some());
    assert_eq!(stand_in::enlarged(&token), 2);

    std::fs::remove_dir_all(&root).unwrap();
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn the_worn_portraits_finer_picture_stays_however_old_it_is() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    let worn = png(8, 8);
    let url = site.portrait(&worn).await;
    let keep = async |portrait: &[u8]| {
        let kept = Kept::of(site.schema.db.clone(), OWNER, ("", portrait));
        kept.keep(png(16, 16)).await.expect("kept").url
    };
    let oldest = keep(&worn).await;
    let mut others = Vec::new();
    for nth in 0..figure_picture::KEEP + 1 {
        others.push(keep(&[nth as u8]).await);
    }
    // The newest of the others, and the worn one's, the last of them all.
    others.reverse();
    others.truncate(figure_picture::KEEP - 1);
    others.push(oldest);
    assert_eq!(site.kept().await, others);

    site.clear().await;
    input::tests::out_of_site_media(&url);
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn only_the_newest_finer_pictures_stay_and_nothing_else_is_deleted() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    let db = &site.schema.db;
    let media = MediaService::from_data_paths(data_paths::paths());
    let of_site = |source| MediaContext::site(MediaActor::admin(OWNER).unwrap(), source);
    let stored = async |ctx: MediaContext| {
        let input = NewMediaBytes {
            max_bytes: MAX_BYTES,
            claimed_mime: "image/png".to_owned(),
            filename: "portrait".to_owned(),
            derived_from_id: None,
            exposure: MediaExposure::Private,
            bytes: png(8, 8).into(),
        };
        media.create_from_bytes(db, ctx, input).await.unwrap()
    };
    // The portrait they are of, and what else this site generated before them.
    let portrait = stored(of_site(MediaSource::Generated)).await;
    let other =
        stored(of_site(MediaSource::Generated).with_producer_key("merope-own-face:a")).await;

    let mut made = Vec::new();
    for nth in 0..figure_picture::KEEP + 2 {
        let bytes = [nth as u8];
        let kept = Kept::of(db.clone(), OWNER, (portrait.url.as_str(), &bytes));
        let asset = kept.keep(png(16, 16)).await.expect("kept");
        assert_eq!(asset.derived_from_id, Some(portrait.id));
        made.push(asset.url);
    }
    made.reverse();
    made.truncate(figure_picture::KEEP);
    assert_eq!(site.kept().await, made);
    for asset in [&portrait, &other] {
        let actor = MediaActor::admin(OWNER).unwrap();
        let name = asset.url.rsplit('/').next().unwrap();
        let found = resolve_private_asset(db, media.store(), asset.public_id, name, &actor)
            .await
            .unwrap();
        assert!(matches!(found, ServeOutcome::File(file) if file.path.is_file()));
        media.delete(db, asset.id).await.unwrap();
    }
    site.clear().await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn the_page_is_told_how_the_finer_picture_stands_and_given_it() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    with_test_session_secret(SECRET, async {
        // Fine enough itself.
        let fine = site.portrait(&png(2000, 2700)).await;
        assert_eq!(site.stands(&fine).await, is("original"));
        assert_eq!(site.picture(&fine).await.0, StatusCode::NOT_FOUND);

        // Not made, being made, and just failed.
        let small = png(96, 128);
        let url = site.portrait(&small).await;
        assert_eq!(site.stands(&url).await, is("none"));
        let storage = rig_jobs::Storage::site();
        let turn = enlarging_turn(&storage, &small);
        let mut failed_at = turn.lock().await;
        assert_eq!(site.stands(&url).await, is("making"));
        *failed_at = Some(Instant::now());
        drop(failed_at);
        site.job_done(("bust", None), &url, "hf_space").await;
        assert_eq!(
            site.asked_for(&url).await,
            is("none"),
            "one that just failed is not tried again"
        );

        // Kept once, and found by the portrait's own bytes.
        let kept = Kept::of(site.schema.db.clone(), OWNER, (url.as_str(), &small));
        let enlarged = png(192, 256);
        let first = kept.keep(enlarged.clone()).await.expect("kept");
        let again = kept.keep(png(192, 256)).await.expect("kept already");
        assert_eq!(first.public_id, again.public_id);
        assert_eq!(first.derived_from_id, None, "its portrait is no asset");
        assert_eq!(site.stands(&url).await, is("ready"));
        assert_eq!(site.picture(&url).await, (StatusCode::OK, enlarged));

        // Only the owner's to ask, and only of the portrait there is.
        let asked = json!({ "sourceMasterAssetId": url, "make": true });
        for (method, path) in [
            (Method::POST, PATH.to_owned()),
            (Method::GET, format!("{PATH}?sourceMasterAssetId={url}")),
        ] {
            let (status, _) = site.send(&site.visitor, method, &path, asked.clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        let newer = site.portrait(&png(96, 128)).await;
        assert_eq!(site.stands(&url).await.0, StatusCode::CONFLICT);
        assert_eq!(site.picture(&url).await.0, StatusCode::CONFLICT);
        assert_eq!(site.stands(&newer).await, is("none"));

        kept.media.delete(&site.schema.db, first.id).await.unwrap();
        for url in [fine, url, newer] {
            input::tests::out_of_site_media(&url);
        }
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}
