//! 形象 API 的任务（`/rig-api/v1`，租户的 API 密钥）：租户先交一张自己的图（`supply`），再用它
//! 开任务（`create_job`），读进度、取消、取结果、列出最近的任务。每一步都只碰这个租户自己的
//! 任务、图和存储：任务按它的 caller（`Owner::Tenant`）找，图按内容存在它自己的根下，站点的
//! 媒体它点不了名。任务从记录跑（`run_recorded`），跑它的进程不在了就中断、不再接着跑；取消
//! 时已经发出去的付费调用照常计费。结果是拆层后的 PSD 和关键形 JSON（`result`），存在租户
//! 自己的存档里。

use std::sync::{Arc, LazyLock};

use axum::{
    body::Body,
    extract::{Path, Query},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use myriad_error::AppError;
use serde::Deserialize;

use super::input::{SuppliedPicture, supply_picture};
use super::*;
use crate::middleware::rig_api_key::ApiTenant;
use crate::services::rig_jobs::{JobRow, Owner, State as JobState};

/// The largest picture taken, in bytes: as an uploaded portrait.
pub const PICTURE_MAX_BYTES: usize = super::super::portrait_upload::MAX_PORTRAIT_BYTES;

/// Pictures checked (decoded whole) at once in this process; one more is
/// answered 503 `rig_api_pictures_busy` rather than kept waiting with its
/// body in memory.
const DECODES_AT_ONCE: usize = 2;

static DECODES: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(DECODES_AT_ONCE)));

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
/// in the tenant's storage. Answers its id, which a job names it by.
pub async fn supply(
    caller: ApiTenant,
    body: Result<axum::body::Bytes, axum::extract::rejection::BytesRejection>,
) -> Response {
    let bytes = match body {
        Ok(bytes) => bytes,
        Err(rejection) if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return refused(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Picture too large",
                "rig_api_picture_too_large",
                format!("A picture is at most {PICTURE_MAX_BYTES} bytes."),
            );
        }
        Err(_) => {
            return refused(
                StatusCode::BAD_REQUEST,
                "Invalid picture",
                "rig_api_picture_invalid",
                "The picture could not be read.",
            );
        }
    };
    let Ok(_turn) = DECODES.clone().try_acquire_owned() else {
        let mut response = refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Pictures busy",
            "rig_api_pictures_busy",
            "Too many pictures are being checked; try again shortly.",
        );
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
        return response;
    };
    match supply_picture(&owner_of(&caller).storage(), bytes).await {
        Ok(picture) => (
            StatusCode::CREATED,
            Json(json!({
                "picture": { "id": picture.id(), "mediaType": picture.media_type() }
            })),
        )
            .into_response(),
        Err((status, Json(body))) if status == StatusCode::BAD_REQUEST => refused(
            StatusCode::BAD_REQUEST,
            "Invalid picture",
            "rig_api_picture_invalid",
            body["error"]
                .as_str()
                .unwrap_or("The picture is not one a job takes.")
                .to_owned(),
        ),
        Err((_, Json(body))) => internal("could not keep a supplied picture", body),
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
        return refused(
            StatusCode::NOT_FOUND,
            "Picture not found",
            "rig_api_picture_missing",
            "No picture of this tenant's has this id; supply it first.",
        );
    };
    let providers = match site_providers().await {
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
        Err(StartError::Api((status, Json(body)))) if status == StatusCode::BAD_REQUEST => refused(
            StatusCode::NOT_FOUND,
            "Picture not found",
            "rig_api_picture_missing",
            body["error"]
                .as_str()
                .unwrap_or("The picture is not to be had.")
                .to_owned(),
        ),
        Err(StartError::Api((_, Json(body)))) => internal("could not start a job", body),
    }
}

/// The image provider and the See-through Space as the site has them set,
/// or what is missing.
async fn site_providers() -> Result<Providers, String> {
    let dynamic = crate::GLOBAL_DYNAMIC_CONFIG.read().await.clone();
    let generation = image_generation::config_from_dynamic(&dynamic)
        .map_err(|_| "The site has no image provider set up for jobs.".to_owned())?;
    let (client, space_name) = served::space_client()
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
        JobState::Failed if job.interrupted() => json!({
            "code": "rig_api_job_interrupted",
            "message": "The server running the job went away; it is not resumed. Start another.",
        }),
        JobState::Failed => json!({
            "code": job.error_code,
            "message": job.error_message,
        }),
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
    let Some((psd, keys)) = pickup::result_of(&job).await else {
        return refused(
            StatusCode::NOT_FOUND,
            "Result gone",
            "rig_api_result_missing",
            "The job's result is no longer kept.",
        );
    };
    let bytes = match part.as_str() {
        "psd" => psd.as_ref().clone(),
        _ => match versioned_keys(&keys) {
            Ok(bytes) => bytes,
            Err(error) => return internal("could not read a job's keys", error),
        },
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, "no-store, private")
        .body(Body::from(bytes))
        .unwrap_or_else(|error| internal("could not answer a result", error))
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
    Query(query): Query<ListQuery>,
) -> Response {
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

#[cfg(test)]
#[path = "tenant_tests.rs"]
mod tests;
