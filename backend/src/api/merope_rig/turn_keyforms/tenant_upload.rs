//! 形象 API 的交图（`POST /rig-api/v1/pictures`）：读请求体之前先领一个读图的位子（每个进程 4 个、每个
//! 租户最多 2 个），请求体有总时限和停顿时限，读完按不可信的上传验过，再在租户的上限里存下
//! （`supplied::supply_within`）。

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use myriad_error::AppError;

use super::supplied::{PictureLimits, SupplyError, supply_within};
use super::tenant::{internal, owner_of, refused};
use super::*;
use crate::middleware::rig_api_key::ApiTenant;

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
tokio::task_local! {
    /// The read's deadlines as the test whose request this is sets them, for
    /// its request only (a router called in place runs in the test's task).
    pub(super) static TEST_READ_DEADLINES: (std::time::Duration, std::time::Duration);
}

fn read_deadlines() -> (std::time::Duration, std::time::Duration) {
    #[cfg(test)]
    if let Ok(deadlines) = TEST_READ_DEADLINES.try_with(|deadlines| *deadlines) {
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
