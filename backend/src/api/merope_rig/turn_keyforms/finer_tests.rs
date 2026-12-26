//! Unit tests for `finer.rs`, and its routes through the site's own
//! (`create_routes`) on a real database (an isolated schema; skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`). Nothing here asks the Space.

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
fn a_head_painted_over_on_a_plain_package_keeps_it_plain() {
    let hash = "a".repeat(64);
    let paint =
        |target: &str| json!({ "op": "replace", "target": target, "of": hash, "image": hash });
    let hair = record(json!([paint("front-hair")]));
    assert!(painted_as_drawn(&package(1.0), 1000, &hair));
    // Painted on a package that was fine already, it needs the fine one again.
    assert!(!painted_as_drawn(&package(2.0), 1000, &hair));
    // A garment is never fine; other changes hold at any size.
    let garment = record(json!([paint("topwear"), { "op": "remove", "target": "front-hair" }]));
    assert!(!painted_as_drawn(&package(1.0), 1000, &garment));
    // A pin taken out of the hair has the hair's pixels.
    let pin = record(json!([
        { "op": "assign", "target": "objects:pin", "label": "Pin", "from": "front-hair",
          "mask": hash, "x": 0.0, "y": 0.0 },
        paint("objects:pin"),
    ]));
    assert!(painted_as_drawn(&package(1.0), 1000, &pin));
    assert!(!painted_as_drawn(&package(2.0), 1000, &pin));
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
            crate::config::DynamicConfig::default(),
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

    /// How the finer picture of the portrait at `url` stands, none asked for.
    async fn stands(&self, url: &str) -> (StatusCode, Value) {
        let body = json!({ "sourceMasterAssetId": url, "make": false });
        let (status, body) = self.send(&self.owner, Method::POST, PATH, body).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn picture(&self, url: &str) -> (StatusCode, Vec<u8>) {
        let path = format!("{PATH}?sourceMasterAssetId={url}");
        self.send(&self.owner, Method::GET, &path, Value::Null)
            .await
    }
}

#[tokio::test]
async fn the_page_is_told_how_the_finer_picture_stands_and_given_it() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    with_test_session_secret(SECRET, async {
        let is = |state: &str| (StatusCode::OK, json!({ "state": state }));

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
        let asked = json!({ "sourceMasterAssetId": url, "make": true });
        let (status, body) = site
            .send(&site.owner, Method::POST, PATH, asked.clone())
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({ "state": "none" }),
            "one that just failed is not tried again"
        );

        // Kept once, and found by the portrait's own bytes.
        let kept = Kept::of(site.schema.db.clone(), OWNER, &small);
        let enlarged = png(192, 256);
        let first = kept.keep(enlarged.clone()).await.expect("kept");
        let again = kept.keep(png(192, 256)).await.expect("kept already");
        assert_eq!(first.public_id, again.public_id);
        assert_eq!(site.stands(&url).await, is("ready"));
        assert_eq!(site.picture(&url).await, (StatusCode::OK, enlarged));

        // Only the owner's to ask, and only of the portrait there is.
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
