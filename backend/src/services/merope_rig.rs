//! Anime2.5D rig store.
//!
//! Packages live on disk by content id and can coexist. The live pointer is
//! the worn outfit's package.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use myriad_merope::RigManifest;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::services::data_paths;

pub const ATLAS_FILENAME: &str = "atlas.png";
pub const MANIFEST_FILENAME: &str = "manifest.json";

pub fn normalize_asset_id(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.len() != 64 {
        return None;
    }
    if value.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}

/// Content identity for the complete immutable package
/// ([`myriad_persona_sync::rig_package_id`]): every platform names a package
/// by the same id.
pub fn package_id_for_manifest(atlas: &[u8], manifest: &RigManifest) -> anyhow::Result<String> {
    Ok(myriad_persona_sync::rig_package_id(atlas, manifest)?)
}

pub fn rig_root() -> PathBuf {
    data_paths::paths().root.join("merope/rig")
}

pub fn asset_dir(asset_id: &str) -> PathBuf {
    rig_root().join(asset_id)
}

pub fn atlas_path(asset_id: &str) -> PathBuf {
    asset_dir(asset_id).join(ATLAS_FILENAME)
}

pub fn manifest_path(asset_id: &str) -> PathBuf {
    asset_dir(asset_id).join(MANIFEST_FILENAME)
}

pub async fn persist_package(
    asset_id: &str,
    atlas: &[u8],
    manifest_json: &str,
) -> anyhow::Result<PathBuf> {
    let root = rig_root();
    tokio::fs::create_dir_all(&root)
        .await
        .with_context(|| format!("create rig root {}", root.display()))?;
    let dir = asset_dir(asset_id);
    if dir.exists() {
        verify_existing_package(&dir, atlas, manifest_json).await?;
        return Ok(dir);
    }

    let temp_dir = root.join(format!(".{asset_id}.{}.tmp", Uuid::new_v4().simple()));
    tokio::fs::create_dir(&temp_dir)
        .await
        .with_context(|| format!("create rig temp dir {}", temp_dir.display()))?;
    let write_result = async {
        tokio::fs::write(temp_dir.join(ATLAS_FILENAME), atlas).await?;
        tokio::fs::write(temp_dir.join(MANIFEST_FILENAME), manifest_json).await?;
        tokio::fs::rename(&temp_dir, &dir).await
    }
    .await;
    if let Err(error) = write_result {
        let _ = tokio::fs::remove_dir_all(&temp_dir).await;
        if dir.exists() {
            verify_existing_package(&dir, atlas, manifest_json).await?;
            return Ok(dir);
        }
        return Err(error).with_context(|| format!("commit rig package {}", dir.display()));
    }
    Ok(dir)
}

async fn verify_existing_package(
    dir: &Path,
    atlas: &[u8],
    manifest_json: &str,
) -> anyhow::Result<()> {
    let stored_atlas = tokio::fs::read(dir.join(ATLAS_FILENAME)).await?;
    let stored_manifest = tokio::fs::read(dir.join(MANIFEST_FILENAME)).await?;
    let stored_manifest: Value = serde_json::from_slice(&stored_manifest)?;
    let requested_manifest: Value = serde_json::from_str(manifest_json)?;
    if stored_atlas != atlas || stored_manifest != requested_manifest {
        return Err(anyhow!(
            "rig package id collision or incomplete package at {}",
            dir.display()
        ));
    }
    Ok(())
}

pub async fn read_manifest_bytes(asset_id: &str) -> anyhow::Result<Vec<u8>> {
    let path = manifest_path(asset_id);
    tokio::fs::read(&path)
        .await
        .with_context(|| format!("read {}", path.display()))
}

pub async fn read_atlas_bytes(asset_id: &str) -> anyhow::Result<Vec<u8>> {
    let path = atlas_path(asset_id);
    tokio::fs::read(&path)
        .await
        .with_context(|| format!("read {}", path.display()))
}

pub fn public_atlas_url(asset_id: &str) -> String {
    format!("/api/merope/rig/assets/{asset_id}")
}

/// Persist the active pointer through any SeaORM connection, including an
/// existing transaction. The in-process mirror must be updated only after the
/// caller commits that transaction.
pub async fn persist_active_asset<C>(
    db: &C,
    asset_id: Option<&str>,
) -> anyhow::Result<Option<String>>
where
    C: ConnectionTrait,
{
    let normalized = match asset_id {
        Some(value) => {
            Some(normalize_asset_id(value).ok_or_else(|| anyhow!("invalid rig asset id"))?)
        }
        None => None,
    };
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"
INSERT INTO configurations (key, value, updated_at)
VALUES ($1, $2::jsonb, $3::timestamptz)
ON CONFLICT (key) DO UPDATE
SET value = $2::jsonb, updated_at = $3::timestamptz
"#,
        vec![
            "agent_rig_asset_id".into(),
            json!(normalized).into(),
            crate::clock::now().into(),
        ],
    ))
    .await?;
    Ok(normalized)
}

pub async fn mirror_active_asset(asset_id: Option<String>) {
    crate::services::config_service::update_installed(&crate::GLOBAL_DYNAMIC_CONFIG, |config| {
        config.agent_rig_asset_id = asset_id;
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use myriad_merope::{
        CharacterAssetProfile, RIG_IR_VERSION, RIG_SCHEMA_VERSION, RigBone, RigManifest, RigPart,
        RigPoint, RigQuality, RigTexture, RigVertex,
    };
    use std::collections::HashMap;

    fn sample_manifest(master: &str, fingerprint: Option<String>) -> RigManifest {
        RigManifest {
            schema_version: RIG_SCHEMA_VERSION,
            rig_ir_version: Some(RIG_IR_VERSION),
            character_asset_contract_version: Some(
                CharacterAssetProfile::Bust.contract().contract_version,
            ),
            profile: CharacterAssetProfile::Bust,
            source_master_asset_id: Some(master.to_string()),
            source_generation_fingerprint: fingerprint,
            quality: RigQuality::Layered2d,
            canvas: myriad_merope::RigSize {
                width: 1.0,
                height: 1.3333334,
            },
            textures: vec![RigTexture {
                id: "atlas".to_string(),
                url: "/atlas.png".to_string(),
                width: 256,
                height: 256,
            }],
            bones: vec![RigBone {
                id: "root".to_string(),
                parent: None,
                pivot: RigPoint { x: 0.5, y: 0.8 },
            }],
            parts: vec![RigPart {
                id: "body".to_string(),
                texture_id: "atlas".to_string(),
                z_index: 0,
                opacity: 1.0,
                slot: None,
                variant: None,
                vertices: vec![
                    RigVertex {
                        position: RigPoint { x: 0.0, y: 0.0 },
                        uv: RigPoint { x: 0.0, y: 0.0 },
                        joints: [0, 0, 0, 0],
                        weights: [1.0, 0.0, 0.0, 0.0],
                    },
                    RigVertex {
                        position: RigPoint { x: 1.0, y: 0.0 },
                        uv: RigPoint { x: 1.0, y: 0.0 },
                        joints: [0, 0, 0, 0],
                        weights: [1.0, 0.0, 0.0, 0.0],
                    },
                    RigVertex {
                        position: RigPoint { x: 0.0, y: 1.0 },
                        uv: RigPoint { x: 0.0, y: 1.0 },
                        joints: [0, 0, 0, 0],
                        weights: [1.0, 0.0, 0.0, 0.0],
                    },
                ],
                indices: vec![0, 1, 2],
            }],
            motion_profile: None,
            outfit_profile: None,
            semantic_anchors: HashMap::new(),
            semantics: None,
            spatial_profile: None,
            anime25d_playback: None,
        }
    }

    #[test]
    fn package_identity_covers_provenance_and_manifest_but_not_runtime_url() {
        let atlas = b"atlas-pixels";
        let mut first = sample_manifest("/master-a.png", Some("a".repeat(64)));
        let first_id = package_id_for_manifest(atlas, &first).unwrap();
        assert_eq!(
            normalize_asset_id(&first_id).as_deref(),
            Some(first_id.as_str())
        );
        assert_eq!(normalize_asset_id("abc"), None);

        first.textures[0].url = "/api/merope/rig/assets/runtime-id".to_string();
        assert_eq!(package_id_for_manifest(atlas, &first).unwrap(), first_id);

        first.source_master_asset_id = Some("/master-b.png".to_string());
        assert_ne!(package_id_for_manifest(atlas, &first).unwrap(), first_id);

        first.source_master_asset_id = Some("/master-a.png".to_string());
        first.source_generation_fingerprint = Some("b".repeat(64));
        assert_ne!(package_id_for_manifest(atlas, &first).unwrap(), first_id);
    }
}
