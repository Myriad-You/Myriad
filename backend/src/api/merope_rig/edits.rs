//! 编辑记录：删、换色、调前后、改动法、加件、把像素划给件、挪关节，照记录改形象包，另存为新包并换上。
//!
//! 改包程序是播放器仓库里的 `myriad-figure-edit`（docs/edit-record.md），各端共用这一份。加件的图和划像素的
//! 遮罩按内容另存（`edit_images.rs`），记录里只写它们的 hash。记录总是整份作用在
//! 底包（建好时的包）上；做出来的包带着记录和底包 id（`editRecord`、`editBase`），所以：保存＝整份记录作用在
//! 底包上；重建形象＝把被替换的包带的记录作用到新包上（`bind_imported`）；记录以外的改动（姿势修形、找部件、
//! 站姿）先改底包再照记录做（`pose::rewrite_playback`）。

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use myriad_figure_edit::{EditError, EditRecord, Outcome};
use myriad_merope::RigManifest;
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ApiError, ApiResult, bad_request,
    edit_images::{StoredImages, image_invalid, images_missing, missing_images},
    full_body::{bind_full_body_rig, full_body_set},
    import::ImportedRig,
    internal_error,
    master::{
        MasterProvenance, MasterSlot, manifest_matches_master, master_for, master_from_persona,
    },
    not_found,
    package::{
        bind_and_activate_outfit_rig, load_stored_manifest, package_identity_matches,
        rewrite_texture_urls, rig_revision_conflict, rig_revision_matches,
    },
    require_merope_enabled, require_owner,
};
use crate::{
    middleware::auth::Claims,
    services::{agent::merope, merope_rig},
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveEditsRequest {
    /// The package the editor was opened on: the slot's, or the save is refused.
    asset_id: String,
    /// The whole record, every change since the figure was built.
    record: EditRecord,
}

/// The worn bust's edits.
pub async fn save_edits(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Json(payload): Json<SaveEditsRequest>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    let previous = merope_rig::normalize_asset_id(&payload.asset_id)
        .ok_or_else(|| bad_request("Invalid rig asset id"))?;
    let persona = merope::get_persona(&db).await.map_err(internal_error)?;
    if !rig_revision_matches(
        persona.as_ref().and_then(|row| row.visual_profile.as_ref()),
        Some(&previous),
    ) {
        return Err(rig_revision_conflict());
    }
    let master = persona
        .as_ref()
        .and_then(master_from_persona)
        .ok_or_else(|| not_found("Site portrait is missing"))?;
    let edited = edit_on_base(&previous, &master, payload.record).await?;
    bind_and_activate_outfit_rig(&db, user_id, &edited.asset_id, &master, Some(&previous)).await?;
    Ok(Json(edited.into_json()))
}

/// A full-body set's edits; the panel's bust is never touched.
pub async fn save_full_body_edits(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(outfit_id): Path<String>,
    Json(payload): Json<SaveEditsRequest>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    let previous = merope_rig::normalize_asset_id(&payload.asset_id)
        .ok_or_else(|| bad_request("Invalid rig asset id"))?;
    let persona = merope::get_persona(&db).await.map_err(internal_error)?;
    let set = full_body_set(persona.as_ref(), &outfit_id)?;
    if set.rig_asset_id.as_deref() != Some(previous.as_str()) {
        return Err(rig_revision_conflict());
    }
    let master = persona
        .as_ref()
        .and_then(|row| master_for(row, MasterSlot::FullBody(&outfit_id)))
        .ok_or_else(|| not_found("The full-body set has no picture"))?;
    let edited = edit_on_base(&previous, &master, payload.record).await?;
    bind_full_body_rig(
        &db,
        user_id,
        &outfit_id,
        &edited.asset_id,
        &master,
        Some(&previous),
    )
    .await?;
    Ok(Json(edited.into_json()))
}

/// A stored package made by applying a record.
pub(super) struct Edited {
    pub(super) manifest: RigManifest,
    pub(super) asset_id: String,
    /// One per step; empty when the result is the base itself (a record with no step).
    outcomes: Vec<Outcome>,
}

impl Edited {
    fn into_json(self) -> Value {
        json!({ "manifest": self.manifest, "assetId": self.asset_id, "outcomes": self.outcomes })
    }
}

/// The record `previous` was made with and the base it was made on, when a record made it.
pub(super) fn carried(manifest: &RigManifest) -> ApiResult<Option<(String, EditRecord)>> {
    carried_in(manifest.anime25d_playback.as_ref())
}

fn carried_in(playback: Option<&Value>) -> ApiResult<Option<(String, EditRecord)>> {
    let Some(playback) = playback else {
        return Ok(None);
    };
    let (record, base) = (playback.get("editRecord"), playback.get("editBase"));
    if record.is_none() && base.is_none() {
        return Ok(None);
    }
    let base = base
        .and_then(Value::as_str)
        .and_then(merope_rig::normalize_asset_id)
        .ok_or_else(|| internal_error("stored rig's editBase is not a package id"))?;
    let record = serde_json::from_value(record.cloned().unwrap_or(Value::Null))
        .map_err(|error| internal_error(format!("stored rig's editRecord: {error}")))?;
    Ok(Some((base, record)))
}

/// `record` on the base of `previous` (`previous` itself when no record made it), stored.
async fn edit_on_base(
    previous: &str,
    master: &MasterProvenance,
    record: EditRecord,
) -> ApiResult<Edited> {
    let current = load_stored_manifest(previous).await?;
    if !manifest_matches_master(&current, master)
        || !package_identity_matches(previous, &current).await?
    {
        return Err(rig_revision_conflict());
    }
    let (base, manifest) = match carried(&current)? {
        None => (previous.to_owned(), current),
        Some((base, _)) => {
            let manifest = load_stored_manifest(&base)
                .await
                .map_err(|_| base_missing())?;
            if !manifest_matches_master(&manifest, master)
                || !package_identity_matches(&base, &manifest).await?
            {
                return Err(internal_error("an edited rig's base does not match it"));
            }
            (base, manifest)
        }
    };
    apply_and_store(&base, manifest, record).await
}

/// Applies `record` to the stored package `base` (its manifest given), with the images it names
/// as kept here, checks the result as any package and stores it. A record with no step gives the
/// base back as it is.
pub(super) async fn apply_and_store(
    base: &str,
    manifest: RigManifest,
    record: EditRecord,
) -> ApiResult<Edited> {
    if record.steps.is_empty() {
        let asset_id = base.to_owned();
        return Ok(Edited {
            manifest,
            asset_id,
            outcomes: Vec::new(),
        });
    }
    let missing = missing_images(&record).await;
    if !missing.is_empty() {
        return Err(images_missing(missing));
    }
    let source = serde_json::to_vec(&manifest).map_err(internal_error)?;
    let atlas = merope_rig::read_atlas_bytes(base)
        .await
        .map_err(internal_error)?;
    let base_id = base.to_owned();
    // Decoding, shifting and encoding a large atlas takes a while: off the async workers.
    let (edited, atlas) = tokio::task::spawn_blocking(move || {
        let edited = myriad_figure_edit::apply_with_images(
            &source,
            &atlas,
            &record,
            &base_id,
            &StoredImages,
        );
        (edited, atlas)
    })
    .await
    .map_err(internal_error)?;
    let edited = edited.map_err(edit_refused)?;
    let manifest: RigManifest = serde_json::from_slice(&edited.manifest).map_err(internal_error)?;
    if let Err(error) = manifest.validate() {
        tracing::warn!(?error, "an edit record made an invalid rig");
        return Err(bad_request("The edited figure is not a valid package"));
    }
    let atlas = edited.atlas.unwrap_or(atlas);
    let asset_id =
        merope_rig::package_id_for_manifest(&atlas, &manifest).map_err(internal_error)?;
    let manifest = rewrite_texture_urls(manifest, &asset_id);
    let json = serde_json::to_string_pretty(&manifest).map_err(internal_error)?;
    merope_rig::persist_package(&asset_id, &atlas, &json)
        .await
        .map_err(internal_error)?;
    Ok(Edited {
        manifest,
        asset_id,
        outcomes: edited.outcomes,
    })
}

/// The package an edited one was made on is not here (the figure came from another host with
/// only its edited package): its edits cannot be changed until it is built again.
fn base_missing() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "The figure was edited elsewhere; build it again to edit it here",
            "code": "edit_base_missing"
        })),
    )
}

fn edit_refused(error: EditError) -> ApiError {
    match error {
        EditError::Basis => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "The edit record was made on another portrait",
                "code": "edit_record_basis_changed"
            })),
        ),
        EditError::Record(message) => bad_request(&format!("Invalid edit record: {message}")),
        EditError::Image(message) => image_invalid(&message),
        EditError::Manifest(_) | EditError::Atlas(_) | EditError::Edited => internal_error(error),
    }
}

/// The playback of an upload, without what only an edit record writes.
pub(super) fn without_edit_fields(mut playback: Value) -> Value {
    if let Some(object) = playback.as_object_mut() {
        object.remove("editRecord");
        object.remove("editBase");
    }
    playback
}

/// Binds a figure built again for `slot` (`imported`, made the bound package). The record the
/// slot's package carries goes on the new package first, unless the portrait changed (the record
/// is void then); the result is bound only while the package it replaces is still the slot's,
/// and tried again on the one that took its place meanwhile (a part search saving, say).
pub(super) async fn bind_imported(
    db: &DatabaseConnection,
    imported: &mut ImportedRig,
    slot: MasterSlot<'_>,
) -> ApiResult<()> {
    let (built_id, built) = (imported.asset_id.clone(), imported.manifest.clone());
    let mut tries = 0;
    loop {
        tries += 1;
        let (expected, record) = record_to_replay(db, slot, &built_id, &built).await?;
        let (asset_id, manifest) = match record {
            Some(record) => {
                let edited = apply_and_store(&built_id, built.clone(), record).await?;
                (edited.asset_id, edited.manifest)
            }
            None => (built_id.clone(), built.clone()),
        };
        let (user, master) = (imported.user_id, &imported.master);
        let bound = match slot {
            MasterSlot::WornBust => {
                bind_and_activate_outfit_rig(db, user, &asset_id, master, expected.as_deref()).await
            }
            MasterSlot::FullBody(outfit) => {
                bind_full_body_rig(db, user, outfit, &asset_id, master, expected.as_deref()).await
            }
        };
        match bound {
            // Only another package taking the slot is worth another go; a changed portrait is not.
            Err((status, Json(body)))
                if status == StatusCode::CONFLICT
                    && body["code"] == "rig_asset_changed"
                    && expected.is_some()
                    && tries < 3 =>
            {
                continue;
            }
            Err(error) => return Err(error),
            Ok(()) => {
                imported.asset_id = asset_id;
                imported.manifest = manifest;
                return Ok(());
            }
        }
    }
}

/// The package a figure built for `slot` replaces, to bind against, and the record to apply
/// first. Nothing to bind against when the slot's package carries no record that still applies:
/// an import takes the slot as it always has.
async fn record_to_replay(
    db: &DatabaseConnection,
    slot: MasterSlot<'_>,
    built_id: &str,
    built: &RigManifest,
) -> ApiResult<(Option<String>, Option<EditRecord>)> {
    let persona = merope::get_persona(db).await.map_err(internal_error)?;
    let current = match slot {
        MasterSlot::WornBust => myriad_merope::active_outfit_rig_asset_id(
            persona.as_ref().and_then(|row| row.visual_profile.as_ref()),
        ),
        MasterSlot::FullBody(outfit) => full_body_set(persona.as_ref(), outfit)
            .ok()
            .and_then(|set| set.rig_asset_id),
    };
    let Some(current) = current.filter(|current| current != built_id) else {
        return Ok((None, None));
    };
    // Unreadable, it may have carried a record: bound only while it is still the slot's.
    let Ok(replaced) = load_stored_manifest(&current).await else {
        return Ok((Some(current), None));
    };
    let Some((_, record)) = carried(&replaced)? else {
        return Ok((None, None));
    };
    if built.source_master_asset_id.as_deref() != Some(record.basis.source_master_asset_id.as_str())
    {
        return Ok((None, None));
    }
    Ok((Some(current), Some(record)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_names_the_package_and_gives_a_whole_record() {
        let request = |extra: Value| {
            let mut body = json!({
                "assetId": "a".repeat(64),
                "record": { "recordVersion": 1, "basis": { "sourceMasterAssetId": "m" }, "steps": [
                    { "op": "remove", "target": "earwear" }
                ] }
            });
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<SaveEditsRequest>(body)
        };
        assert!(request(json!({})).is_ok());
        assert!(request(json!({ "corrections": [] })).is_err());
        assert!(request(json!({ "record": { "recordVersion": 1, "steps": [] } })).is_err());
    }

    #[test]
    fn a_save_takes_added_pieces_assigned_pixels_and_moved_joints() {
        let (image, mask) = ("a".repeat(64), "b".repeat(64));
        let body = json!({
            "assetId": "a".repeat(64),
            "record": { "recordVersion": 1, "basis": { "sourceMasterAssetId": "m" }, "steps": [
                { "op": "add", "target": "headwear:clip-star@l", "label": "星星发夹", "image": image,
                  "x": 12, "y": 30, "mount": "front-hair", "above": "front-hair" },
                { "op": "assign", "target": "objects:brooch", "label": "胸针", "from": "topwear",
                  "mask": mask, "x": 380, "y": 520, "mount": "torso" },
                { "op": "joint", "target": "elbowL", "x": 212.5, "y": 640 }
            ] }
        });
        let request: SaveEditsRequest = serde_json::from_value(body).unwrap();
        assert_eq!(request.record.steps.len(), 3);
        assert_eq!(request.record.images(), [image.as_str(), mask.as_str()]);
    }

    #[test]
    fn an_upload_cannot_bring_what_only_a_record_writes() {
        let playback = json!({ "kind": "k", "editRecord": {}, "editBase": "b", "layers": [] });
        assert_eq!(
            without_edit_fields(playback),
            json!({ "kind": "k", "layers": [] })
        );
        assert_eq!(without_edit_fields(json!(null)), json!(null));
    }

    #[test]
    fn a_package_no_record_made_carries_none() {
        let mut playback = json!({ "kind": "anime25d", "layers": [] });
        assert!(carried_in(None).unwrap().is_none());
        assert!(carried_in(Some(&playback)).unwrap().is_none());
        playback["editBase"] = json!("B".repeat(64));
        playback["editRecord"] =
            json!({ "recordVersion": 1, "basis": { "sourceMasterAssetId": "m" }, "steps": [] });
        let (base, record) = carried_in(Some(&playback)).unwrap().unwrap();
        assert_eq!(base, "b".repeat(64));
        assert_eq!(record.basis.source_master_asset_id, "m");
        playback["editBase"] = json!("not an id");
        assert!(carried_in(Some(&playback)).is_err());
        playback["editBase"] = json!("b".repeat(64));
        playback["editRecord"] = json!({ "steps": [] });
        assert!(carried_in(Some(&playback)).is_err());
    }
}
