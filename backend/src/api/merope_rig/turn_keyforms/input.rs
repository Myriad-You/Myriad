//! 任务的输入：从哪张图做、做成什么（`JobInput`），连同任务归谁（`rig_jobs::Owner`）存在任务
//! 记录上（`rig_jobs.pipeline_input`、`owner_scope`）。步骤只从这两样和站点配置的生图、拆层服务
//! 跑，不读设定。图有两种：站点媒体里的一张（`PictureRef::SiteMedia`），只给站点自己的任务，
//! 站点设定的页面把当前主立绘写在这里；调用方自己带来的一张，先照不可信的上传检查一遍，再按
//! 内容存进主人的存储（`supply_picture`、`SuppliedPicture`）。

use serde::Serialize;

use super::super::portrait_upload::{MAX_PORTRAIT_BYTES, uploaded_portrait_reference};
use super::*;
use crate::services::{media, rig_jobs::Storage};

/// What a job's steps run from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "from",
    deny_unknown_fields
)]
pub(super) enum JobInput {
    /// A picture, made into `make`.
    Picture { picture: PictureRef, make: Make },
    /// A kept job of the owner's: handed over as it was, or fitted again.
    Kept { archive_id: String, refit: bool },
}

impl JobInput {
    pub(super) fn to_value(&self) -> Value {
        serde_json::to_value(self).expect("a job input is plain data")
    }
}

/// What is made of a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "shape",
    deny_unknown_fields
)]
pub(super) enum Make {
    /// A bust, its head keyed for its turn.
    Bust,
    /// A bust split once, no keys.
    Plain,
    /// A standing figure: its head's turn, and its body's turn and weight
    /// shift, each keyed when chosen.
    Figure { head: bool, body: bool },
}

impl Make {
    pub(super) fn phase(self) -> Phase {
        match self {
            Self::Bust => Phase::Bust,
            Self::Plain => Phase::Plain,
            Self::Figure { .. } => Phase::Figure,
        }
    }

    /// The stage a job of it starts at, and how many of its first stage there are.
    pub(super) fn first_stage(self) -> (Stage, u8) {
        match self {
            Self::Figure { .. } => (Stage::Upscaling, 1),
            Self::Plain => (Stage::Decomposing, 1),
            Self::Bust => (Stage::Generating, 4),
        }
    }
}

/// The picture a job works from: a reference, never the bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind",
    deny_unknown_fields
)]
pub(super) enum PictureRef {
    /// A picture in the site's media, by the URL it is served at: the site
    /// persona's master.
    SiteMedia { url: String },
    /// A picture a caller supplied, kept in the job owner's storage by its
    /// content (`supply_picture`).
    Supplied { sha256: String, media_type: String },
}

impl PictureRef {
    /// What the picture is known by in what its jobs keep (an archive's
    /// `sourceMasterAssetId`) and what joins a job of the same picture.
    pub(super) fn name(&self) -> String {
        match self {
            Self::SiteMedia { url } => url.clone(),
            Self::Supplied { sha256, .. } => format!("supplied:{sha256}"),
        }
    }
}

/// The shortest side a supplied picture may have: the decompositions and
/// keys are made on a canvas this picture fills.
pub(super) const MIN_SUPPLIED_EDGE: u32 = 512;

/// A picture a caller supplied and `supply_picture` kept: the only way a
/// job's input names one. It is never read from what a caller sends, and it
/// cannot name the site's media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SuppliedPicture {
    sha256: String,
    media_type: String,
}

impl SuppliedPicture {
    /// What a caller names the picture by: its content's SHA-256, hex.
    pub(super) fn id(&self) -> &str {
        &self.sha256
    }

    pub(super) fn media_type(&self) -> &str {
        &self.media_type
    }

    /// The picture `id` names in `storage`, when the owner supplied it and
    /// its file is still what its name says; none otherwise. Another
    /// owner's picture of the same content is in its own storage, not here.
    /// The file it is kept in, in `storage`.
    pub(super) fn path(&self, storage: &Storage) -> Option<std::path::PathBuf> {
        supplied_path(storage, &self.sha256, &self.media_type)
    }

    pub(super) async fn kept(storage: &Storage, id: &str) -> Option<Self> {
        for media_type in ["image/png", "image/jpeg", "image/webp"] {
            let path = supplied_path(storage, id, media_type)?;
            if let Ok(bytes) = tokio::fs::read(&path).await
                && sha256_hex(&bytes) == id
            {
                return Some(Self {
                    sha256: id.to_owned(),
                    media_type: media_type.to_owned(),
                });
            }
        }
        None
    }
}

impl From<SuppliedPicture> for PictureRef {
    fn from(picture: SuppliedPicture) -> Self {
        PictureRef::Supplied {
            sha256: picture.sha256,
            media_type: picture.media_type,
        }
    }
}

/// A picture's content, as its supplied name has it.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// Where an owner keeps the pictures supplied for its jobs.
pub(super) fn supplied_root(storage: &Storage) -> std::path::PathBuf {
    storage.root().join(SUPPLIED_DIR)
}

/// The directory under an owner's root its supplied pictures are in.
pub(super) const SUPPLIED_DIR: &str = "rig-inputs";

/// The file a supplied picture is kept in; None for a name that is not a
/// SHA-256 hex digest of a picture of a type taken.
pub(super) fn supplied_path(
    storage: &Storage,
    sha256: &str,
    media_type: &str,
) -> Option<std::path::PathBuf> {
    let ext = match media_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        _ => return None,
    };
    let digest = sha256.len() == 64
        && sha256
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    digest.then(|| supplied_root(storage).join(format!("{sha256}.{ext}")))
}

/// A picture a caller supplies, checked as any uploaded portrait is
/// (`supplied_picture`), and kept in the owner's storage by its content
/// (`store_supplied`), with no cap on what the owner keeps: a tenant's go
/// through `supplied::supply_within`.
#[cfg(test)]
pub(super) async fn supply_picture(
    storage: &Storage,
    bytes: axum::body::Bytes,
) -> ApiResult<SuppliedPicture> {
    let reference = supplied_picture(bytes).await?;
    store_supplied(storage, &reference)
        .await
        .map(|(picture, _)| picture)
        .map_err(internal_error)
}

/// `reference` (checked, `supplied_picture`) kept in `storage` by its
/// content: a file already there by its name is the picture kept, and is
/// touched, so that its age is from this supply. Whether it was written now.
pub(super) async fn store_supplied(
    storage: &Storage,
    reference: &image_generation::ImageReference,
) -> std::io::Result<(SuppliedPicture, bool)> {
    let sha256 = sha256_hex(&reference.bytes);
    let path = supplied_path(storage, &sha256, &reference.media_type)
        .ok_or_else(|| std::io::Error::other("a checked picture has no place to be kept"))?;
    let picture = SuppliedPicture {
        sha256: sha256.clone(),
        media_type: reference.media_type.clone(),
    };
    // Named by its content: a file of that name is this picture.
    #[allow(clippy::disallowed_methods)]
    let touched = std::fs::File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_modified(std::time::SystemTime::now()));
    if touched.is_ok() {
        return Ok((picture, false));
    }
    // Written under a name of its own, so that two supplying the same
    // picture at once never write into one another's file.
    let partial_name = format!(".{sha256}.{}{PARTIAL}", uuid::Uuid::new_v4().simple());
    let partial = supplied_root(storage).join(&partial_name);
    let written = async {
        tokio::fs::create_dir_all(supplied_root(storage)).await?;
        tokio::fs::write(&partial, &reference.bytes).await?;
        tokio::fs::rename(&partial, &path).await
    }
    .await;
    if let Err(error) = written {
        let _ = storage.remove_within(&[SUPPLIED_DIR, &partial_name]).await;
        return Err(error);
    }
    Ok((picture, true))
}

/// What a supplied picture being written is called until it is whole.
pub(super) const PARTIAL: &str = ".partial";

/// A supplied picture taken as an uploaded portrait is: at most
/// `MAX_PORTRAIT_BYTES`, a PNG, JPEG or WebP by its content
/// (`uploaded_portrait_reference`), within the media library's edge, pixel
/// and decode limits (`media::validate_bytes`), decoded whole within them
/// (`media::decode_image`), and no side shorter than `MIN_SUPPLIED_EDGE`.
/// It is taken as it is: not trimmed, not looked at by a model.
pub(super) async fn supplied_picture(
    bytes: axum::body::Bytes,
) -> ApiResult<image_generation::ImageReference> {
    if bytes.len() > MAX_PORTRAIT_BYTES {
        return Err(bad_request("Picture exceeds 10 MB"));
    }
    let reference = uploaded_portrait_reference(bytes)?;
    media::validate_bytes(&reference.bytes, &reference.media_type, MAX_PORTRAIT_BYTES)
        .map_err(|error| bad_request(&error.to_string()))?;
    let whole = reference.bytes.clone();
    let (width, height) = tokio::task::spawn_blocking(move || {
        media::decode_image(&whole).map(|picture| (picture.width(), picture.height()))
    })
    .await
    .map_err(internal_error)?
    .map_err(|error| bad_request(&error.to_string()))?;
    if width.min(height) < MIN_SUPPLIED_EDGE {
        return Err(bad_request("Picture's shorter side is under 512 pixels"));
    }
    Ok(reference)
}

/// The picture's bytes, as the job's steps take them. The site's media is
/// read only for the site's own jobs.
pub(super) async fn load_picture(
    owner: &rig_jobs::Owner,
    picture: &PictureRef,
) -> ApiResult<image_generation::ImageReference> {
    match picture {
        PictureRef::SiteMedia { url } => {
            if !matches!(owner, rig_jobs::Owner::Site { .. }) {
                return Err(bad_request(
                    "Only the site's own jobs read the site's media",
                ));
            }
            // Tests hand the site's media in here rather than into the
            // site's own media or image cache.
            #[cfg(test)]
            if let Some(picture) = tests::site_media(url) {
                return Ok(picture);
            }
            image_generation::load_local_reference(url)
                .await
                .map_err(|_| bad_request("The current master portrait is not available"))
        }
        PictureRef::Supplied { sha256, media_type } => {
            let missing = || bad_request("The supplied picture is not available");
            let path = supplied_path(&owner.storage(), sha256, media_type).ok_or_else(missing)?;
            let bytes = tokio::fs::read(path).await.map_err(|_| missing())?;
            if sha256_hex(&bytes) != *sha256 {
                return Err(missing());
            }
            let reference = image_generation::ImageReference::new(bytes, media_type.clone())
                .map_err(|_| missing())?;
            tokio::task::spawn_blocking(move || upright(reference))
                .await
                .map_err(internal_error)?
        }
    }
}

/// A picture as its steps see it: one whose metadata says to turn or mirror
/// it (EXIF orientation: a JPEG's, a WebP's, or a PNG's `eXIf` chunk, all of
/// which the `image` crate reads) turned so, with nothing left to read
/// otherwise, so that the drawings, the Space and the job's recorded size
/// all take the same pixels; any other as it is. Turned, it is written to fit
/// under what the Space takes (`see_through::MAX_IMAGE_BYTES`): a PNG source
/// stays a lossless PNG when that fits; any picture with a pixel that is not
/// fully opaque is a PNG, refused when it does not fit; any other opaque one
/// is a JPEG (`UPRIGHT_QUALITIES`, the first that fits). Done once per job,
/// when its run reads its picture (`launch::run_recorded`).
pub(super) fn upright(
    reference: image_generation::ImageReference,
) -> ApiResult<image_generation::ImageReference> {
    use image::{ImageDecoder, metadata::Orientation};
    let unreadable = || bad_request("The supplied picture is not available");
    let reader = image::ImageReader::new(Cursor::new(reference.bytes.as_ref()))
        .with_guessed_format()
        .map_err(internal_error)?;
    let was_png = reader.format() == Some(image::ImageFormat::Png);
    let orientation = reader
        .into_decoder()
        .map_err(|_| unreadable())?
        .orientation()
        .unwrap_or(Orientation::NoTransforms);
    if orientation == Orientation::NoTransforms {
        return Ok(reference);
    }
    let mut picture = image::load_from_memory(&reference.bytes).map_err(|_| unreadable())?;
    picture.apply_orientation(orientation);
    let fits = |bytes: &[u8]| bytes.len() <= crate::services::see_through::MAX_IMAGE_BYTES;
    let png = |picture: &image::DynamicImage| -> ApiResult<Vec<u8>> {
        let mut png = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(internal_error)?;
        Ok(png)
    };
    let too_large = || bad_request("The supplied picture is too large once turned upright");
    let see_through = !opaque(&picture);
    let (bytes, media_type) = if was_png || see_through {
        let lossless = png(&picture)?;
        match (fits(&lossless), see_through) {
            (true, _) => (lossless, "image/png"),
            (false, true) => return Err(too_large()),
            (false, false) => (
                jpeg_that_fits(&picture)?.ok_or_else(too_large)?,
                "image/jpeg",
            ),
        }
    } else {
        (
            jpeg_that_fits(&picture)?.ok_or_else(too_large)?,
            "image/jpeg",
        )
    };
    image_generation::ImageReference::new(bytes, media_type)
        .map_err(|error| internal_error(error.to_string()))
}

/// Whether every pixel of `picture` is fully opaque (one without alpha is).
fn opaque(picture: &image::DynamicImage) -> bool {
    if !picture.color().has_alpha() {
        return true;
    }
    match picture {
        image::DynamicImage::ImageRgba8(rgba) => rgba.pixels().all(|pixel| pixel[3] == u8::MAX),
        image::DynamicImage::ImageLumaA8(luma) => luma.pixels().all(|pixel| pixel[1] == u8::MAX),
        other => other.to_rgba16().pixels().all(|pixel| pixel[3] == u16::MAX),
    }
}

/// `picture` as a JPEG at the first of `UPRIGHT_QUALITIES` that fits under
/// what the Space takes; none when none does.
fn jpeg_that_fits(picture: &image::DynamicImage) -> ApiResult<Option<Vec<u8>>> {
    let rgb = image::DynamicImage::ImageRgb8(picture.to_rgb8());
    for quality in UPRIGHT_QUALITIES {
        let mut jpeg = Vec::new();
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality);
        rgb.write_with_encoder(encoder).map_err(internal_error)?;
        if jpeg.len() <= crate::services::see_through::MAX_IMAGE_BYTES {
            return Ok(Some(jpeg));
        }
    }
    Ok(None)
}

/// The JPEG qualities an opaque picture turned upright is written at, in
/// turn, until one fits: near the original's own first.
const UPRIGHT_QUALITIES: [u8; 3] = [92, 85, 75];

/// What a job's steps call out to, as the site's settings have them: the
/// image provider, and the See-through Space with its name.
pub(super) struct Providers {
    pub(super) generation: image_generation::ImageGenerationConfig,
    pub(super) client: see_through::SeeThroughClient,
    pub(super) space_name: String,
}

#[cfg(test)]
#[path = "input_tests.rs"]
pub(super) mod tests;
