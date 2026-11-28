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

/// Marks an answer as a refusal of the rig API's own gate (a key it does not
/// take, a tenant it does not let in) or of a path the rig API does not have:
/// the answers the per-address limit counts (`rate_limit::rig_api_limit`).
/// A handler's own 401, 403 or 404 to a good key carries none.
#[derive(Clone, Copy, Debug)]
pub struct GateRefusal;

/// `response` marked as a refusal of the gate's (`GateRefusal`).
pub fn gate_refusal(mut response: Response) -> Response {
    response.extensions_mut().insert(GateRefusal);
    response
}

fn unauthorized(error: AppError) -> Response {
    gate_refusal(with_headers(
        error,
        vec![(
            header::WWW_AUTHENTICATE,
            "Bearer realm=\"rig-api\"".to_owned(),
        )],
    ))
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

/// The key `headers` carry, if it is of the right shape.
fn well_formed_key(headers: &HeaderMap) -> Option<&str> {
    match bearer(headers) {
        Ok(Some(key)) if keys::prefix_of(key).is_some() => Some(key),
        _ => None,
    }
}

/// What the per-address limit makes of a request once its address is held
/// off: a key of the right shape that this process let in within
/// [`GOOD_KEY_TTL`] goes through; another key of the right shape is the
/// gate's to tell from a good one, within the address's lookup budget;
/// anything else is refused there without a lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HeldOffKey {
    RecentlyGood,
    NeedsLookup,
    NotAKey,
}

pub(crate) fn held_off_key(headers: &HeaderMap) -> HeldOffKey {
    match well_formed_key(headers) {
        Some(key) if recently_good(&keys::digest(key)) => HeldOffKey::RecentlyGood,
        Some(_) => HeldOffKey::NeedsLookup,
        None => HeldOffKey::NotAKey,
    }
}

/// Entries by a key's hash, each until an instant, at most `cap` of them:
/// a full map drops what has expired, then what expires soonest.
struct Expiring<V> {
    entries: std::collections::HashMap<String, (std::time::Instant, V)>,
    cap: usize,
}

impl<V: Copy> Expiring<V> {
    fn new(cap: usize) -> Self {
        Self {
            entries: std::collections::HashMap::new(),
            cap,
        }
    }

    fn get(&mut self, digest: &str) -> Option<(std::time::Instant, V)> {
        let (until, value) = *self.entries.get(digest)?;
        if until <= std::time::Instant::now() {
            self.entries.remove(digest);
            return None;
        }
        Some((until, value))
    }

    fn insert(&mut self, digest: String, until: std::time::Instant, value: V) {
        if !self.entries.contains_key(&digest) && self.entries.len() >= self.cap {
            let now = std::time::Instant::now();
            self.entries.retain(|_, (until, _)| *until > now);
            if self.entries.len() >= self.cap
                && let Some(soonest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, (until, _))| *until)
                    .map(|(digest, _)| digest.clone())
            {
                self.entries.remove(&soonest);
            }
        }
        self.entries.insert(digest, (until, value));
    }
}

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How long a key the gate let in stays known to this process as good.
const GOOD_KEY_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// At most this many keys are known as good at once.
const GOOD_KEYS_KEPT: usize = 10_000;

/// Keys the gate let in lately, by the key's hash: a held-off address's
/// requests with one of these go through without counting against its
/// lookup budget, so a tenant behind an address someone else floods keeps
/// working after its first request there. A key revoked meanwhile is still
/// refused by the gate; it only skips the budget.
static RECENT_GOOD: std::sync::LazyLock<std::sync::Mutex<Expiring<()>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Expiring::new(GOOD_KEYS_KEPT)));

fn recently_good(digest: &str) -> bool {
    lock(&RECENT_GOOD).get(digest).is_some()
}

fn remember_good(digest: String) {
    lock(&RECENT_GOOD).insert(digest, std::time::Instant::now() + GOOD_KEY_TTL, ());
}

/// Keys whose tenant is over its requests for the minute, by the key's
/// hash, until the minute ends; with the limit and when it resets. While a
/// key is here its requests are answered 429 by this process with no
/// database work: a tenant's worker retrying in a loop costs nothing.
static OVER_LIMIT: std::sync::LazyLock<std::sync::Mutex<Expiring<(i32, Option<DateTime<Utc>>)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Expiring::new(OVER_LIMIT_KEPT)));

/// At most this many keys are remembered as over their limit at once.
const OVER_LIMIT_KEPT: usize = 10_000;

fn over_limit(digest: &str) -> Option<(u64, i32, Option<DateTime<Utc>>)> {
    let (until, (limit, resets_at)) = lock(&OVER_LIMIT).get(digest)?;
    let left = until.saturating_duration_since(std::time::Instant::now());
    Some((left.as_secs().max(1), limit, resets_at))
}

fn remember_over_limit(
    digest: String,
    retry_after_secs: Option<u64>,
    limit: i32,
    resets_at: Option<DateTime<Utc>>,
) {
    let until =
        std::time::Instant::now() + std::time::Duration::from_secs(retry_after_secs.unwrap_or(60));
    lock(&OVER_LIMIT).insert(digest, until, (limit, resets_at));
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn remembered_keys_stay_within_their_bound() {
        let mut map = Expiring::new(100);
        let now = std::time::Instant::now();
        for n in 0..1000u64 {
            map.insert(
                format!("k{n}"),
                now + std::time::Duration::from_secs(1000 + n),
                (),
            );
            assert!(map.entries.len() <= 100);
        }
        // What expires soonest went first: the latest are kept.
        assert!(map.get("k999").is_some());
        assert!(map.get("k0").is_none());
        // What has expired is gone when read.
        map.insert("past".into(), now, ());
        assert!(map.get("past").is_none());
    }
}

#[cfg(test)]
pub(crate) fn remembered_sizes() -> (usize, usize) {
    (
        lock(&RECENT_GOOD).entries.len(),
        lock(&OVER_LIMIT).entries.len(),
    )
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
        Refused::TenantDisabled => gate_refusal(crate::error::app_error_response(
            AppError::forbidden("Tenant disabled")
                .with_message("This tenant is disabled; its keys are refused."),
        )),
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
    remember_good(digest.clone());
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
