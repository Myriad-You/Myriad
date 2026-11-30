//! The rig API's jobs over HTTP, through the site's router with the key gate
//! in front, against a database: a tenant supplies a picture, runs a job of
//! it and fetches the result from its own archive; the same key gives the
//! same job; quotas and full places refuse with their codes; a running job
//! is cancelled; and no route reaches another tenant's or the site's jobs,
//! pictures or storage. Nothing asks the Space or a paid provider: what the
//! Space would make is cached in the tenant's storage, and the image
//! provider is a local listener that never answers.

use std::io::Cursor;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, header};
use sea_orm::ConnectionTrait;
use tower::ServiceExt;

use super::super::{TurnCache, archive, together::JOB_TESTS};
use super::*;
use crate::db::IsolatedSchema;
use crate::services::rig_api::{keys, tenants};
use crate::services::rig_site::RigSite;

async fn schema(prefix: &str) -> Option<IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared(
            "INSERT INTO users (id, username, is_admin, is_owner) VALUES (7, 'owner', true, true); \
             INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_at_once', '1')",
        )
        .await
        .unwrap();
    Some(schema)
}

/// A tenant of user 7's with `overrides` and a key of its: its id and the key.
async fn tenant(db: &DatabaseConnection, overrides: tenants::Overrides) -> (String, String) {
    let now = crate::clock::now();
    let tenant = tenants::create(db, 7, "Studio", overrides, now)
        .await
        .unwrap();
    let (_, secret) = keys::issue(db, &tenant.id, "ci", None, Some(7), now)
        .await
        .unwrap();
    (tenant.id, secret)
}

/// The site's router, its settings `config`: a test's own, never the
/// process's (`GLOBAL_DYNAMIC_CONFIG`), so tests running side by side do
/// not see one another's.
fn app_with(db: &DatabaseConnection, config: crate::config::DynamicConfig) -> Router {
    crate::router::test_api_router(crate::state::AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        config,
    ))
}

fn app(db: &DatabaseConnection) -> Router {
    app_with(db, crate::config::DynamicConfig::default())
}

/// A process running rig jobs over `db` with `config` for its settings, as
/// the resumer's tick is given it: a test's own, never the process's.
fn shared(db: &DatabaseConnection, config: &crate::config::DynamicConfig) -> RigSite {
    RigSite::alone(db, config.clone(), true)
}

struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
    bytes: Vec<u8>,
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    key: &str,
    headers: &[(&str, &str)],
    body: Body,
) -> Answer {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {key}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut request = request.body(body).unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            [192, 0, 2, 7],
            40000,
        ))));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 64 << 20)
        .await
        .unwrap()
        .to_vec();
    Answer {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        bytes,
    }
}

async fn get(app: &Router, uri: &str, key: &str) -> Answer {
    call(app, Method::GET, uri, key, &[], Body::empty()).await
}

async fn post_json(
    app: &Router,
    uri: &str,
    key: &str,
    idempotency: Option<&str>,
    body: Value,
) -> Answer {
    let mut headers = vec![("content-type", "application/json")];
    if let Some(key) = idempotency {
        headers.push(("idempotency-key", key));
    }
    call(
        app,
        Method::POST,
        uri,
        key,
        &headers,
        Body::from(body.to_string()),
    )
    .await
}

/// Taken by every test's supply, and held whole by the one that holds every
/// turn at reading pictures (they are the process's), so that no other
/// test's supply is refused meanwhile.
static UPLOAD_TURNS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

async fn supply(app: &Router, key: &str, picture: Vec<u8>) -> Answer {
    let _turns = UPLOAD_TURNS.read().await;
    supply_now(app, key, picture).await
}

async fn supply_now(app: &Router, key: &str, picture: Vec<u8>) -> Answer {
    call(
        app,
        Method::POST,
        "/rig-api/v1/pictures",
        key,
        &[("content-type", "image/png")],
        Body::from(picture),
    )
    .await
}

/// A 512x640 picture of a size the API takes, unlike any other this helper
/// makes: its first row holds all sixteen bytes of a fresh random id, so two
/// pictures share a content id only if two ids do.
fn portrait() -> Vec<u8> {
    let id = *uuid::Uuid::new_v4().as_bytes();
    let mut picture = image::RgbaImage::new(512, 640);
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        let seed = if y == 0 { id[x as usize % 16] } else { id[0] };
        *pixel = image::Rgba([(x % 251) as u8, (y % 241) as u8, seed, 255]);
    }
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// A PSD's header as the Space writes it, of a canvas `width` by `height`,
/// and a few bytes past it.
fn psd(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"8BPS\x00\x01\x00\x00\x00\x00\x00\x00\x00\x03".to_vec();
    bytes.extend(height.to_be_bytes());
    bytes.extend(width.to_be_bytes());
    bytes.extend(b"\x00\x08\x00\x03 tenant");
    bytes
}

/// The site's settings for jobs as a test has them: an image provider at
/// `provider` (a local address), and a Space token of the right shape that
/// is never sent, since what the Space would make is cached.
fn configured(provider: &str) -> crate::config::DynamicConfig {
    crate::config::DynamicConfig {
        ai_image_source: "rig-api-test-images".into(),
        ai_image_model: "test-image-model".into(),
        ai_vendor_sources: vec![crate::config::AiVendorSource {
            slug: "rig-api-test-images".into(),
            kind: "openai".into(),
            display_name: "Test images".into(),
            enabled: true,
            credential_mode: "own".into(),
            api_key: Some("provider-test-key".into()),
            base_url: provider.into(),
            ..crate::config::AiVendorSource::default()
        }],
        see_through_hf_token: Some("hf_testtokentesttokentesttoken".into()),
        ..crate::config::DynamicConfig::default()
    }
}

/// The front decomposition of `picture` cached in `storage` as `config`'s
/// providers key it, as a job of it before would have left it: a plain
/// split, or a bust's front, asks the Space nothing.
async fn front_cached(
    config: &crate::config::DynamicConfig,
    storage: &rig_jobs::Storage,
    picture: &[u8],
    psd: &[u8],
) {
    let generation = image_generation::config_from_dynamic(config).unwrap();
    let space = see_through::configured_space(config).name().to_owned();
    let cache = TurnCache::for_master(
        storage,
        picture,
        &generation,
        &space,
        see_through::DecomposeOptions::default(),
    );
    cache.write("decomposition-0.psd", psd).await;
    cache.write("decomposition-0.checked", b"checked").await;
}

async fn until_ended(app: &Router, id: &str, key: &str) -> Value {
    for _ in 0..200 {
        let job = get(app, &format!("/rig-api/v1/jobs/{id}"), key).await;
        assert_eq!(job.status, StatusCode::OK, "{}", job.body);
        let status = job.body["job"]["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if ["succeeded", "failed", "cancelled"].contains(&status.as_str()) {
            return job.body["job"].clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job did not end");
}

/// The jobs counted against every tenant's periods.
async fn counted(db: &DatabaseConnection) -> i64 {
    db.query_one_raw(sea_orm::Statement::from_string(
        sea_orm::DbBackend::Postgres,
        "SELECT COALESCE(SUM(jobs), 0)::BIGINT AS n FROM rig_api_job_usage",
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get::<i64>("", "n")
    .unwrap()
}

fn tenant_storage(id: &str) -> rig_jobs::Storage {
    Owner::Tenant {
        tenant_id: crate::services::rig_jobs::TenantId::parse(id).unwrap(),
    }
    .storage()
}

#[tokio::test]
async fn a_tenant_runs_a_job_of_its_own_picture_and_fetches_the_result_from_its_archive() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_plain").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let whole = portrait();
    let supplied = supply(&app, &key, whole.clone()).await;
    assert_eq!(supplied.status, StatusCode::CREATED, "{}", supplied.body);
    let picture = supplied.body["picture"]["id"].as_str().unwrap().to_owned();
    assert_eq!(supplied.body["picture"]["mediaType"], json!("image/png"));
    let split = psd(1088, 1664);
    front_cached(&config, &tenant_storage(&tenant_id), &whole, &split).await;

    let asked = json!({ "picture": picture, "make": "plain" });
    let created = post_json(&app, "/rig-api/v1/jobs", &key, Some("k-1"), asked.clone()).await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created.body["job"]["make"], json!("plain"));
    assert_eq!(created.body["job"]["picture"], json!(picture));
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    // Its last progress is its end, whatever step it showed last.
    assert_eq!(ended["stage"], json!("done"));
    assert_eq!(ended["progress"]["done"], ended["progress"]["total"]);
    assert_eq!(ended["refunded"], json!(false));
    // Everything it needed was in the cache: its step is recorded as asking
    // no backend, and the job as served from the tenant's earlier work.
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    assert!(!steps.is_empty(), "its steps are recorded");
    assert!(
        steps
            .iter()
            .all(|step| step.backend == "none" && step.backend_target.is_none()),
        "{steps:?}"
    );
    assert_eq!(ended["servedFromCache"], json!(true));
    assert_eq!(ended["notKept"], json!(false));
    assert_eq!(ended["resultKeptUntil"], Value::Null);
    // The result's canvas, and the submitted 512x640 picture on it: scaled
    // by 1088/512 to 1088x1360, centred top to bottom.
    assert_eq!(
        (&ended["result"]["canvas"], &ended["result"]["placement"]),
        (
            &json!({ "width": 1088, "height": 1664 }),
            &json!({ "x": 0, "y": 152, "width": 1088, "height": 1360 })
        ),
        "{ended}"
    );
    assert_eq!(
        ended["result"]["psd"],
        json!(format!("/rig-api/v1/jobs/{id}/result/psd"))
    );
    // The result, from the tenant's own archive, after a restart: nothing of
    // the job is left in this process's memory.
    live::JOBS.lock().unwrap().clear();
    let psd = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!(psd.status, StatusCode::OK);
    assert_eq!(psd.bytes, split);
    let disposition = psd.headers[header::CONTENT_DISPOSITION].to_str().unwrap();
    assert!(disposition.starts_with("attachment"), "{disposition}");
    // Streamed from the archive's file: a range of it is answered as one.
    let part = call(
        &app,
        Method::GET,
        &format!("/rig-api/v1/jobs/{id}/result/psd"),
        &key,
        &[("range", "bytes=0-3")],
        Body::empty(),
    )
    .await;
    assert_eq!(
        (part.status, part.bytes.as_slice()),
        (StatusCode::PARTIAL_CONTENT, &b"8BPS"[..])
    );
    // A range past its end is refused with a code, and nothing asks it into a 304.
    let past = call(
        &app,
        Method::GET,
        &format!("/rig-api/v1/jobs/{id}/result/psd"),
        &key,
        &[("range", "bytes=100000-200000")],
        Body::empty(),
    )
    .await;
    assert_eq!(
        (past.status, past.body["code"].clone()),
        (
            StatusCode::RANGE_NOT_SATISFIABLE,
            json!("rig_api_result_range_invalid")
        )
    );
    assert!(!past.headers.contains_key(header::CONTENT_DISPOSITION));
    let again = call(
        &app,
        Method::GET,
        &format!("/rig-api/v1/jobs/{id}/result/psd"),
        &key,
        &[("if-modified-since", "Sat, 01 Jan 2050 00:00:00 GMT")],
        Body::empty(),
    )
    .await;
    assert_eq!(again.status, StatusCode::OK);
    let keys = get(&app, &format!("/rig-api/v1/jobs/{id}/result/keys"), &key).await;
    assert_eq!(keys.status, StatusCode::OK);
    // A plain split has no keys to give: its keys are `null`, in the
    // envelope that says their format and version.
    assert_eq!(
        keys.body,
        json!({ "format": KEYS_FORMAT, "version": KEYS_VERSION, "keys": null })
    );
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    let archive_id = archive::of_result_ref(row.result_ref.as_deref().unwrap())
        .unwrap()
        .to_owned();
    assert!(
        archive::archive_root(&tenant_storage(&tenant_id))
            .join(&archive_id)
            .is_dir()
    );
    assert!(!archive::site_root().join(&archive_id).exists());
    // The same key and body give the same job; another body under it is refused.
    assert_eq!(counted(&db).await, 1);
    let again = post_json(&app, "/rig-api/v1/jobs", &key, Some("k-1"), asked).await;
    assert_eq!(
        (again.status, again.body["job"]["id"].clone()),
        (StatusCode::OK, json!(id))
    );
    assert_eq!(counted(&db).await, 1, "a replay is not counted again");
    let other = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        Some("k-1"),
        json!({ "picture": picture, "make": "bust" }),
    )
    .await;
    assert_eq!(other.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(other.body["code"], json!("rig_api_idempotency_key_reused"));
    assert_eq!(counted(&db).await, 1, "a key refused is not counted");
    let listed = get(&app, "/rig-api/v1/jobs", &key).await;
    assert_eq!(listed.body["jobs"][0]["id"], json!(id));
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// A 512x640 JPEG whose EXIF says to turn it a quarter clockwise
/// (orientation 6): upright, it is 640x512.
fn turned_jpeg() -> Vec<u8> {
    let id = *uuid::Uuid::new_v4().as_bytes();
    let picture = image::RgbImage::from_fn(512, 640, |x, y| {
        image::Rgb([(x % 251) as u8, (y % 241) as u8, id[(x as usize) % 16]])
    });
    let mut jpeg = Vec::new();
    image::DynamicImage::ImageRgb8(picture)
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .unwrap();
    // APP1: `Exif`, a big-endian TIFF header, one IFD entry (Orientation = 6).
    let mut exif = b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01".to_vec();
    exif.extend(b"\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0");
    let mut segment = vec![0xff, 0xe1];
    segment.extend(((exif.len() + 2) as u16).to_be_bytes());
    segment.extend(exif);
    [&jpeg[..2], &segment[..], &jpeg[2..]].concat()
}

#[tokio::test]
async fn a_turned_jpegs_placement_is_of_the_upright_pixels_the_space_was_sent() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_turned_jpeg").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    let jpeg = turned_jpeg();
    let supplied = supply(&app, &key, jpeg.clone()).await;
    assert_eq!(supplied.status, StatusCode::CREATED, "{}", supplied.body);
    let picture = supplied.body["picture"]["id"].as_str().unwrap().to_owned();
    let upright = super::super::input::upright(
        image_generation::ImageReference::new(jpeg.clone(), "image/jpeg").unwrap(),
    )
    .unwrap();
    assert_eq!(
        image::load_from_memory(&upright.bytes)
            .unwrap()
            .into_rgb8()
            .dimensions(),
        (640, 512)
    );
    // An opaque picture turned is written as a JPEG, near its own size.
    assert_eq!(upright.media_type, "image/jpeg");
    assert!(
        upright.bytes.len() < jpeg.len() * 2,
        "{} bytes",
        upright.bytes.len()
    );
    // The split is cached for the pixels as sent; one of the picture as
    // stored would be taken instead were it sent unturned.
    front_cached(&config, &storage, &upright.bytes, &psd(1088, 1664)).await;
    front_cached(&config, &storage, &jpeg, &psd(1088, 1664)).await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    // 640x512 scaled by 1088/640 to 1088x870, centred top to bottom.
    assert_eq!(
        ended["result"]["placement"],
        json!({ "x": 0, "y": 397, "width": 1088, "height": 870 }),
        "{ended}"
    );
    let _ = std::fs::remove_dir_all(storage.root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_result_its_archive_could_not_keep_is_said_not_kept() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_not_kept").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &storage, &whole, &psd(1088, 1664)).await;
    // Its archive cannot be written: a file stands where the directory goes.
    std::fs::write(archive::archive_root(&storage), b"not a directory").unwrap();
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (&ended["status"], &ended["notKept"]),
        (&json!("succeeded"), &json!(true)),
        "{ended}"
    );
    let listed = get(&app, "/rig-api/v1/jobs", &key).await;
    assert_eq!(listed.body["jobs"][0]["notKept"], json!(true));
    // Kept apart for a day from its end, and said so.
    let ended_at: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(ended["endedAt"].clone()).unwrap();
    let until: chrono::DateTime<chrono::Utc> =
        serde_json::from_value(ended["resultKeptUntil"].clone()).unwrap();
    assert_eq!(until - ended_at, chrono::Duration::hours(24));
    let _ = std::fs::remove_dir_all(storage.root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_result_its_archive_could_not_keep_is_still_served_after_a_restart() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_unarchived").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let split = psd(1088, 1664);
    front_cached(&config, &storage, &whole, &split).await;
    // Its archive cannot be written: a file stands where the directory goes.
    std::fs::write(archive::archive_root(&storage), b"not a directory").unwrap();
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    live::JOBS.lock().unwrap().clear();
    let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
    assert_eq!(
        job.body["job"]["result"]["psd"],
        json!(format!("/rig-api/v1/jobs/{id}/result/psd")),
        "{}",
        job.body
    );
    let psd = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!((psd.status, psd.bytes), (StatusCode::OK, split));
    let keys = get(&app, &format!("/rig-api/v1/jobs/{id}/result/keys"), &key).await;
    assert_eq!(keys.status, StatusCode::OK);
    assert_eq!(keys.body["keys"], Value::Null);
    let _ = std::fs::remove_dir_all(storage.root());
    let_go_jobs();
    schema.drop().await;
}

/// What a tenant's sweep of its results reaches: a link planted where its
/// results go is never followed, and what it points at stays.
#[cfg(unix)]
#[tokio::test]
async fn a_link_planted_at_a_tenants_results_never_has_what_it_points_at_removed() {
    let tenant_id = format!("ten_{}", uuid::Uuid::new_v4().simple());
    let storage = tenant_storage(&tenant_id);
    // An old archive of the tenant's, and the results' place a link to it.
    let archives = archive::archive_root(&storage);
    let old = archives.join("20200101-000000-abcdef00");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(old.join("baked.psd"), b"8BPS old").unwrap();
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::open(&old)
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
    std::os::unix::fs::symlink(&archives, storage.root().join("turn-results")).unwrap();
    super::super::results::prune(&storage).await;
    assert!(
        old.join("baked.psd").is_file(),
        "what the link points at stays"
    );
    // Nor is a result written through it.
    let (written, ..) = super::super::results::save(
        &storage,
        &uuid::Uuid::new_v4().simple().to_string(),
        b"8BPS".to_vec(),
        b"null".to_vec(),
    )
    .await;
    assert!(written.is_err());
    assert_eq!(std::fs::read_dir(&archives).unwrap().count(), 1);
    std::fs::remove_dir_all(storage.root()).unwrap();
}

#[tokio::test]
async fn a_result_kept_nowhere_is_served_while_its_process_holds_it_and_not_advertised_after() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_kept_nowhere").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let split = psd(1088, 1664);
    front_cached(&config, &storage, &whole, &split).await;
    // Neither its archive nor the place results are kept apart can be written.
    std::fs::write(archive::archive_root(&storage), b"not a directory").unwrap();
    std::fs::write(storage.root().join("turn-results"), b"not a directory").unwrap();
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (&ended["notKept"], &ended["resultKeptUntil"]),
        (&json!(true), &Value::Null),
        "{ended}"
    );
    // Advertised while this process holds it, and served as advertised.
    let path = ended["result"]["psd"].as_str().unwrap().to_owned();
    let psd_now = get(&app, &path, &key).await;
    assert_eq!((psd_now.status, psd_now.bytes), (StatusCode::OK, split));
    let keys = get(&app, &format!("/rig-api/v1/jobs/{id}/result/keys"), &key).await;
    assert_eq!(keys.status, StatusCode::OK);
    // Once it is gone with its process, it is neither advertised nor served.
    live::JOBS.lock().unwrap().clear();
    let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
    assert_eq!(job.body["job"]["result"], Value::Null, "{}", job.body);
    let gone = get(&app, &path, &key).await;
    assert_eq!(
        (gone.status, gone.body["code"].clone()),
        (StatusCode::NOT_FOUND, json!("rig_api_result_missing"))
    );
    let _ = std::fs::remove_dir_all(storage.root());
    let_go_jobs();
    schema.drop().await;
}

/// A tenant's plain job of a picture of its own whose split is cached, its
/// run held as it starts: the app, the tenant's key, its id and the job's.
async fn held_tenant_job(
    db: &DatabaseConnection,
    config: &crate::config::DynamicConfig,
) -> (Router, String, String, String, Vec<u8>) {
    let app = app_with(db, config.clone());
    let (tenant_id, key) = tenant(db, tenants::Overrides::default()).await;
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let split = psd(1088, 1664);
    front_cached(config, &tenant_storage(&tenant_id), &whole, &split).await;
    let held = live::tests::hold_next_run_of(&format!("supplied:{picture}"));
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(Duration::from_secs(10), held.notified())
        .await
        .expect("its run started");
    (app, key, tenant_id, id, split)
}

#[tokio::test]
async fn a_tenants_job_whose_process_went_away_mid_step_is_run_again_and_finishes() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_resumed").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, key, tenant_id, id, split) = held_tenant_job(&db, &config).await;
    live::tests::its_process_gone(&db, &id).await;
    // Another process's sweep puts it back; this one takes it up and runs it.
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.attempts, 2, "run again as its next attempt");
    assert_eq!(counted(&db).await, 1, "the same job, counted once");
    assert_eq!(ended["refunded"], json!(false));
    let psd_now = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!((psd_now.status, psd_now.bytes), (StatusCode::OK, split));
    // The step its first run was at ended with that run.
    let steps = rig_jobs::steps(&db, &id).await.unwrap();
    assert_eq!(steps[0].state, rig_jobs::State::Failed, "{steps:?}");
    // What the run it replaced still writes lands nowhere; nor what an
    // earlier attempt of this very process would.
    let gone = rig_jobs::Run {
        runner: "proc-gone".into(),
        epoch: 1,
    };
    let earlier_here = rig_jobs::Run::here(1);
    for late_run in [&gone, &earlier_here] {
        let late = rig_jobs::finish(&db, &id, late_run, rig_jobs::Ending::Cancelled, &json!({}))
            .await
            .unwrap();
        assert_eq!(late, rig_jobs::Ended::Superseded);
        let ended_step = rig_jobs::StepRow {
            state: rig_jobs::State::Succeeded,
            ended_at: Some(crate::clock::now()),
            ..steps[0].clone()
        };
        rig_jobs::save_steps(&db, &id, late_run, std::slice::from_ref(&ended_step))
            .await
            .unwrap();
        assert_eq!(
            rig_jobs::steps(&db, &id).await.unwrap()[0].state,
            rig_jobs::State::Failed,
            "{late_run:?}"
        );
    }
    let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
    assert_eq!(job.body["job"]["status"], json!("succeeded"));
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_whose_process_died_is_taken_up_again_only_after_its_wait() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_backoff").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, key, tenant_id, id, split) = held_tenant_job(&db, &config).await;
    live::tests::its_process_went_away(&db, &id).await;
    // Put back by the sweep, it is not taken up before its wait is over.
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
    assert_ne!(job.body["job"]["status"], json!("failed"), "{}", job.body);
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().state(),
        rig_jobs::State::Queued
    );
    // Once it is, it is.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET not_before = NOW() - INTERVAL '1 second' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let psd_now = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!((psd_now.status, psd_now.bytes), (StatusCode::OK, split));
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_whose_deadline_passed_while_it_was_down_fails_and_is_given_back() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_deadline_down").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, key, tenant_id, id, _) = held_tenant_job(&db, &config).await;
    live::tests::its_process_gone(&db, &id).await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(
        super::super::resume(&shared(&db, &config)).await,
        0,
        "nothing to run again"
    );
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (
            &ended["status"],
            &ended["error"]["code"],
            &ended["refunded"]
        ),
        (
            &json!("failed"),
            &json!("rig_api_job_interrupted"),
            &json!(true)
        ),
        "{ended}"
    );
    assert_eq!(counted(&db).await, 0, "given back");
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_put_back_whose_record_cannot_run_it_again_ends_at_once_and_is_given_back() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_unresumable").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, key, tenant_id, id, _) = held_tenant_job(&db, &config).await;
    live::tests::its_process_gone(&db, &id).await;
    // Its record, as an older or broken build wrote it, cannot rebuild its run.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{\"holds\": 7}}'::jsonb WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    // Ended where it was taken up, not left for its lease to lapse.
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.state(), rig_jobs::State::Failed);
    assert_eq!(row.attempts, 2);
    assert!(!live::JOBS.lock().unwrap().contains_key(&id), "not run");
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (&ended["error"]["code"], &ended["refunded"]),
        (&json!("rig_api_job_interrupted"), &json!(true)),
        "{ended}"
    );
    assert_eq!(counted(&db).await, 0, "given back");
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// A tenant's plain job of a newly supplied picture, its split cached as
/// `cached` puts it, its run held as it starts and then gone with its
/// process: its id and the split.
async fn job_gone_mid_run<F: Future<Output = ()>>(
    db: &DatabaseConnection,
    app: &Router,
    key: &str,
    cached: impl FnOnce(Vec<u8>, Vec<u8>) -> F,
) -> (String, Vec<u8>) {
    let whole = portrait();
    let picture = supply(app, key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let split = psd(1088, 1664);
    cached(whole, split.clone()).await;
    let held = live::tests::hold_next_run_of(&format!("supplied:{picture}"));
    let created = post_json(
        app,
        "/rig-api/v1/jobs",
        key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    tokio::time::timeout(Duration::from_secs(10), held.notified())
        .await
        .expect("its run started");
    live::tests::its_process_gone(db, &id).await;
    (id, split)
}

#[tokio::test]
async fn a_tenants_job_taken_up_again_keeps_to_the_prompts_and_cache_version_it_started_with() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_pinned").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    // Its drawings' prompts as it started, which this build no longer writes:
    // its split is cached under them alone.
    let started_with: [String; 4] = std::array::from_fn(|i| format!("an earlier prompt {i}"));
    let pinned = live::ThisRun {
        pinned: Some(std::sync::Arc::new(live::Pinned {
            cache_version: super::super::cache::CACHE_VERSION.to_owned(),
            prompts: started_with.clone(),
            body: super::super::body_turn::BodyPins::current(),
        })),
        ..live::tests::this_run("pinned-cache")
    };
    let (id, split) = job_gone_mid_run(&db, &app, &key, |whole, split| {
        let (config, storage, pinned) = (config.clone(), storage.clone(), pinned.clone());
        async move {
            live::tests::as_run(&pinned, front_cached(&config, &storage, &whole, &split)).await;
        }
    })
    .await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = jsonb_set(run_spec, '{{archive,prompts}}', '{}'::jsonb) \
         WHERE id = '{id}'",
        json!(started_with)
    ))
    .await
    .unwrap();
    // Taken up again, it finds its split where its first run would have:
    // nothing is asked of the Space (none answers here).
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let psd_now = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!((psd_now.status, psd_now.bytes), (StatusCode::OK, split));
    // Started under a cache version this build does not read: ended as it
    // is taken up, before anything of it runs, given back.
    let (id, _) = job_gone_mid_run(&db, &app, &key, |whole, split| {
        let (config, storage) = (config.clone(), storage.clone());
        async move { front_cached(&config, &storage, &whole, &split).await }
    })
    .await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = jsonb_set(run_spec, '{{cacheVersion}}', '\"turn-keyforms-cache-v0\"') \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    assert!(!live::JOBS.lock().unwrap().contains_key(&id), "not run");
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (
            &ended["status"],
            &ended["error"]["code"],
            &ended["refunded"]
        ),
        (
            &json!("failed"),
            &json!("rig_api_job_interrupted"),
            &json!(true)
        ),
        "{ended}"
    );
    // Started with another canvas: ended the same way, before anything runs.
    let (id, _) = job_gone_mid_run(&db, &app, &key, |whole, split| {
        let (config, storage) = (config.clone(), storage.clone());
        async move { front_cached(&config, &storage, &whole, &split).await }
    })
    .await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = jsonb_set(run_spec, '{{canvas}}', '\"640x640\"') \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(
        (&ended["status"], &ended["error"]["code"]),
        (&json!("failed"), &json!("rig_api_job_interrupted")),
        "{ended}"
    );
    // A spec from before it kept its cache version, body prompts, canvas or
    // options (a job in flight as this deploys, or one an older process
    // started): read as the first version and this build's, and run again.
    let (id, split) = job_gone_mid_run(&db, &app, &key, |whole, split| {
        let (config, storage) = (config.clone(), storage.clone());
        async move { front_cached(&config, &storage, &whole, &split).await }
    })
    .await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = run_spec - 'cacheVersion' - 'body' - 'canvas' - 'decompose' \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let psd_now = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!((psd_now.status, psd_now.bytes), (StatusCode::OK, split));
    let _ = std::fs::remove_dir_all(storage.root());
    let_go_jobs();
    schema.drop().await;
}

/// A picture `key`'s tenant supplies now, its split cached: its id.
async fn supplied_split(
    app: &Router,
    config: &crate::config::DynamicConfig,
    tenant_id: &str,
    key: &str,
) -> String {
    let whole = portrait();
    let picture = supply(app, key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(config, &tenant_storage(tenant_id), &whole, &psd(1088, 1664)).await;
    picture
}

/// A plain job of a picture `key`'s tenant supplies now (its split cached),
/// posted under `idempotency`: the answer.
async fn post_plain(
    app: &Router,
    config: &crate::config::DynamicConfig,
    tenant_id: &str,
    key: &str,
    idempotency: Option<&str>,
) -> Answer {
    let picture = supplied_split(app, config, tenant_id, key).await;
    post_json(
        app,
        "/rig-api/v1/jobs",
        key,
        idempotency,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await
}

/// `post_plain`, the job's next run held as it starts, whenever that is
/// (`live::tests::hold_next_run_of`): the answer, and what is told once it
/// is held.
async fn post_plain_held(
    app: &Router,
    config: &crate::config::DynamicConfig,
    tenant_id: &str,
    key: &str,
) -> (Answer, std::sync::Arc<tokio::sync::Notify>) {
    let picture = supplied_split(app, config, tenant_id, key).await;
    let held = live::tests::hold_next_run_of(&format!("supplied:{picture}"));
    let answer = post_json(
        app,
        "/rig-api/v1/jobs",
        key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    (answer, held)
}

/// The id of the job `answer` accepted waiting for a place.
fn queued(answer: &Answer) -> String {
    assert_eq!(answer.status, StatusCode::ACCEPTED, "{}", answer.body);
    assert_eq!(
        answer.body["job"]["status"],
        json!("queued"),
        "{}",
        answer.body
    );
    answer.body["job"]["id"].as_str().unwrap().to_owned()
}

/// A run held as it starts has started.
async fn started(held: &tokio::sync::Notify) {
    tokio::time::timeout(Duration::from_secs(10), held.notified())
        .await
        .expect("its run started");
}

/// The tenants' pool set to `places`.
async fn pool_of(db: &DatabaseConnection, places: i32) {
    db.execute_unprepared(&format!(
        "UPDATE configurations SET value = '{places}' WHERE key = 'rig_api_jobs_at_once'"
    ))
    .await
    .unwrap();
}

/// The tenant's job `id` as the API shows it now.
async fn job_now(app: &Router, id: &str, key: &str) -> Value {
    let job = get(app, &format!("/rig-api/v1/jobs/{id}"), key).await;
    assert_eq!(job.status, StatusCode::OK, "{}", job.body);
    job.body["job"].clone()
}

/// Cancel asked of the tenant's job `id`: the answer.
async fn cancel(app: &Router, id: &str, key: &str) -> Answer {
    let asked = post_json(
        app,
        &format!("/rig-api/v1/jobs/{id}/cancel"),
        key,
        None,
        json!({}),
    )
    .await;
    assert!(asked.status.is_success(), "{}", asked.body);
    asked
}

/// The tenant's job `id` ended not started: failed so, given back, and
/// nothing of it run or paid for (no run of it set up here, no step, no
/// paid call recorded, nothing in the ledger under it).
async fn ended_not_started(db: &DatabaseConnection, app: &Router, id: &str, key: &str) {
    let ended = until_ended(app, id, key).await;
    assert_eq!(
        (
            &ended["status"],
            &ended["error"]["code"],
            &ended["refunded"],
            &ended["startedAt"]
        ),
        (
            &json!("failed"),
            &json!("rig_api_job_not_started"),
            &json!(true),
            &Value::Null
        ),
        "{ended}"
    );
    assert!(
        !live::JOBS.lock().unwrap().contains_key(id),
        "no run of it was set up"
    );
    assert!(rig_jobs::steps(db, id).await.unwrap().is_empty());
    assert!(rig_jobs::calls(db, id).await.unwrap().is_empty());
    let row = rig_jobs::get(db, id).await.unwrap().unwrap();
    assert_eq!(
        rig_jobs::spend(db, &row).await.unwrap(),
        rig_jobs::Spend::default()
    );
}

#[tokio::test]
async fn a_tenants_job_with_no_place_is_accepted_queued_and_runs_when_one_frees() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued").await else {
        return;
    };
    let db = schema.db.clone();
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '1')",
    )
    .await
    .unwrap();
    let config = configured("http://127.0.0.1:9");
    // The pool's one place is held by another tenant's job.
    let (app, first_key, first, running, _) = held_tenant_job(&db, &config).await;
    // Accepted, waiting: only `queued` is told.
    let (second, key) = tenant(&db, tenants::Overrides::default()).await;
    let created = post_plain(&app, &config, &second, &key, Some("wait-1")).await;
    let id = queued(&created);
    // Its key gives it again; with another request it is refused.
    let again = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        Some("wait-1"),
        json!({ "picture": created.body["job"]["picture"], "make": "plain" }),
    )
    .await;
    assert_eq!(again.body["job"]["id"], json!(id), "{}", again.body);
    let other = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        Some("wait-1"),
        json!({ "picture": created.body["job"]["picture"], "make": "bust" }),
    )
    .await;
    assert_eq!(
        (other.status, other.body["code"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("rig_api_idempotency_key_reused")
        ),
        "{}",
        other.body
    );
    // The queue full, a third tenant is refused, told when to try again:
    // nothing of its job is counted.
    let (third, third_key) = tenant(&db, tenants::Overrides::default()).await;
    let refused = post_plain(&app, &config, &third, &third_key, Some("full-1")).await;
    assert_eq!(
        (refused.status, refused.body["code"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_jobs_queue_full")
        ),
        "{}",
        refused.body
    );
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
    assert_eq!(counted(&db).await, 2, "the one running and the one waiting");
    // A tenant with no jobs left this period is told that, which no wait
    // for room in the queue would change.
    let none_left = tenants::Overrides {
        jobs_per_period: Some(0),
        ..tenants::Overrides::default()
    };
    let (fourth, fourth_key) = tenant(&db, none_left).await;
    let spent = post_plain(&app, &config, &fourth, &fourth_key, None).await;
    assert_eq!(
        (spent.status, spent.body["code"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_job_quota_exhausted")
        ),
        "{}",
        spent.body
    );
    // No place yet: the tick takes nothing up.
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    // The place frees as the job holding it ends here: the one waiting is
    // taken up at once, with no tick, and runs to its end.
    cancel(&app, &running, &first_key).await;
    until_ended(&app, &running, &first_key).await;
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    assert!(ended["startedAt"].is_string(), "{ended}");
    // The key the full queue refused was not kept: it asks anew.
    let anew = post_plain(&app, &config, &third, &third_key, Some("full-1")).await;
    assert_eq!(anew.status, StatusCode::ACCEPTED, "{}", anew.body);
    let anew = anew.body["job"]["id"].as_str().unwrap().to_owned();
    until_ended(&app, &anew, &third_key).await;
    for tenant_id in [first, second, third, fourth] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_taken_up_after_a_long_wait_has_its_whole_time() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_time").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, first_key, first, running, _) = held_tenant_job(&db, &config).await;
    let (second, key) = tenant(&db, tenants::Overrides::default()).await;
    let id = queued(&post_plain(&app, &config, &second, &key, None).await);
    // It waited all but a minute of the time it may wait.
    let waited = live::JOB_DEADLINE.as_secs() - 60;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET created_at = created_at - INTERVAL '{waited} seconds', \
         deadline_at = deadline_at - INTERVAL '{waited} seconds' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    cancel(&app, &running, &first_key).await;
    until_ended(&app, &running, &first_key).await;
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    // From its first run it had the whole of a job's time, not the minute
    // its wait left.
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.attempts, 1);
    assert_eq!(
        (row.deadline_at.unwrap() - row.started_at.unwrap())
            .to_std()
            .unwrap(),
        live::JOB_DEADLINE
    );
    for tenant_id in [first, second] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_start_does_not_go_ahead_of_a_job_put_back_and_runs_in_its_turn() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_turn").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    // B's job runs, and its process goes away: put back, it waits, and the
    // pool's one place is free. Its next run is held as it starts.
    let (app, b_key, b, b_job, _) = held_tenant_job(&db, &config).await;
    let picture = job_now(&app, &b_job, &b_key).await["picture"]
        .as_str()
        .unwrap()
        .to_owned();
    let again = live::tests::hold_next_run_of(&format!("supplied:{picture}"));
    live::tests::its_process_gone(&db, &b_job).await;
    // A's start, with the place free, is accepted waiting: it does not go
    // ahead of B's.
    let (a, a_key) = tenant(&db, tenants::Overrides::default()).await;
    let a_job = queued(&post_plain(&app, &config, &a, &a_key, None).await);
    // The look at the queue that start set off takes B's up, and A's waits
    // on: the place is taken again.
    started(&again).await;
    let row = rig_jobs::get(&db, &b_job).await.unwrap().unwrap();
    assert_eq!((row.state(), row.attempts), (rig_jobs::State::Running, 2));
    assert_eq!(
        job_now(&app, &a_job, &a_key).await["status"],
        json!("queued")
    );
    // B's ends here: A's has its turn, with no tick.
    cancel(&app, &b_job, &b_key).await;
    until_ended(&app, &b_job, &b_key).await;
    let ended = until_ended(&app, &a_job, &a_key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_waiting_jobs_start_one_by_one_when_its_limit_is_lowered_under_them() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_limit").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    // The pool's one place is held; two of B's jobs wait, within its limit
    // of two at once.
    let (app, _, a, _, _) = held_tenant_job(&db, &config).await;
    let (b, b_key) = tenant(&db, tenants::Overrides::default()).await;
    let (first, first_held) = post_plain_held(&app, &config, &b, &b_key).await;
    let first = queued(&first);
    let second = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    // The site lowers B's limit to one. A start of B's is refused by it: the
    // two waiting count against it.
    db.execute_unprepared(&format!(
        "UPDATE rig_api_tenants SET max_concurrent_jobs = 1 WHERE id = '{b}'"
    ))
    .await
    .unwrap();
    let refused = post_plain(&app, &config, &b, &b_key, None).await;
    assert_eq!(
        (refused.status, refused.body["code"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_concurrency_limited")
        ),
        "{}",
        refused.body
    );
    // Places free (the pool grows, and the queue is looked at): the two
    // waiting do not hold each other back. The first is taken up, the
    // second waits for it under the limit of one, then has its turn.
    pool_of(&db, 3).await;
    super::super::resume(&shared(&db, &config)).await;
    started(&first_held).await;
    assert_eq!(
        job_now(&app, &second, &b_key).await["status"],
        json!("queued")
    );
    cancel(&app, &first, &b_key).await;
    until_ended(&app, &first, &b_key).await;
    let ended = until_ended(&app, &second, &b_key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_claim_tells_itself_whether_its_job_runs_here_waits_or_was_given_before() {
    use super::super::claim::{Claim, Taken};
    use super::super::{Holds, JobInput, Make, Phase, PictureRef, Stage, claim_as};
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_claim_taken").await else {
        return;
    };
    let db = schema.db.clone();
    let (a, _) = tenant(&db, tenants::Overrides::default()).await;
    let (b, _) = tenant(&db, tenants::Overrides::default()).await;
    let claimed = |tenant_id: &str, picture: &str, key: Option<&str>| {
        let input = JobInput::Picture {
            picture: PictureRef::SiteMedia {
                url: picture.to_owned(),
            },
            make: Make::Plain,
        };
        let claim = Claim {
            owner: Owner::Tenant {
                tenant_id: crate::services::rig_jobs::TenantId::parse(tenant_id).unwrap(),
            },
            idempotency_key: key.map(str::to_owned),
            request: input.to_value(),
            subject: picture.to_owned(),
            input,
            holds: Holds::AsMade,
            requires: None,
            run_spec: None,
        };
        let db = db.clone();
        async move {
            claim_as(
                &db,
                claim,
                Phase::Plain,
                Stage::Decomposing,
                1,
                live::Targets::default(),
                true,
            )
            .await
            .unwrap()
        }
    };
    // The pool's one place free: claimed running, tracked here for its
    // claimant to run.
    let Taken::Run(first) = claimed(&a, "one", None).await else {
        panic!("not claimed running");
    };
    assert!(live::ThisRun::of(&first).is_some());
    // No place: claimed waiting, with nothing of it tracked here, and its
    // claimant told so by the claim itself.
    let Taken::Waiting(second) = claimed(&b, "two", Some("k")).await else {
        panic!("not claimed waiting");
    };
    assert!(live::ThisRun::of(&second).is_none());
    // Its key gives it as a job given before.
    assert_eq!(
        claimed(&b, "two", Some("k")).await,
        Taken::Given(second.clone())
    );
    live::JOBS.lock().unwrap().remove(&first);
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_put_back_with_nothing_of_it_run_that_cannot_start_ends_not_started() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_nothing_ran").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    // Its job runs at once, and its process goes away before a step of it
    // began: put back, as its second attempt to come. No refunds are left it.
    let (app, key, tenant_id, id, _) = held_tenant_job(&db, &config).await;
    db.execute_unprepared("UPDATE rig_api_tenants SET max_refunds_per_period = 0")
        .await
        .unwrap();
    live::tests::its_process_gone_with_nothing_run(&db, &id).await;
    // A deploy meanwhile: this build cannot read the cache version it keeps.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = jsonb_set(run_spec, '{{cacheVersion}}', '\"turn-keyforms-cache-v0\"') \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    super::super::resume(&shared(&db, &config)).await;
    // Nothing of it ever ran: not started, given back whatever its refunds,
    // though it was taken up twice.
    ended_not_started(&db, &app, &id, &key).await;
    assert_eq!(rig_jobs::get(&db, &id).await.unwrap().unwrap().attempts, 2);
    assert_eq!(counted(&db).await, 0, "given back");
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_job_given_back_this_period_is_one_of_its_refunds_though_started_in_the_period_before() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_refund_edge").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    // B may be given back one job a period. A job of its started in the
    // period before was given back in this one.
    let (b, b_key) = tenant(
        &db,
        tenants::Overrides {
            refunds_per_period: Some(1),
            ..tenants::Overrides::default()
        },
    )
    .await;
    db.execute_unprepared(&format!(
        "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, ledger_task_id, \
           attempts, error_code, created_at, refunded_at) \
         VALUES ('earlier', 'plain', 'tenant:{b}', 'tenant:{b}', '{{}}', 'failed', \
           'rig-job:earlier', 1, 'job_interrupted', \
           date_trunc('month', NOW()) - INTERVAL '1 day', NOW())"
    ))
    .await
    .unwrap();
    let refunds = || {
        let (app, b_key) = (app.clone(), b_key.clone());
        async move {
            let me = get(&app, "/rig-api/v1/me", &b_key).await;
            assert_eq!(me.status, StatusCode::OK, "{}", me.body);
            (
                me.body["usage"]["jobsThisPeriod"].clone(),
                me.body["usage"]["jobsRefundedThisPeriod"].clone(),
            )
        }
    };
    // It shows as this period's refund, and it is: a job that runs now and
    // fails for the platform (its process gone, its record unable to run it
    // again) is not given back.
    assert_eq!(refunds().await, (json!(0), json!(1)));
    let (ran, held) = post_plain_held(&app, &config, &b, &b_key).await;
    assert_eq!(ran.status, StatusCode::ACCEPTED, "{}", ran.body);
    let id = ran.body["job"]["id"].as_str().unwrap().to_owned();
    started(&held).await;
    live::tests::its_process_gone(&db, &id).await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{\"holds\": 7}}'::jsonb WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    super::super::resume(&shared(&db, &config)).await;
    let ended = until_ended(&app, &id, &b_key).await;
    assert_eq!(
        (&ended["error"]["code"], &ended["refunded"]),
        (&json!("rig_api_job_interrupted"), &json!(false)),
        "{ended}"
    );
    assert_eq!(refunds().await, (json!(1), json!(1)));
    let _ = std::fs::remove_dir_all(tenant_storage(&b).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_that_ran_before_is_taken_up_ahead_of_every_job_that_never_started() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_ran").await else {
        return;
    };
    let db = schema.db.clone();
    pool_of(&db, 2).await;
    let config = configured("http://127.0.0.1:9");
    // Two jobs of A's run, and fill the pool; B's waits.
    let (app, a_key, a, _, _) = held_tenant_job(&db, &config).await;
    let (second, a_held) = post_plain_held(&app, &config, &a, &a_key).await;
    assert_eq!(second.status, StatusCode::ACCEPTED, "{}", second.body);
    let a_job = second.body["job"]["id"].as_str().unwrap().to_owned();
    started(&a_held).await;
    let (b, b_key) = tenant(&db, tenants::Overrides::default()).await;
    let b_job = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    // The process running A's second job goes away: it is put back, having
    // run. Its next run is held as it starts.
    let picture = second.body["job"]["picture"].as_str().unwrap().to_owned();
    let again = live::tests::hold_next_run_of(&format!("supplied:{picture}"));
    live::tests::its_process_gone(&db, &a_job).await;
    // One place is free. Whatever looks at the queue next (here the tick)
    // takes A's up first, though A has a job running and B has none.
    super::super::resume(&shared(&db, &config)).await;
    started(&again).await;
    let row = rig_jobs::get(&db, &a_job).await.unwrap().unwrap();
    assert_eq!(
        (row.state(), row.attempts),
        (rig_jobs::State::Running, 2),
        "run again"
    );
    assert_eq!(
        job_now(&app, &b_job, &b_key).await["status"],
        json!("queued")
    );
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_that_never_starts_is_given_back_apart_from_its_refunds() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_back").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, _, first, _, _) = held_tenant_job(&db, &config).await;
    // A tenant given back nothing this period: what never ran is all the same.
    let (second, key) = tenant(
        &db,
        tenants::Overrides {
            refunds_per_period: Some(0),
            ..tenants::Overrides::default()
        },
    )
    .await;
    let cancelled = queued(&post_plain(&app, &config, &second, &key, None).await);
    let late = queued(&post_plain(&app, &config, &second, &key, None).await);
    assert_eq!(counted(&db).await, 3);
    // Cancelled while it waits: at once, and given back.
    let asked = cancel(&app, &cancelled, &key).await;
    assert_eq!(
        asked.body["job"]["status"],
        json!("cancelled"),
        "{}",
        asked.body
    );
    assert_eq!(asked.body["job"]["refunded"], json!(true));
    // The latest it might start passed while it waited: at the tick it is
    // failed as not started, given back.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = '{late}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    ended_not_started(&db, &app, &late, &key).await;
    assert_eq!(counted(&db).await, 1, "only the job that runs is counted");
    // Neither is one of its refunds a period.
    let me = get(&app, "/rig-api/v1/me", &key).await;
    assert_eq!(
        (
            &me.body["usage"]["jobsThisPeriod"],
            &me.body["usage"]["jobsRefundedThisPeriod"]
        ),
        (&json!(0), &json!(0)),
        "{}",
        me.body
    );
    for tenant_id in [first, second] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_that_cannot_start_when_its_turn_comes_ends_not_started_and_is_given_back() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_unstartable").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    // The site's settings, as the app and whatever takes jobs up read them.
    let state = crate::state::AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        config.clone(),
    );
    let (settings, site) = (state.dynamic_config.clone(), state.rig.clone());
    let app = crate::router::test_api_router(state);
    // The pool's one place is held by A's job.
    let (a, a_key) = tenant(&db, tenants::Overrides::default()).await;
    let (holding, a_held) = post_plain_held(&app, &config, &a, &a_key).await;
    assert_eq!(holding.status, StatusCode::ACCEPTED, "{}", holding.body);
    started(&a_held).await;
    // B has no refunds this period: what never ran is given back all the same.
    let (b, b_key) = tenant(
        &db,
        tenants::Overrides {
            refunds_per_period: Some(0),
            ..tenants::Overrides::default()
        },
    )
    .await;
    // Each time a job of B's is accepted waiting; something changes while
    // it waits; then its turn comes (a second place, and the tick), and
    // whatever takes it up finds the change.
    // A deploy since it was accepted: this build cannot read the cache
    // version its record keeps.
    let id = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = jsonb_set(run_spec, '{{cacheVersion}}', '\"turn-keyforms-cache-v0\"') \
         WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    pool_of(&db, 2).await;
    super::super::resume(&site).await;
    ended_not_started(&db, &app, &id, &b_key).await;
    // The site's image model changed while it waited.
    pool_of(&db, 1).await;
    let id = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    *settings.write().await = crate::config::DynamicConfig {
        ai_image_model: "another-image-model".into(),
        ..config.clone()
    };
    pool_of(&db, 2).await;
    super::super::resume(&site).await;
    ended_not_started(&db, &app, &id, &b_key).await;
    *settings.write().await = config.clone();
    // Its tenant disabled while it waited (and enabled again, to read it).
    pool_of(&db, 1).await;
    let id = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    let disabled = |at: &'static str| {
        let (db, b) = (db.clone(), b.clone());
        async move {
            db.execute_unprepared(&format!(
                "UPDATE rig_api_tenants SET disabled_at = {at} WHERE id = '{b}'"
            ))
            .await
            .unwrap();
        }
    };
    disabled("NOW()").await;
    pool_of(&db, 2).await;
    super::super::resume(&site).await;
    disabled("NULL").await;
    ended_not_started(&db, &app, &id, &b_key).await;
    // All three are given back, and none is one of B's refunds a period.
    assert_eq!(counted(&db).await, 1, "only A's job is counted");
    let me = get(&app, "/rig-api/v1/me", &b_key).await;
    assert_eq!(
        (
            &me.body["usage"]["jobsThisPeriod"],
            &me.body["usage"]["jobsRefundedThisPeriod"]
        ),
        (&json!(0), &json!(0)),
        "{}",
        me.body
    );
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_refunds_are_whole_after_jobs_of_its_that_never_started_were_given_back() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_refunds").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, a_key, a, running, _) = held_tenant_job(&db, &config).await;
    // B may be given back one job a period.
    let (b, b_key) = tenant(
        &db,
        tenants::Overrides {
            refunds_per_period: Some(1),
            ..tenants::Overrides::default()
        },
    )
    .await;
    // Two of its jobs never start: cancelled where they wait, given back.
    for _ in 0..2 {
        let id = queued(&post_plain(&app, &config, &b, &b_key, None).await);
        let cancelled = cancel(&app, &id, &b_key).await;
        assert_eq!(cancelled.body["job"]["refunded"], json!(true));
    }
    // The place frees. A job of its that runs and fails for the platform
    // (its process gone, its record unable to run it again) is given back
    // still: the two before it were none of its refunds.
    cancel(&app, &running, &a_key).await;
    until_ended(&app, &running, &a_key).await;
    let (ran, held) = post_plain_held(&app, &config, &b, &b_key).await;
    assert_eq!(ran.status, StatusCode::ACCEPTED, "{}", ran.body);
    let id = ran.body["job"]["id"].as_str().unwrap().to_owned();
    started(&held).await;
    live::tests::its_process_gone(&db, &id).await;
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET run_spec = '{{\"holds\": 7}}'::jsonb WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    super::super::resume(&shared(&db, &config)).await;
    let ended = until_ended(&app, &id, &b_key).await;
    assert_eq!(
        (&ended["error"]["code"], &ended["refunded"]),
        (&json!("rig_api_job_interrupted"), &json!(true)),
        "{ended}"
    );
    // It is the one of its refunds this period.
    let me = get(&app, "/rig-api/v1/me", &b_key).await;
    assert_eq!(
        (
            &me.body["usage"]["jobsThisPeriod"],
            &me.body["usage"]["jobsRefundedThisPeriod"]
        ),
        (&json!(0), &json!(1)),
        "{}",
        me.body
    );
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn tenants_jobs_waiting_follow_the_pool_as_the_site_shrinks_it() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_queued_pool").await else {
        return;
    };
    let db = schema.db.clone();
    pool_of(&db, 2).await;
    let config = configured("http://127.0.0.1:9");
    // Two tenants' jobs run, and fill the pool; a third's waits.
    let (app, a_key, a, a_job, _) = held_tenant_job(&db, &config).await;
    let (b, b_key) = tenant(&db, tenants::Overrides::default()).await;
    let (second, b_held) = post_plain_held(&app, &config, &b, &b_key).await;
    let b_job = second.body["job"]["id"].as_str().unwrap().to_owned();
    started(&b_held).await;
    let (c, c_key) = tenant(&db, tenants::Overrides::default()).await;
    let c_job = queued(&post_plain(&app, &config, &c, &c_key, None).await);
    // Shrunk to one place: the running ones run on, and one of them ending
    // frees no place for the one waiting.
    pool_of(&db, 1).await;
    cancel(&app, &a_job, &a_key).await;
    until_ended(&app, &a_job, &a_key).await;
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    assert_eq!(
        (
            job_now(&app, &b_job, &b_key).await["status"].clone(),
            job_now(&app, &c_job, &c_key).await["status"].clone()
        ),
        (json!("running"), json!("queued"))
    );
    // None at all: the running one runs on; ended, it frees no place; a
    // start is refused, not kept waiting; the one waiting never starts, and
    // at the latest it might is failed as not started, given back.
    pool_of(&db, 0).await;
    assert_eq!(
        job_now(&app, &b_job, &b_key).await["status"],
        json!("running")
    );
    cancel(&app, &b_job, &b_key).await;
    until_ended(&app, &b_job, &b_key).await;
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    let refused = post_plain(&app, &config, &a, &a_key, None).await;
    assert_eq!(
        (refused.status, refused.body["code"].clone()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!("rig_api_jobs_not_offered")
        ),
        "{}",
        refused.body
    );
    assert_eq!(
        job_now(&app, &c_job, &c_key).await["status"],
        json!("queued")
    );
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = '{c_job}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 0);
    ended_not_started(&db, &app, &c_job, &c_key).await;
    for tenant_id in [a, b, c] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

/// The site's router as a process that claims rig jobs and runs none has it
/// (its deployment has a rig worker), and that process's standing to them.
fn app_claiming(
    db: &DatabaseConnection,
    config: &crate::config::DynamicConfig,
) -> (Router, RigSite) {
    let state = crate::state::AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        config.clone(),
    );
    let claiming = RigSite::new(state.db_slot.clone(), state.dynamic_config.clone(), false);
    (
        crate::router::test_api_router(state.with_rig(claiming.clone())),
        claiming,
    )
}

#[tokio::test]
async fn a_tenants_job_claimed_where_none_run_waits_for_a_worker_that_runs_it_to_its_end() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_worker").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, claiming) = app_claiming(&db, &config);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    // A place free and none waiting: accepted waiting all the same, and
    // nothing of it runs in this process.
    let created = post_plain(&app, &config, &tenant_id, &key, None).await;
    let id = queued(&created);
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(
        (row.attempts, row.runner.clone(), row.started_at),
        (0, None, None)
    );
    assert!(
        !live::JOBS.lock().unwrap().contains_key(&id),
        "no run of it here"
    );
    // This process's own tick sweeps, and takes nothing up.
    assert_eq!(super::super::resume(&claiming).await, 0);
    assert_eq!(job_now(&app, &id, &key).await["status"], json!("queued"));
    assert!(rig_jobs::steps(&db, &id).await.unwrap().is_empty());
    // A worker over the same database takes it up and runs it to its end.
    // The process that claimed it reads it done and serves its result.
    assert_eq!(super::super::resume(&shared(&db, &config)).await, 1);
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let result = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!(
        (result.status, result.bytes),
        (StatusCode::OK, psd(1088, 1664))
    );
    assert_eq!(
        rig_jobs::get(&db, &id).await.unwrap().unwrap().attempts,
        1,
        "run once"
    );
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn where_none_run_a_tenants_start_is_refused_as_anywhere_and_its_wait_ends_as_anywhere() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_worker_refusals").await else {
        return;
    };
    let db = schema.db.clone();
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_queued_max', '1')",
    )
    .await
    .unwrap();
    let config = configured("http://127.0.0.1:9");
    let (app, claiming) = app_claiming(&db, &config);
    let worker = shared(&db, &config);
    let refused = |answer: Answer| (answer.status, answer.body["code"].clone());
    // Its quotas refuse as they do where jobs run: none left this period,
    // none at once.
    let (spent, spent_key) = tenant(
        &db,
        tenants::Overrides {
            jobs_per_period: Some(0),
            ..tenants::Overrides::default()
        },
    )
    .await;
    assert_eq!(
        refused(post_plain(&app, &config, &spent, &spent_key, None).await),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_job_quota_exhausted")
        )
    );
    let (limited, limited_key) = tenant(
        &db,
        tenants::Overrides {
            concurrent_jobs: Some(0),
            ..tenants::Overrides::default()
        },
    )
    .await;
    assert_eq!(
        refused(post_plain(&app, &config, &limited, &limited_key, None).await),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_concurrency_limited")
        )
    );
    // The worker runs one job, which fills the pool: the next waits for a
    // place, within the queue's bound of one; the one after is refused.
    let (a, a_key) = tenant(&db, tenants::Overrides::default()).await;
    let (first, held) = post_plain_held(&app, &config, &a, &a_key).await;
    let first = queued(&first);
    assert_eq!(super::super::resume(&worker).await, 1);
    started(&held).await;
    let (b, b_key) = tenant(&db, tenants::Overrides::default()).await;
    let waiting = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    let (c, c_key) = tenant(&db, tenants::Overrides::default()).await;
    assert_eq!(
        refused(post_plain(&app, &config, &c, &c_key, None).await),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_jobs_queue_full")
        )
    );
    // The one waiting is past the latest it might start. The tick of the
    // process that runs none ends it not started and gives it back, though
    // it takes nothing up.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET deadline_at = NOW() - INTERVAL '1 second' WHERE id = '{waiting}'"
    ))
    .await
    .unwrap();
    assert_eq!(super::super::resume(&claiming).await, 0);
    ended_not_started(&db, &app, &waiting, &b_key).await;
    // A cancel asked through the router of the process that runs none ends
    // the job cancelled. Both sides are this test's one process, so the run
    // is told at once; a cancel that only the record carries to the process
    // running the job is read at its next write
    // (`live::tests::a_cancel_asked_of_another_process_is_seen_at_its_next_write`).
    cancel(&app, &first, &a_key).await;
    let ended = until_ended(&app, &first, &a_key).await;
    assert_eq!(ended["status"], json!("cancelled"), "{ended}");
    for tenant_id in [spent, limited, a, b, c] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_worker_whose_settings_went_unread_runs_on_and_takes_no_job_up_until_they_are_read() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_worker_unread").await else {
        return;
    };
    let db = schema.db.clone();
    pool_of(&db, 2).await;
    let config = configured("http://127.0.0.1:9");
    let (app, _) = app_claiming(&db, &config);
    let worker = shared(&db, &config);
    // The worker runs one job, held as it starts; another is claimed.
    let (a, a_key) = tenant(&db, tenants::Overrides::default()).await;
    let (first, held) = post_plain_held(&app, &config, &a, &a_key).await;
    let first = queued(&first);
    assert_eq!(super::super::resume(&worker).await, 1);
    started(&held).await;
    let (b, b_key) = tenant(&db, tenants::Overrides::default()).await;
    let second = queued(&post_plain(&app, &config, &b, &b_key, None).await);
    // Its settings could not be read: with a place free, its tick takes
    // nothing up, and a look asked of it begins none.
    worker.settings_read(false);
    assert_eq!(super::super::resume(&worker).await, 0);
    super::super::take_up_soon(&worker);
    assert!(worker.ask().is_some(), "no look was begun");
    let waiting = rig_jobs::get(&db, &second).await.unwrap().unwrap();
    assert_eq!(
        (waiting.state(), waiting.attempts, waiting.runner),
        (rig_jobs::State::Queued, 0, None)
    );
    // The job it runs is its own all the while: running, in the run that
    // took it up.
    let running = rig_jobs::get(&db, &first).await.unwrap().unwrap();
    assert_eq!(
        (running.state(), running.attempts),
        (rig_jobs::State::Running, 1)
    );
    assert_eq!(
        job_now(&app, &first, &a_key).await["status"],
        json!("running")
    );
    // Read again: its next tick takes the waiting one up, and it runs to
    // its end.
    worker.settings_read(true);
    assert_eq!(super::super::resume(&worker).await, 1);
    let ended = until_ended(&app, &second, &b_key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    for tenant_id in [a, b] {
        let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn two_looks_at_once_take_a_waiting_job_once() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_two_looks").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let (app, _) = app_claiming(&db, &config);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let id = queued(&post_plain(&app, &config, &tenant_id, &key, None).await);
    // Two standings to the rig jobs, each with its own look, tick at once.
    // Both are this test's one process (one runner), so what this shows is
    // that a job is taken by one conditional update, which only one of the
    // looks can make, and is run once.
    let (one, other) = (shared(&db, &config), shared(&db, &config));
    let (by_one, by_other) = tokio::join!(super::super::resume(&one), super::super::resume(&other));
    assert_eq!(by_one + by_other, 1, "taken up by one of them");
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    assert_eq!(rig_jobs::get(&db, &id).await.unwrap().unwrap().attempts, 1);
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_square_results_canvas_places_the_picture_padded_to_a_square() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_square").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let whole = portrait();
    let supplied = supply(&app, &key, whole.clone()).await;
    let picture = supplied.body["picture"]["id"].as_str().unwrap().to_owned();
    // A Space without its own canvas pads the picture to a square first.
    front_cached(
        &config,
        &tenant_storage(&tenant_id),
        &whole,
        &psd(1280, 1280),
    )
    .await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    // 512x640 padded to 640x640 (64 a side), scaled by 2.
    assert_eq!(
        (&ended["result"]["canvas"], &ended["result"]["placement"]),
        (
            &json!({ "width": 1280, "height": 1280 }),
            &json!({ "x": 128, "y": 0, "width": 1024, "height": 1280 })
        ),
        "{ended}"
    );
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn no_route_reaches_another_tenants_or_the_sites_jobs_pictures_or_media() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_apart").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (first, first_key) = tenant(&db, tenants::Overrides::default()).await;
    let (second, second_key) = tenant(&db, tenants::Overrides::default()).await;
    let whole = portrait();
    let picture = supply(&app, &first_key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &tenant_storage(&first), &whole, b"8BPS first").await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &first_key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    until_ended(&app, &id, &first_key).await;
    // The other tenant reads, cancels and fetches none of it.
    for uri in [
        format!("/rig-api/v1/jobs/{id}"),
        format!("/rig-api/v1/jobs/{id}/result/psd"),
        format!("/rig-api/v1/jobs/{id}/result/keys"),
    ] {
        let answer = get(&app, &uri, &second_key).await;
        assert_eq!(
            (answer.status, answer.body["code"].clone()),
            (StatusCode::NOT_FOUND, json!("rig_api_job_missing")),
            "{uri}"
        );
    }
    let cancel = call(
        &app,
        Method::POST,
        &format!("/rig-api/v1/jobs/{id}/cancel"),
        &second_key,
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(cancel.body["code"], json!("rig_api_job_missing"));
    assert_eq!(
        get(&app, "/rig-api/v1/jobs", &second_key).await.body["jobs"],
        json!([])
    );
    // Its picture is not the other tenant's to name; nor is the site's media,
    // or any field a picture is not named by.
    for (body, code) in [
        (
            json!({ "picture": picture, "make": "plain" }),
            "rig_api_picture_missing",
        ),
        (
            json!({ "picture": "/media/assets/m/portrait.png", "make": "plain" }),
            "rig_api_picture_missing",
        ),
        (
            json!({ "picture": picture, "make": "plain", "url": "/media/assets/m/portrait.png" }),
            "rig_api_job_invalid",
        ),
        (
            json!({ "picture": picture, "make": "figure" }),
            "rig_api_job_invalid",
        ),
    ] {
        let refused = post_json(&app, "/rig-api/v1/jobs", &second_key, None, body.clone()).await;
        assert_eq!(refused.body["code"], json!(code), "{body}");
    }
    // A job of the site's is no tenant's.
    db.execute_unprepared(
        "INSERT INTO rig_jobs (id, kind, caller, owner_user_id, input, state, ledger_task_id) \
         VALUES ('site-job', 'plain', 'user:7', 7, '{}', 'succeeded', 'rig-job:site-job')",
    )
    .await
    .unwrap();
    let site = get(&app, "/rig-api/v1/jobs/site-job", &first_key).await;
    assert_eq!(site.body["code"], json!("rig_api_job_missing"));
    // Nothing of the first tenant's is in the second's storage or the site's.
    assert!(!tenant_storage(&second).root().join("turn-archive").exists());
    assert!(!tenant_storage(&second).root().join("rig-inputs").exists());
    for id in [&first, &second] {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_picture_is_taken_only_as_an_untrusted_upload_may_be() {
    let Some(schema) = schema("rig_api_jobs_pictures").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let too_large = supply(&app, &key, vec![0; PICTURE_MAX_BYTES + 1]).await;
    assert_eq!(
        (too_large.status, too_large.body["code"].clone()),
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!("rig_api_picture_too_large")
        )
    );
    let garbage = supply(&app, &key, b"not a picture".to_vec()).await;
    assert_eq!(garbage.body["code"], json!("rig_api_picture_invalid"));
    let mut small = Vec::new();
    image::DynamicImage::ImageLuma8(image::GrayImage::new(511, 900))
        .write_to(&mut Cursor::new(&mut small), image::ImageFormat::Png)
        .unwrap();
    let small = supply(&app, &key, small).await;
    assert_eq!(small.body["code"], json!("rig_api_picture_invalid"));
    assert!(
        small.body["message"].as_str().unwrap().contains("512"),
        "{}",
        small.body
    );
    assert!(
        !tenant_storage(&tenant_id)
            .root()
            .join("rig-inputs")
            .exists()
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_its_tenants_quota_or_the_tenants_places_do_not_allow_is_refused_429() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_quota").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let none_left = tenants::Overrides {
        jobs_per_period: Some(0),
        ..tenants::Overrides::default()
    };
    let (quota_tenant, quota_key) = tenant(&db, none_left).await;
    let (pool_tenant, pool_key) = tenant(&db, tenants::Overrides::default()).await;
    let picture = |key: String| {
        let app = app.clone();
        async move {
            supply(&app, &key, portrait()).await.body["picture"]["id"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let asked = json!({ "picture": picture(quota_key.clone()).await, "make": "plain" });
    let refused = post_json(&app, "/rig-api/v1/jobs", &quota_key, None, asked).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.body["code"], json!("rig_api_job_quota_exhausted"));
    // A tenant at its own limit of jobs at once: told so by its quota's code.
    let none_at_once = tenants::Overrides {
        concurrent_jobs: Some(0),
        ..tenants::Overrides::default()
    };
    let (limited_tenant, limited_key) = tenant(&db, none_at_once).await;
    let asked = json!({ "picture": picture(limited_key.clone()).await, "make": "plain" });
    let limited = post_json(&app, "/rig-api/v1/jobs", &limited_key, None, asked).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.body["code"], json!("rig_api_concurrency_limited"));
    // No place for tenants at all: not offered, which no wait changes;
    // refused before any count is made.
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_at_once', '0') \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .await
    .unwrap();
    let asked = json!({ "picture": picture(pool_key.clone()).await, "make": "plain" });
    let off = post_json(&app, "/rig-api/v1/jobs", &pool_key, None, asked).await;
    assert_eq!(off.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(off.body["code"], json!("rig_api_jobs_not_offered"));
    assert!(!off.headers.contains_key(header::RETRY_AFTER));
    assert_eq!(counted(&db).await, 0, "a refused job is counted nowhere");
    for id in [&quota_tenant, &pool_tenant, &limited_tenant] {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_running_job_is_cancelled_where_it_stands() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_cancel").await else {
        return;
    };
    let db = schema.db.clone();
    // An image provider that takes the drawing's request and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = format!("http://{}", listener.local_addr().unwrap());
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let config = configured(&provider);
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &tenant_storage(&tenant_id), &whole, b"8BPS front").await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "bust" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    assert_eq!(counted(&db).await, 1);
    // Asked again the same way while it runs: joined, and counted nothing.
    let bust = json!({ "picture": picture, "make": "bust" });
    let joined = post_json(&app, "/rig-api/v1/jobs", &key, None, bust.clone()).await;
    assert_eq!(
        (joined.status, joined.body["job"]["id"].clone()),
        (StatusCode::OK, json!(id))
    );
    // Asked another way: told the job running, and counted nothing.
    let plain = json!({ "picture": picture, "make": "plain" });
    let other = post_json(&app, "/rig-api/v1/jobs", &key, Some("k-plain"), plain).await;
    assert_eq!(other.status, StatusCode::CONFLICT);
    assert_eq!(other.body["code"], json!("rig_api_job_other_running"));
    assert_eq!(other.body["details"]["jobId"], json!(id));
    assert_eq!(
        counted(&db).await,
        1,
        "a join and a refusal are not counted"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    // Its cancel asked (as another process would have it recorded, the job
    // still running here): it is not handed back to a start.
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET cancel_requested_at = NOW() WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    let stopping = post_json(&app, "/rig-api/v1/jobs", &key, None, bust).await;
    assert_eq!(stopping.status, StatusCode::CONFLICT, "{}", stopping.body);
    assert_eq!(stopping.body["code"], json!("rig_api_job_cancelling"));
    assert_eq!(stopping.body["details"]["jobId"], json!(id));
    assert_eq!(counted(&db).await, 1);
    let cancel = call(
        &app,
        Method::POST,
        &format!("/rig-api/v1/jobs/{id}/cancel"),
        &key,
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(cancel.status, StatusCode::OK, "{}", cancel.body);
    assert_eq!(cancel.body["job"]["status"], json!("running"));
    assert_eq!(cancel.body["job"]["cancelRequested"], json!(true));
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("cancelled"), "{ended}");
    assert_eq!(ended["result"], Value::Null);
    let result = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!(result.body["code"], json!("rig_api_job_not_done"));
    held.abort();
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// The tenant's supplied picture files: their names.
fn pictures_of(tenant_id: &str) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(tenant_storage(tenant_id).root().join("rig-inputs"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
    names.sort();
    names
}

/// `name` in the tenant's pictures, its time set to long ago.
fn aged(tenant_id: &str, name: &str) {
    let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(
            tenant_storage(tenant_id)
                .root()
                .join("rig-inputs")
                .join(name),
        )
        .unwrap()
        .set_modified(long_ago)
        .unwrap();
}

#[tokio::test]
async fn a_tenant_keeps_pictures_within_its_limits_and_old_unused_ones_go_without_any_job() {
    let Some(schema) = schema("rig_api_jobs_picture_limits").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let two = tenants::Overrides {
        pictures_kept: Some(2),
        ..tenants::Overrides::default()
    };
    let (tenant_id, key) = tenant(&db, two).await;
    let first = portrait();
    let id_of = |answer: &Answer| answer.body["picture"]["id"].as_str().unwrap().to_owned();
    let a = id_of(&supply(&app, &key, first.clone()).await);
    supply(&app, &key, portrait()).await;
    // A third is past its count; the same picture again is no new one.
    let full = supply(&app, &key, portrait()).await;
    assert_eq!(
        (full.status, full.body["code"].clone()),
        (
            StatusCode::TOO_MANY_REQUESTS,
            json!("rig_api_pictures_full")
        )
    );
    assert_eq!(full.body["details"]["picturesKept"], json!(2));
    assert_eq!(
        supply(&app, &key, first.clone()).await.status,
        StatusCode::CREATED
    );
    // Supplied long ago and named by no job: gone at the next supply, which
    // then fits; one supplied again just now keeps its place, and so does a
    // half-written file not yet old, while an old one a crash left goes.
    let names = pictures_of(&tenant_id);
    let b = names
        .iter()
        .find(|name| !name.starts_with(&a))
        .unwrap()
        .clone();
    aged(&tenant_id, &b);
    aged(&tenant_id, &format!("{a}.png"));
    assert_eq!(
        supply(&app, &key, first.clone()).await.status,
        StatusCode::CREATED
    );
    let inputs = tenant_storage(&tenant_id).root().join("rig-inputs");
    std::fs::write(inputs.join(".crashed.partial"), b"half").unwrap();
    aged(&tenant_id, ".crashed.partial");
    std::fs::write(inputs.join(".writing.partial"), b"half").unwrap();
    let third = supply(&app, &key, portrait()).await;
    assert_eq!(third.status, StatusCode::CREATED, "{}", third.body);
    let names = pictures_of(&tenant_id);
    assert!(!names.contains(&b), "old and unnamed: gone");
    assert!(
        names.contains(&format!("{a}.png")),
        "supplied again: its age is from then"
    );
    assert!(!names.contains(&".crashed.partial".to_owned()));
    assert!(names.contains(&".writing.partial".to_owned()));
    // The periodic prune does the same with no supply at all.
    aged(&tenant_id, &format!("{}.png", id_of(&third)));
    super::super::supplied::prune_supplied(
        &db,
        &Owner::Tenant {
            tenant_id: crate::services::rig_jobs::TenantId::parse(&tenant_id).unwrap(),
        },
    )
    .await;
    assert!(!pictures_of(&tenant_id).contains(&format!("{}.png", id_of(&third))));
    // No room in bytes at all: nothing new is kept.
    let none = tenants::Overrides {
        picture_megabytes_kept: Some(0),
        ..tenants::Overrides::default()
    };
    let (other, other_key) = tenant(&db, none).await;
    let refused = supply(&app, &other_key, portrait()).await;
    assert_eq!(refused.body["code"], json!("rig_api_pictures_full"));
    assert!(pictures_of(&other).is_empty());
    for id in [&tenant_id, &other] {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
    schema.drop().await;
}

#[tokio::test]
async fn a_prune_never_removes_a_picture_a_job_claimed_alongside_it_runs_from() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_prune_race").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let owner = Owner::Tenant {
        tenant_id: crate::services::rig_jobs::TenantId::parse(&tenant_id).unwrap(),
    };
    for round in 0..6 {
        let whole = portrait();
        let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        front_cached(&config, &tenant_storage(&tenant_id), &whole, b"8BPS race").await;
        // Old and named by no job yet: the prune takes it unless the claim comes first.
        aged(&tenant_id, &format!("{picture}.png"));
        let asked = json!({ "picture": picture, "make": "plain" });
        let (created, ()) = tokio::join!(
            post_json(&app, "/rig-api/v1/jobs", &key, None, asked),
            async {
                if round % 2 == 1 {
                    tokio::task::yield_now().await;
                }
                super::super::supplied::prune_supplied(&db, &owner).await;
            }
        );
        let kept = pictures_of(&tenant_id).contains(&format!("{picture}.png"));
        match created.status {
            StatusCode::ACCEPTED => {
                assert!(kept, "a claimed job's picture is never pruned");
                let id = created.body["job"]["id"].as_str().unwrap().to_owned();
                let ended = until_ended(&app, &id, &key).await;
                assert_eq!(ended["status"], json!("succeeded"), "{ended}");
            }
            StatusCode::NOT_FOUND => {
                assert_eq!(created.body["code"], json!("rig_api_picture_missing"));
                assert!(!kept);
            }
            other => panic!("{other}: {}", created.body),
        }
        // Named by its job now: a prune leaves it.
        super::super::supplied::prune_supplied(&db, &owner).await;
        assert_eq!(
            pictures_of(&tenant_id).contains(&format!("{picture}.png")),
            kept
        );
    }
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_failed_jobs_provider_and_operator_wording_never_reaches_its_tenant() {
    let Some(schema) = schema("rig_api_jobs_failure_words").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let said = "You have exceeded your GPU quota on this Space. \
                Configure a Hugging Face API token in Settings → AI.";
    for (id, code, told) in [
        (
            "failed-quota",
            "see_through_quota_unavailable",
            "rig_api_job_failed",
        ),
        ("failed-site", "merope_rig_failed", "rig_api_job_failed"),
        (
            "failed-late",
            "turn_keyforms_timed_out",
            "rig_api_job_timed_out",
        ),
        (
            "failed-input",
            "see_through_invalid_input",
            "rig_api_job_picture_unusable",
        ),
    ] {
        db.execute_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, error_code, \
             error_message, error_detail, ledger_task_id) \
             VALUES ($1, 'plain', $2, $2, '{}', 'failed', $3, $4, $5, $6)",
            [
                id.into(),
                format!("tenant:{tenant_id}").into(),
                code.into(),
                said.into(),
                json!({ "error": said, "code": code, "hint": said }).into(),
                format!("rig-job:{id}").into(),
            ],
        ))
        .await
        .unwrap();
        let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
        assert_eq!(job.body["job"]["error"]["code"], json!(told));
    }
    let mut answers = vec![get(&app, "/rig-api/v1/jobs", &key).await];
    for id in ["failed-quota", "failed-site", "failed-late", "failed-input"] {
        answers.push(get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await);
        answers.push(
            call(
                &app,
                Method::POST,
                &format!("/rig-api/v1/jobs/{id}/cancel"),
                &key,
                &[],
                Body::empty(),
            )
            .await,
        );
        answers.push(get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await);
    }
    for answer in &answers {
        let text = String::from_utf8_lossy(&answer.bytes);
        for word in [
            "GPU",
            "Hugging",
            "Configure",
            "Settings",
            "see_through",
            "merope",
            "turn_keyforms",
        ] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }
    assert_eq!(answers[0].body["jobs"].as_array().unwrap().len(), 4);
    schema.drop().await;
}

/// A request body that comes as slowly as its sender sends it, and ends when
/// the sender is dropped.
fn slow_body() -> (tokio::sync::mpsc::Sender<axum::body::Bytes>, Body) {
    let (sender, receiver) = tokio::sync::mpsc::channel::<axum::body::Bytes>(1);
    let stream = futures::stream::unfold(receiver, |mut receiver| async move {
        receiver
            .recv()
            .await
            .map(|chunk| (Ok::<_, std::io::Error>(chunk), receiver))
    });
    (sender, Body::from_stream(stream))
}

#[tokio::test]
async fn pictures_read_at_once_are_bounded_and_shared_out_between_tenants() {
    let Some(schema) = schema("rig_api_jobs_uploads").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let _turns = UPLOAD_TURNS.write().await;
    let mut keys = Vec::new();
    for _ in 0..3 {
        keys.push(tenant(&db, tenants::Overrides::default()).await);
    }
    let slow = |key: String| {
        let app = app.clone();
        let (sender, body) = slow_body();
        let answer = tokio::spawn(async move {
            call(
                &app,
                Method::POST,
                "/rig-api/v1/pictures",
                &key,
                &[("content-type", "image/png")],
                body,
            )
            .await
        });
        (sender, answer)
    };
    let settle = || tokio::time::sleep(Duration::from_millis(300));
    // One tenant holds its share, its bodies still coming: its next is refused unread.
    let mut held = vec![slow(keys[0].1.clone()), slow(keys[0].1.clone())];
    settle().await;
    let refused = supply_now(&app, &keys[0].1, portrait()).await;
    assert_eq!(
        (refused.status, refused.body["code"].clone()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!("rig_api_pictures_busy")
        )
    );
    assert!(refused.headers.contains_key(header::RETRY_AFTER));
    // Another tenant still has turns, until every turn is held.
    held.push(slow(keys[1].1.clone()));
    held.push(slow(keys[1].1.clone()));
    settle().await;
    let all_held = supply_now(&app, &keys[2].1, portrait()).await;
    assert_eq!(all_held.body["code"], json!("rig_api_pictures_busy"));
    // Their bodies end (empty, not a picture): the turns are free again.
    let mut ended = Vec::new();
    for (sender, answer) in held {
        drop(sender);
        ended.push(answer.await.unwrap());
    }
    assert!(
        ended
            .iter()
            .all(|answer| answer.body["code"] == json!("rig_api_picture_invalid"))
    );
    let after = supply_now(&app, &keys[2].1, portrait()).await;
    assert_eq!(after.status, StatusCode::CREATED, "{}", after.body);
    for (id, _) in &keys {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
    schema.drop().await;
}

#[tokio::test]
async fn every_refusal_of_the_job_routes_carries_a_code() {
    let Some(schema) = schema("rig_api_jobs_codes").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let bad_limit = get(&app, "/rig-api/v1/jobs?limit=many", &key).await;
    assert_eq!(
        (bad_limit.status, bad_limit.body["code"].clone()),
        (StatusCode::BAD_REQUEST, json!("rig_api_query_invalid"))
    );
    let wrong = call(
        &app,
        Method::DELETE,
        "/rig-api/v1/jobs",
        &key,
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(
        (wrong.status, wrong.body["code"].clone()),
        (
            StatusCode::METHOD_NOT_ALLOWED,
            json!("rig_api_method_not_allowed")
        )
    );
    let wrong = call(
        &app,
        Method::GET,
        "/rig-api/v1/pictures",
        &key,
        &[],
        Body::empty(),
    )
    .await;
    assert_eq!(wrong.body["code"], json!("rig_api_method_not_allowed"));
    // A job's JSON is small: a large body is refused, with its code.
    let large = json!({ "picture": "a".repeat(8 * 1024), "make": "plain" });
    let refused = post_json(&app, "/rig-api/v1/jobs", &key, None, large).await;
    assert_eq!(refused.body["code"], json!("rig_api_job_invalid"));
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    schema.drop().await;
}

#[tokio::test]
async fn a_tenant_runs_more_jobs_on_distinct_pictures_than_it_may_keep_pictures() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_many_pictures").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    // The site's defaults: 20 pictures kept.
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    for round in 0..25 {
        let whole = portrait();
        let supplied = supply(&app, &key, whole.clone()).await;
        assert_eq!(
            supplied.status,
            StatusCode::CREATED,
            "round {round}: {}",
            supplied.body
        );
        let picture = supplied.body["picture"]["id"].as_str().unwrap().to_owned();
        front_cached(&config, &tenant_storage(&tenant_id), &whole, b"8BPS many").await;
        let asked = json!({ "picture": picture, "make": "plain" });
        let created = post_json(&app, "/rig-api/v1/jobs", &key, None, asked).await;
        assert_eq!(
            created.status,
            StatusCode::ACCEPTED,
            "round {round}: {}",
            created.body
        );
        let id = created.body["job"]["id"].as_str().unwrap().to_owned();
        let ended = until_ended(&app, &id, &key).await;
        assert_eq!(
            ended["status"],
            json!("succeeded"),
            "round {round}: {ended}"
        );
    }
    let kept = pictures_of(&tenant_id).len();
    assert!(kept <= 20, "{kept} pictures kept");
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// A body that sends a byte every `every`, and never ends.
fn trickling(every: Duration) -> Body {
    let stream = futures::stream::unfold((), move |()| async move {
        tokio::time::sleep(every).await;
        Some((
            Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b"x")),
            (),
        ))
    });
    Body::from_stream(stream)
}

#[tokio::test]
async fn a_picture_that_comes_too_slowly_is_answered_408_and_gives_its_turn_back() {
    let Some(schema) = schema("rig_api_jobs_slow_upload").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let _turns = UPLOAD_TURNS.write().await;
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    // Short deadlines, for these requests only.
    let deadlines = (Duration::from_millis(1500), Duration::from_millis(400));
    let post = |body: Body| {
        super::TEST_READ_DEADLINES.scope(
            deadlines,
            call(
                &app,
                Method::POST,
                "/rig-api/v1/pictures",
                &key,
                &[("content-type", "image/png")],
                body,
            ),
        )
    };
    // A trickle that never ends: stopped at the read's whole deadline.
    let trickled = post(trickling(Duration::from_millis(100))).await;
    // A body that goes quiet: stopped at the pause allowed.
    let (_sender, stalled) = slow_body();
    let quiet = post(stalled).await;
    for answer in [&trickled, &quiet] {
        assert_eq!(
            (answer.status, answer.body["code"].clone()),
            (
                StatusCode::REQUEST_TIMEOUT,
                json!("rig_api_picture_timed_out")
            )
        );
    }
    // Their turns are free again: the tenant's next picture is taken.
    let next = supply_now(&app, &key, portrait()).await;
    assert_eq!(next.status, StatusCode::CREATED, "{}", next.body);
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    schema.drop().await;
}

/// An image provider at a local address that answers every request `status`
/// with `message`, as a provider's error: its address.
async fn refusing_provider(status: u16, message: &'static str) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            tokio::spawn(async move {
                // The request's head, then as much body as it says it has.
                let mut read = Vec::new();
                let mut chunk = [0u8; 64 * 1024];
                let body_at = loop {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    read.extend_from_slice(&chunk[..n]);
                    if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&read[..body_at]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while read.len() < body_at + length {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    read.extend_from_slice(&chunk[..n]);
                }
                let body = json!({ "error": { "message": message } }).to_string();
                let answer = format!(
                    "HTTP/1.1 {status} Refused\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    address
}

/// A tenant's bust job whose drawings `provider` answers: the job, ended, and the tenant.
async fn bust_drawn_by(db: &DatabaseConnection, provider: &str) -> (Value, String, String) {
    let config = configured(provider);
    let app = app_with(db, config.clone());
    let (tenant_id, key) = tenant(db, tenants::Overrides::default()).await;
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &tenant_storage(&tenant_id), &whole, b"8BPS front").await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "bust" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    (until_ended(&app, &id, &key).await, id, tenant_id)
}

#[tokio::test]
async fn a_tenants_paid_call_is_in_the_ledger_under_its_keeper_and_tenant_and_a_refused_one_stays_counted()
 {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_ledger_row").await else {
        return;
    };
    let db = schema.db.clone();
    // The ledger writes through the process's database.
    let _pointed = crate::services::process_db::pointed_for_test(db.clone()).await;
    let provider = refusing_provider(400, "Your request was rejected by the safety system.").await;
    let (ended, id, tenant_id) = bust_drawn_by(&db, &provider).await;
    assert_eq!(ended["status"], json!("failed"), "{ended}");
    assert_eq!(ended["error"]["code"], json!("rig_api_job_failed"));
    // What the provider refused is the caller's own: its count stays.
    assert_eq!(ended["refunded"], json!(false));
    assert_eq!(counted(&db).await, 1);
    let rows = db
        .query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "SELECT subject_id, tenant_id, status FROM ai_cost_ledger WHERE task_id = $1",
            [rig_jobs::ledger_task_id(&id).into()],
        ))
        .await
        .unwrap();
    assert!(!rows.is_empty(), "its drawings' calls are in the ledger");
    for row in rows {
        assert_eq!(
            row.try_get::<i32>("", "subject_id").unwrap(),
            7,
            "the account keeping the tenant"
        );
        assert_eq!(
            row.try_get::<Option<String>>("", "tenant_id").unwrap(),
            Some(tenant_id.clone())
        );
    }
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_job_failed_by_the_platforms_provider_is_given_back() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_refund_route").await else {
        return;
    };
    let db = schema.db.clone();
    let provider = refusing_provider(401, "Incorrect API key provided.").await;
    let (ended, _, tenant_id) = bust_drawn_by(&db, &provider).await;
    assert_eq!(ended["status"], json!("failed"), "{ended}");
    assert_eq!(ended["refunded"], json!(true));
    assert_eq!(counted(&db).await, 0);
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// Every tenant job this process still runs told to stop, as a test ends:
/// none runs on after it against a provider that never answers.
fn let_go_jobs() {
    let running: Vec<String> = live::JOBS
        .lock()
        .unwrap()
        .iter()
        .filter(|(_, job)| matches!(job.owner, Owner::Tenant { .. }))
        .map(|(id, _)| id.clone())
        .collect();
    for id in running {
        live::tell_cancel(&id);
    }
}

#[tokio::test]
async fn what_a_tenant_gone_with_its_account_left_is_swept() {
    let Some(schema) = schema("rig_api_jobs_gone_sweep").await else {
        return;
    };
    let db = schema.db.clone();
    let (kept, _) = tenant(&db, tenants::Overrides::default()).await;
    let (gone, _) = tenant(&db, tenants::Overrides::default()).await;
    for (job, id) in [("job-kept", &kept), ("job-gone", &gone)] {
        db.execute_unprepared(&format!(
            "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, ledger_task_id) \
             VALUES ('{job}', 'plain', 'tenant:{id}', 'tenant:{id}', '{{}}', 'succeeded', 'rig-job:{job}')"
        ))
        .await
        .unwrap();
        std::fs::create_dir_all(tenant_storage(id).root().join("rig-inputs")).unwrap();
    }
    // Gone as its account's cascade takes it: nobody calls the removal.
    db.execute_unprepared(&format!("DELETE FROM rig_api_tenants WHERE id = '{gone}'"))
        .await
        .unwrap();
    let owners = [&kept, &gone]
        .map(|id| Owner::Tenant {
            tenant_id: crate::services::rig_jobs::TenantId::parse(id).unwrap(),
        })
        .to_vec();
    super::super::tenant_gone::sweep_gone_among(&db, owners).await;
    assert!(!tenant_storage(&gone).root().exists());
    assert!(tenant_storage(&kept).root().exists());
    assert!(rig_jobs::get(&db, "job-gone").await.unwrap().is_none());
    assert!(rig_jobs::get(&db, "job-kept").await.unwrap().is_some());
    let _ = std::fs::remove_dir_all(tenant_storage(&kept).root());
    schema.drop().await;
}

/// An image provider at a local address that reads each request whole,
/// counts it, and answers only once `answer` is notified (never, if it is
/// not): a drawing, as an OpenAI-shaped answer. Its address, how many
/// requests reached it, and the notifier.
async fn held_provider() -> (
    String,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let reached = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let answer = std::sync::Arc::new(tokio::sync::Notify::new());
    let (counting, answering) = (reached.clone(), answer.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (counting, answering) = (counting.clone(), answering.clone());
            tokio::spawn(async move {
                let mut read = Vec::new();
                let mut chunk = [0u8; 64 * 1024];
                let body_at = loop {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    read.extend_from_slice(&chunk[..n]);
                    if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&read[..body_at]).to_ascii_lowercase();
                let length = head
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .and_then(|value| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while read.len() < body_at + length {
                    let Ok(n) = socket.read(&mut chunk).await else {
                        return;
                    };
                    if n == 0 {
                        break;
                    }
                    read.extend_from_slice(&chunk[..n]);
                }
                counting.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                answering.notified().await;
                use base64::Engine;
                let png = base64::engine::general_purpose::STANDARD.encode(portrait());
                // With what it used and cost, as OpenRouter's answer says them.
                let body = json!({
                    "data": [{ "b64_json": png }],
                    "usage": { "input_tokens": 1200, "output_tokens": 4000, "cost": 0.042 }
                })
                .to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    (address, reached, answer)
}

/// A tenant's bust job started against `provider`: its id, the tenant and its key.
async fn bust_started(db: &DatabaseConnection, provider: &str) -> (String, String, String, Router) {
    let config = configured(provider);
    let app = app_with(db, config.clone());
    let (tenant_id, key) = tenant(db, tenants::Overrides::default()).await;
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &tenant_storage(&tenant_id), &whole, b"8BPS front").await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "bust" }),
    )
    .await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    (id, tenant_id, key, app)
}

/// The job's paid calls by state.
async fn call_states(db: &DatabaseConnection, id: &str) -> Vec<String> {
    rig_jobs::calls(db, id)
        .await
        .unwrap()
        .into_iter()
        .map(|call| call.state)
        .collect()
}

/// The job's paid calls all sent and each request at the provider: how many.
async fn all_sent(
    db: &DatabaseConnection,
    id: &str,
    reached: &std::sync::atomic::AtomicUsize,
) -> usize {
    for _ in 0..400 {
        let states = call_states(db, id).await;
        let at = reached.load(std::sync::atomic::Ordering::SeqCst);
        if states.len() == 4 && at == 4 && states.iter().all(|state| state == "sent") {
            return at;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the drawings were not all sent");
}

/// The job's process goes away while its drawings wait (its entry here
/// dropped, its runner another's), past the job's deadline, so that another
/// process's sweep fails it as interrupted once its lease lapsed rather than
/// putting it back to be run again. What lets its work here go: called
/// once what a gone process leaves is checked, so that nothing of it runs on
/// (nor asks the Space) after its drawings answer. A work let go writes its
/// end (as a process that ran on would, its count taken again); the
/// drawings already sent are seen to their ends, as `live::detached` has them.
async fn interrupted_elsewhere(db: &DatabaseConnection, id: &str) -> impl FnOnce() {
    let cancel = live::with_job(id, |job| job.cancel.clone()).expect("running here");
    live::JOBS.lock().unwrap().remove(id);
    db.execute_unprepared(&format!(
        "UPDATE rig_jobs SET runner = 'proc-gone', heartbeat_at = NOW() - INTERVAL '1 hour', \
         deadline_at = NOW() - INTERVAL '1 second' WHERE id = '{id}'"
    ))
    .await
    .unwrap();
    rig_jobs::interrupt_lapsed(db).await.unwrap();
    let row = rig_jobs::get(db, id).await.unwrap().unwrap();
    assert!(row.interrupted(), "{:?}", row.error_code);
    move || cancel.notify_one()
}

/// The ledger rows of the job's: their status, and whether they carry the
/// tenant and a call id.
async fn ledger_of(db: &DatabaseConnection, id: &str, tenant_id: &str) -> Vec<(String, bool)> {
    let rows = db
        .query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "SELECT status, tenant_id, call_id FROM ai_cost_ledger WHERE task_id = $1 ORDER BY id",
            [rig_jobs::ledger_task_id(id).into()],
        ))
        .await
        .unwrap();
    rows.iter()
        .map(|row| {
            let tenant: Option<String> = row.try_get("", "tenant_id").unwrap();
            let call: Option<String> = row.try_get("", "call_id").unwrap();
            (
                row.try_get::<String>("", "status").unwrap(),
                tenant.as_deref() == Some(tenant_id) && call.is_some(),
            )
        })
        .collect()
}

#[tokio::test]
async fn drawings_sent_when_their_process_goes_away_are_in_the_ledger_as_estimates_and_given_back()
{
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_calls_unsettled").await else {
        return;
    };
    let db = schema.db.clone();
    let _pointed = crate::services::process_db::pointed_for_test(db.clone()).await;
    let (provider, reached, _never) = held_provider().await;
    let (id, tenant_id, key, app) = bust_started(&db, &provider).await;
    // Each drawing recorded before it reached the provider, and none answered.
    let sent = all_sent(&db, &id, &reached).await;
    let let_go = interrupted_elsewhere(&db, &id).await;
    let job = get(&app, &format!("/rig-api/v1/jobs/{id}"), &key).await;
    assert_eq!(job.body["job"]["status"], json!("failed"), "{}", job.body);
    assert_eq!(
        job.body["job"]["error"]["code"],
        json!("rig_api_job_interrupted")
    );
    assert_eq!(job.body["job"]["refunded"], json!(true));
    assert!(
        job.body["job"].get("calls").is_none(),
        "the tenant is shown no paid call"
    );
    assert_eq!(call_states(&db, &id).await, vec!["unsettled"; sent]);
    // One estimate a call, under the tenant and the call.
    assert_eq!(
        ledger_of(&db, &id, &tenant_id).await,
        vec![("unsettled".to_owned(), true); sent]
    );
    let_go();
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn an_answer_after_its_job_was_interrupted_replaces_the_estimate_with_no_second_row() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_calls_late").await else {
        return;
    };
    let db = schema.db.clone();
    let _pointed = crate::services::process_db::pointed_for_test(db.clone()).await;
    let (provider, reached, answer) = held_provider().await;
    let (id, tenant_id, _, _) = bust_started(&db, &provider).await;
    let sent = all_sent(&db, &id, &reached).await;
    (interrupted_elsewhere(&db, &id).await)();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(ledger_of(&db, &id, &tenant_id).await.len(), sent);
    // The provider answers now: each answer is seen to its end, written over its estimate.
    answer.notify_waiters();
    for _ in 0..400 {
        if call_states(&db, &id)
            .await
            .iter()
            .all(|state| state == "answered")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(call_states(&db, &id).await, vec!["answered"; sent]);
    assert_eq!(
        ledger_of(&db, &id, &tenant_id).await,
        vec![("completed".to_owned(), true); sent],
        "one row a call: the estimate replaced, never added to"
    );
    // What the provider said it used and cost, not the estimate.
    let reported = db
        .query_all_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DbBackend::Postgres,
            "SELECT tokens_estimated, cost_micro_usd, input_tokens, output_tokens \
             FROM ai_cost_ledger WHERE task_id = $1",
            [rig_jobs::ledger_task_id(&id).into()],
        ))
        .await
        .unwrap();
    for row in reported {
        assert!(!row.try_get::<bool>("", "tokens_estimated").unwrap());
        assert_eq!(
            row.try_get::<Option<i64>>("", "cost_micro_usd").unwrap(),
            Some(42_000)
        );
        assert_eq!(row.try_get::<i32>("", "input_tokens").unwrap(), 1200);
        assert_eq!(row.try_get::<i32>("", "output_tokens").unwrap(), 4000);
    }
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

#[tokio::test]
async fn a_drawing_whose_record_cannot_be_written_is_never_sent() {
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_calls_unrecorded").await else {
        return;
    };
    let db = schema.db.clone();
    // Its record refused: the table it is written to takes no new row (the
    // sweep before a claim still reads it as usual).
    db.execute_unprepared(
        "ALTER TABLE rig_job_calls ADD CONSTRAINT rig_job_calls_refused CHECK (false) NOT VALID",
    )
    .await
    .unwrap();
    let (provider, reached, _never) = held_provider().await;
    let (id, tenant_id, key, app) = bust_started(&db, &provider).await;
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("failed"), "{ended}");
    assert_eq!(ended["refunded"], json!(true), "the platform's own failure");
    let row = rig_jobs::get(&db, &id).await.unwrap().unwrap();
    assert_eq!(row.error_code.as_deref(), Some("rig_call_unrecorded"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        reached.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no request reached the provider"
    );
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    let_go_jobs();
    schema.drop().await;
}

/// Every file under `root` but its kept jobs (`turn-archive`, which tests of
/// the archive write side by side): its path and its bytes.
fn files_under(root: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &std::path::Path, at: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = std::fs::read_dir(at) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let relative = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.push((relative, std::fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// Set in the process `a_tenants_job_and_its_removal_leave_the_sites_storage_as_it_was`
/// runs itself in.
const ALONE: &str = "MYRIAD_RIG_TEST_ALONE";

#[tokio::test]
async fn a_tenants_job_and_its_removal_leave_the_sites_storage_as_it_was() {
    // Run again in a process of its own, alone: its data root
    // (`rig_jobs::test_data_root`, by process) then holds only what this
    // test makes, and the whole tree is compared.
    if std::env::var_os(ALONE).is_none() {
        if crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]).is_none() {
            return;
        }
        let test = format!(
            "{}::a_tenants_job_and_its_removal_leave_the_sites_storage_as_it_was",
            module_path!().split_once("::").unwrap().1
        );
        let alone = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--test-threads=1"])
            .env(ALONE, "1")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let data = std::env::temp_dir().join(format!(
            "myriad-test-data-{}",
            alone.id().expect("the child's id while it runs")
        ));
        let ran =
            tokio::time::timeout(Duration::from_secs(10 * 60), alone.wait_with_output()).await;
        let _ = std::fs::remove_dir_all(data);
        let output = ran
            .expect("the run alone ended within ten minutes")
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "run alone: {}\n{said}",
            output.status
        );
        // It ran this test and only it: a name that no longer matches runs
        // none, and passes.
        assert!(
            said.contains("test result: ok. 1 passed"),
            "run alone: {said}"
        );
        return;
    }
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_site_untouched").await else {
        return;
    };
    let db = schema.db.clone();
    let config = configured("http://127.0.0.1:9");
    let app = app_with(&db, config.clone());
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let storage = tenant_storage(&tenant_id);
    // What the tenant's jobs find on the Space is kept in its own storage.
    let (client, _) = super::super::served::space_client_of(&config, &storage)
        .await
        .unwrap();
    assert_eq!(
        client.files_kept_at(),
        Some(storage.root().join("see-through/remote-files.json"))
    );
    let data = rig_jobs::test_data_root();
    let before = files_under(&data);
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&config, &storage, &whole, b"8BPS front").await;
    let created = post_json(
        &app,
        "/rig-api/v1/jobs",
        &key,
        None,
        json!({ "picture": picture, "make": "plain" }),
    )
    .await;
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    let removed = crate::api::merope_rig::remove_rig_api_tenant(
        &db,
        &crate::services::rig_jobs::TenantId::parse(&tenant_id).unwrap(),
    )
    .await
    .unwrap();
    assert!(removed.is_some());
    assert!(!storage.root().exists(), "its storage went with it");
    assert_eq!(
        files_under(&data),
        before,
        "nothing of the tenant's was written to the site's storage, nor left anywhere"
    );
    let_go_jobs();
    schema.drop().await;
}
