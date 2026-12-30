//! A finished figure brought in as a `.chara` file and made a set in the wardrobe.
//!
//! The file is a zip with the package's two files at its root, `manifest.json` and `atlas.png`.
//! It carries no portrait, and here a figure plays only on the portrait it names, so the page
//! sends the figure at rest beside it: that picture becomes the set's portrait and the package is
//! made to name it. Naming it changes the package's id. A set that already has a picture or a
//! figure is never written over.

use std::io::{Cursor, Read, Seek};

use axum::{
    Extension, Json,
    body::Bytes,
    extract::{Multipart, Path, State},
    http::StatusCode,
};
use myriad_merope::{BustPortraitRefusal, CharacterAssetProfile, RigManifest};
use sea_orm::{DatabaseConnection, TransactionTrait};
use serde_json::{Value, json};
use zip::{ZipArchive, result::ZipError};

use super::{
    ApiError, ApiResult, bad_request,
    full_body::{finish, lock_persona, save_visual_profile},
    internal_error,
    master::{MasterProvenance, manifest_matches_master},
    not_found,
    package::rewrite_texture_urls,
    portrait_upload::{MAX_PORTRAIT_BYTES, persist_uploaded_portrait, uploaded_portrait_reference},
    require_merope_enabled, require_owner,
};
use crate::{
    middleware::auth::Claims,
    services::{agent::merope, merope_rig},
};

/// The most a `.chara` may be as sent.
const MAX_CHARA_BYTES: usize = 80 * 1024 * 1024;
/// The whole request: the file, the picture and what multipart puts around them.
pub(super) const MAX_BODY_BYTES: usize = MAX_CHARA_BYTES + MAX_PORTRAIT_BYTES + 1024 * 1024;
/// The most either file in it may be, unpacked.
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ATLAS_BYTES: u64 = 80 * 1024 * 1024;
/// The atlas's sides, and what decoding it may take.
const MAX_ATLAS_SIDE: u32 = 16_384;
const MAX_ATLAS_DECODED: u64 = 512 * 1024 * 1024;

fn refused(code: &str, message: &str) -> ApiError {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": message, "code": code })),
    )
}

fn not_one() -> ApiError {
    refused("chara_invalid", "The file is not a readable figure package")
}

fn too_large() -> ApiError {
    refused("chara_too_large", "The figure package is too large")
}

fn unsupported() -> ApiError {
    refused(
        "chara_unsupported",
        "This site cannot play this kind of figure package",
    )
}

fn taken() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "The outfit already has a picture or a figure",
            "code": "chara_outfit_taken"
        })),
    )
}

/// The manifest and the atlas in a `.chara`.
fn unpack(file: &[u8]) -> ApiResult<(Vec<u8>, Vec<u8>)> {
    let mut zip = ZipArchive::new(Cursor::new(file)).map_err(|_| not_one())?;
    let manifest = entry(&mut zip, merope_rig::MANIFEST_FILENAME, MAX_MANIFEST_BYTES)?;
    let atlas = entry(&mut zip, merope_rig::ATLAS_FILENAME, MAX_ATLAS_BYTES)?;
    Ok((manifest, atlas))
}

fn entry(zip: &mut ZipArchive<impl Read + Seek>, name: &str, most: u64) -> ApiResult<Vec<u8>> {
    let file = zip.by_name(name).map_err(|error| {
        if !matches!(error, ZipError::FileNotFound) {
            tracing::warn!(%error, name, "a figure package cannot be unpacked");
        }
        not_one()
    })?;
    let mut bytes = Vec::new();
    // Measured by what comes out, whatever the file says of its size.
    file.take(most + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| not_one())?;
    if bytes.len() as u64 > most {
        return Err(too_large());
    }
    Ok(bytes)
}

/// The package in `file`, checked to be one the site plays: a valid figure with a playback, on one
/// atlas that decodes whole. Players go by the picture and not by the size named for it, so a figure
/// that names another plays all the same: the picture's own size is what is kept.
pub(super) fn read_package(file: &[u8]) -> ApiResult<(RigManifest, Vec<u8>)> {
    let (manifest, atlas) = unpack(file)?;
    let mut manifest: RigManifest = serde_json::from_slice(&manifest).map_err(|error| {
        tracing::warn!(%error, "an uploaded figure's manifest does not read");
        not_one()
    })?;
    if let Err(error) = manifest.validate() {
        tracing::warn!(%error, "an uploaded figure is not one this site plays");
        return Err(unsupported());
    }
    if manifest.textures.len() != 1 || manifest.anime25d_playback.is_none() {
        return Err(unsupported());
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(&atlas), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ATLAS_SIDE);
    limits.max_image_height = Some(MAX_ATLAS_SIDE);
    limits.max_alloc = Some(MAX_ATLAS_DECODED);
    reader.limits(limits);
    let pixels = reader.decode().map_err(|error| match error {
        image::ImageError::Limits(_) => too_large(),
        _ => not_one(),
    })?;
    manifest.textures[0].width = pixels.width();
    manifest.textures[0].height = pixels.height();
    Ok((manifest, atlas))
}

/// `manifest` made to descend from the portrait at `portrait`, which was not generated.
pub(super) fn on_portrait(mut manifest: RigManifest, portrait: &str) -> ApiResult<RigManifest> {
    manifest.source_master_asset_id = Some(portrait.to_owned());
    manifest.source_generation_fingerprint = None;
    let master = MasterProvenance {
        profile: manifest.profile,
        asset_id: portrait.to_owned(),
        generation_fingerprint: None,
        gender: String::new(),
        outfit_id: None,
    };
    if manifest_matches_master(&manifest, &master) {
        Ok(manifest)
    } else {
        Err(unsupported())
    }
}

/// The set the figure goes into: there, of the figure's kind, not worn, and with nothing in it.
pub(super) fn check_set(
    profile: Option<&Value>,
    outfit_id: &str,
    kind: CharacterAssetProfile,
) -> ApiResult<()> {
    let item = profile
        .and_then(|profile| profile.get("wardrobe"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(outfit_id))
        .ok_or_else(|| not_found("The outfit is missing"))?;
    if myriad_merope::is_full_body_item(item) != (kind == CharacterAssetProfile::FullBody) {
        return Err(bad_request(
            "The outfit and the figure are of different kinds",
        ));
    }
    let held = |key: &str| item.get(key).is_some_and(|value| !value.is_null());
    let worn = profile
        .and_then(|profile| profile.get("activeOutfitId"))
        .and_then(Value::as_str)
        == Some(outfit_id);
    if worn || held("portraitAssetId") || held("rigAssetId") {
        return Err(taken());
    }
    Ok(())
}

/// Puts the portrait and the package into the set, both or neither.
pub(super) fn fill_set(
    profile: &mut Value,
    outfit_id: &str,
    kind: CharacterAssetProfile,
    portrait: &str,
    asset_id: &str,
) -> ApiResult<()> {
    check_set(Some(profile), outfit_id, kind)?;
    if kind == CharacterAssetProfile::FullBody {
        let filled =
            myriad_merope::bind_full_body_outfit_portrait(profile, outfit_id, portrait, None)
                && myriad_merope::bind_full_body_outfit_rig(profile, outfit_id, asset_id);
        return if filled {
            Ok(())
        } else {
            Err(internal_error("the set did not take its figure"))
        };
    }
    myriad_merope::bind_bust_outfit_portrait(profile, outfit_id, portrait).map_err(|refusal| {
        match refusal {
            BustPortraitRefusal::Missing => not_found("The outfit is missing"),
            BustPortraitRefusal::Worn => taken(),
            BustPortraitRefusal::Invalid => internal_error("the stored portrait is not an asset"),
        }
    })?;
    let item = profile["wardrobe"]
        .as_array_mut()
        .into_iter()
        .flatten()
        .find(|item| item.get("id").and_then(Value::as_str) == Some(outfit_id))
        .ok_or_else(|| not_found("The outfit is missing"))?;
    item["rigAssetId"] = json!(asset_id);
    Ok(())
}

/// The two fields of the upload: `package`, the `.chara`, and `image`, the figure at rest.
async fn read_upload(mut multipart: Multipart) -> ApiResult<(Bytes, Bytes)> {
    let (mut package, mut picture) = (None, None);
    while let Some(field) = multipart.next_field().await.map_err(|error| {
        tracing::warn!(%error, "invalid figure upload");
        bad_request("Invalid figure upload")
    })? {
        let (slot, most) = match field.name() {
            Some("package") => (&mut package, MAX_CHARA_BYTES),
            Some("image") => (&mut picture, MAX_PORTRAIT_BYTES),
            _ => return Err(bad_request("Figure upload contains an unsupported field")),
        };
        if slot.is_some() {
            return Err(bad_request("Figure upload fields must not be duplicated"));
        }
        let bytes = field.bytes().await.map_err(|error| {
            tracing::warn!(%error, "a figure upload stopped");
            bad_request("Invalid figure upload")
        })?;
        if bytes.len() > most {
            return Err(too_large());
        }
        *slot = Some(bytes);
    }
    package
        .zip(picture)
        .ok_or_else(|| bad_request("Figure upload is missing the package or its picture"))
}

pub async fn upload_chara(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(outfit_id): Path<String>,
    multipart: Multipart,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    let (package, picture) = read_upload(multipart).await?;
    // Unpacking and decoding a large atlas takes a while: off the async workers.
    let (manifest, atlas) = tokio::task::spawn_blocking(move || read_package(&package))
        .await
        .map_err(internal_error)??;
    let kind = manifest.profile;
    // Said before anything is stored; checked again under the lock.
    let persona = merope::get_persona(&db).await.map_err(internal_error)?;
    check_set(
        persona.as_ref().and_then(|row| row.visual_profile.as_ref()),
        &outfit_id,
        kind,
    )?;
    // Refused before its picture is kept, when no portrait would make it playable.
    let manifest = on_portrait(manifest, "/portrait")?;

    let reference = uploaded_portrait_reference(picture)?;
    let url = persist_uploaded_portrait(&db, user_id, reference).await?;
    let origins = crate::services::media::configured_origins().await;
    let portrait = crate::services::media::normalize_local_url(&db, &url, &origins)
        .await
        .map_err(|error| internal_error(error.to_string()))?;
    let manifest = on_portrait(manifest, &portrait)?;
    let asset_id =
        merope_rig::package_id_for_manifest(&atlas, &manifest).map_err(internal_error)?;
    let manifest = rewrite_texture_urls(manifest, &asset_id);
    let stored = serde_json::to_string_pretty(&manifest).map_err(internal_error)?;
    merope_rig::persist_package(&asset_id, &atlas, &stored)
        .await
        .map_err(internal_error)?;

    let transaction = db.begin().await.map_err(internal_error)?;
    let written = async {
        let row = lock_persona(&transaction).await?;
        let mut profile = row.visual_profile.clone().unwrap_or_else(|| json!({}));
        fill_set(&mut profile, &outfit_id, kind, &portrait, &asset_id)?;
        crate::services::media::bind_persona(
            &transaction,
            row.portrait_asset_id.as_deref(),
            row.avatar_asset_id.as_deref(),
            Some(&profile),
            &origins,
        )
        .await
        .map_err(|error| internal_error(error.to_string()))?;
        save_visual_profile(&transaction, row, profile, user_id).await
    }
    .await;
    finish(transaction, written).await?;
    Ok(Json(
        json!({ "portraitUrl": portrait, "assetId": asset_id }),
    ))
}
