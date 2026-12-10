//! 编辑记录用到的图：`add` 的件图、`assign` 的遮罩。
//!
//! 记录里只写图的 SHA-256（docs/edit-record.md §1），图本身先单独传上来，按内容存在
//! `merope/edit-images/<hash>.png`，和桌面工作室的 `images/` 一样从不删除：保存时照记录做要用，
//! 重建形象时把记录作用到新包上（`edits::bind_imported`）也要用。保存前缺哪张图，回 409
//! `edit_image_missing` 并列出缺的；传上来的不是那张图或不是能用的 PNG，回 400 `edit_image_invalid`。

use std::{borrow::Cow, path::PathBuf};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use myriad_figure_edit::{EditRecord, Images, image_id};
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ApiError, ApiResult, internal_error, require_merope_enabled, require_owner};
use crate::{middleware::auth::Claims, services::data_paths};

/// One image, at most this large: under the reverse proxy's request limit, as an upload piece is.
pub const EDIT_IMAGE_MAX: usize = 9 * 1024 * 1024;

/// The largest side an image of a record may have (docs/edit-record.md §1).
const MAX_SIDE: u32 = 8192;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

fn images_root() -> PathBuf {
    data_paths::paths().root.join("merope/edit-images")
}

/// An image's hash as the record names it: 64 lowercase hex digits, nothing a path could be made of.
fn is_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn image_path(hash: &str) -> Option<PathBuf> {
    is_hash(hash).then(|| images_root().join(format!("{hash}.png")))
}

/// The images kept here, as the edit program reads them.
pub(super) struct StoredImages;

impl Images for StoredImages {
    fn png(&self, hash: &str) -> Option<Cow<'_, [u8]>> {
        std::fs::read(image_path(hash)?).ok().map(Cow::Owned)
    }
}

/// The images `record` names that are not kept here (or not whole: a file that is not its hash).
pub(super) async fn missing_images(record: &EditRecord) -> Vec<String> {
    let mut missing = Vec::new();
    for hash in record.images() {
        let kept = match image_path(hash) {
            Some(path) => tokio::fs::read(path)
                .await
                .is_ok_and(|bytes| image_id(&bytes) == hash),
            None => false,
        };
        if !kept {
            missing.push(hash.to_owned());
        }
    }
    missing
}

pub(super) fn images_missing(missing: Vec<String>) -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "The edit record names images the site does not have",
            "code": "edit_image_missing",
            "images": missing,
        })),
    )
}

pub(super) fn image_invalid(message: &str) -> ApiError {
    tracing::warn!(message, "an edit image was refused");
    (
        StatusCode::BAD_REQUEST,
        Json(
            json!({ "error": "The image is not one an edit record can name", "code": "edit_image_invalid" }),
        ),
    )
}

/// What is wrong with `png` as the image named `hash`, if anything: it must be that image, a PNG of 8-bit RGBA
/// (straight alpha), 1 to 8192 pixels a side. Its pixels are read when a record is applied with it.
fn check_image(hash: &str, png: &[u8]) -> Result<(), &'static str> {
    if image_id(png) != hash {
        return Err("the bytes are another image than the hash names");
    }
    // The signature, then IHDR first: length 13, width, height, bit depth, colour type, compression, filter, interlace.
    let header = png.get(..PNG_SIGNATURE.len() + 8 + 13).ok_or("not a PNG")?;
    if !header.starts_with(PNG_SIGNATURE) || &header[8..16] != b"\0\0\0\x0dIHDR" {
        return Err("not a PNG");
    }
    let side = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("four bytes"));
    let (width, height) = (side(16), side(20));
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err("not 1 to 8192 pixels a side");
    }
    if header[24..27] != [8, 6, 0] {
        return Err("not 8-bit RGBA");
    }
    Ok(())
}

/// Keeps an image a record will name, by its hash. Sending one that is kept already changes nothing.
pub async fn put_edit_image(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(hash): Path<String>,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    let path = image_path(&hash)
        .ok_or_else(|| image_invalid("the hash is not 64 lowercase hex digits"))?;
    check_image(&hash, &body).map_err(image_invalid)?;
    // A file already there is kept only when it is this image: one cut short would leave every record naming it
    // unable to be applied.
    if tokio::fs::read(&path)
        .await
        .is_ok_and(|kept| image_id(&kept) == hash)
    {
        return Ok(Json(json!({ "image": hash })));
    }
    let root = images_root();
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(internal_error)?;
    let partial = root.join(format!(".{hash}.{}.partial", Uuid::new_v4().simple()));
    let written = async {
        tokio::fs::write(&partial, &body).await?;
        tokio::fs::rename(&partial, &path).await
    }
    .await;
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(internal_error(error));
    }
    Ok(Json(json!({ "image": hash })))
}

/// An image kept for the records: for the desktop studio to show a record made here.
pub async fn get_edit_image(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(hash): Path<String>,
) -> ApiResult<Response> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            Json(
                json!({ "error": "The site does not have this image", "code": "edit_image_missing" }),
            ),
        )
    };
    let path = image_path(&hash)
        .ok_or_else(|| image_invalid("the hash is not 64 lowercase hex digits"))?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| missing())?;
    if image_id(&bytes) != hash {
        return Err(missing());
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static("image/png"))
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        )
        .body(Body::from(bytes))
        .map_err(internal_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG's first bytes: the signature and IHDR (its CRC and the rest are not read here).
    fn png(width: u32, height: u32, depth: u8, colour: u8) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(b"\0\0\0\x0dIHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[depth, colour, 0, 0, 0, 0, 0, 0, 0]);
        bytes
    }

    #[test]
    fn an_image_is_named_by_its_hash_and_must_be_rgba_of_a_size_a_record_takes() {
        let good = png(3, 2, 8, 6);
        assert_eq!(check_image(&image_id(&good), &good), Ok(()));
        assert!(
            check_image(&"0".repeat(64), &good).is_err(),
            "another image's hash"
        );
        for bad in [
            png(0, 2, 8, 6),
            png(8193, 2, 8, 6),
            png(3, 2, 16, 6),
            png(3, 2, 8, 2),
            b"GIF89a".to_vec(),
        ] {
            assert!(check_image(&image_id(&bad), &bad).is_err());
        }
    }

    #[test]
    fn only_a_hash_names_a_file() {
        assert!(image_path(&"a".repeat(64)).is_some());
        for hash in [
            "A".repeat(64),
            "a".repeat(63),
            format!("../{}", "a".repeat(61)),
            "g".repeat(64),
        ] {
            assert!(image_path(&hash).is_none(), "{hash}");
        }
    }
}
