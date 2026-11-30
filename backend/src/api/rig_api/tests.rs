//! The rig API and its management over HTTP, against a database: a key
//! issued by the admin endpoints calls `GET /rig-api/v1/me` through the
//! site's router; refused keys, a disabled tenant and a tenant over its
//! rate get their codes; keys and sessions do not cross; the job quota's
//! refusals answer 429.

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum::middleware::Next;
use chrono::TimeDelta;
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::middleware::auth::mint_session_claims;
use crate::services::rig_api::admission::Refusal;
use crate::state::AppState;

async fn schema(prefix: &str) -> Option<crate::db::IsolatedSchema> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = crate::db::IsolatedSchema::migrated(&url, prefix).await;
    schema
        .db
        .execute_unprepared(
            "INSERT INTO users (id, username, is_admin) VALUES \
             (1, 'admin', TRUE), (7, 'developer', FALSE)",
        )
        .await
        .unwrap();
    Some(schema)
}

fn state(db: &sea_orm::DatabaseConnection) -> AppState {
    AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        crate::config::DynamicConfig::default(),
    )
}

/// The site's whole router, as requests reach it.
fn site(db: &sea_orm::DatabaseConnection) -> Router {
    crate::router::test_api_router(state(db))
}

/// The admin handlers with the session of user `user_id` already
/// authenticated, as `admin_middleware` leaves it; each handler's
/// `AdminClaims` still checks the account is an admin now.
fn admin_as(db: &sea_orm::DatabaseConnection, user_id: i32) -> Router {
    use super::admin;
    use axum::routing::{delete, get, post, put};
    let claims = mint_session_claims(user_id, "someone", true, false, 0);
    Router::new()
        .route(
            "/api/admin/rig-api/tenants",
            get(admin::list_tenants).post(admin::create_tenant),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}",
            get(admin::get_tenant)
                .patch(admin::update_tenant)
                .delete(admin::delete_tenant),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/limits",
            put(admin::set_limits),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/keys",
            post(admin::issue_key),
        )
        .route(
            "/api/admin/rig-api/tenants/{id}/keys/{key_id}",
            delete(admin::revoke_key),
        )
        .route(
            "/api/admin/rig-api/defaults",
            get(admin::get_defaults).put(admin::set_defaults),
        )
        .layer(axum::middleware::from_fn(
            move |mut req: Request<Body>, next: Next| {
                let claims = claims.clone();
                async move {
                    req.extensions_mut().insert(claims);
                    next.run(req).await
                }
            },
        ))
        .with_state(state(db))
}

struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Value,
}

async fn call(
    app: &Router,
    method: Method,
    uri: &str,
    bearer: Option<&str>,
    body: Value,
) -> Answer {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = if body.is_null() {
        request.body(Body::empty())
    } else {
        request
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
    }
    .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    Answer {
        status,
        headers,
        body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

async fn get_me(app: &Router, key: Option<&str>) -> Answer {
    call(app, Method::GET, "/rig-api/v1/me", key, Value::Null).await
}

/// A tenant of user 7's, made through the admin endpoint, and a key of it.
async fn tenant_with_key(admin: &Router, limits: Value) -> (String, String, String) {
    let created = call(
        admin,
        Method::POST,
        "/api/admin/rig-api/tenants",
        None,
        json!({ "ownerUserId": 7, "name": "Studio", "limits": limits }),
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    let tenant = created.body["tenant"]["id"].as_str().unwrap().to_owned();
    let issued = call(
        admin,
        Method::POST,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys"),
        None,
        json!({ "name": "ci" }),
    )
    .await;
    assert_eq!(issued.status, StatusCode::CREATED, "{}", issued.body);
    assert_eq!(issued.headers[header::CACHE_CONTROL], "no-store");
    let key_id = issued.body["key"]["id"].as_str().unwrap().to_owned();
    let secret = issued.body["secret"].as_str().unwrap().to_owned();
    (tenant, key_id, secret)
}

#[tokio::test]
async fn a_key_issued_by_the_admin_calls_me_and_stops_when_revoked() {
    let Some(schema) = schema("rig_api_http_me").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let site = site(&schema.db);
    let (tenant, key_id, secret) = tenant_with_key(&admin, json!({ "concurrentJobs": 4 })).await;

    let me = get_me(&site, Some(&secret)).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    assert_eq!(me.body["tenant"]["id"], json!(tenant));
    assert_eq!(me.body["key"]["id"], json!(key_id));
    assert_eq!(me.body["limits"]["concurrentJobs"], json!(4));
    let defaults = crate::config::DynamicConfig::default();
    assert_eq!(
        me.body["limits"]["requestsPerMinute"],
        json!(defaults.rig_api_requests_per_minute)
    );
    assert_eq!(me.body["usage"]["requestsThisMinute"], json!(1));
    assert_eq!(me.body["usage"]["concurrentJobs"], json!(0));
    assert_eq!(
        me.headers["x-ratelimit-remaining"],
        (defaults.rig_api_requests_per_minute - 1).to_string()
    );

    // The tenant as the admin reads it: its key by prefix, never the secret.
    let detail = call(
        &admin,
        Method::GET,
        &format!("/api/admin/rig-api/tenants/{tenant}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(detail.status, StatusCode::OK);
    assert!(!detail.body.to_string().contains(&secret[20..]));
    assert_eq!(detail.body["keys"][0]["id"], json!(key_id));
    assert!(detail.body["keys"][0]["lastUsedAt"].is_string());
    assert_eq!(detail.body["usage"]["requestsThisMinute"], json!(1));

    let revoked = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys/{key_id}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(revoked.status, StatusCode::OK);
    assert_eq!(revoked.body["key"]["live"], json!(false));
    let refused = get_me(&site, Some(&secret)).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.body["code"], "rig_api_key_revoked");
    schema.drop().await;
}

#[tokio::test]
async fn refused_keys_and_a_disabled_tenant_get_their_codes() {
    let Some(schema) = schema("rig_api_http_refused").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let site = site(&schema.db);
    let (tenant, _, secret) = tenant_with_key(&admin, json!({})).await;

    let missing = get_me(&site, None).await;
    assert_eq!(missing.status, StatusCode::UNAUTHORIZED);
    assert_eq!(missing.body["code"], "rig_api_key_required");
    assert!(
        missing.headers[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap()
            .starts_with("Bearer")
    );

    for malformed in ["mrk_nope", "not a key at all"] {
        let answer = get_me(&site, Some(malformed)).await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{malformed}");
        assert_eq!(answer.body["code"], "rig_api_key_malformed", "{malformed}");
    }
    let basic = site
        .clone()
        .oneshot(
            Request::builder()
                .uri("/rig-api/v1/me")
                .header(header::AUTHORIZATION, format!("Basic {secret}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(basic.status(), StatusCode::UNAUTHORIZED);

    let mut forged = secret.clone();
    let last = forged.pop().unwrap();
    forged.push(if last == 'z' { 'y' } else { 'z' });
    let unknown = get_me(&site, Some(&forged)).await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown.body["code"], "rig_api_key_invalid");

    // An expiry in the past cannot be issued; a key's expiry passing is refused.
    let past = call(
        &admin,
        Method::POST,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys"),
        None,
        json!({ "expiresAt": crate::clock::now() - TimeDelta::minutes(1) }),
    )
    .await;
    assert_eq!(past.status, StatusCode::BAD_REQUEST);
    assert_eq!(past.body["code"], "rig_api_invalid_key_expiry");
    let expiring = call(
        &admin,
        Method::POST,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys"),
        None,
        json!({ "expiresAt": crate::clock::now() + TimeDelta::hours(1) }),
    )
    .await;
    let expiring_secret = expiring.body["secret"].as_str().unwrap().to_owned();
    assert_eq!(
        get_me(&site, Some(&expiring_secret)).await.status,
        StatusCode::OK
    );
    schema
        .db
        .execute_unprepared(&format!(
            "UPDATE rig_api_keys SET expires_at = NOW() - INTERVAL '1 second' WHERE id = '{}'",
            expiring.body["key"]["id"].as_str().unwrap()
        ))
        .await
        .unwrap();
    let expired = get_me(&site, Some(&expiring_secret)).await;
    assert_eq!(expired.status, StatusCode::UNAUTHORIZED);
    assert_eq!(expired.body["code"], "rig_api_key_expired");

    let disabled = call(
        &admin,
        Method::PATCH,
        &format!("/api/admin/rig-api/tenants/{tenant}"),
        None,
        json!({ "disabled": true }),
    )
    .await;
    assert_eq!(disabled.body["tenant"]["disabled"], json!(true));
    let refused = get_me(&site, Some(&secret)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["code"], "rig_api_tenant_disabled");
    schema.drop().await;
}

#[tokio::test]
async fn a_tenant_over_its_requests_per_minute_gets_429_with_retry_after() {
    let Some(schema) = schema("rig_api_http_rate").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let site = site(&schema.db);
    let (_, _, secret) = tenant_with_key(&admin, json!({ "requestsPerMinute": 2 })).await;
    let mut statuses = Vec::new();
    let mut limited = None;
    // Three calls in a row may straddle a minute; six cannot all fit in two.
    for _ in 0..6 {
        let answer = get_me(&site, Some(&secret)).await;
        statuses.push(answer.status);
        if answer.status == StatusCode::TOO_MANY_REQUESTS && limited.is_none() {
            limited = Some(answer);
        }
    }
    let limited = limited.unwrap_or_else(|| panic!("never limited: {statuses:?}"));
    assert_eq!(limited.body["code"], "rig_api_rate_limited");
    assert_eq!(limited.body["details"]["limit"], json!(2));
    let retry_after: u64 = limited.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&retry_after), "{retry_after}");
    assert_eq!(limited.headers["x-ratelimit-remaining"], "0");
    schema.drop().await;
}

#[tokio::test]
async fn keys_and_site_sessions_do_not_cross() {
    let Some(schema) = schema("rig_api_http_cross").await else {
        return;
    };
    // Its own signing key, for its requests only: the process's `JWT_SECRET`
    // is left as it was.
    crate::middleware::auth::with_test_session_secret(
        "rig-api-cross-test-signing-key-0123456789",
        async move {
            let admin = admin_as(&schema.db, 1);
            let site = site(&schema.db);
            let (_, _, secret) = tenant_with_key(&admin, json!({})).await;

            // A key is no session: the site's admin routes refuse it.
            let as_session = call(
                &site,
                Method::GET,
                "/api/admin/rig-api/tenants",
                Some(&secret),
                Value::Null,
            )
            .await;
            assert_eq!(as_session.status, StatusCode::UNAUTHORIZED);
            // Without credentials the admin routes are closed too.
            let anonymous = call(
                &site,
                Method::GET,
                "/api/admin/rig-api/tenants",
                None,
                Value::Null,
            )
            .await;
            assert_eq!(anonymous.status, StatusCode::UNAUTHORIZED);

            // A session is no key: the rig API refuses an admin's session token.
            let session = crate::middleware::auth::encode_session_token(&mint_session_claims(
                1, "admin", true, false, 0,
            ))
            .unwrap();
            let refused = get_me(&site, Some(&session)).await;
            assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
            assert_eq!(refused.body["code"], "rig_api_key_malformed");
            schema.drop().await;
        },
    )
    .await;
}

#[tokio::test]
async fn only_a_current_admin_manages_and_limits_are_checked() {
    let Some(schema) = schema("rig_api_http_admin").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    // A session claiming admin for an account that is not one now.
    let demoted = admin_as(&schema.db, 7);
    let refused = call(
        &demoted,
        Method::GET,
        "/api/admin/rig-api/tenants",
        None,
        Value::Null,
    )
    .await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    let no_owner = call(
        &admin,
        Method::POST,
        "/api/admin/rig-api/tenants",
        None,
        json!({ "ownerUserId": 404, "name": "Ghost" }),
    )
    .await;
    assert_eq!(no_owner.status, StatusCode::BAD_REQUEST);
    assert_eq!(no_owner.body["code"], "rig_api_owner_missing");
    let no_name = call(
        &admin,
        Method::POST,
        "/api/admin/rig-api/tenants",
        None,
        json!({ "ownerUserId": 7, "name": "" }),
    )
    .await;
    assert_eq!(no_name.body["code"], "rig_api_invalid_tenant_name");

    let (tenant, _, _) = tenant_with_key(&admin, json!({})).await;
    let too_many = call(
        &admin,
        Method::PUT,
        &format!("/api/admin/rig-api/tenants/{tenant}/limits"),
        None,
        json!({ "requestsPerMinute": -5 }),
    )
    .await;
    assert_eq!(too_many.status, StatusCode::BAD_REQUEST);
    assert_eq!(too_many.body["code"], "rig_api_invalid_limit");

    // Defaults set by the admin are what a tenant without its own gets.
    let set = call(
        &admin,
        Method::PUT,
        "/api/admin/rig-api/defaults",
        None,
        json!({ "concurrentJobs": 6, "jobPeriod": "day" }),
    )
    .await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
    assert_eq!(set.body["defaults"]["concurrentJobs"], json!(6));
    let own = call(
        &admin,
        Method::PUT,
        &format!("/api/admin/rig-api/tenants/{tenant}/limits"),
        None,
        json!({ "jobsPerPeriod": 3 }),
    )
    .await;
    assert_eq!(own.status, StatusCode::OK, "{}", own.body);
    assert_eq!(own.body["tenant"]["limits"]["concurrentJobs"], json!(6));
    assert_eq!(own.body["tenant"]["limits"]["jobPeriod"], json!("day"));
    assert_eq!(own.body["tenant"]["limits"]["jobsPerPeriod"], json!(3));
    assert_eq!(
        own.body["tenant"]["ownLimits"]["concurrentJobs"],
        Value::Null
    );

    let listed = call(
        &admin,
        Method::GET,
        "/api/admin/rig-api/tenants",
        None,
        Value::Null,
    )
    .await;
    assert_eq!(listed.body["tenants"].as_array().unwrap().len(), 1);
    let unknown = call(
        &admin,
        Method::GET,
        "/api/admin/rig-api/tenants/ten_missing",
        None,
        Value::Null,
    )
    .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    schema.drop().await;
}

#[tokio::test]
async fn the_queues_bound_is_told_as_set_and_in_effect_and_goes_back_to_its_default() {
    let Some(schema) = schema("rig_api_http_queued_max").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let defaults = |body: Value| {
        let admin = admin.clone();
        async move {
            let method = if body.is_null() {
                Method::GET
            } else {
                Method::PUT
            };
            let answer = call(&admin, method, "/api/admin/rig-api/defaults", None, body).await;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
            (
                answer.body["tenantsJobsAtOnce"].clone(),
                answer.body["tenantsJobsQueuedMax"].clone(),
                answer.body["tenantsJobsQueuedMaxInEffect"].clone(),
            )
        }
    };
    // Not set, with no pool yet: null, and none in effect.
    assert_eq!(
        defaults(Value::Null).await,
        (json!(0), Value::Null, json!(0))
    );
    // What was read, written back with the pool opened, pins nothing: the
    // bound follows the pool.
    assert_eq!(
        defaults(json!({ "tenantsJobsAtOnce": 2, "tenantsJobsQueuedMax": null })).await,
        (json!(2), Value::Null, json!(8))
    );
    // Set, it is told as set, none too; left out, it stays.
    assert_eq!(
        defaults(json!({ "tenantsJobsQueuedMax": 3 })).await,
        (json!(2), json!(3), json!(3))
    );
    assert_eq!(
        defaults(json!({ "tenantsJobsQueuedMax": 0, "tenantsJobsAtOnce": 4 })).await,
        (json!(4), json!(0), json!(0))
    );
    assert_eq!(
        defaults(json!({ "concurrentJobs": 6 })).await,
        (json!(4), json!(0), json!(0))
    );
    // Null puts it back to its default.
    assert_eq!(
        defaults(json!({ "tenantsJobsQueuedMax": null })).await,
        (json!(4), Value::Null, json!(16))
    );
    // The number it is kept as while not set is no caller's to give.
    let refused = call(
        &admin,
        Method::PUT,
        "/api/admin/rig-api/defaults",
        None,
        json!({ "tenantsJobsQueuedMax": -1 }),
    )
    .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.body);
    assert_eq!(refused.body["code"], "rig_api_invalid_limit");
    assert_eq!(
        crate::config::DynamicConfig::default().rig_api_jobs_queued_max,
        crate::services::rig_api::quota::QUEUED_MAX_UNSET
    );
    schema.drop().await;
}

#[tokio::test]
async fn a_job_over_a_quota_is_answered_429_with_its_code() {
    async fn read(
        response: axum::response::Response,
    ) -> (StatusCode, axum::http::HeaderMap, Value) {
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
            .await
            .unwrap();
        (status, headers, serde_json::from_slice(&bytes).unwrap())
    }
    let (status, headers, body) = read(super::job_refused(&Refusal::Concurrency {
        limit: 2,
        running: 2,
    }))
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "rig_api_concurrency_limited");
    assert!(headers.get(header::RETRY_AFTER).is_none());

    let resets_at = crate::clock::now() + TimeDelta::hours(2);
    let (status, headers, body) = read(super::job_refused(&Refusal::Period {
        limit: 10,
        used: 10,
        resets_at: Some(resets_at),
        retry_after_secs: Some(7200),
    }))
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "rig_api_job_quota_exhausted");
    assert_eq!(headers[header::RETRY_AFTER], "7200");

    // A limit of none: nothing to wait for, so no Retry-After.
    let (status, headers, body) = read(super::job_refused(&Refusal::Period {
        limit: 0,
        used: 0,
        resets_at: None,
        retry_after_secs: None,
    }))
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "rig_api_job_quota_exhausted");
    assert!(headers.get(header::RETRY_AFTER).is_none());
}

#[tokio::test]
async fn a_tenant_with_no_requests_allowed_gets_429_without_retry_after() {
    let Some(schema) = schema("rig_api_http_zero").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let site = site(&schema.db);
    let (_, _, secret) = tenant_with_key(&admin, json!({ "requestsPerMinute": 0 })).await;
    let refused = get_me(&site, Some(&secret)).await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.body["code"], "rig_api_rate_limited");
    assert!(refused.headers.get(header::RETRY_AFTER).is_none());
    schema.drop().await;
}

/// The site's router with the site's per-address limiter in front, as
/// `start_unified_server` layers it, and requests from `ip`.
fn limited_site(db: &sea_orm::DatabaseConnection) -> Router {
    site(db).layer(axum::middleware::from_fn(
        crate::middleware::rate_limit::rate_limit_middleware,
    ))
}

async fn get_me_from(app: &Router, ip: [u8; 4], key: Option<&str>) -> StatusCode {
    call_from(app, "/rig-api/v1/me", ip, key).await.0
}

async fn call_from(app: &Router, uri: &str, ip: [u8; 4], key: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::builder().uri(uri);
    if let Some(key) = key {
        request = request.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let mut request = request.body(Body::empty()).unwrap();
    request
        .extensions_mut()
        .insert(axum::extract::ConnectInfo(std::net::SocketAddr::from((
            ip, 40000,
        ))));
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 16)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn a_good_key_is_held_to_its_tenant_not_to_the_per_address_buckets() {
    let Some(schema) = schema("rig_api_http_ip_ok").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let app = limited_site(&schema.db);
    let (_, _, secret) = tenant_with_key(&admin, json!({ "requestsPerMinute": 100000 })).await;
    // More than the site's 200 a minute per address and path.
    for n in 0..260 {
        let status = get_me_from(&app, [198, 51, 100, 7], Some(&secret)).await;
        assert_eq!(status, StatusCode::OK, "request {n}");
    }
    schema.drop().await;
}

#[tokio::test]
async fn an_address_refused_too_often_is_held_off_but_its_good_keys_are_not() {
    let Some(schema) = schema("rig_api_http_ip_refused").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let app = limited_site(&schema.db);
    let (tenant, key_id, secret) =
        tenant_with_key(&admin, json!({ "requestsPerMinute": 100000 })).await;
    let shared = [203, 0, 113, 9];
    let forged = format!("mrk_{}_{}", "G".repeat(12), "h".repeat(43));
    // Refusals of every kind count: a forged key, no key, a path the rig API
    // does not have.
    for n in 0..60 {
        let (status, _) = match n % 3 {
            0 => call_from(&app, "/rig-api/v1/me", shared, Some(&forged)).await,
            1 => call_from(&app, "/rig-api/v1/me", shared, None).await,
            _ => call_from(&app, "/rig-api/v1/nothing-here", shared, Some(&secret)).await,
        };
        assert!(
            matches!(status, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND),
            "request {n}: {status}"
        );
    }
    // Now what would be refused is held off, with a code: a forged key of
    // the right shape (after its lookup), no key and garbage (before any),
    // and an unknown path.
    for (uri, key) in [
        ("/rig-api/v1/me", Some(forged.as_str())),
        ("/rig-api/v1/me", None),
        ("/rig-api/v1/me", Some("garbage")),
        ("/rig-api/v1/nothing-here", Some(secret.as_str())),
    ] {
        let (status, body) = call_from(&app, uri, shared, key).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{uri} {key:?}");
        assert_eq!(body["code"], "rig_api_ip_rate_limited", "{uri} {key:?}");
    }
    // A good key from the same address is not held off.
    for _ in 0..3 {
        assert_eq!(
            get_me_from(&app, shared, Some(&secret)).await,
            StatusCode::OK
        );
    }
    // The tenant's own worker with a revoked key is refused, held off, and
    // the tenant's other key still works.
    let issued = call(
        &admin,
        Method::POST,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys"),
        None,
        json!({ "name": "second" }),
    )
    .await;
    let other_key = issued.body["secret"].as_str().unwrap().to_owned();
    call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys/{key_id}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(
        get_me_from(&app, shared, Some(&secret)).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        get_me_from(&app, shared, Some(&other_key)).await,
        StatusCode::OK
    );
    schema.drop().await;
}

/// The rig API's routes with one more that answers a good key with its own
/// 401, 403 and 404, behind the key gate and the per-address limiter, as a
/// job route refusing a tenant's request for a job not its own does.
fn site_with_handler_refusals(db: &sea_orm::DatabaseConnection) -> Router {
    use axum::routing::get;
    let state = state(db);
    let answers = Router::<AppState>::new()
        .route("/me", get(super::me))
        .route(
            "/refuses/{status}",
            get(
                |axum::extract::Path(status): axum::extract::Path<u16>| async move {
                    (
                        StatusCode::from_u16(status).unwrap(),
                        axum::Json(json!({ "code": "handler_refused" })),
                    )
                },
            ),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::middleware::rig_api_key::rig_api_key_auth,
        ));
    Router::<AppState>::new()
        .nest(super::PREFIX, answers)
        .route(
            &format!("{}/{{*rest}}", super::PATH_SPACE),
            axum::routing::any(super::not_found),
        )
        .with_state(state)
        .layer(axum::middleware::from_fn(
            crate::middleware::rate_limit::rate_limit_middleware,
        ))
}

#[tokio::test]
async fn a_handlers_own_refusals_to_a_good_key_are_not_counted_against_its_address() {
    let Some(schema) = schema("rig_api_http_ip_handler").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let app = site_with_handler_refusals(&schema.db);
    let (_, _, secret) = tenant_with_key(&admin, json!({ "requestsPerMinute": 100000 })).await;
    let shared = [192, 0, 2, 44];
    // More of the handler's own refusals than the address may have of the gate's.
    for n in 0..90 {
        let status = [401, 403, 404][n % 3];
        let (answered, body) = call_from(
            &app,
            &format!("/rig-api/v1/refuses/{status}"),
            shared,
            Some(&secret),
        )
        .await;
        assert_eq!(answered.as_u16(), status, "request {n}");
        assert_eq!(body["code"], "handler_refused", "request {n}");
    }
    // The address is not held off: the gate's refusal is still its own.
    let forged = format!("mrk_{}_{}", "G".repeat(12), "h".repeat(43));
    let (status, body) = call_from(&app, "/rig-api/v1/me", shared, Some(&forged)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_ne!(body["code"], "rig_api_ip_rate_limited");
    schema.drop().await;
}

/// Waits, if need be, until the database's clock is early in a minute, so
/// that what a test does next stays within one minute.
async fn early_in_a_minute(db: &sea_orm::DatabaseConnection) {
    let second: f64 = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT EXTRACT(SECOND FROM now())::FLOAT8 AS s",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "s")
        .unwrap();
    if second > 40.0 {
        tokio::time::sleep(std::time::Duration::from_secs_f64(61.0 - second)).await;
    }
}

fn lookups() -> usize {
    crate::services::rig_api::keys::LOOKUPS.with(std::cell::Cell::get)
}

#[tokio::test]
async fn a_key_over_its_tenants_minute_is_answered_without_a_lookup_until_it_ends() {
    let Some(schema) = schema("rig_api_http_over").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let site = site(&schema.db);
    let (tenant, key_id, secret) = tenant_with_key(&admin, json!({ "requestsPerMinute": 1 })).await;
    // Everything below happens within one minute of the database's clock.
    early_in_a_minute(&schema.db).await;
    assert_eq!(get_me(&site, Some(&secret)).await.status, StatusCode::OK);
    let limited = get_me(&site, Some(&secret)).await;
    assert_eq!(limited.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited.body["code"], "rig_api_rate_limited");
    // Revoked now, it would be 401 from the database; while its minute lasts
    // it is answered 429 from what this process remembers, with no lookup.
    call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys/{key_id}"),
        None,
        Value::Null,
    )
    .await;
    let before = lookups();
    for _ in 0..5 {
        let again = get_me(&site, Some(&secret)).await;
        assert_eq!(again.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(again.body["code"], "rig_api_rate_limited");
        assert!(again.headers.get(header::RETRY_AFTER).is_some());
    }
    assert_eq!(lookups(), before);
    schema.drop().await;
}

#[tokio::test]
async fn a_flood_of_forged_keys_from_one_address_costs_at_most_its_lookup_budget() {
    let Some(schema) = schema("rig_api_http_flood").await else {
        return;
    };
    let admin = admin_as(&schema.db, 1);
    let app = limited_site(&schema.db);
    let (tenant, _, known) = tenant_with_key(&admin, json!({ "requestsPerMinute": 100000 })).await;
    let issued = call(
        &admin,
        Method::POST,
        &format!("/api/admin/rig-api/tenants/{tenant}/keys"),
        None,
        json!({ "name": "first seen behind the flood" }),
    )
    .await;
    let fresh = issued.body["secret"].as_str().unwrap().to_owned();
    let flooded = [192, 0, 2, 77];
    // The known key was let in before the flood began.
    assert_eq!(
        get_me_from(&app, flooded, Some(&known)).await,
        StatusCode::OK
    );
    // The address fills its refusals, without a key: no lookup.
    for _ in 0..60 {
        assert_eq!(
            get_me_from(&app, flooded, None).await,
            StatusCode::UNAUTHORIZED
        );
    }
    // A key never seen here, first from the flooded address, within the
    // budget: looked up, and let in.
    let before = lookups();
    assert_eq!(
        get_me_from(&app, flooded, Some(&fresh)).await,
        StatusCode::OK
    );
    assert_eq!(lookups(), before + 1);
    // Now 300 forged keys of the right shape, each different, with the good
    // keys asking between them.
    let before = lookups();
    let mut good_asks = 0;
    for n in 0..300 {
        let forged = format!("mrk_{:012}_{}", n, "f".repeat(43));
        assert_eq!(
            get_me_from(&app, flooded, Some(&forged)).await,
            StatusCode::TOO_MANY_REQUESTS,
            "forged {n}"
        );
        if n % 10 == 0 {
            for key in [&known, &fresh] {
                assert_eq!(
                    get_me_from(&app, flooded, Some(key)).await,
                    StatusCode::OK,
                    "good key during the flood, at {n}"
                );
                good_asks += 1;
            }
        }
    }
    // The gate looks up each good request, and at most the budget's worth of
    // forged ones (one was spent on the fresh key above).
    let forged_lookups = lookups() - before - good_asks;
    assert!(
        forged_lookups <= 59,
        "{forged_lookups} lookups of forged keys"
    );
    assert!(forged_lookups >= 1, "the budget was not used at all");
    // What this process remembers stays within its bounds.
    let (good, over) = crate::middleware::rig_api_key::remembered_sizes();
    assert!(good <= 10_000 && over <= 10_000, "{good} {over}");
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_spend_and_its_jobs_given_back_are_in_its_usage_for_it_and_the_admin() {
    let Some(schema) = schema("rig_api_http_spend").await else {
        return;
    };
    let db = &schema.db;
    let admin = admin_as(db, 1);
    let site = site(db);
    let (tenant, _, secret) = tenant_with_key(&admin, json!({})).await;
    let other = crate::services::rig_api::tenants::create(
        db,
        7,
        "Elsewhere",
        crate::services::rig_api::tenants::Overrides::default(),
        crate::clock::now(),
    )
    .await
    .unwrap()
    .id;
    let call_for = |tenant: &str, task: &'static str, cost: Option<i64>, status: &'static str| {
        let estimated = status == "unsettled";
        let db = db.clone();
        let tenant = tenant.to_owned();
        async move {
            crate::services::ai_cost_ledger::record_ai_cost_for(
                &db,
                Some(&tenant),
                crate::services::ai_cost_ledger::AiCostLedgerEntry {
                    subject_id: 7,
                    owner_id: 7,
                    tapp_id: None,
                    task_id: task,
                    source: "merope",
                    operation: "turn-reference",
                    provider: "openai",
                    model: "m",
                    input_tokens: 10,
                    output_tokens: 20,
                    tokens_estimated: estimated,
                    cost_micro_usd: cost,
                    status,
                    error_code: None,
                },
            )
            .await;
        }
    };
    call_for(&tenant, "rig-job:a", Some(400), "completed").await;
    call_for(&tenant, "rig-job:a", None, "failed").await;
    // Sent, and no answer came: an estimate, told apart.
    call_for(&tenant, "rig-job:a", None, "unsettled").await;
    call_for(&other, "rig-job:b", Some(9_000), "completed").await;
    // One job that ran and was given back for the platform's failure; two
    // that never started (it waited past its time; its first run could not
    // start), given back apart from the tenant's refunds.
    db.execute_unprepared(&format!(
        "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, ledger_task_id, \
         refunded_at, attempts, error_code) VALUES \
         ('a', 'plain', 'tenant:{tenant}', 'tenant:{tenant}', '{{}}', 'failed', 'rig-job:a', NOW(), 1, 'job_interrupted'), \
         ('n1', 'plain', 'tenant:{tenant}', 'tenant:{tenant}', '{{}}', 'failed', 'rig-job:n1', NOW(), 0, 'job_not_started'), \
         ('n2', 'plain', 'tenant:{tenant}', 'tenant:{tenant}', '{{}}', 'failed', 'rig-job:n2', NOW(), 1, 'job_not_started'), \
         ('n3', 'plain', 'tenant:{tenant}', 'tenant:{tenant}', '{{}}', 'cancelled', 'rig-job:n3', NOW(), 0, NULL)"
    ))
    .await
    .unwrap();
    let me = get_me(&site, Some(&secret)).await;
    assert_eq!(me.status, StatusCode::OK, "{}", me.body);
    let spend = json!({
        "calls": 3,
        "failedCalls": 1,
        "unsettledCalls": 1,
        "costMicroUsd": 400,
        "callsWithoutCost": 2,
        "callsWithEstimatedTokens": 1,
        "inputTokens": 30,
        "outputTokens": 60,
    });
    // What the platform paid is not the tenant's to see.
    assert!(
        me.body["usage"].get("spendThisPeriod").is_none(),
        "{}",
        me.body
    );
    assert!(!me.body.to_string().contains("costMicroUsd"));
    // Counted as the tenant's refunds a period are: only what ran.
    assert_eq!(me.body["usage"]["jobsRefundedThisPeriod"], json!(1));
    let detail = call(
        &admin,
        Method::GET,
        &format!("/api/admin/rig-api/tenants/{tenant}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(detail.body["usage"]["spendThisPeriod"], spend);
    assert_eq!(detail.body["usage"]["jobsRefundedThisPeriod"], json!(1));
    schema.drop().await;
}

#[tokio::test]
async fn a_tenant_removed_by_the_admin_takes_its_jobs_and_storage_with_it() {
    let Some(schema) = schema("rig_api_http_remove_tenant").await else {
        return;
    };
    let db = &schema.db;
    let admin = admin_as(db, 1);
    let (tenant, _, secret) = tenant_with_key(&admin, json!({})).await;
    db.execute_unprepared(&format!(
        "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, state, ledger_task_id) \
         VALUES ('gone-job', 'plain', 'tenant:{tenant}', 'tenant:{tenant}', '{{}}', 'succeeded', 'rig-job:gone-job')"
    ))
    .await
    .unwrap();
    let storage = crate::services::rig_jobs::Owner::Tenant {
        tenant_id: crate::services::rig_jobs::TenantId::parse(&tenant).unwrap(),
    }
    .storage();
    std::fs::create_dir_all(storage.root().join("rig-inputs")).unwrap();
    std::fs::write(storage.root().join("rig-inputs").join("a.png"), b"x").unwrap();
    let removed = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{tenant}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert!(!storage.root().exists(), "its storage went with it");
    let left = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT (SELECT COUNT(*) FROM rig_jobs)::BIGINT AS jobs, \
                    (SELECT COUNT(*) FROM rig_api_tenants)::BIGINT AS tenants, \
                    (SELECT COUNT(*) FROM rig_api_keys)::BIGINT AS keys",
        ))
        .await
        .unwrap()
        .unwrap();
    for column in ["jobs", "tenants", "keys"] {
        assert_eq!(left.try_get::<i64>("", column).unwrap(), 0, "{column}");
    }
    assert_eq!(
        get_me(&site(db), Some(&secret)).await.status,
        StatusCode::UNAUTHORIZED
    );
    let again = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{tenant}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_FOUND);
    schema.drop().await;
}

#[tokio::test]
async fn a_tenants_spend_outlives_the_account_that_kept_it() {
    let Some(schema) = schema("rig_api_spend_outlives").await else {
        return;
    };
    let db = &schema.db;
    let tenant = crate::services::rig_api::tenants::create(
        db,
        7,
        "Studio",
        crate::services::rig_api::tenants::Overrides::default(),
        crate::clock::now(),
    )
    .await
    .unwrap()
    .id;
    for (task, tenant_id) in [("of-tenant", Some(tenant.as_str())), ("of-account", None)] {
        crate::services::ai_cost_ledger::record_ai_cost_for(
            db,
            tenant_id,
            crate::services::ai_cost_ledger::AiCostLedgerEntry {
                subject_id: 7,
                owner_id: 7,
                tapp_id: None,
                task_id: task,
                source: "merope",
                operation: "turn-reference",
                provider: "openai",
                model: "m",
                input_tokens: 1,
                output_tokens: 1,
                tokens_estimated: false,
                cost_micro_usd: Some(10),
                status: "completed",
                error_code: None,
            },
        )
        .await;
    }
    db.execute_unprepared("DELETE FROM users WHERE id = 7")
        .await
        .unwrap();
    let rows = db
        .query_all_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT task_id, subject_id, owner_id, tenant_id FROM ai_cost_ledger ORDER BY task_id",
        ))
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "the account's own rows go with it");
    let row = &rows[0];
    assert_eq!(row.try_get::<String>("", "task_id").unwrap(), "of-tenant");
    assert_eq!(row.try_get::<i32>("", "subject_id").unwrap(), 0);
    assert_eq!(row.try_get::<i32>("", "owner_id").unwrap(), 0);
    assert_eq!(
        row.try_get::<Option<String>>("", "tenant_id").unwrap(),
        Some(tenant)
    );
    schema.drop().await;
}

/// A tenant's storage, as `Storage::tenant` has it.
fn storage_of(tenant: &str) -> crate::services::rig_jobs::Storage {
    crate::services::rig_jobs::Storage::tenant(
        &crate::services::rig_jobs::TenantId::parse(tenant).unwrap(),
    )
}

/// Files no tenant's removal may touch, planted: one in the data directory
/// beside the tenants root, one in the site's storage, one in a tenant's
/// own storage (of a tenant that stays). Each path, to check it is there.
fn planted(other: &str) -> Vec<std::path::PathBuf> {
    let data = crate::services::rig_jobs::test_data_root();
    let unique = uuid::Uuid::new_v4().simple().to_string();
    let files = vec![
        data.join(format!("rigshares-outside-{unique}"))
            .join("keep.txt"),
        crate::services::rig_jobs::Storage::site()
            .root()
            .join(format!("rigshares-site-{unique}.txt")),
        storage_of(other).root().join("rig-inputs").join("a.png"),
    ];
    for file in &files {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, b"keep").unwrap();
    }
    files
}

fn all_there(files: &[std::path::PathBuf], after: &str) {
    for file in files {
        assert!(file.exists(), "{} is gone after {after}", file.display());
    }
}

#[tokio::test]
async fn a_tenant_id_that_walks_out_of_the_tenants_root_removes_nothing() {
    let Some(schema) = schema("rig_api_remove_traversal").await else {
        return;
    };
    let db = &schema.db;
    let admin = admin_as(db, 1);
    let (other, _, _) = tenant_with_key(&admin, json!({})).await;
    let files = planted(&other);
    let outside_dir = files[0].parent().unwrap().to_string_lossy().into_owned();
    let absolute = format!(
        "%2F{}",
        outside_dir.trim_start_matches('/').replace('/', "%2F")
    );
    for id in [
        "..",
        "%2e%2e",
        "%2E%2E",
        "..%2Fmerope",
        "..%2F..",
        absolute.as_str(),
        "ten_x%2F..%2F..",
        "ten%00x",
    ] {
        let refused = call(
            &admin,
            Method::DELETE,
            &format!("/api/admin/rig-api/tenants/{id}"),
            None,
            Value::Null,
        )
        .await;
        assert_eq!(
            refused.status,
            StatusCode::BAD_REQUEST,
            "{id}: {}",
            refused.body
        );
        assert_eq!(refused.body["code"], "rig_api_tenant_id_invalid", "{id}");
        all_there(&files, id);
    }
    // No id at all is no tenant's route.
    let empty = call(
        &admin,
        Method::DELETE,
        "/api/admin/rig-api/tenants/",
        None,
        Value::Null,
    )
    .await;
    assert!(!empty.status.is_success(), "{}", empty.status);
    all_there(&files, "an empty id");
    // An id of a tenant id's shape with no row: nothing removed, its
    // directory (were there one) kept.
    let no_row = format!(
        "ten_norow{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let stray = storage_of(&no_row).root().join("keep.txt");
    std::fs::create_dir_all(stray.parent().unwrap()).unwrap();
    std::fs::write(&stray, b"keep").unwrap();
    let missing = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{no_row}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.body);
    assert!(stray.exists(), "no row was removed, so no storage is");
    all_there(&files, "an id with no row");
    let tenants = db
        .query_one_raw(sea_orm::Statement::from_string(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT COUNT(*)::BIGINT AS n FROM rig_api_tenants",
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tenants.try_get::<i64>("", "n").unwrap(), 1);
    std::fs::remove_dir_all(storage_of(&no_row).root()).unwrap();
    std::fs::remove_dir_all(files[0].parent().unwrap()).unwrap();
    std::fs::remove_file(&files[1]).unwrap();
    std::fs::remove_dir_all(storage_of(&other).root()).unwrap();
    schema.drop().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_symlink_in_the_tenants_root_is_never_followed_when_a_tenant_is_removed() {
    let Some(schema) = schema("rig_api_remove_symlink").await else {
        return;
    };
    let db = &schema.db;
    let admin = admin_as(db, 1);
    let (other, _, _) = tenant_with_key(&admin, json!({})).await;
    let files = planted(&other);
    let outside = files[0].parent().unwrap().to_path_buf();
    // A tenant whose directory in the tenants root is a symlink to outside it.
    let (linked, _, _) = tenant_with_key(&admin, json!({})).await;
    let link = storage_of(&linked).root().to_path_buf();
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&link);
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let removed = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{linked}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    all_there(&files, "a tenant whose directory is a symlink");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink(),
        "the symlink is refused, left as it is"
    );
    std::fs::remove_file(&link).unwrap();
    // A tenant with a symlink inside its own directory: its directory goes,
    // what the symlink points at stays.
    let (inner, _, _) = tenant_with_key(&admin, json!({})).await;
    let own = storage_of(&inner).root().to_path_buf();
    std::fs::create_dir_all(own.join("rig-inputs")).unwrap();
    std::os::unix::fs::symlink(&outside, own.join("rig-inputs").join("away")).unwrap();
    std::os::unix::fs::symlink(&files[1], own.join("turn-archive")).unwrap();
    let removed = call(
        &admin,
        Method::DELETE,
        &format!("/api/admin/rig-api/tenants/{inner}"),
        None,
        Value::Null,
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    assert!(
        !own.exists() && std::fs::symlink_metadata(&own).is_err(),
        "its own directory went"
    );
    all_there(&files, "a tenant with a symlink inside its directory");
    std::fs::remove_dir_all(&outside).unwrap();
    std::fs::remove_file(&files[1]).unwrap();
    std::fs::remove_dir_all(storage_of(&other).root()).unwrap();
    schema.drop().await;
}
