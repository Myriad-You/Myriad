//! 编辑记录用到的图：`add` 的件图、`assign` 和 `region` 的遮罩、`replace` 补画过的图。
//!
//! 记录里只写图的 SHA-256（docs/edit-record.md §1），图本身先单独传上来，按内容存在
//! `merope/edit-images/<hash>.png`，和桌面工作室的 `images/` 一样从不删除：保存时照记录做要用，
//! 重建形象时把记录作用到新包上（`edits::bind_imported`）也要用。照记录做时缺哪张图，回 409
//! `edit_image_missing` 并列出缺的；传上来的不是那张图或不是能用的 PNG，回 400 `edit_image_invalid`；
//! 超过 `EDIT_IMAGE_MAX` 的，回 413 `edit_image_too_large`；请求体中途断掉的，回 400
//! `media_upload_unreadable`；`READ_WITHIN` 内没传完的，回 408 `edit_image_timed_out`。
//!
//! 写图先写同目录的 `.<hash>.<随机>.partial` 再 rename；写失败当场删掉它。进程在写到一半时
//! 死掉留下的，由定期清扫（`sweep_partials`，挂在 `memory_cleanup`）在 `PARTIAL_STALE` 之后删掉。

use std::{
    borrow::Cow,
    path::{Path as FsPath, PathBuf},
    time::Duration,
};

use axum::{
    Extension, Json,
    body::{Body, Bytes},
    extract::{FromRef, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{MethodRouter, put},
};
use myriad_figure_edit::{EditRecord, Images, image_id};
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{ApiError, ApiResult, internal_error, require_merope_enabled, require_owner};
use crate::{middleware::auth::Claims, services::data_paths};

/// One image, at most this large: under the reverse proxy's request limit, as an upload piece is.
/// The copy of `edit_image_too_large` (`frontend/src/i18n/errors.*.json`) says 9 MB: change it with
/// this.
pub const EDIT_IMAGE_MAX: usize = 9 * 1024 * 1024;

/// The largest side an image of a record may have (docs/edit-record.md §1).
const MAX_SIDE: u32 = 8192;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// Where the images are kept, under the site's data directory.
const EDIT_IMAGES_DIR: &str = "merope/edit-images";

/// How often the periodic cleanup looks for them (`sweep_partials`), as for the rig's own
/// (`turn_keyforms::supplied::SWEEP_EVERY`): the directory only grows.
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);

/// How long a temporary file a write was filling may be left before the periodic sweep removes
/// it: one only a process that died while writing leaves (a failed write removes its own at
/// once), far past any write of `EDIT_IMAGE_MAX` bytes. Its age is its modification time, as
/// for the turn keys archives' (`turn_keyforms::archive::PARTIAL_STALE`).
const PARTIAL_STALE: Duration = Duration::from_secs(60 * 60);

#[cfg(test)]
tokio::task_local! {
    /// The directory the test whose request this is keeps its images in, for its request only
    /// (a router called in place runs in the test's task).
    pub(super) static TEST_ROOT: PathBuf;
    /// How long the body of the test's request may take to come, for its request only, as
    /// `turn_keyforms::tenant_upload::TEST_READ_DEADLINES`.
    pub(super) static TEST_READ_WITHIN: Duration;
}

/// `PUT` and `GET /edit-images/{hash}`. `PUT` reads its body itself, within `EDIT_IMAGE_MAX`, once
/// the caller is known to be the owner (`put_edit_image`).
pub(super) fn routes<S>() -> MethodRouter<S>
where
    S: Clone + Send + Sync + 'static,
    DatabaseConnection: FromRef<S>,
{
    put(put_edit_image).get(get_edit_image)
}

/// Whether `name` is a temporary file a write fills (`.<hash>.<random>.partial`).
fn is_partial(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".partial")
}

/// A temporary file a write fills, removed when dropped unless it was moved into place.
struct Partial(Option<PathBuf>);

impl Partial {
    fn path(&self) -> &FsPath {
        self.0
            .as_deref()
            .expect("a partial not yet moved into place")
    }

    /// Moves it to `path`: it is no longer this process's to remove.
    fn rename_to(mut self, path: &FsPath) -> std::io::Result<()> {
        std::fs::rename(self.path(), path)?;
        self.0 = None;
        Ok(())
    }
}

impl Drop for Partial {
    fn drop(&mut self) {
        if let Some(path) = self.0.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, partial = %path.display(), "a half-written edit image could not be removed");
        }
    }
}

/// An image's hash as the record names it: 64 lowercase hex digits, nothing a path could be made of.
fn is_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The images kept for the records, in a directory of their own, each as `<hash>.png`.
pub(super) struct StoredImages {
    root: PathBuf,
}

impl StoredImages {
    /// The site's. Under test, a request's own while its test sets one (`TEST_ROOT`): resolve it
    /// before going off the async workers.
    pub(super) fn site() -> Self {
        #[cfg(test)]
        if let Ok(root) = TEST_ROOT.try_with(Clone::clone) {
            return Self::at(root);
        }
        Self::at(data_paths::paths().root.join(EDIT_IMAGES_DIR))
    }

    fn at(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self, hash: &str) -> Option<PathBuf> {
        is_hash(hash).then(|| self.root.join(format!("{hash}.png")))
    }

    /// The image named `hash`, when it is kept whole (a file cut short is not that image).
    fn read(&self, hash: &str) -> Option<Vec<u8>> {
        let bytes = std::fs::read(self.path(hash)?).ok()?;
        (image_id(&bytes) == hash).then_some(bytes)
    }

    /// The images `record` names that are not kept here. Read off the async workers: each is
    /// hashed whole.
    pub(super) fn missing(&self, record: &EditRecord) -> Vec<String> {
        record
            .images()
            .into_iter()
            .filter(|hash| self.read(hash).is_none())
            .map(str::to_owned)
            .collect()
    }

    /// Keeps `png` as the image named `hash` (checked by the caller). One kept already, whole,
    /// is left as it is.
    fn keep(&self, hash: &str, png: &[u8]) -> std::io::Result<()> {
        let path = self.path(hash).ok_or(std::io::ErrorKind::InvalidInput)?;
        if self.read(hash).is_some() {
            return Ok(());
        }
        std::fs::create_dir_all(&self.root)?;
        let partial = Partial(Some(
            self.root
                .join(format!(".{hash}.{}.partial", Uuid::new_v4().simple())),
        ));
        std::fs::write(partial.path(), png)?;
        partial.rename_to(&path)
    }

    /// Removes the temporary files writes left past `PARTIAL_STALE` (their writer died). The
    /// images are never touched.
    fn sweep_partials(&self, stale: Duration) {
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| is_partial(name)) else {
                continue;
            };
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|elapsed| elapsed > stale);
            if old
                && let Err(error) = std::fs::remove_file(entry.path())
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, partial = name, "a half-written edit image could not be removed");
            }
        }
    }
}

/// The temporary files edit image writes left past `PARTIAL_STALE`, removed, at most once every
/// `SWEEP_EVERY`: for the process's periodic cleanup, which also runs soon after the process
/// starts (and bounds how long it waits for this).
pub(crate) async fn sweep_partials() {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    let images = StoredImages::site();
    if let Err(error) =
        tokio::task::spawn_blocking(move || images.sweep_partials(PARTIAL_STALE)).await
    {
        tracing::warn!(%error, "the edit image partial sweep failed");
    }
}

impl Images for StoredImages {
    fn png(&self, hash: &str) -> Option<Cow<'_, [u8]>> {
        std::fs::read(self.path(hash)?).ok().map(Cow::Owned)
    }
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

/// An image refused, by its hash where it is known; why is only logged.
pub(super) fn image_invalid(hash: Option<&str>, why: &str) -> ApiError {
    tracing::warn!(hash, why, "an edit image was refused");
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "The image is not one an edit record can name",
            "code": "edit_image_invalid",
            "images": hash.filter(|hash| is_hash(hash)).into_iter().collect::<Vec<_>>(),
        })),
    )
}

/// What is wrong with `png` as the image named `hash`, if anything: it must be that image, a PNG
/// of 8-bit RGBA (straight alpha), not interlaced, 1 to 8192 pixels a side, as the edit program
/// reads one. Its pixels are read when a record is applied with it.
fn check_image(hash: &str, png: &[u8]) -> Result<(), &'static str> {
    if image_id(png) != hash {
        return Err("the bytes are another image than the hash names");
    }
    // The signature, then IHDR first: length 13, width, height, bit depth, colour type,
    // compression, filter, interlace.
    let header = png.get(..PNG_SIGNATURE.len() + 8 + 13).ok_or("not a PNG")?;
    if !header.starts_with(PNG_SIGNATURE) || &header[8..16] != b"\0\0\0\x0dIHDR" {
        return Err("not a PNG");
    }
    let side = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().expect("four bytes"));
    let (width, height) = (side(16), side(20));
    if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
        return Err("not 1 to 8192 pixels a side");
    }
    if header[24..29] != [8, 6, 0, 0, 0] {
        return Err("not 8-bit RGBA, not interlaced");
    }
    Ok(())
}

fn image_too_large() -> ApiError {
    (
        StatusCode::PAYLOAD_TOO_LARGE,
        Json(json!({
            "error": "The image is larger than an edit image may be",
            "code": "edit_image_too_large",
            "maxBytes": EDIT_IMAGE_MAX,
        })),
    )
}

/// How long an image's whole body may take to come, as a rig API picture's
/// (`turn_keyforms::tenant_upload::READ_WITHIN`). The copy of `edit_image_timed_out` says 60
/// seconds: change it with this.
const READ_WITHIN: Duration = Duration::from_secs(60);

fn read_within() -> Duration {
    #[cfg(test)]
    if let Ok(within) = TEST_READ_WITHIN.try_with(|within| *within) {
        return within;
    }
    READ_WITHIN
}

/// An image's body cut off while it was sent: nothing is wrong with the image, so it is the
/// upload's code, not `edit_image_invalid`. A client that went away is no news: not a warning.
fn body_cut_off(error: &dyn std::fmt::Display) -> ApiError {
    tracing::debug!(%error, "an edit image's body was cut off");
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "The image's body could not be read whole",
            "code": "media_upload_unreadable",
        })),
    )
}

/// An image's body not sent within `READ_WITHIN`, as a rig API picture's is answered 408
/// (`rig_api_picture_timed_out`).
fn body_timed_out() -> ApiError {
    tracing::info!("an edit image's body was not sent in time");
    (
        StatusCode::REQUEST_TIMEOUT,
        Json(json!({
            "error": "The image was not sent in time",
            "code": "edit_image_timed_out",
            "seconds": read_within().as_secs(),
        })),
    )
}

/// `body` whole, within `EDIT_IMAGE_MAX` and `READ_WITHIN`: one said or found to be longer is
/// answered 413 `edit_image_too_large` (read no further), one cut off 400
/// `media_upload_unreadable`, one too slow 408 `edit_image_timed_out`.
async fn read_body(headers: &HeaderMap, body: Body) -> ApiResult<Bytes> {
    use http_body_util::{BodyExt, LengthLimitError, Limited};
    let said = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if said.is_some_and(|length| length > EDIT_IMAGE_MAX as u64) {
        return Err(image_too_large());
    }
    match tokio::time::timeout(read_within(), Limited::new(body, EDIT_IMAGE_MAX).collect()).await {
        Err(_) => Err(body_timed_out()),
        Ok(Ok(collected)) => Ok(collected.to_bytes()),
        Ok(Err(error)) if error.is::<LengthLimitError>() => Err(image_too_large()),
        Ok(Err(error)) => Err(body_cut_off(&error)),
    }
}

/// Keeps an image a record will name, by its hash. Sending one that is kept already changes nothing.
/// The body is read only once the caller is known to be the owner and the hash is one
/// (`read_body`).
pub async fn put_edit_image(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(hash): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    if !is_hash(&hash) {
        return Err(image_invalid(
            None,
            "the hash is not 64 lowercase hex digits",
        ));
    }
    let body = read_body(&headers, body).await?;
    let kept = hash.clone();
    let images = StoredImages::site();
    tokio::task::spawn_blocking(move || {
        check_image(&kept, &body).map_err(|why| image_invalid(Some(&kept), why))?;
        images.keep(&kept, &body).map_err(internal_error)
    })
    .await
    .map_err(internal_error)??;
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
    if !is_hash(&hash) {
        return Err(image_invalid(
            None,
            "the hash is not 64 lowercase hex digits",
        ));
    }
    let wanted = hash.clone();
    let images = StoredImages::site();
    let bytes = tokio::task::spawn_blocking(move || images.read(&wanted))
        .await
        .map_err(internal_error)?
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(
                    json!({ "error": "The site does not have this image", "code": "edit_image_missing" }),
                ),
            )
        })?;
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
pub(super) mod tests {
    use super::*;

    /// A PNG's first bytes: the signature and IHDR (its CRC and the rest are not read here).
    fn header(width: u32, height: u32, depth: u8, colour: u8, interlace: u8) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(b"\0\0\0\x0dIHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[depth, colour, 0, 0, interlace, 0, 0, 0, 0]);
        bytes
    }

    /// A store in a directory of its own under the system's temporary one, removed when dropped.
    pub(in crate::api::merope_rig) struct TempStore(pub(in crate::api::merope_rig) StoredImages);

    impl TempStore {
        pub(in crate::api::merope_rig) fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("myriad-edit-images-{}", Uuid::new_v4().simple()));
            Self(StoredImages::at(root))
        }

        pub(in crate::api::merope_rig) fn keep(&self, png: &[u8]) -> String {
            let hash = image_id(png);
            self.0.keep(&hash, png).unwrap();
            hash
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0.root);
        }
    }

    #[test]
    fn an_image_is_named_by_its_hash_and_must_be_rgba_of_a_size_a_record_takes() {
        let good = header(3, 2, 8, 6, 0);
        assert_eq!(check_image(&image_id(&good), &good), Ok(()));
        assert!(
            check_image(&"0".repeat(64), &good).is_err(),
            "another image's hash"
        );
        for bad in [
            header(0, 2, 8, 6, 0),
            header(8193, 2, 8, 6, 0),
            header(3, 2, 16, 6, 0),
            header(3, 2, 8, 2, 0),
            header(3, 2, 8, 6, 1),
            b"GIF89a".to_vec(),
        ] {
            assert!(check_image(&image_id(&bad), &bad).is_err());
        }
    }

    #[test]
    fn only_a_hash_names_a_file() {
        let store = StoredImages::at(PathBuf::from("/nowhere"));
        assert!(store.path(&"a".repeat(64)).is_some());
        for hash in [
            "A".repeat(64),
            "a".repeat(63),
            format!("../{}", "a".repeat(61)),
            "g".repeat(64),
        ] {
            assert!(store.path(&hash).is_none(), "{hash}");
        }
    }

    #[test]
    fn an_image_is_kept_once_and_one_cut_short_is_not_kept() {
        let store = TempStore::new();
        let png = header(3, 2, 8, 6, 0);
        let hash = store.keep(&png);
        assert_eq!(store.0.read(&hash).as_deref(), Some(png.as_slice()));
        // Kept again: the same file, nothing else left beside it.
        store.0.keep(&hash, &png).unwrap();
        let files: Vec<_> = std::fs::read_dir(&store.0.root).unwrap().collect();
        assert_eq!(files.len(), 1);
        // A file cut short is not the image, and keeping it again makes it whole.
        let path = store.0.path(&hash).unwrap();
        std::fs::write(&path, &png[..10]).unwrap();
        assert_eq!(store.0.read(&hash), None);
        store.0.keep(&hash, &png).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), png);
    }

    #[test]
    fn a_write_that_fails_leaves_no_partial() {
        let store = TempStore::new();
        let png = header(3, 2, 8, 6, 0);
        let hash = image_id(&png);
        // The image's place is taken by a directory: the rename into it fails.
        std::fs::create_dir_all(store.0.path(&hash).unwrap()).unwrap();
        assert!(store.0.keep(&hash, &png).is_err());
        let files: Vec<_> = std::fs::read_dir(&store.0.root)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec![format!("{hash}.png")]);
    }

    #[test]
    fn the_sweep_removes_only_partials_left_long_ago() {
        let store = TempStore::new();
        let png = header(3, 2, 8, 6, 0);
        let hash = store.keep(&png);
        let crashed = store.0.root.join(format!(".{hash}.crashed.partial"));
        let writing = store.0.root.join(format!(".{hash}.writing.partial"));
        for partial in [&crashed, &writing] {
            std::fs::write(partial, &png[..10]).unwrap();
        }
        let long_ago = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for old in [&crashed, &store.0.path(&hash).unwrap()] {
            std::fs::File::options()
                .write(true)
                .open(old)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        store.0.sweep_partials(PARTIAL_STALE);
        assert!(!crashed.exists(), "left by a writer that died: gone");
        assert!(writing.exists(), "still being written: kept");
        assert_eq!(
            store.0.read(&hash).as_deref(),
            Some(png.as_slice()),
            "an image is never swept, however old"
        );
        // A store never written to has nothing to sweep.
        TempStore::new().0.sweep_partials(PARTIAL_STALE);
    }
}
