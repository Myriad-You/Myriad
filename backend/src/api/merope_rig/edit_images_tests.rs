//! `PUT` and `GET /edit-images/{hash}` as the site routes them (`edit_images::routes`), called in
//! place behind the auth layer: the claims it would have left are given to the handlers here, so
//! the auth middleware itself is not run. Only the site owner reaches them (and only hers is the
//! body read), an image is kept only under its own hash, a body past the limit is answered 413
//! with its code, sending one twice keeps one, and asking for one not kept is answered 404. The
//! owner is read from a database that answers only the owner query (no database is needed); the
//! images go to a directory of the test's own (`TEST_ROOT`).

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Extension, Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use myriad_figure_edit::image_id;
use sea_orm::{
    Database, DatabaseConnection, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow,
    Statement,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use super::edit_images::{EDIT_IMAGE_MAX, TEST_READ_WITHIN, TEST_ROOT, routes};
use crate::{middleware::auth::Claims, services::principal::SITE_OWNER_ID_SQL};

const OWNER: i32 = 7;

/// A database that knows only who owns the site: `OWNER`.
#[derive(Debug)]
struct OwnerOnly;

#[async_trait::async_trait]
impl ProxyDatabaseTrait for OwnerOnly {
    async fn query(&self, statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        if statement.sql == SITE_OWNER_ID_SQL {
            return Ok(vec![ProxyRow {
                values: BTreeMap::from([("id".to_owned(), sea_orm::Value::from(OWNER))]),
            }]);
        }
        Err(DbErr::Custom(format!("not asked here: {}", statement.sql)))
    }

    async fn execute(&self, statement: Statement) -> Result<ProxyExecResult, DbErr> {
        Err(DbErr::Custom(format!(
            "not written here: {}",
            statement.sql
        )))
    }
}

/// Claims as the auth boundary leaves them for `sub`: a user's id, or a signed guest's (negative).
fn claims(sub: i32) -> Claims {
    Claims {
        sub: sub.to_string(),
        username: "someone".into(),
        is_admin: sub == OWNER,
        is_owner: sub == OWNER,
        exp: i64::MAX,
        iat: 0,
        tv: 0,
        subject: crate::middleware::auth::AuthSubject::from_test_sub(&sub.to_string()),
    }
}

/// The routes over a directory of the test's own, removed when dropped; her switches
/// (`merope_enabled`, `pro_enabled`) on for the test, `DYNAMIC_CONFIG_TURN` held while it lives,
/// and put back as they were after it (`done`).
struct Site {
    db: DatabaseConnection,
    root: PathBuf,
    /// `merope_enabled` and `pro_enabled` as they were, until put back (`done`).
    switches: Option<(bool, bool)>,
    _turn: tokio::sync::MutexGuard<'static, ()>,
}

impl Site {
    /// The test is over: her switches put back as they were, the turn still held.
    async fn done(mut self) {
        if let Some((merope, pro)) = self.switches.take() {
            let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
            config.merope_enabled = merope;
            config.pro_enabled = pro;
        }
    }

    async fn new() -> Self {
        let turn = super::DYNAMIC_CONFIG_TURN.lock().await;
        let switches = {
            let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
            let switches = (config.merope_enabled, config.pro_enabled);
            config.merope_enabled = true;
            config.pro_enabled = true;
            switches
        };
        let db = Database::connect_proxy(DbBackend::Postgres, Arc::new(Box::new(OwnerOnly)))
            .await
            .unwrap();
        let root =
            std::env::temp_dir().join(format!("myriad-edit-images-{}", Uuid::new_v4().simple()));
        Self {
            db,
            root,
            switches: Some(switches),
            _turn: turn,
        }
    }

    /// `method` on `/edit-images/{hash}` as `sub`: its status, its body as JSON (null when it is
    /// not), its bytes and its content type.
    async fn call(
        &self,
        sub: i32,
        method: Method,
        hash: &str,
        body: impl Into<Body>,
    ) -> (StatusCode, Value, Vec<u8>, Option<String>) {
        self.call_with(sub, method, hash, &[], body).await
    }

    /// `call` with these headers besides.
    async fn call_with(
        &self,
        sub: i32,
        method: Method,
        hash: &str,
        headers: &[(header::HeaderName, &str)],
        body: impl Into<Body>,
    ) -> (StatusCode, Value, Vec<u8>, Option<String>) {
        let app: Router = Router::new()
            .route("/edit-images/{hash}", routes())
            .layer(Extension(claims(sub)))
            .with_state(self.db.clone());
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/edit-images/{hash}"))
            .header(header::CONTENT_TYPE, "image/png");
        for (name, value) in headers {
            request = request.header(name, *value);
        }
        let request = request.body(body.into()).unwrap();
        let response = TEST_ROOT
            .scope(self.root.clone(), app.oneshot(request))
            .await
            .unwrap();
        let status = response.status();
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, json, bytes, content_type)
    }

    async fn put(&self, sub: i32, hash: &str, png: &[u8]) -> (StatusCode, Value) {
        let (status, json, _, _) = self.call(sub, Method::PUT, hash, png.to_vec()).await;
        (status, json)
    }

    /// The files in the directory, sorted (none while it was never made).
    fn files(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(&self.root)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
        // Only where the test did not put them back itself (it panicked), as `ConfigPutBack`
        // does: the turn is still held (fields drop after this).
        if let Some((merope, pro)) = self.switches.take()
            && let Ok(mut config) = crate::GLOBAL_DYNAMIC_CONFIG.try_write()
        {
            config.merope_enabled = merope;
            config.pro_enabled = pro;
        }
    }
}

/// A PNG's first bytes as an edit image's must be: the signature and IHDR of 8-bit RGBA, not
/// interlaced. `variant` makes another image of the same size.
fn png(width: u32, height: u32, variant: u8) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, variant]);
    bytes
}

#[tokio::test]
async fn only_the_site_owner_puts_or_gets_an_image() {
    let site = Site::new().await;
    let image = png(3, 2, 0);
    let hash = image_id(&image);
    // Another user of the site: 403. A signed guest, who is no user: 401.
    for (sub, status, code) in [
        (8, StatusCode::FORBIDDEN, json!("site_owner_required")),
        (-3, StatusCode::UNAUTHORIZED, json!("unauthorized")),
    ] {
        let (put, body) = site.put(sub, &hash, &image).await;
        assert_eq!(
            (put, &body["code"]),
            (status, &code),
            "PUT as {sub}: {body}"
        );
        let (get, body, _, _) = site.call(sub, Method::GET, &hash, Vec::new()).await;
        assert_eq!(
            (get, &body["code"]),
            (status, &code),
            "GET as {sub}: {body}"
        );
    }
    // Not over the limit either: who may send it is asked first, and another's body is not read.
    let (put, body) = site.put(8, &hash, &vec![0; EDIT_IMAGE_MAX + 1]).await;
    assert_eq!(put, StatusCode::FORBIDDEN, "{body}");
    let read = Arc::new(AtomicBool::new(false));
    let watched = {
        let read = read.clone();
        let image = image.clone();
        Body::from_stream(futures::stream::once(async move {
            read.store(true, Ordering::SeqCst);
            Ok::<_, std::io::Error>(image)
        }))
    };
    let (put, body, _, _) = site.call(8, Method::PUT, &hash, watched).await;
    assert_eq!(put, StatusCode::FORBIDDEN, "{body}");
    assert!(!read.load(Ordering::SeqCst), "another's body is not read");
    assert!(site.files().is_empty(), "nothing kept: {:?}", site.files());
    // The owner is let through.
    assert_eq!(site.put(OWNER, &hash, &image).await.0, StatusCode::OK);
    site.done().await;
}

#[tokio::test]
async fn an_image_is_kept_only_under_its_own_hash() {
    let site = Site::new().await;
    let image = png(3, 2, 0);
    let other = image_id(&png(3, 2, 1));
    let (status, body) = site.put(OWNER, &other, &image).await;
    assert_eq!(
        (status, &body["code"], &body["images"]),
        (
            StatusCode::BAD_REQUEST,
            &json!("edit_image_invalid"),
            &json!([other])
        ),
        "{body}"
    );
    // A path that is no hash names nothing, and is not echoed back.
    for hash in ["ABC", &image_id(&image).to_uppercase(), "..%2Fx"] {
        let (status, body) = site.put(OWNER, hash, &image).await;
        assert_eq!(
            (status, &body["code"], &body["images"]),
            (
                StatusCode::BAD_REQUEST,
                &json!("edit_image_invalid"),
                &json!([])
            ),
            "{hash}: {body}"
        );
    }
    assert!(site.files().is_empty(), "nothing kept: {:?}", site.files());
    site.done().await;
}

#[tokio::test]
async fn a_body_past_the_limit_is_refused_with_its_code_and_nothing_is_left() {
    let site = Site::new().await;
    let hash = image_id(&png(3, 2, 0));
    let (status, body) = site.put(OWNER, &hash, &vec![0; EDIT_IMAGE_MAX + 1]).await;
    assert_eq!(
        (status, &body["code"], &body["maxBytes"]),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!("edit_image_too_large"),
            &json!(EDIT_IMAGE_MAX)
        ),
        "{body}"
    );
    assert!(site.files().is_empty(), "nothing kept: {:?}", site.files());
    // One that says it is longer is refused before it is read.
    let (status, body, _, _) = site
        .call_with(
            OWNER,
            Method::PUT,
            &hash,
            &[(header::CONTENT_LENGTH, &(EDIT_IMAGE_MAX + 1).to_string())],
            Vec::new(),
        )
        .await;
    assert_eq!(
        (status, &body["code"]),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            &json!("edit_image_too_large")
        ),
        "{body}"
    );
    // At the limit it is read, and refused only as the image it is not.
    let (status, body) = site.put(OWNER, &hash, &vec![0; EDIT_IMAGE_MAX]).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::BAD_REQUEST, &json!("edit_image_invalid")),
        "{body}"
    );
    site.done().await;
}

#[tokio::test]
async fn a_body_cut_off_while_it_is_sent_is_refused_and_nothing_is_left() {
    let site = Site::new().await;
    let image = png(3, 2, 0);
    let hash = image_id(&image);
    let half = image[..image.len() / 2].to_vec();
    let cut_off = Body::from_stream(futures::stream::iter([
        Ok::<_, std::io::Error>(half),
        Err(std::io::ErrorKind::ConnectionReset.into()),
    ]));
    let (status, body, _, _) = site.call(OWNER, Method::PUT, &hash, cut_off).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::BAD_REQUEST, &json!("media_upload_unreadable")),
        "{body}"
    );
    assert!(site.files().is_empty(), "nothing kept: {:?}", site.files());
    site.done().await;
}

/// A body that never comes is given up on at the read's deadline: a second for this request
/// (`TEST_READ_WITHIN`), on the real clock, and the test fails rather than waits should the
/// deadline be gone.
#[tokio::test]
async fn a_body_not_sent_in_time_is_refused_and_nothing_is_left() {
    let site = Site::new().await;
    let hash = image_id(&png(3, 2, 0));
    let stalled = Body::from_stream(futures::stream::pending::<Result<Vec<u8>, std::io::Error>>());
    let (status, body, _, _) = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        TEST_READ_WITHIN.scope(
            std::time::Duration::from_secs(1),
            site.call(OWNER, Method::PUT, &hash, stalled),
        ),
    )
    .await
    .expect("the read's own deadline answers first");
    assert_eq!(
        (status, &body["code"], &body["seconds"]),
        (
            StatusCode::REQUEST_TIMEOUT,
            &json!("edit_image_timed_out"),
            &json!(1)
        ),
        "{body}"
    );
    assert!(site.files().is_empty(), "nothing kept: {:?}", site.files());
    site.done().await;
}

#[tokio::test]
async fn sending_an_image_twice_keeps_one_and_it_is_read_back() {
    let site = Site::new().await;
    let image = png(3, 2, 0);
    let hash = image_id(&image);
    for _ in 0..2 {
        let (status, body) = site.put(OWNER, &hash, &image).await;
        assert_eq!((status, &body), (StatusCode::OK, &json!({ "image": hash })));
    }
    assert_eq!(site.files(), vec![format!("{hash}.png")]);
    let (status, _, bytes, content_type) = site.call(OWNER, Method::GET, &hash, Vec::new()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(content_type.as_deref(), Some("image/png"));
    assert_eq!(bytes, image);
    site.done().await;
}

#[tokio::test]
async fn an_image_not_kept_is_not_found() {
    let site = Site::new().await;
    let kept = png(3, 2, 0);
    assert_eq!(
        site.put(OWNER, &image_id(&kept), &kept).await.0,
        StatusCode::OK
    );
    let (status, body, _, _) = site
        .call(OWNER, Method::GET, &image_id(&png(3, 2, 1)), Vec::new())
        .await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::NOT_FOUND, &json!("edit_image_missing")),
        "{body}"
    );
    // A file cut short is not the image.
    std::fs::write(
        site.root.join(format!("{}.png", image_id(&kept))),
        &kept[..10],
    )
    .unwrap();
    let (status, body, _, _) = site
        .call(OWNER, Method::GET, &image_id(&kept), Vec::new())
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    // A path that is no hash: refused, not looked for.
    let (status, body, _, _) = site.call(OWNER, Method::GET, "nope", Vec::new()).await;
    assert_eq!(
        (status, &body["code"]),
        (StatusCode::BAD_REQUEST, &json!("edit_image_invalid")),
        "{body}"
    );
    site.done().await;
}
