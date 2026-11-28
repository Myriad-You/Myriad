//! 形象 API 的任务（`/rig-api/v1`，租户的 API 密钥）：租户先交一张自己的图（`supply`），再用它
//! 开任务（`create_job`），读进度、取消、取结果、列出最近的任务。每一步都只碰这个租户自己的
//! 任务、图和存储：任务按它的 caller（`Owner::Tenant`）找，图按内容存在它自己的根下，站点的
//! 媒体它点不了名。任务从记录跑（`run_recorded`），跑它的进程不在了就中断、不再接着跑；取消
//! 时已经发出去的付费调用照常计费。结果是拆层后的 PSD 和关键形 JSON（`result`），存在租户
//! 自己的存档里。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::{
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use myriad_error::AppError;
use serde::Deserialize;
use tokio::sync::RwLock;
use tower::ServiceExt;

use super::input::SuppliedPicture;
use super::supplied::{PictureLimits, SupplyError, supply_within};
use super::*;
use crate::config::DynamicConfig;
use crate::middleware::rig_api_key::ApiTenant;
use crate::services::rig_jobs::{JobRow, Owner, State as JobState};

/// The largest picture taken, in bytes: as an uploaded portrait.
pub const PICTURE_MAX_BYTES: usize = super::super::portrait_upload::MAX_PORTRAIT_BYTES;

/// Pictures read and checked (decoded whole) at once in this process, and
/// of them at most `UPLOADS_PER_TENANT` for one tenant. A turn is taken
/// before the body is read: one more is answered 503
/// `rig_api_pictures_busy` without reading it, so that the bodies in memory
/// are bounded by the turns.
const UPLOADS_AT_ONCE: usize = 4;
const UPLOADS_PER_TENANT: usize = 2;

static UPLOADS: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(UPLOADS_AT_ONCE)));

/// The turns each tenant holds now.
static TENANT_UPLOADS: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Default::default);

/// A turn at reading and checking a picture, given back when dropped.
struct UploadTurn {
    tenant: String,
    _permit: tokio::sync::OwnedSemaphorePermit,
}

impl UploadTurn {
    /// A turn for `tenant`, when one is free to it now.
    fn take(tenant: &str) -> Option<Self> {
        let mut held = TENANT_UPLOADS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let its = held.get(tenant).copied().unwrap_or(0);
        if its >= UPLOADS_PER_TENANT {
            return None;
        }
        let permit = UPLOADS.clone().try_acquire_owned().ok()?;
        held.insert(tenant.to_owned(), its + 1);
        Some(Self {
            tenant: tenant.to_owned(),
            _permit: permit,
        })
    }
}

impl Drop for UploadTurn {
    fn drop(&mut self) {
        let mut held = TENANT_UPLOADS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(its) = held.get_mut(&self.tenant) {
            *its = its.saturating_sub(1);
            if *its == 0 {
                held.remove(&self.tenant);
            }
        }
    }
}

/// How long a picture's whole body may take to come, and the longest it may
/// go without sending anything: past either, the read stops, its turn is
/// given back, and it is answered 408.
const READ_WITHIN: std::time::Duration = std::time::Duration::from_secs(60);
const READ_IDLE: std::time::Duration = std::time::Duration::from_secs(15);

#[cfg(test)]
pub(super) static TEST_READ_DEADLINES: Mutex<Option<(std::time::Duration, std::time::Duration)>> =
    Mutex::new(None);

fn read_deadlines() -> (std::time::Duration, std::time::Duration) {
    #[cfg(test)]
    if let Some(deadlines) = *TEST_READ_DEADLINES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
    {
        return deadlines;
    }
    (READ_WITHIN, READ_IDLE)
}

/// Why a picture's body was not read whole.
enum Unread {
    TooLarge,
    TimedOut,
    Broken,
}

/// A picture's body, read within `PICTURE_MAX_BYTES` and the read's
/// deadlines (`read_deadlines`), into one buffer.
async fn read_picture(body: Body, said: Option<u64>) -> Result<axum::body::Bytes, Unread> {
    use http_body_util::BodyExt;
    let (within, idle) = read_deadlines();
    let until = tokio::time::Instant::now() + within;
    let mut body = body;
    let mut read = Vec::with_capacity(
        said.and_then(|length| usize::try_from(length).ok())
            .unwrap_or(0)
            .min(PICTURE_MAX_BYTES),
    );
    loop {
        let wait = idle.min(until.saturating_duration_since(tokio::time::Instant::now()));
        match tokio::time::timeout(wait, body.frame()).await {
            Err(_) => return Err(Unread::TimedOut),
            Ok(None) => return Ok(axum::body::Bytes::from(read)),
            Ok(Some(Err(_))) => return Err(Unread::Broken),
            Ok(Some(Ok(frame))) => {
                if let Ok(data) = frame.into_data() {
                    if read.len() + data.len() > PICTURE_MAX_BYTES {
                        return Err(Unread::TooLarge);
                    }
                    read.extend_from_slice(&data);
                }
            }
        }
    }
}

/// The largest JSON body a job route takes.
pub const JSON_MAX_BYTES: usize = 4 * 1024;

/// Recent jobs listed at most, and by default.
const LIST_MAX: u32 = 100;
const LIST_DEFAULT: u32 = 20;

fn owner_of(caller: &ApiTenant) -> Owner {
    Owner::Tenant {
        tenant_id: caller.tenant.id.clone(),
    }
}

/// An answer with a stable `code`.
fn refused(status: StatusCode, label: &str, code: &str, message: impl Into<String>) -> Response {
    crate::error::app_error_response(
        AppError::new(status, label)
            .with_code(code)
            .with_message(message),
    )
}

fn internal(context: &str, error: impl std::fmt::Display) -> Response {
    tracing::error!(%error, "[rig-api] {context}");
    refused(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal error",
        "rig_api_internal",
        "The request could not be completed.",
    )
}

fn picture_missing() -> Response {
    refused(
        StatusCode::NOT_FOUND,
        "Picture not found",
        "rig_api_picture_missing",
        "No picture of this tenant's has this id; supply it first.",
    )
}

fn job_missing() -> Response {
    refused(
        StatusCode::NOT_FOUND,
        "Job not found",
        "rig_api_job_missing",
        "No job of this tenant's has this id.",
    )
}

/// `POST /rig-api/v1/pictures`: a picture of the tenant's own, the request's
/// body as it is (PNG, JPEG or WebP; at most `PICTURE_MAX_BYTES`, the body
/// cut off past it), checked as an untrusted upload and kept by its content
/// in the tenant's storage, within the tenant's limits of pictures kept.
/// Answers its id, which a job names it by. A turn at reading it is taken
/// before the body is read (`UploadTurn`).
pub async fn supply(
    crate::extract::Db(db): crate::extract::Db,
    caller: ApiTenant,
    request: Request,
) -> Response {
    let Some(_turn) = UploadTurn::take(&caller.tenant.id) else {
        let mut response = refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pictures busy",
            "rig_api_pictures_busy",
            "Too many pictures are being taken; try again shortly.",
        );
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        return response;
    };
    let too_large = || {
        refused(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Picture too large",
            "rig_api_picture_too_large",
            format!("A picture is at most {PICTURE_MAX_BYTES} bytes."),
        )
    };
    let said = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if said.is_some_and(|length| length > PICTURE_MAX_BYTES as u64) {
        return too_large();
    }
    let bytes = match read_picture(request.into_body(), said).await {
        Ok(bytes) => bytes,
        Err(Unread::TooLarge) => return too_large(),
        Err(Unread::TimedOut) => {
            return refused(
                StatusCode::REQUEST_TIMEOUT,
                "Picture too slow",
                "rig_api_picture_timed_out",
                format!(
                    "A picture's body is sent within {} seconds, with no pause over {} seconds.",
                    read_deadlines().0.as_secs(),
                    read_deadlines().1.as_secs()
                ),
            );
        }
        Err(Unread::Broken) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid picture",
                "rig_api_picture_invalid",
                "The picture could not be read.",
            );
        }
    };
    let limits = PictureLimits {
        count: u64::try_from(caller.limits.pictures_kept).unwrap_or(0),
        bytes: u64::try_from(caller.limits.picture_megabytes_kept).unwrap_or(0) << 20,
    };
    match supply_within(&db, &owner_of(&caller), bytes, limits).await {
        Ok(picture) => (
            StatusCode::CREATED,
            Json(json!({
                "picture": { "id": picture.id(), "mediaType": picture.media_type() }
            })),
        )
            .into_response(),
        Err(SupplyError::Invalid(message)) => refused(
            StatusCode::BAD_REQUEST,
            "Invalid picture",
            "rig_api_picture_invalid",
            if message.is_empty() {
                "The picture is not one a job takes.".to_owned()
            } else {
                message
            },
        ),
        Err(SupplyError::Full(kept)) => crate::error::app_error_response(
            AppError::new(StatusCode::TOO_MANY_REQUESTS, "Pictures full")
                .with_code("rig_api_pictures_full")
                .with_message(
                    "This tenant keeps as many pictures as it may. A picture no job names \
                     goes an hour after it was last supplied.",
                )
                .with_details(json!({
                    "picturesKept": kept.count,
                    "bytesKept": kept.bytes,
                    "picturesAllowed": limits.count,
                    "bytesAllowed": limits.bytes,
                })),
        ),
        Err(SupplyError::Internal(error)) => internal("could not keep a supplied picture", error),
    }
}

/// What a job is asked to make of a supplied picture.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum OfferedMake {
    /// The picture split into layers once, no keys.
    Plain,
    /// The picture as a bust, split with its head's turn keyed.
    Bust,
}

impl From<OfferedMake> for Make {
    fn from(make: OfferedMake) -> Self {
        match make {
            OfferedMake::Plain => Make::Plain,
            OfferedMake::Bust => Make::Bust,
        }
    }
}

/// The body of `POST /rig-api/v1/jobs`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateJob {
    /// A picture's id as `POST /rig-api/v1/pictures` answered it.
    pub picture: String,
    pub make: OfferedMake,
}

/// `POST /rig-api/v1/jobs`: a job of the tenant's supplied picture, let
/// start by its quotas in the transaction that inserts it. The same
/// `Idempotency-Key` with the same body gives the same job for a day; with
/// another body it is refused. Answers 202 with the job, or 200 with the
/// one its key or the same picture asked the same way gave before.
pub async fn create_job(
    crate::extract::Db(db): crate::extract::Db,
    State(config): State<Arc<RwLock<DynamicConfig>>>,
    caller: ApiTenant,
    headers: HeaderMap,
    body: Result<Json<CreateJob>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(body) = match body {
        Ok(body) => body,
        Err(rejection) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid job",
                "rig_api_job_invalid",
                format!(
                    "The body is `{{\"picture\": <id>, \"make\": \"plain\" | \"bust\"}}`: {}",
                    rejection.body_text()
                ),
            );
        }
    };
    let idempotency_key = match idempotency_key(&headers) {
        Ok(key) => key,
        Err(_) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid Idempotency-Key",
                "rig_api_idempotency_key_invalid",
                "Idempotency-Key must be 1 to 255 visible characters.",
            );
        }
    };
    let owner = owner_of(&caller);
    let Some(picture) = SuppliedPicture::kept(&owner.storage(), &body.picture).await else {
        return picture_missing();
    };
    let providers = match site_providers(&config).await {
        Ok(providers) => providers,
        Err(message) => {
            return refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "Jobs unavailable",
                "rig_api_jobs_unavailable",
                message,
            );
        }
    };
    let make = Make::from(body.make);
    match start_supplied(
        db.clone(),
        owner.clone(),
        idempotency_key,
        picture,
        make,
        providers,
    )
    .await
    {
        Ok((id, new)) => match rig_jobs::get(&db, &id).await {
            Ok(Some(job)) => (
                if new {
                    StatusCode::ACCEPTED
                } else {
                    StatusCode::OK
                },
                Json(json!({ "job": job_json(&job).await })),
            )
                .into_response(),
            Ok(None) => job_missing(),
            Err(error) => internal("could not read a job", error),
        },
        Err(StartError::Claim(error)) => claim_refused(error),
        Err(StartError::Api((_, Json(body)))) => internal("could not start a job", body),
    }
}

/// The image provider and the See-through Space as the site has them set,
/// or what is missing.
async fn site_providers(config: &RwLock<DynamicConfig>) -> Result<Providers, String> {
    let dynamic = config.read().await.clone();
    let generation = image_generation::config_from_dynamic(&dynamic)
        .map_err(|_| "The site has no image provider set up for jobs.".to_owned())?;
    let (client, space_name) = served::space_client_of(&dynamic)
        .await
        .map_err(|_| "The site has no decomposition service set up for jobs.".to_owned())?;
    Ok(Providers {
        generation,
        client,
        space_name,
    })
}

/// A claim refused, as the rig API answers it.
fn claim_refused(error: rig_jobs::ClaimError) -> Response {
    match error {
        rig_jobs::ClaimError::Refused(refusal) => crate::api::rig_api::job_refused(&refusal),
        rig_jobs::ClaimError::Busy => {
            let mut response = refused(
                StatusCode::TOO_MANY_REQUESTS,
                "Jobs busy",
                "rig_api_jobs_busy",
                "Every place for jobs is taken; try again when one ends.",
            );
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
            response
        }
        // No place is offered to tenants' jobs: not a wait, a setting.
        rig_jobs::ClaimError::NotOffered => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Jobs not offered",
            "rig_api_jobs_not_offered",
            "This site does not run tenants' jobs now.",
        ),
        rig_jobs::ClaimError::InputGone => picture_missing(),
        rig_jobs::ClaimError::KeyReused => refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Idempotency-Key reused",
            "rig_api_idempotency_key_reused",
            "This Idempotency-Key was used for a different request.",
        ),
        rig_jobs::ClaimError::Running(id) => crate::error::app_error_response(
            AppError::conflict("Job running")
                .with_code("rig_api_job_other_running")
                .with_message("A job of this picture, asked another way, is running.")
                .with_details(json!({ "jobId": id })),
        ),
        rig_jobs::ClaimError::Cancelling(id) => crate::error::app_error_response(
            AppError::conflict("Job cancelling")
                .with_code("rig_api_job_cancelling")
                .with_message(
                    "The job of this picture is being cancelled; start again once it has stopped.",
                )
                .with_details(json!({ "jobId": id })),
        ),
        rig_jobs::ClaimError::Stopping => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Jobs unavailable",
            "rig_api_jobs_unavailable",
            "This server is stopping; try again.",
        ),
        rig_jobs::ClaimError::Db(error) => internal("could not claim a job", error),
    }
}

/// The tenant's job `id`, or none when it is another owner's or not there.
async fn job_of(db: &DatabaseConnection, caller: &ApiTenant, id: &str) -> Result<JobRow, Response> {
    match rig_jobs::get(db, id).await {
        Ok(Some(job)) if job.caller == owner_of(caller).caller() => Ok(job),
        Ok(_) => Err(job_missing()),
        Err(error) => Err(internal("could not read a job", error)),
    }
}

/// A job as the rig API shows it.
async fn job_json(job: &JobRow) -> Value {
    let input: Option<JobInput> = job
        .pipeline_input
        .clone()
        .and_then(|input| serde_json::from_value(input).ok());
    let (picture, make) = match input {
        Some(JobInput::Picture {
            picture: PictureRef::Supplied { sha256, .. },
            make,
        }) => (Some(sha256), Some(make)),
        _ => (None, None),
    };
    let status = match job.state() {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Succeeded => "succeeded",
        JobState::Failed => "failed",
        JobState::Cancelled => "cancelled",
    };
    let error = match job.state() {
        JobState::Failed => {
            let (code, message) = failure_of(job);
            json!({ "code": code, "message": message })
        }
        _ => Value::Null,
    };
    let base = format!("{}/jobs/{}", crate::api::rig_api::PREFIX, job.id);
    let result = (job.state() == JobState::Succeeded && pickup::result_available(job).await).then(
        || json!({ "psd": format!("{base}/result/psd"), "keys": format!("{base}/result/keys") }),
    );
    json!({
        "id": job.id,
        "picture": picture,
        "make": make.map(|make| match make {
            Make::Plain => "plain",
            Make::Bust => "bust",
            Make::Figure { .. } => "figure",
        }),
        "status": status,
        "stage": job.progress["stage"],
        "progress": { "done": job.progress["done"], "total": job.progress["total"] },
        "cancelRequested": job.cancel_requested_at.is_some(),
        "createdAt": job.created_at,
        "startedAt": job.started_at,
        "endedAt": job.ended_at,
        "error": error,
        "result": result,
    })
}

/// How a failed job's failure is told to its tenant: one of a few codes,
/// each with a fixed message. What the platform's providers and services
/// said is never handed on; it is in the server's log under the job's id.
pub(super) fn failure_of(job: &JobRow) -> (&'static str, &'static str) {
    if job.interrupted() {
        return (
            "rig_api_job_interrupted",
            "The server running the job went away; it is not resumed. Start another.",
        );
    }
    match job.error_code.as_deref() {
        Some("see_through_invalid_input") => (
            "rig_api_job_picture_unusable",
            "The picture could not be made into a rig.",
        ),
        Some("turn_keyforms_timed_out") => (
            "rig_api_job_timed_out",
            "The job ran past its deadline and was stopped.",
        ),
        Some("turn_keyforms_cancelled") => ("rig_api_job_cancelled", "The job was cancelled."),
        _ => (
            "rig_api_job_failed",
            "The job could not be completed on the platform's side. Start another.",
        ),
    }
}

/// `GET /rig-api/v1/jobs/{id}`: the tenant's job as it stands.
pub async fn get_job(
    crate::extract::Db(db): crate::extract::Db,
    caller: ApiTenant,
    Path(id): Path<String>,
) -> Response {
    match job_of(&db, &caller, &id).await {
        Ok(job) => Json(json!({ "job": job_json(&job).await })).into_response(),
        Err(response) => response,
    }
}

/// `POST /rig-api/v1/jobs/{id}/cancel`: cancel asked of the tenant's job.
/// It stops where it stands; paid calls already sent are seen to their end
/// and billed. Answers the job as it stands; a job that ended is left as it
/// ended.
pub async fn cancel_job(
    crate::extract::Db(db): crate::extract::Db,
    caller: ApiTenant,
    Path(id): Path<String>,
) -> Response {
    let caller_id = owner_of(&caller).caller();
    match rig_jobs::request_cancel(&db, &caller_id, &id).await {
        Ok(Some(job)) => {
            if !job.state().ended() {
                tracing::info!(job = %id, tenant = %caller.tenant.id, "[rig-api] job cancel asked");
                live::tell_cancel(&id);
            }
            Json(json!({ "job": job_json(&job).await })).into_response()
        }
        Ok(None) => job_missing(),
        Err(error) => internal("could not cancel a job", error),
    }
}

/// `GET /rig-api/v1/jobs/{id}/result/{part}`: a succeeded job's result from
/// the tenant's archive. `psd`: the picture split into layers, the parts a
/// bust's turn uncovers baked in (`image/vnd.adobe.photoshop`). `keys`:
/// `{"format": KEYS_FORMAT, "version": KEYS_VERSION, "keys": …}`
/// (`application/json`), `keys` a bust's head-turn keys as the fit made
/// them, `null` for a plain split.
pub async fn get_result(
    crate::extract::Db(db): crate::extract::Db,
    caller: ApiTenant,
    Path((id, part)): Path<(String, String)>,
    mut request: Request,
) -> Response {
    let content_type = match part.as_str() {
        "psd" => "image/vnd.adobe.photoshop",
        "keys" => "application/json",
        _ => {
            return refused(
                StatusCode::NOT_FOUND,
                "Result part not found",
                "rig_api_result_part_missing",
                "A result has `psd` and `keys`.",
            );
        }
    };
    let job = match job_of(&db, &caller, &id).await {
        Ok(job) => job,
        Err(response) => return response,
    };
    if job.state() != JobState::Succeeded {
        return crate::error::app_error_response(
            AppError::conflict("Job not done")
                .with_code("rig_api_job_not_done")
                .with_message("The job has no result: it has not succeeded.")
                .with_details(json!({ "status": job_json(&job).await["status"] })),
        );
    }
    let gone = || {
        refused(
            StatusCode::NOT_FOUND,
            "Result gone",
            "rig_api_result_missing",
            "The job's result is no longer kept.",
        )
    };
    // A tenant's result is always in its archive: served from the file there.
    let Some((psd, keys)) = job
        .result_ref
        .as_deref()
        .and_then(archive::of_result_ref)
        .and_then(|archive_id| archive::result_paths(&owner_of(&caller).storage(), archive_id))
    else {
        return gone();
    };
    let mut response = if part == "psd" {
        if tokio::fs::metadata(&psd).await.is_err() {
            return gone();
        }
        // Streamed from the file, with ranges answered. Never a 304: a result is
        // not cached (`no-store`), so what would ask for one is not passed on.
        for asked in [
            header::IF_MODIFIED_SINCE,
            header::IF_NONE_MATCH,
            header::IF_RANGE,
            header::IF_MATCH,
            header::IF_UNMODIFIED_SINCE,
        ] {
            request.headers_mut().remove(asked);
        }
        let served = match tower_http::services::ServeFile::new(&psd)
            .oneshot(request)
            .await
        {
            Ok(response) => response.map(Body::new),
            Err(error) => return internal("could not answer a result", error),
        };
        match served.status() {
            StatusCode::OK | StatusCode::PARTIAL_CONTENT => served,
            StatusCode::RANGE_NOT_SATISFIABLE => {
                let mut response = refused(
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    "Range not satisfiable",
                    "rig_api_result_range_invalid",
                    "The range asked for is not within the result.",
                );
                if let Some(range) = served.headers().get(header::CONTENT_RANGE) {
                    response
                        .headers_mut()
                        .insert(header::CONTENT_RANGE, range.clone());
                }
                return response;
            }
            status => return internal("could not answer a result", status),
        }
    } else {
        let Ok(keys) = tokio::fs::read(&keys).await else {
            return gone();
        };
        match versioned_keys(&keys) {
            Ok(bytes) => Body::from(bytes).into_response(),
            Err(error) => return internal("could not read a job's keys", error),
        }
    };
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let name = match part.as_str() {
        "psd" => format!("attachment; filename=\"{}.psd\"", job.id),
        _ => format!("attachment; filename=\"{}.keys.json\"", job.id),
    };
    if let Ok(name) = HeaderValue::from_str(&name) {
        headers.insert(header::CONTENT_DISPOSITION, name);
    }
    response
}

/// What a result's `keys` say they are, for a client to check before it
/// reads them; a change of their shape is a new version.
pub const KEYS_FORMAT: &str = "myriad-turn-keyforms";
pub const KEYS_VERSION: u32 = 1;

/// A job's keys as the API hands them: in an envelope naming their format
/// and version.
fn versioned_keys(keys: &[u8]) -> Result<Vec<u8>, serde_json::Error> {
    let keys: Value = serde_json::from_slice(keys)?;
    serde_json::to_vec(&json!({ "format": KEYS_FORMAT, "version": KEYS_VERSION, "keys": keys }))
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    limit: Option<u32>,
}

/// `GET /rig-api/v1/jobs?limit=`: the tenant's jobs started last, newest
/// first (20 by default, 100 at most).
pub async fn list_jobs(
    crate::extract::Db(db): crate::extract::Db,
    caller: ApiTenant,
    query: Result<Query<ListQuery>, axum::extract::rejection::QueryRejection>,
) -> Response {
    let Ok(Query(query)) = query else {
        return refused(
            StatusCode::BAD_REQUEST,
            "Invalid query",
            "rig_api_query_invalid",
            "`limit` is a whole number from 1 to 100.",
        );
    };
    let limit = query.limit.unwrap_or(LIST_DEFAULT).clamp(1, LIST_MAX);
    match rig_jobs::recent(&db, &owner_of(&caller).caller(), limit).await {
        Ok(jobs) => {
            let mut listed = Vec::with_capacity(jobs.len());
            for job in &jobs {
                listed.push(job_json(job).await);
            }
            Json(json!({ "jobs": listed })).into_response()
        }
        Err(error) => internal("could not list jobs", error),
    }
}

/// A method a rig API path does not take, answered with its code.
pub async fn method_not_allowed() -> Response {
    refused(
        StatusCode::METHOD_NOT_ALLOWED,
        "Method not allowed",
        "rig_api_method_not_allowed",
        "This path does not take this method.",
    )
}

#[cfg(test)]
#[path = "tenant_tests.rs"]
mod tests;
