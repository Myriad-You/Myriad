//! A figure's versions: the packages made from the portrait it plays, newest first, and putting
//! an older one back in its place.
//!
//! Packages are named by their content and never deleted (an edited package names its base, a
//! step back names an old one), so a figure's versions are simply the stored packages that
//! descend from its portrait, found on disk. Nothing records them apart.

use std::{
    collections::HashMap,
    path::Path as FsPath,
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use myriad_merope::{CharacterAssetProfile, RigSize};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    ApiError, ApiResult, bad_request,
    full_body::{bind_full_body_rig, full_body_set},
    internal_error,
    master::{MasterProvenance, MasterSlot, manifest_matches_master, master_for},
    not_found,
    package::{
        bind_and_activate_outfit_rig, load_stored_manifest, package_identity_matches,
        rewrite_texture_urls, rig_revision_conflict,
    },
    require_merope_enabled, require_owner,
};
use crate::{
    middleware::auth::Claims,
    services::{agent::merope, merope_rig},
};

/// The most versions a list gives (the current one is always among them).
const VERSIONS_SHOWN: usize = 12;

/// A slot's portrait and the package it plays now.
pub(super) struct SlotFigure {
    pub(super) master: MasterProvenance,
    pub(super) current: Option<String>,
}

pub(super) async fn slot_figure(
    db: &DatabaseConnection,
    slot: MasterSlot<'_>,
) -> ApiResult<SlotFigure> {
    let persona = merope::get_persona(db).await.map_err(internal_error)?;
    let current = match slot {
        MasterSlot::WornBust => myriad_merope::active_outfit_rig_asset_id(
            persona.as_ref().and_then(|row| row.visual_profile.as_ref()),
        ),
        MasterSlot::FullBody(outfit) => full_body_set(persona.as_ref(), outfit)?.rig_asset_id,
    };
    let master = persona
        .as_ref()
        .and_then(|row| master_for(row, slot))
        .ok_or_else(|| match slot {
            MasterSlot::WornBust => not_found("Site portrait is missing"),
            MasterSlot::FullBody(_) => not_found("The full-body set has no picture"),
        })?;
    Ok(SlotFigure { master, current })
}

/// What a stored package says of where it comes from, read once: packages never change.
#[derive(Clone, Debug, PartialEq)]
struct Summary {
    profile: CharacterAssetProfile,
    contract_version: Option<u16>,
    source_master: Option<String>,
    fingerprint: Option<String>,
    canvas: (f32, f32),
    /// Steps of the record that made it, sleeve marks not counted; 0 when none did.
    steps: usize,
    made: SystemTime,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Head {
    #[serde(default)]
    character_asset_contract_version: Option<u16>,
    #[serde(default)]
    profile: CharacterAssetProfile,
    #[serde(default)]
    source_master_asset_id: Option<String>,
    #[serde(default)]
    source_generation_fingerprint: Option<String>,
    canvas: RigSize,
    #[serde(default)]
    anime25d_playback: Option<PlaybackHead>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlaybackHead {
    #[serde(default)]
    edit_record: Option<RecordHead>,
}

#[derive(Deserialize)]
struct RecordHead {
    #[serde(default)]
    steps: Vec<StepHead>,
}

#[derive(Deserialize)]
struct StepHead {
    #[serde(default)]
    op: String,
}

fn summary_of(manifest: &[u8], made: SystemTime) -> Option<Summary> {
    let head: Head = serde_json::from_slice(manifest).ok()?;
    Some(Summary {
        profile: head.profile,
        contract_version: head.character_asset_contract_version,
        source_master: head.source_master_asset_id,
        fingerprint: head.source_generation_fingerprint,
        canvas: (head.canvas.width, head.canvas.height),
        steps: head
            .anime25d_playback
            .and_then(|playback| playback.edit_record)
            // A sleeve marked goes with its garment's colour: no change a person made of its own.
            .map_or(0, |record| {
                record
                    .steps
                    .iter()
                    .filter(|step| step.op != "region")
                    .count()
            }),
        made,
    })
}

/// [`manifest_matches_master`] on what a summary keeps; the package is checked whole when used.
fn descends_from(summary: &Summary, master: &MasterProvenance) -> bool {
    let contract = master.profile.contract();
    summary.profile == master.profile
        && summary.contract_version == Some(contract.contract_version)
        && summary.source_master.as_deref() == Some(master.asset_id.as_str())
        && summary.fingerprint == master.generation_fingerprint
        && (summary.canvas.0 - contract.canvas_width).abs() <= 0.0001
        && (summary.canvas.1 - contract.canvas_height).abs() <= 0.0001
}

fn summaries() -> &'static Mutex<HashMap<String, Summary>> {
    static SUMMARIES: OnceLock<Mutex<HashMap<String, Summary>>> = OnceLock::new();
    SUMMARIES.get_or_init(Default::default)
}

/// Every stored package, with its summary. A package is a directory named by its id holding a
/// finished manifest (`persist_package` moves a whole directory into place); one that does not
/// read is left out, and tried again next time.
fn stored_packages(root: &FsPath) -> Vec<(String, Summary)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(merope_rig::normalize_asset_id)
            .filter(|id| entry.file_name().to_str() == Some(id.as_str()))
        else {
            continue;
        };
        if !entry.path().join(merope_rig::ATLAS_FILENAME).is_file() {
            continue;
        }
        if let Some(summary) = summaries()
            .lock()
            .ok()
            .and_then(|held| held.get(&id).cloned())
        {
            found.push((id, summary));
            continue;
        }
        let path = entry.path().join(merope_rig::MANIFEST_FILENAME);
        let made = std::fs::metadata(&path)
            .and_then(|meta| meta.created().or_else(|_| meta.modified()))
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let Some(summary) = std::fs::read(&path)
            .ok()
            .and_then(|bytes| summary_of(&bytes, made))
        else {
            continue;
        };
        if let Ok(mut held) = summaries().lock() {
            held.insert(id.clone(), summary.clone());
        }
        found.push((id, summary));
    }
    found
}

/// The newest of `found` that descend from `master`, newest first, at most [`VERSIONS_SHOWN`],
/// with `current` among them wherever it falls.
fn versions_of(
    mut found: Vec<(String, Summary)>,
    master: &MasterProvenance,
    current: Option<&str>,
) -> Vec<(String, Summary)> {
    found.retain(|(_, summary)| descends_from(summary, master));
    found.sort_by(|(a_id, a), (b_id, b)| b.made.cmp(&a.made).then_with(|| a_id.cmp(b_id)));
    let current_at = current.and_then(|id| found.iter().position(|(found, _)| found == id));
    let mut shown: Vec<_> = found.iter().take(VERSIONS_SHOWN).cloned().collect();
    if let Some(at) = current_at.filter(|at| *at >= VERSIONS_SHOWN) {
        shown.pop();
        shown.push(found[at].clone());
    }
    shown
}

async fn versions_json(db: &DatabaseConnection, slot: MasterSlot<'_>) -> ApiResult<Json<Value>> {
    let figure = slot_figure(db, slot).await?;
    let found = tokio::task::spawn_blocking(|| stored_packages(&merope_rig::rig_root()))
        .await
        .map_err(internal_error)?;
    let shown = versions_of(found, &figure.master, figure.current.as_deref());
    let versions: Vec<Value> = shown
        .into_iter()
        .map(|(asset_id, summary)| {
            json!({
                "assetId": asset_id,
                "madeAt": chrono::DateTime::<chrono::Utc>::from(summary.made).to_rfc3339(),
                "editSteps": summary.steps,
            })
        })
        .collect();
    Ok(Json(
        json!({ "current": figure.current, "versions": versions }),
    ))
}

/// The worn bust's versions.
pub async fn list_versions(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    versions_json(&db, MasterSlot::WornBust).await
}

/// A full-body set's versions.
pub async fn list_full_body_versions(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(outfit_id): Path<String>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    versions_json(&db, MasterSlot::FullBody(&outfit_id)).await
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UseVersionRequest {
    /// The package the slot plays now, as the page last saw it.
    asset_id: String,
    /// The version to put in its place.
    version: String,
}

/// Puts an older version of the worn bust back.
pub async fn use_version(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Json(payload): Json<UseVersionRequest>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    use_on(&db, user_id, MasterSlot::WornBust, payload).await
}

/// Puts an older version of a full-body set back.
pub async fn use_full_body_version(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(outfit_id): Path<String>,
    Json(payload): Json<UseVersionRequest>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    use_on(&db, user_id, MasterSlot::FullBody(&outfit_id), payload).await
}

async fn use_on(
    db: &DatabaseConnection,
    user_id: i32,
    slot: MasterSlot<'_>,
    payload: UseVersionRequest,
) -> ApiResult<Json<Value>> {
    let previous = merope_rig::normalize_asset_id(&payload.asset_id)
        .ok_or_else(|| bad_request("Invalid rig asset id"))?;
    let version = merope_rig::normalize_asset_id(&payload.version)
        .ok_or_else(|| bad_request("Invalid rig asset id"))?;
    let figure = slot_figure(db, slot).await?;
    if figure.current.as_deref() != Some(previous.as_str()) {
        return Err(rig_revision_conflict());
    }
    let manifest = load_stored_manifest(&version)
        .await
        .map_err(|_| version_unavailable())?;
    if !manifest_matches_master(&manifest, &figure.master)
        || !matches!(package_identity_matches(&version, &manifest).await, Ok(true))
    {
        return Err(version_unavailable());
    }
    if version != previous {
        match slot {
            MasterSlot::WornBust => {
                bind_and_activate_outfit_rig(db, user_id, &version, &figure.master, Some(&previous))
                    .await?
            }
            MasterSlot::FullBody(outfit) => {
                bind_full_body_rig(
                    db,
                    user_id,
                    outfit,
                    &version,
                    &figure.master,
                    Some(&previous),
                )
                .await?
            }
        }
    }
    let manifest = rewrite_texture_urls(manifest, &version);
    Ok(Json(json!({ "manifest": manifest, "assetId": version })))
}

/// The version asked for is not one of this figure's (its portrait changed since it was listed).
fn version_unavailable() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "That version is not one of this figure's now",
            "code": "rig_version_unavailable"
        })),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn master() -> MasterProvenance {
        MasterProvenance {
            profile: CharacterAssetProfile::Bust,
            asset_id: "portrait".into(),
            generation_fingerprint: Some("f".repeat(64)),
            gender: "female".into(),
            outfit_id: Some("default".into()),
        }
    }

    fn head(master_id: &str, record: Option<Value>) -> Vec<u8> {
        let contract = CharacterAssetProfile::Bust.contract();
        let mut playback = json!({ "kind": "anime25d", "layers": [{ "name": "a", "x": 0.1 }] });
        if let Some(record) = record {
            playback["editRecord"] = record;
            playback["editBase"] = json!("b".repeat(64));
        }
        serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "characterAssetContractVersion": contract.contract_version,
            "sourceMasterAssetId": master_id,
            "sourceGenerationFingerprint": "f".repeat(64),
            "canvas": { "width": contract.canvas_width, "height": contract.canvas_height },
            "bones": [], "parts": [], "textures": [],
            "anime25dPlayback": playback,
        }))
        .unwrap()
    }

    #[test]
    fn a_summary_reads_where_a_package_comes_from_and_its_record() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let plain = summary_of(&head("portrait", None), at).unwrap();
        assert!(descends_from(&plain, &master()));
        assert_eq!(plain.steps, 0);
        let record = json!({ "recordVersion": 1, "basis": { "sourceMasterAssetId": "portrait" },
            "steps": [{ "op": "remove", "target": "earwear" }, { "op": "remove", "target": "x" },
                { "op": "region", "target": "topwear", "layer": "handwear-l" }] });
        assert_eq!(
            summary_of(&head("portrait", Some(record)), at)
                .unwrap()
                .steps,
            2
        );
        assert!(!descends_from(
            &summary_of(&head("other", None), at).unwrap(),
            &master()
        ));
        let mut full = master();
        full.profile = CharacterAssetProfile::FullBody;
        assert!(!descends_from(&plain, &full));
        assert!(summary_of(b"not json", at).is_none());
    }

    #[test]
    fn versions_are_newest_first_and_keep_the_current_one() {
        let at = |secs| {
            let mut summary = summary_of(&head("portrait", None), SystemTime::UNIX_EPOCH).unwrap();
            summary.made = SystemTime::UNIX_EPOCH + Duration::from_secs(secs);
            summary
        };
        let other = summary_of(&head("other", None), SystemTime::UNIX_EPOCH).unwrap();
        let mut found: Vec<(String, Summary)> =
            (0..20).map(|n| (format!("{n:064x}"), at(n))).collect();
        found.push(("e".repeat(64), other));
        let shown = versions_of(found.clone(), &master(), None);
        assert_eq!(shown.len(), VERSIONS_SHOWN);
        assert_eq!(shown[0].0, format!("{:064x}", 19));
        assert!(shown.iter().all(|(id, _)| *id != "e".repeat(64)));
        let oldest = format!("{:064x}", 0);
        let shown = versions_of(found, &master(), Some(&oldest));
        assert_eq!(shown.len(), VERSIONS_SHOWN);
        assert_eq!(shown.last().unwrap().0, oldest);
    }

    #[test]
    fn using_a_version_names_the_one_played_and_the_one_wanted() {
        let id = "a".repeat(64);
        let ok = serde_json::from_value::<UseVersionRequest>(
            json!({ "assetId": id, "version": "b".repeat(64) }),
        );
        assert!(ok.is_ok());
        assert!(serde_json::from_value::<UseVersionRequest>(json!({ "assetId": id })).is_err());
        assert!(
            serde_json::from_value::<UseVersionRequest>(
                json!({ "assetId": id, "version": id, "record": {} })
            )
            .is_err()
        );
    }
}
