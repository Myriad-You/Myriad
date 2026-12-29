//! What a `.chara` must be to be taken in, and what it does to the wardrobe. The last goes in by
//! the route, against a database (an isolated schema); skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`. A figure taken in whole writes the site's packages and
//! media, so that is checked here only up to what would be written.

use std::io::{Cursor, Write};

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use myriad_merope::{CharacterAssetProfile, RigManifest};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::{Value, json};
use tower::ServiceExt;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

use super::chara::{check_set, fill_set, on_portrait, read_package};
use crate::{
    db::IsolatedSchema,
    middleware::auth::{encode_session_token, mint_session_claims, with_test_session_secret},
    services::merope_rig,
    state::AppState,
};

const PORTRAIT: &str = "/api/media/1/content";

fn zipped(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        zip.start_file(
            *name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::new(width, height)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// The least playback the site takes.
fn playback() -> Value {
    let materials = [
        "mouthClose",
        "mouthOpen",
        "mouthWide",
        "mouthRound",
        "mouthNarrow",
        "mouthManiac",
    ];
    let silhouettes: Vec<Value> = materials
        .iter()
        .map(|material| {
            json!({ "material": material, "centerX": 50, "centerY": 54, "width": 20, "height": 12,
                "leftCornerY": 54, "rightCornerY": 54, "fillRatio": 0.5, "aperture": 0.5 })
        })
        .collect();
    let mut bridges = Vec::new();
    for (at, first) in materials.iter().enumerate() {
        for second in &materials[at + 1..] {
            bridges.push(
                json!({ "first": first, "second": second, "widthScale": 1, "heightScale": 1,
                    "neutralization": 0, "centerOffsetX": 0, "centerOffsetY": 0 }),
            );
        }
    }
    json!({
        "kind": "anime-2.5d-rig",
        "version": 7,
        "engine": "Anime2.5DRig",
        "pixelCanvas": { "width": 100, "height": 120 },
        "layers": [{ "role": "face" }],
        "anchors": {},
        "mouthProfile": { "version": 1, "source": "alpha-contour", "silhouettes": silhouettes,
            "bridges": bridges },
        "chestProfile": { "version": 2, "enabled": true, "source": "geometry-fallback",
            "centerX": 50, "centerY": 75, "radiusX": 20, "radiusY": 18, "visibleScale": 0.5,
            "motionScale": 1, "frequencyScale": 1, "supportScale": 0.45,
            "garmentMotionScale": 0.65, "confidence": 0 },
        "shellProfile": {
            "version": 1, "source": "anchor-derived", "enabled": true, "blend": 0.5,
            "head": { "centerX": 50, "centerY": 35, "radiusX": 25, "radiusY": 30, "radiusZ": 18 },
            "faceProfile": { "enabled": true, "startY": 10, "endY": 75, "points": [
                { "v": 0.06, "z": 0.1 }, { "v": 0.42, "z": 0.02 }, { "v": 0.62, "z": 0.3 },
                { "v": 0.78, "z": 0.06 }, { "v": 0.97, "z": 0.14 } ] },
            "hair": { "centerX": 50, "centerY": 33, "radiusX": 28, "radiusY": 33, "radiusZ": 19,
                "frontGap": 0.18, "frontBulge": 1, "backDepth": 0.35, "crownRound": 0,
                "hairlinePin": { "enabled": true, "mode": "strand-roots", "centerX": 0,
                    "centerY": -0.45, "halfWidth": 1.1, "halfHeight": 0.32, "feather": 0.06 } },
            "torso": { "enabled": true, "blend": 0.5, "centerX": 50, "radiusX": 40, "radiusZ": 25 },
        },
    })
}

/// A figure of `kind` on an atlas of 8 × 4 pixels, as another host made it.
fn manifest(kind: CharacterAssetProfile) -> Value {
    let contract = kind.contract();
    let corner = |x: f32, y: f32| {
        json!({ "position": { "x": x, "y": y }, "uv": { "x": x, "y": y },
            "joints": [0, 0, 0, 0], "weights": [1.0, 0.0, 0.0, 0.0] })
    };
    let mut manifest = json!({
        "schemaVersion": myriad_merope::RIG_SCHEMA_VERSION,
        "characterAssetContractVersion": contract.contract_version,
        "sourceMasterAssetId": "/theirs.png",
        "sourceGenerationFingerprint": "c".repeat(64),
        "quality": "layered-2d",
        "canvas": { "width": contract.canvas_width, "height": contract.canvas_height },
        "textures": [{ "id": "atlas", "url": "asset://atlas", "width": 8, "height": 4 }],
        "bones": [{ "id": "root", "parent": null, "pivot": { "x": 0.5, "y": 0.8 } }],
        "parts": [{ "id": "body", "textureId": "atlas", "zIndex": 0, "opacity": 1.0,
            "vertices": [corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0)],
            "indices": [0, 1, 2] }],
        "anime25dPlayback": playback(),
    });
    if kind == CharacterAssetProfile::FullBody {
        manifest["profile"] = json!("fullBody");
    }
    manifest
}

fn chara(manifest: &Value, atlas: &[u8]) -> Vec<u8> {
    zipped(&[
        ("manifest.json", manifest.to_string().as_bytes()),
        ("atlas.png", atlas),
    ])
}

fn code_of(file: &[u8]) -> String {
    let (status, body) = read_package(file).map(drop).unwrap_err();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    body.0["code"].as_str().unwrap().to_owned()
}

#[test]
fn a_figure_made_elsewhere_reads_and_is_made_to_name_the_portrait_kept_here() {
    for kind in [CharacterAssetProfile::Bust, CharacterAssetProfile::FullBody] {
        let (read, atlas) = read_package(&chara(&manifest(kind), &png(8, 4))).unwrap();
        assert_eq!(read.profile, kind);
        let before = merope_rig::package_id_for_manifest(&atlas, &read).unwrap();
        let ours = on_portrait(read, PORTRAIT).unwrap();
        assert_eq!(ours.source_master_asset_id.as_deref(), Some(PORTRAIT));
        assert_eq!(ours.source_generation_fingerprint, None);
        assert_ne!(
            merope_rig::package_id_for_manifest(&atlas, &ours).unwrap(),
            before
        );
    }
}

#[test]
fn an_atlas_of_another_size_than_named_is_taken_at_its_own_but_never_a_broken_one() {
    let bust = manifest(CharacterAssetProfile::Bust);
    let atlas = png(8, 6);
    let (taken, _) = read_package(&chara(&bust, &atlas)).unwrap();
    assert_eq!((taken.textures[0].width, taken.textures[0].height), (8, 6));

    // Its header still tells a size: cut short, or with a pixel byte changed.
    let cut = &atlas[..atlas.len() - 20];
    assert_eq!(code_of(&chara(&bust, cut)), "chara_invalid");
    let mut changed = atlas.clone();
    let data = atlas.windows(4).position(|at| at == b"IDAT").unwrap() + 8;
    changed[data] ^= 0xff;
    assert_eq!(code_of(&chara(&bust, &changed)), "chara_invalid");
}

#[test]
fn what_is_no_package_the_site_plays_is_refused_with_its_reason() {
    let bust = manifest(CharacterAssetProfile::Bust);
    let atlas = png(8, 4);
    assert_eq!(code_of(b"{}"), "chara_invalid");
    assert_eq!(
        code_of(&zipped(&[("manifest.json", bust.to_string().as_bytes())])),
        "chara_invalid"
    );
    assert_eq!(
        code_of(&zipped(&[("manifest.json", b"{}"), ("atlas.png", &atlas)])),
        "chara_invalid"
    );
    assert_eq!(code_of(&chara(&bust, b"no picture")), "chara_invalid");
    assert_eq!(code_of(&chara(&bust, &png(16_385, 1))), "chara_too_large");

    let mut newer = bust.clone();
    newer["anime25dPlayback"]["version"] = json!(99);
    assert_eq!(code_of(&chara(&newer, &atlas)), "chara_unsupported");
    let mut still = bust.clone();
    still.as_object_mut().unwrap().remove("anime25dPlayback");
    assert_eq!(code_of(&chara(&still, &atlas)), "chara_unsupported");

    // One of another shape is valid, but nothing here plays it.
    let mut wide: RigManifest = serde_json::from_value(bust).unwrap();
    wide.canvas.width = 2.0;
    let (_, body) = on_portrait(wide, PORTRAIT).unwrap_err();
    assert_eq!(body.0["code"], "chara_unsupported");
}

fn wardrobe() -> Value {
    json!({
        "activeOutfitId": "worn",
        "wardrobe": [
            { "id": "worn" },
            { "id": "kept", "portraitAssetId": "/api/media/9/content", "rigAssetId": "a".repeat(64) },
            { "id": "bust", "name": "New" },
            { "id": "full", "profile": "fullBody" },
        ],
    })
}

#[test]
fn a_figure_fills_an_empty_set_of_its_kind_and_no_other() {
    use CharacterAssetProfile::{Bust, FullBody};
    let rig = "b".repeat(64);
    for (id, kind) in [("bust", Bust), ("full", FullBody)] {
        let mut profile = wardrobe();
        fill_set(&mut profile, id, kind, PORTRAIT, &rig).unwrap();
        for (now, before) in profile["wardrobe"]
            .as_array()
            .unwrap()
            .iter()
            .zip(wardrobe()["wardrobe"].as_array().unwrap())
        {
            if now["id"] == json!(id) {
                assert_eq!(now["portraitAssetId"], PORTRAIT);
                assert_eq!(now["rigAssetId"], json!(rig));
                assert_eq!(now["name"], before["name"]);
            } else {
                assert_eq!(now, before);
            }
        }
        assert_eq!(profile["activeOutfitId"], "worn");
    }

    let refused = |id: &str, kind| check_set(Some(&wardrobe()), id, kind).unwrap_err().0;
    assert_eq!(refused("worn", Bust), StatusCode::CONFLICT);
    assert_eq!(refused("kept", Bust), StatusCode::CONFLICT);
    assert_eq!(refused("bust", FullBody), StatusCode::BAD_REQUEST);
    assert_eq!(refused("full", Bust), StatusCode::BAD_REQUEST);
    assert_eq!(refused("gone", Bust), StatusCode::NOT_FOUND);
    assert_eq!(
        check_set(None, "bust", Bust).unwrap_err().0,
        StatusCode::NOT_FOUND
    );
}

fn upload(session: &str, outfit: &str, package: &[u8], picture: &[u8]) -> Request<Body> {
    let mut body = Vec::new();
    for (name, bytes) in [("package", package), ("image", picture)] {
        write!(
            body,
            "--part\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{name}\"\r\n\r\n"
        )
        .unwrap();
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--part--\r\n");
    Request::builder()
        .method("POST")
        .uri(format!("/outfits/{outfit}/chara"))
        .header(header::AUTHORIZATION, format!("Bearer {session}"))
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=part")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn the_route_takes_the_owners_file_only_and_leaves_a_filled_set_alone() {
    let _turn = super::DYNAMIC_CONFIG_TURN.lock().await;
    let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
        return;
    };
    let schema = IsolatedSchema::migrated(&url, "chara_upload").await;
    for (id, owner) in [(7, true), (8, false)] {
        schema
            .db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "INSERT INTO users (id, username, is_admin, is_owner) VALUES ($1, $2, true, $3)",
                [id.into(), format!("user{id}").into(), owner.into()],
            ))
            .await
            .unwrap();
    }
    schema
        .db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_persona (id, name, personality, visual_profile, updated_at) \
             VALUES ('site', 'Nova', '', $1, NOW())",
            [wardrobe().into()],
        ))
        .await
        .unwrap();
    let state = AppState::new(
        schema.db.clone(),
        crate::config::AppConfig::default(),
        crate::config::DynamicConfig::default(),
    );
    let app = super::create_routes(state.clone()).with_state(state);
    let before = {
        let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
        let before = (config.merope_enabled, config.pro_enabled);
        (config.merope_enabled, config.pro_enabled) = (true, true);
        before
    };
    let figure = chara(&manifest(CharacterAssetProfile::Bust), &png(8, 4));
    let picture = png(3, 4);
    let answers = with_test_session_secret("chara-upload-test-secret-0123456789abcdef", async {
        let session = |id: i32, owner| {
            encode_session_token(&mint_session_claims(
                id,
                &format!("user{id}"),
                true,
                owner,
                0,
            ))
            .unwrap()
        };
        let (owner, admin) = (session(7, true), session(8, false));
        let mut answers = Vec::new();
        for request in [
            upload(&admin, "bust", &figure, &picture),
            upload(&owner, "kept", &figure, &picture),
            upload(&owner, "bust", b"no package", &picture),
        ] {
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            answers.push((status, body["code"].as_str().map(str::to_owned)));
        }
        answers
    })
    .await;
    {
        let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
        (config.merope_enabled, config.pro_enabled) = before;
    }
    let kept: Value = schema
        .db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT visual_profile FROM agent_persona WHERE id = 'site'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "visual_profile")
        .unwrap();
    schema.drop().await;
    assert_eq!(answers[0].0, StatusCode::FORBIDDEN);
    assert_eq!(
        answers[1],
        (StatusCode::CONFLICT, Some("chara_outfit_taken".into()))
    );
    assert_eq!(
        answers[2],
        (StatusCode::BAD_REQUEST, Some("chara_invalid".into()))
    );
    assert_eq!(kept, wardrobe());
}
