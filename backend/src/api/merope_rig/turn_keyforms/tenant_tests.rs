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

fn app(db: &DatabaseConnection) -> Router {
    crate::router::test_api_router(crate::state::AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        crate::config::DynamicConfig::default(),
    ))
}

struct Answer {
    status: StatusCode,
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
    let bytes = axum::body::to_bytes(response.into_body(), 64 << 20)
        .await
        .unwrap()
        .to_vec();
    Answer {
        status,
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

async fn supply(app: &Router, key: &str, picture: Vec<u8>) -> Answer {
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

/// A picture of a size the API takes, its content its own.
fn portrait() -> Vec<u8> {
    let seed = uuid::Uuid::new_v4().as_bytes()[0];
    let mut picture = image::RgbaImage::new(512, 640);
    for (x, y, pixel) in picture.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x % 251) as u8, (y % 241) as u8, seed, 255]);
    }
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgba8(picture)
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

/// The site's settings for jobs as a test has them: an image provider at
/// `provider` (a local address), and a Space token of the right shape that
/// is never sent, since what the Space would make is cached. What they
/// were, to put back.
async fn configured(provider: &str) -> crate::config::DynamicConfig {
    let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
    let saved = config.clone();
    config.ai_image_source = "rig-api-test-images".into();
    config.ai_image_model = "test-image-model".into();
    config.ai_vendor_sources = vec![crate::config::AiVendorSource {
        slug: "rig-api-test-images".into(),
        kind: "openai".into(),
        display_name: "Test images".into(),
        enabled: true,
        credential_mode: "own".into(),
        api_key: Some("provider-test-key".into()),
        base_url: provider.into(),
        ..crate::config::AiVendorSource::default()
    }];
    config.see_through_hf_token = Some("hf_testtokentesttokentesttoken".into());
    saved
}

/// The front decomposition of `picture` cached in `storage`, as a job of it
/// before would have left it: a plain split, or a bust's front, asks the
/// Space nothing.
async fn front_cached(storage: &rig_jobs::Storage, picture: &[u8], psd: &[u8]) {
    let config = crate::GLOBAL_DYNAMIC_CONFIG.read().await.clone();
    let generation = image_generation::config_from_dynamic(&config).unwrap();
    let space = see_through::configured_space(&config).name().to_owned();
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
        tenant_id: id.to_owned(),
    }
    .storage()
}

#[tokio::test]
async fn a_tenant_runs_a_job_of_its_own_picture_and_fetches_the_result_from_its_archive() {
    let _turn = super::super::super::DYNAMIC_CONFIG_TURN.lock().await;
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_plain").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    let saved = configured("http://127.0.0.1:9").await;
    let whole = portrait();
    let supplied = supply(&app, &key, whole.clone()).await;
    assert_eq!(supplied.status, StatusCode::CREATED, "{}", supplied.body);
    let picture = supplied.body["picture"]["id"].as_str().unwrap().to_owned();
    assert_eq!(supplied.body["picture"]["mediaType"], json!("image/png"));
    front_cached(&tenant_storage(&tenant_id), &whole, b"8BPS tenant").await;

    let asked = json!({ "picture": picture, "make": "plain" });
    let created = post_json(&app, "/rig-api/v1/jobs", &key, Some("k-1"), asked.clone()).await;
    assert_eq!(created.status, StatusCode::ACCEPTED, "{}", created.body);
    let id = created.body["job"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created.body["job"]["make"], json!("plain"));
    assert_eq!(created.body["job"]["picture"], json!(picture));
    let ended = until_ended(&app, &id, &key).await;
    assert_eq!(ended["status"], json!("succeeded"), "{ended}");
    assert_eq!(
        ended["result"]["psd"],
        json!(format!("/rig-api/v1/jobs/{id}/result/psd"))
    );
    // The result, from the tenant's own archive, after this process let it go.
    live::JOBS.lock().unwrap().remove(&id);
    let psd = get(&app, &format!("/rig-api/v1/jobs/{id}/result/psd"), &key).await;
    assert_eq!(psd.status, StatusCode::OK);
    assert_eq!(psd.bytes, b"8BPS tenant");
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
    *crate::GLOBAL_DYNAMIC_CONFIG.write().await = saved;
    let listed = get(&app, "/rig-api/v1/jobs", &key).await;
    assert_eq!(listed.body["jobs"][0]["id"], json!(id));
    let _ = std::fs::remove_dir_all(tenant_storage(&tenant_id).root());
    schema.drop().await;
}

#[tokio::test]
async fn no_route_reaches_another_tenants_or_the_sites_jobs_pictures_or_media() {
    let _turn = super::super::super::DYNAMIC_CONFIG_TURN.lock().await;
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_apart").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (first, first_key) = tenant(&db, tenants::Overrides::default()).await;
    let (second, second_key) = tenant(&db, tenants::Overrides::default()).await;
    let saved = configured("http://127.0.0.1:9").await;
    let whole = portrait();
    let picture = supply(&app, &first_key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&tenant_storage(&first), &whole, b"8BPS first").await;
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
    *crate::GLOBAL_DYNAMIC_CONFIG.write().await = saved;
    for id in [&first, &second] {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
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
    let _turn = super::super::super::DYNAMIC_CONFIG_TURN.lock().await;
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_quota").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let none_left = tenants::Overrides {
        jobs_per_period: Some(0),
        ..tenants::Overrides::default()
    };
    let (quota_tenant, quota_key) = tenant(&db, none_left).await;
    let (pool_tenant, pool_key) = tenant(&db, tenants::Overrides::default()).await;
    let saved = configured("http://127.0.0.1:9").await;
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
    // No place for tenants at all: refused before any count is made.
    db.execute_unprepared(
        "INSERT INTO configurations (key, value) VALUES ('rig_api_jobs_at_once', '0') \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .await
    .unwrap();
    let asked = json!({ "picture": picture(pool_key.clone()).await, "make": "plain" });
    let busy = post_json(&app, "/rig-api/v1/jobs", &pool_key, None, asked).await;
    *crate::GLOBAL_DYNAMIC_CONFIG.write().await = saved;
    assert_eq!(busy.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(busy.body["code"], json!("rig_api_jobs_busy"));
    assert_eq!(counted(&db).await, 0, "a refused job is counted nowhere");
    for id in [&quota_tenant, &pool_tenant, &limited_tenant] {
        let _ = std::fs::remove_dir_all(tenant_storage(id).root());
    }
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_running_job_is_cancelled_where_it_stands() {
    let _turn = super::super::super::DYNAMIC_CONFIG_TURN.lock().await;
    let _slot = JOB_TESTS.lock().await;
    let Some(schema) = schema("rig_api_jobs_cancel").await else {
        return;
    };
    let db = schema.db.clone();
    let app = app(&db);
    let (tenant_id, key) = tenant(&db, tenants::Overrides::default()).await;
    // An image provider that takes the drawing's request and never answers.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider = format!("http://{}", listener.local_addr().unwrap());
    let held = tokio::spawn(async move {
        let mut open = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            open.push(socket);
        }
    });
    let saved = configured(&provider).await;
    let whole = portrait();
    let picture = supply(&app, &key, whole.clone()).await.body["picture"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    front_cached(&tenant_storage(&tenant_id), &whole, b"8BPS front").await;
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
    *crate::GLOBAL_DYNAMIC_CONFIG.write().await = saved;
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
    schema.drop().await;
}
