//! `rig_api_key_auth`: the gate in front of the rig API (`/rig-api/v1/*`).
//!
//! It takes only an API key (`Authorization: Bearer mrk_…`, see
//! [`services::rig_api::keys`](crate::services::rig_api::keys)) and never a
//! site session: a session JWT is not the shape of a key, and a key is not
//! a JWT, so neither side takes the other's credential. A request that
//! passes is counted against its tenant's per-minute limit; the tenant, its
//! limits and the key it came with go to the handler as [`ApiTenant`].
//!
//! Every refusal is an error body with a stable `code`: 401 for a missing,
//! malformed, unknown, revoked or expired key (with `WWW-Authenticate`), 403
//! for a disabled tenant, 429 `rig_api_rate_limited` with `Retry-After`
//! for a tenant over its requests per minute. Neither the key nor its hash
//! is logged or answered with.

use axum::{
    extract::{FromRequestParts, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, header, request::Parts},
    middleware::Next,
    response::Response,
};
use chrono::{DateTime, Utc};
use myriad_error::AppError;
use sea_orm::DatabaseConnection;

use crate::services::rig_api::keys::{self, Refused};
use crate::services::rig_api::quota::{self, Limits, RateCount};
use crate::services::rig_api::tenants::Tenant;

/// The tenant a rig API request comes from.
#[derive(Clone, Debug)]
pub struct ApiTenant {
    pub tenant: Tenant,
    /// The key it called with: its id and public prefix, never the key.
    pub key_id: String,
    pub key_prefix: String,
    pub key_expires_at: Option<DateTime<Utc>>,
    /// Its limits as they were when the request came in.
    pub limits: Limits,
}

/// Fails closed on a route the gate is not in front of.
impl<S: Send + Sync> FromRequestParts<S> for ApiTenant {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<ApiTenant>()
            .cloned()
            .ok_or_else(|| unauthorized(AppError::unauthorized("API key required")))
    }
}

const RATE_LIMIT_LIMIT: HeaderName = HeaderName::from_static("x-ratelimit-limit");
const RATE_LIMIT_REMAINING: HeaderName = HeaderName::from_static("x-ratelimit-remaining");
const RATE_LIMIT_RESET: HeaderName = HeaderName::from_static("x-ratelimit-reset");

fn with_headers(error: AppError, headers: Vec<(HeaderName, String)>) -> Response {
    let mut response = crate::error::app_error_response(error);
    for (name, value) in headers {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

fn unauthorized(error: AppError) -> Response {
    with_headers(
        error,
        vec![(
            header::WWW_AUTHENTICATE,
            "Bearer realm=\"rig-api\"".to_owned(),
        )],
    )
}

fn unavailable() -> Response {
    crate::error::app_error_response(
        AppError::service_unavailable("Database error")
            .with_message("The API key could not be checked; try again."),
    )
}

/// The answer to a request over its tenant's requests per minute.
/// A limit of none has no `Retry-After`: waiting does not help.
pub fn rate_limited(
    limit: i32,
    resets_at: Option<DateTime<Utc>>,
    retry_after_secs: Option<u64>,
) -> Response {
    let message = match retry_after_secs {
        Some(secs) => {
            format!("This tenant may make {limit} requests a minute; try again in {secs} seconds.")
        }
        None => "This tenant may make no requests.".to_owned(),
    };
    let mut headers = vec![
        (RATE_LIMIT_LIMIT, limit.to_string()),
        (RATE_LIMIT_REMAINING, "0".to_owned()),
    ];
    if let Some(secs) = retry_after_secs {
        headers.push((header::RETRY_AFTER, secs.to_string()));
        headers.push((RATE_LIMIT_RESET, secs.to_string()));
    }
    with_headers(
        AppError::too_many_requests("API rate limit exceeded")
            .with_message(message)
            .with_details(serde_json::json!({
                "limit": limit,
                "resetsAt": resets_at,
                "retryAfterSeconds": retry_after_secs,
            })),
        headers,
    )
}

/// Whether `headers` carry a key of the right shape: what the per-address
/// limit lets through to the gate once an address is held off, since only
/// the gate can tell a good key from a bad one. Anything else is refused
/// there without a lookup.
pub(crate) fn carries_well_formed_key(headers: &HeaderMap) -> bool {
    matches!(bearer(headers), Ok(Some(key)) if keys::prefix_of(key).is_some())
}

/// Keys whose tenant is over its requests for the minute, by the key's
/// hash, until the minute ends; with the limit and when it resets. While a
/// key is here its requests are answered 429 by this process with no
/// database work: a tenant's worker retrying in a loop costs nothing.
static OVER_LIMIT: std::sync::LazyLock<
    std::sync::Mutex<
        std::collections::HashMap<String, (std::time::Instant, i32, Option<DateTime<Utc>>)>,
    >,
> = std::sync::LazyLock::new(Default::default);

/// More than this many keys over their limit at once and the ones whose
/// minute ended are dropped.
const OVER_LIMIT_KEPT: usize = 10_000;

fn over_limit(digest: &str) -> Option<(u64, i32, Option<DateTime<Utc>>)> {
    let mut over = OVER_LIMIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (until, limit, resets_at) = *over.get(digest)?;
    let now = std::time::Instant::now();
    if until <= now {
        over.remove(digest);
        return None;
    }
    Some(((until - now).as_secs().max(1), limit, resets_at))
}

fn remember_over_limit(
    digest: String,
    retry_after_secs: Option<u64>,
    limit: i32,
    resets_at: Option<DateTime<Utc>>,
) {
    let until =
        std::time::Instant::now() + std::time::Duration::from_secs(retry_after_secs.unwrap_or(60));
    let mut over = OVER_LIMIT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if over.len() >= OVER_LIMIT_KEPT {
        let now = std::time::Instant::now();
        over.retain(|_, (until, ..)| *until > now);
    }
    over.insert(digest, (until, limit, resets_at));
}

/// The key in `Authorization: Bearer <key>`: `Ok(None)` without the header,
/// `Err` when the header is there but holds no bearer credential.
fn bearer(headers: &HeaderMap) -> Result<Option<&str>, ()> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let value = value.to_str().map_err(|_| ())?;
    let (scheme, credential) = value.split_once(' ').ok_or(())?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(());
    }
    let credential = credential.trim();
    if credential.is_empty() {
        return Err(());
    }
    Ok(Some(credential))
}

fn refused(refused: Refused) -> Response {
    match refused {
        Refused::Malformed => unauthorized(
            AppError::unauthorized("Malformed API key")
                .with_message("An API key is `mrk_`, 12 characters, `_` and 43 characters."),
        ),
        Refused::Unknown | Refused::HashKeyChanged => {
            unauthorized(AppError::unauthorized("Invalid API key"))
        }
        Refused::Revoked => unauthorized(AppError::unauthorized("API key revoked")),
        Refused::Expired => unauthorized(AppError::unauthorized("API key expired")),
        Refused::TenantDisabled => crate::error::app_error_response(
            AppError::forbidden("Tenant disabled")
                .with_message("This tenant is disabled; its keys are refused."),
        ),
        Refused::Db(error) => {
            tracing::error!(%error, "[rig-api] could not check an API key");
            unavailable()
        }
    }
}

pub async fn rig_api_key_auth(
    State(db): State<DatabaseConnection>,
    mut req: Request,
    next: Next,
) -> Response {
    let now = crate::clock::now();
    let presented = match bearer(req.headers()) {
        Ok(Some(key)) => key,
        Ok(None) => {
            return unauthorized(
                AppError::unauthorized("API key required")
                    .with_message("Send the key as `Authorization: Bearer <key>`."),
            );
        }
        Err(()) => return refused(Refused::Malformed),
    };
    if keys::prefix_of(presented).is_none() {
        return refused(Refused::Malformed);
    }
    let digest = keys::digest(presented);
    if let Some((retry_after_secs, limit, resets_at)) = over_limit(&digest) {
        let retry_after = resets_at.map(|_| retry_after_secs);
        return rate_limited(limit, resets_at, retry_after);
    }
    let found = match keys::authenticate(&db, presented, now).await {
        Ok(found) => found,
        Err(why) => return refused(why),
    };
    let limits = match quota::limits_for(&db, found.tenant.overrides).await {
        Ok(limits) => limits,
        Err(error) => {
            tracing::error!(%error, tenant = %found.tenant.id, "[rig-api] could not read limits");
            return unavailable();
        }
    };
    let counted = match quota::count_request(
        &db,
        &found.tenant.id,
        limits.requests_per_minute,
        quota::Clock::Database,
    )
    .await
    {
        Ok(counted) => counted,
        Err(error) => {
            tracing::error!(%error, tenant = %found.tenant.id, "[rig-api] could not count a request");
            return unavailable();
        }
    };
    let (used, reset_secs) = match counted {
        RateCount::Counted {
            used,
            retry_after_secs,
            ..
        } => (used, retry_after_secs),
        RateCount::Limited {
            limit,
            resets_at,
            retry_after_secs,
        } => {
            tracing::info!(tenant = %found.tenant.id, "[rig-api] a tenant is over its rate limit");
            remember_over_limit(digest, retry_after_secs, limit, resets_at);
            return rate_limited(limit, resets_at, retry_after_secs);
        }
    };
    if let Err(error) = keys::touch(&db, &found.key.id, now).await {
        tracing::warn!(%error, key = %found.key.id, "[rig-api] could not record a key as used");
    }
    req.extensions_mut().insert(ApiTenant {
        key_id: found.key.id,
        key_prefix: found.key.prefix,
        key_expires_at: found.key.expires_at,
        tenant: found.tenant,
        limits,
    });
    let mut response = next.run(req).await;
    for (name, value) in [
        (RATE_LIMIT_LIMIT, limits.requests_per_minute.to_string()),
        (
            RATE_LIMIT_REMAINING,
            (limits.requests_per_minute - used).max(0).to_string(),
        ),
        (RATE_LIMIT_RESET, reset_secs.to_string()),
    ] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(name, value);
        }
    }
    response
}
