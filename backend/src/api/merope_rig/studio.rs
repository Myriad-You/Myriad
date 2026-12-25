//! What the desktop studio reads of the site owner's figures: the figures that can be edited
//! here, with the package each plays and the package its edits are made on, and any of their
//! packages' manifests. Atlases come from the public `/assets/{id}`; edits are saved through
//! `/edits` (`edits.rs`) and versions through `/versions` (`versions.rs`), as the site's own
//! page does.
//!
//! A package's id is the site's (docs/format.md §1.3 over the manifest as the site reads it into
//! its typed form, `package_id_for_manifest`). A manifest is served as exactly that form, written
//! canonically, so a reader taking §1.3 over the bytes it got names the package the same way: a
//! manifest file the site wrote itself keeps 32-bit numbers in their short spelling, which read
//! back as 64-bit numbers hash otherwise.

use axum::{
    Extension, Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use myriad_merope::RigManifest;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};

use super::{
    ApiResult, bad_request,
    edits::carried,
    internal_error,
    master::{MasterProvenance, MasterSlot, manifest_matches_master, master_for},
    not_found,
    package::{load_stored_manifest, package_identity_matches, rewrite_texture_urls},
    require_merope_enabled, require_owner,
};
use crate::{
    middleware::auth::Claims,
    models::entities::agent_persona,
    services::{agent::merope, merope_rig},
};

/// The manifest of package `asset_id` as served: the typed manifest, its atlas at the site's
/// public URL, in canonical JSON. §1.3 over these bytes gives `asset_id`.
pub(super) fn served_manifest_bytes(
    manifest: RigManifest,
    asset_id: &str,
) -> serde_json::Result<Vec<u8>> {
    let manifest = rewrite_texture_urls(manifest, asset_id);
    Ok(myriad_persona_sync::canonical::canonical_bytes(
        &serde_json::to_value(&manifest)?,
    ))
}

/// One figure the studio can edit: a slot, what it is called, and its portrait.
struct Slot<'a> {
    slot: MasterSlot<'a>,
    outfit_id: &'a str,
    item: Option<&'a Value>,
    worn: bool,
    master: MasterProvenance,
    current: Option<String>,
}

/// The figures that can be edited here: the worn bust, and every full-body set with a picture.
fn slots(persona: &agent_persona::Model) -> Vec<Slot<'_>> {
    let profile = persona.visual_profile.as_ref();
    let text = |key: &str| {
        profile
            .and_then(|value| value.get(key))
            .and_then(Value::as_str)
    };
    let items: Vec<&Value> = profile
        .and_then(|value| value.get("wardrobe"))
        .and_then(Value::as_array)
        .map(|items| items.iter().collect())
        .unwrap_or_default();
    let item_of = |id: &str| {
        items
            .iter()
            .copied()
            .find(|item| item.get("id").and_then(Value::as_str) == Some(id))
    };
    let mut found = Vec::new();
    if let (Some(master), Some(worn)) = (
        master_for(persona, MasterSlot::WornBust),
        text("activeOutfitId"),
    ) {
        found.push(Slot {
            slot: MasterSlot::WornBust,
            outfit_id: worn,
            item: item_of(worn),
            worn: true,
            master,
            current: myriad_merope::active_outfit_rig_asset_id(profile),
        });
    }
    for item in &items {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !myriad_merope::is_full_body_item(item) {
            continue;
        }
        let slot = MasterSlot::FullBody(id);
        let Some(master) = master_for(persona, slot) else {
            continue;
        };
        found.push(Slot {
            slot,
            outfit_id: id,
            item: Some(item),
            worn: text("activeFullBodyOutfitId") == Some(id),
            master,
            current: myriad_merope::full_body_outfit(profile, id).and_then(|set| set.rig_asset_id),
        });
    }
    found
}

/// The package a slot plays, when it is still of its portrait, and the package its edits are
/// made on (itself, when no record made it).
async fn playing(slot: &Slot<'_>) -> ApiResult<Option<(String, String)>> {
    let Some(asset_id) = slot.current.clone() else {
        return Ok(None);
    };
    let Ok(manifest) = load_stored_manifest(&asset_id).await else {
        return Ok(None);
    };
    if !manifest_matches_master(&manifest, &slot.master)
        || !matches!(
            package_identity_matches(&asset_id, &manifest).await,
            Ok(true)
        )
    {
        return Ok(None);
    }
    let Ok(found) = carried(&manifest) else {
        return Ok(None);
    };
    let base = found.map_or_else(|| asset_id.clone(), |(base, _)| base);
    Ok(Some((asset_id, base)))
}

/// Whether the edit program linked here reads `step`.
fn takes(step: &Value) -> bool {
    serde_json::from_value::<myriad_figure_edit::EditRecord>(json!({
        "recordVersion": 1,
        "basis": { "sourceMasterAssetId": "portrait" },
        "steps": [step],
    }))
    .is_ok()
}

/// The kinds of change the edit program linked here takes, by the step's `op` (`tint`: a `recolor`
/// with one). A record with any other is refused whole, so a studio whose own program is newer
/// says so before saving instead. Asked of the program, so none is named before it is taken; a kind
/// new to the program needs a sample here too.
fn accepted_edits() -> &'static [&'static str] {
    static ACCEPTED: std::sync::LazyLock<Vec<&'static str>> = std::sync::LazyLock::new(|| {
        let hash = "0".repeat(64);
        let recolor =
            json!({ "op": "recolor", "target": "a", "hue": 0, "saturation": 0, "lightness": 0 });
        let mut tint = recolor.clone();
        tint["tint"] = json!({ "color": "#000000", "strength": 100 });
        [
            ("remove", json!({ "op": "remove", "target": "a" })),
            ("recolor", recolor),
            ("tint", tint),
            (
                "order",
                json!({ "op": "order", "target": "a", "above": "b" }),
            ),
            (
                "motion",
                json!({ "op": "motion", "target": "a", "motion": null }),
            ),
            (
                "add",
                json!({ "op": "add", "target": "a", "label": "a", "image": hash, "x": 0, "y": 0,
                "mount": "b", "above": "b" }),
            ),
            (
                "assign",
                json!({ "op": "assign", "target": "a", "from": "b", "mask": hash, "x": 0, "y": 0 }),
            ),
            (
                "joint",
                json!({ "op": "joint", "target": "elbowL", "x": 0, "y": 0 }),
            ),
            (
                "replace",
                json!({ "op": "replace", "target": "a", "of": hash, "image": hash }),
            ),
            (
                "rename",
                json!({ "op": "rename", "target": "a", "label": "b" }),
            ),
            (
                "region",
                json!({ "op": "region", "target": "a", "layer": "b", "mask": hash, "x": 0, "y": 0 }),
            ),
            (
                "hold",
                json!({ "op": "hold", "target": "a", "side": "L", "out": 0, "up": 0 }),
            ),
            (
                "chain",
                json!({ "op": "chain", "target": "a", "chains": null }),
            ),
            (
                "strands",
                json!({ "op": "strands", "target": "a", "strands": [] }),
            ),
            (
                "arm",
                json!({ "op": "arm", "target": "a", "side": "L", "pose": "raised",
                "joint": "elbow", "x": 0, "y": 0 }),
            ),
            (
                "anchor",
                json!({ "op": "anchor", "target": "neckPivot", "x": 0, "y": 0 }),
            ),
            (
                "turn",
                json!({ "op": "turn", "target": "a", "way": "plus", "x": 0, "y": 0, "wide": 1,
                "high": 1 }),
            ),
        ]
        .into_iter()
        .filter(|(_, step)| takes(step))
        .map(|(name, _)| name)
        .collect()
    });
    &ACCEPTED
}

fn routes(slot: MasterSlot<'_>) -> (String, String) {
    let prefix = match slot {
        MasterSlot::WornBust => "/api/merope/rig".to_owned(),
        MasterSlot::FullBody(id) => {
            format!("/api/merope/rig/full-body/{}", urlencoding::encode(id))
        }
    };
    (format!("{prefix}/edits"), format!("{prefix}/versions"))
}

/// GET `/studio/figures`.
pub async fn studio_figures(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    let persona = merope::get_persona(&db).await.map_err(internal_error)?;
    let mut figures = Vec::new();
    for slot in persona.as_ref().map(slots).unwrap_or_default() {
        let (asset_id, edit_base) = playing(&slot).await?.unzip();
        let (edits, versions) = routes(slot.slot);
        let field = |key: &str| slot.item.and_then(|item| item.get(key)).cloned();
        figures.push(json!({
            "kind": match slot.slot {
                MasterSlot::WornBust => "bust",
                MasterSlot::FullBody(_) => "fullBody",
            },
            "outfitId": slot.outfit_id,
            "name": field("name").filter(Value::is_string),
            "clothingStyle": field("clothingStyle").filter(Value::is_string),
            "worn": slot.worn,
            "sourceMasterAssetId": slot.master.asset_id,
            "assetId": asset_id,
            "editBase": edit_base,
            "edits": edits,
            "versions": versions,
        }));
    }
    Ok(Json(
        json!({ "figures": figures, "acceptedEdits": accepted_edits() }),
    ))
}

/// GET `/studio/packages/{asset_id}/manifest`: a package of one of the figures listed (any of
/// their versions or bases), as [`served_manifest_bytes`].
pub async fn studio_manifest(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(asset_id): Path<String>,
) -> ApiResult<Response> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    let asset_id = merope_rig::normalize_asset_id(&asset_id)
        .ok_or_else(|| bad_request("Invalid rig asset id"))?;
    let missing = || not_found("No figure of the site has this package");
    let manifest = load_stored_manifest(&asset_id)
        .await
        .map_err(|_| missing())?;
    let persona = merope::get_persona(&db).await.map_err(internal_error)?;
    let ours = persona.as_ref().is_some_and(|persona| {
        slots(persona)
            .iter()
            .any(|slot| manifest_matches_master(&manifest, &slot.master))
    });
    if !ours
        || !matches!(
            package_identity_matches(&asset_id, &manifest).await,
            Ok(true)
        )
    {
        return Err(missing());
    }
    let bytes = served_manifest_bytes(manifest, &asset_id).map_err(internal_error)?;
    Response::builder()
        .status(StatusCode::OK)
        .header(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        )
        .body(Body::from(bytes))
        .map_err(internal_error)
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// docs/format.md §1.3 taken over a manifest file's bytes, as a reader with no typed form
    /// takes it: the manifest's own fields as written (§8; what the server leaves out — null, an
    /// empty `semanticAnchors`, a bust's `profile` — not kept), each texture's `url` replaced,
    /// canonical JSON.
    fn id_of_file(atlas: &[u8], manifest: &[u8]) -> String {
        const FIELDS: [&str; 17] = [
            "schemaVersion",
            "rigIrVersion",
            "characterAssetContractVersion",
            "profile",
            "sourceMasterAssetId",
            "sourceGenerationFingerprint",
            "quality",
            "canvas",
            "textures",
            "bones",
            "parts",
            "motionProfile",
            "outfitProfile",
            "semanticAnchors",
            "semantics",
            "spatialProfile",
            "anime25dPlayback",
        ];
        let read: Value = serde_json::from_slice(manifest).unwrap();
        let mut kept = serde_json::Map::new();
        for field in FIELDS {
            let Some(value) = read.get(field) else {
                continue;
            };
            let left_out = value.is_null()
                || (field == "semanticAnchors"
                    && value.as_object().is_some_and(|map| map.is_empty()))
                || (field == "profile" && value.as_str() == Some("bust"));
            if !left_out {
                kept.insert(field.to_owned(), value.clone());
            }
        }
        for texture in kept["textures"].as_array_mut().unwrap() {
            let id = texture["id"].as_str().unwrap().to_owned();
            texture["url"] = json!(format!("asset://atlas/{id}"));
        }
        let canonical = myriad_persona_sync::canonical::canonical_bytes(&Value::Object(kept));
        let mut hasher = Sha256::new();
        hasher.update(b"myriad-rig-package-v1\0");
        hasher.update((atlas.len() as u64).to_be_bytes());
        hasher.update(atlas);
        hasher.update((canonical.len() as u64).to_be_bytes());
        hasher.update(&canonical);
        myriad_persona_sync::canonical::hex(&hasher.finalize())
    }

    /// A manifest whose 32-bit numbers have no short 64-bit spelling (0.1, 1133.25 is exact),
    /// with a playback holding integers, fractions and an edit record.
    fn manifest() -> RigManifest {
        let contract = myriad_merope::CharacterAssetProfile::Bust.contract();
        serde_json::from_value(json!({
            "schemaVersion": 1,
            "characterAssetContractVersion": contract.contract_version,
            "sourceMasterAssetId": "portrait",
            "quality": "layered-2d",
            "canvas": { "width": contract.canvas_width, "height": contract.canvas_height },
            "textures": [{ "id": "atlas", "url": "/elsewhere.png", "width": 2048, "height": 2048 }],
            "bones": [{ "id": "root", "parent": null, "pivot": { "x": 0.3, "y": 0.7 } }],
            "parts": [{ "id": "a25d-earwear", "textureId": "atlas", "zIndex": 3, "opacity": 0.9,
                "vertices": [{ "position": { "x": 0.1, "y": 0.2 }, "uv": { "x": 0.33, "y": 1.0 },
                    "joints": [0, 0, 0, 0], "weights": [1.0, 0.0, 0.0, 0.0] }], "indices": [0] }],
            "anime25dPlayback": {
                "kind": "anime25d", "version": 7,
                "pixelCanvas": { "width": 1133.25, "height": 1511 },
                "layers": [{ "name": "earwear", "x": 0.1, "y": 3, "w": 1e-7, "h": 1e21 }],
                "editBase": "b".repeat(64),
                "editRecord": { "recordVersion": 1, "basis": { "sourceMasterAssetId": "portrait" },
                    "steps": [{ "op": "recolor", "target": "earwear", "hue": 12, "saturation": -3, "lightness": 0 }] }
            }
        }))
        .unwrap()
    }

    #[test]
    fn a_served_manifest_names_the_package_as_the_site_does() {
        let atlas = b"\x89PNG atlas bytes".to_vec();
        let manifest = manifest();
        let listed = merope_rig::package_id_for_manifest(&atlas, &manifest).unwrap();
        let served = served_manifest_bytes(manifest.clone(), &listed).unwrap();
        assert_eq!(id_of_file(&atlas, &served), listed);
        // The url is the site's atlas, and does not change the id.
        let read: Value = serde_json::from_slice(&served).unwrap();
        assert_eq!(
            read["textures"][0]["url"],
            json!(merope_rig::public_atlas_url(&listed))
        );

        // The file as the site stores it hashes otherwise: what served bytes are for.
        let stored = serde_json::to_string_pretty(&manifest).unwrap();
        assert_ne!(id_of_file(&atlas, stored.as_bytes()), listed);
    }

    #[test]
    fn the_edits_the_studio_makes_are_accepted() {
        let accepted = accepted_edits();
        for name in [
            "remove", "recolor", "tint", "order", "motion", "add", "assign", "joint", "replace",
            "rename", "region", "hold", "chain", "strands", "arm", "anchor", "turn",
        ] {
            assert!(accepted.contains(&name), "{name}: {accepted:?}");
        }
        // A change it has not heard of, or a part of one, is not taken for one it knows.
        assert!(!takes(&json!({ "op": "of a later version", "target": "a" })));
        assert!(!takes(
            &json!({ "op": "recolor", "target": "a", "hue": 0, "saturation": 0, "lightness": 0,
            "of a later version": 1 })
        ));
    }

    #[test]
    fn full_body_routes_encode_outfit_id() {
        assert_eq!(
            routes(MasterSlot::WornBust),
            (
                "/api/merope/rig/edits".to_owned(),
                "/api/merope/rig/versions".to_owned(),
            )
        );
        assert_eq!(
            routes(MasterSlot::FullBody("a/b c?")),
            (
                "/api/merope/rig/full-body/a%2Fb%20c%3F/edits".to_owned(),
                "/api/merope/rig/full-body/a%2Fb%20c%3F/versions".to_owned(),
            )
        );
    }
}
