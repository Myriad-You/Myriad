//! One-shot visual estimation for Anime2.5D chest secondary motion.
//!
//! AI selects a bounded garment-aware deformation region and support profile
//! once during import preview. The result is persisted in playback JSON;
//! rendering never calls AI.

use myriad_agent_rules::extract_json_object_from_ai_response;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    config::ModelTier,
    services::{
        ai_config::{AiConfig, get_ai_config_for_tier},
        ai_cost_ledger::record_ai_call_from_attribution,
        analyzer::{AiProvider, openai_chat_completions_url},
        gemini_media,
        http_client::get_long_running_client,
        image_generation::ImageReference,
    },
};

const PROFILE_VERSION: u8 = 2;
const PROMPT_VERSION: &str = "anime25d-chest-dynamics-v4";
const MIN_AI_CONFIDENCE: f32 = 0.25;
const FULL_AI_CONFIDENCE: f32 = 0.58;
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// The chest estimate holds the import preview up, so it gets this long and
/// then falls back to geometry.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(45);
const MIN_AI_MOTION_SCALE: f32 = 0.22;
const MAX_AI_MOTION_SCALE: f32 = 1.14;
const AI_MOTION_RAMP_START: f32 = 0.1;
const AI_MOTION_RAMP_END: f32 = 0.85;

/// What the chest region is read from. The region is where the paired upper
/// torso volume sits on the picture at rest: the player bounces and breathes
/// the topwear around it, and pitches and turns the trunk at its height.
#[derive(Clone, Copy, Debug)]
struct PlaybackContext {
    /// The canvas's edges, each the largest f32 not past it, so that nothing
    /// clamped to them lies off the canvas the player reads; never below 2.
    width: f32,
    height: f32,
    face_x0: f32,
    face_x1: f32,
    face_y0: f32,
    face_y1: f32,
    neck_x: f32,
    neck_bottom: f32,
    /// The box of the top itself: the first `topwear` layer that is not a
    /// lining piece.
    topwear: Option<Rect>,
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AiChestEstimate {
    center_x: f32,
    center_y: f32,
    radius_x: f32,
    radius_y: f32,
    visible_scale: f32,
    support_scale: f32,
    garment_motion_scale: f32,
    confidence: f32,
}

/// Apply the authoritative visual-profile policy without consulting AI.
pub fn apply_male_policy(playback: &mut Value) -> bool {
    let Some(context) = playback_context(playback) else {
        return false;
    };
    let mut profile = fallback_profile(context);
    profile["enabled"] = json!(false);
    profile["source"] = json!("gender-policy");
    profile["motionScale"] = json!(0.0);
    profile["visibleScale"] = json!(0.0);
    profile["supportScale"] = json!(1.0);
    profile["garmentMotionScale"] = json!(0.0);
    profile["confidence"] = json!(1.0);
    insert_profile(playback, profile)
}

/// Keep a valid AI preview result, otherwise restore deterministic upper-torso geometry.
pub fn ensure_safe_enabled_profile(playback: &mut Value) -> bool {
    let Some(context) = playback_context(playback) else {
        return false;
    };
    if playback
        .get("chestProfile")
        .is_some_and(|profile| reusable_ai_profile(profile, context))
    {
        return true;
    }
    insert_profile(playback, fallback_profile(context))
}

/// Call one configured vision model at most once and persist a safe result.
pub async fn analyze_once_or_fallback(playback: &mut Value, reference: &ImageReference) -> bool {
    let Some(context) = playback_context(playback) else {
        return false;
    };
    if playback
        .get("chestProfile")
        .is_some_and(|profile| reusable_ai_profile(profile, context))
    {
        return true;
    }
    let fallback = fallback_profile(context);
    let Ok(config) = get_ai_config_for_tier(ModelTier::Standard).await else {
        tracing::warn!("chest vision analysis skipped because no Standard AI model is configured");
        return insert_profile(playback, fallback);
    };
    let prompt = analysis_prompt(context);
    let response = request_estimate(&config, reference, &prompt, REQUEST_TIMEOUT).await;
    record_ai_call_from_attribution(
        config.provider.as_str(),
        &config.model,
        prompt.len(),
        response.as_ref().map_or(0, String::len),
        if response.is_ok() {
            "completed"
        } else {
            "failed"
        },
        response.as_ref().err().map(|_| "AI_PROVIDER_ERROR"),
    )
    .await;
    let profile = response
        .as_deref()
        .ok()
        .and_then(parse_json_object)
        .and_then(|value| serde_json::from_value::<AiChestEstimate>(value).ok())
        .and_then(|estimate| profile_from_estimate(context, estimate))
        .unwrap_or_else(|| {
            if let Err(error) = &response {
                tracing::warn!(%error, "chest vision analysis failed; using geometry fallback");
            } else {
                tracing::warn!("chest vision response was unusable; using geometry fallback");
            }
            fallback
        });
    insert_profile(playback, profile)
}

fn playback_context(playback: &Value) -> Option<PlaybackContext> {
    let finite = |pointer: &str| {
        playback
            .pointer(pointer)
            .and_then(Value::as_f64)
            .map(|value| value as f32)
            .filter(|value| value.is_finite())
    };
    let edge = |pointer: &str| {
        playback
            .pointer(pointer)
            .and_then(Value::as_f64)
            .and_then(canvas_edge)
    };
    let width = edge("/pixelCanvas/width")?;
    let height = edge("/pixelCanvas/height")?;
    // The player takes a region whose radii are at least 1 and at most half
    // the canvas: on a canvas narrower or lower than 2 there is none.
    if width < 2.0 || height < 2.0 {
        return None;
    }
    let layers = playback.get("layers")?.as_array()?;
    // A lining is a piece of the top tucked behind the neck or the legs, not
    // the top: its box says nothing of where the torso is (the player passes
    // it by too, `isAnime25DLiningPiece`).
    let topwear = layers
        .iter()
        .find(|layer| {
            layer.get("role").and_then(Value::as_str) == Some("topwear")
                && !layer
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(is_lining_piece)
        })
        .and_then(|layer| {
            let number = |name: &str| {
                layer
                    .get(name)
                    .and_then(Value::as_f64)
                    .map(|value| value as f32)
                    .filter(|value| value.is_finite())
            };
            let rect = Rect {
                x: number("x")?,
                y: number("y")?,
                width: number("w")?,
                height: number("h")?,
            };
            (rect.width > 0.0 && rect.height > 0.0).then_some(rect)
        });
    Some(PlaybackContext {
        width,
        height,
        face_x0: finite("/anchors/face/x0")?,
        face_x1: finite("/anchors/face/x1")?,
        face_y0: finite("/anchors/face/y0")?,
        face_y1: finite("/anchors/face/y1")?,
        neck_x: finite("/anchors/neckPivot/x")?,
        neck_bottom: finite("/anchors/neckBottom")?,
        topwear,
    })
}

/// A canvas edge as the largest f32 not past it (f32 rounds 1365.33… up), if
/// it is one: a positive number an f32 holds.
fn canvas_edge(value: f64) -> Option<f32> {
    let rounded = value as f32;
    if !rounded.is_finite() || rounded <= 0.0 {
        return None;
    }
    Some(if f64::from(rounded) > value {
        rounded.next_down()
    } else {
        rounded
    })
}

/// The player's `isAnime25DLiningPiece`: a name ending in `-lining` or
/// `-lining-<digits>`.
fn is_lining_piece(name: &str) -> bool {
    let name = match name.rsplit_once('-') {
        Some((head, digits))
            if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            head
        }
        _ => name,
    };
    name.ends_with("-lining")
}

fn fallback_profile(context: PlaybackContext) -> Value {
    let (center_x, center_y, radius_x, radius_y) = fallback_geometry(context);
    json!({
        "version": PROFILE_VERSION,
        "enabled": true,
        "source": "geometry-fallback",
        "centerX": center_x,
        "centerY": center_y,
        "radiusX": radius_x,
        "radiusY": radius_y,
        "visibleScale": 0.5,
        "motionScale": 1.0,
        "frequencyScale": 1.0,
        "supportScale": 0.45,
        "garmentMotionScale": 0.65,
        "confidence": 0.0,
    })
}

fn profile_from_estimate(context: PlaybackContext, estimate: AiChestEstimate) -> Option<Value> {
    let values = [
        estimate.center_x,
        estimate.center_y,
        estimate.radius_x,
        estimate.radius_y,
        estimate.visible_scale,
        estimate.support_scale,
        estimate.garment_motion_scale,
        estimate.confidence,
    ];
    if values
        .iter()
        .any(|value| !value.is_finite() || !(0.0..=1.0).contains(value))
        || estimate.radius_x <= 0.0
        || estimate.radius_y <= 0.0
        || estimate.confidence < MIN_AI_CONFIDENCE
    {
        return None;
    }
    let (fallback_x, fallback_y, fallback_rx, fallback_ry) = fallback_geometry(context);
    let trust_progress = ((estimate.confidence - MIN_AI_CONFIDENCE)
        / (FULL_AI_CONFIDENCE - MIN_AI_CONFIDENCE))
        .clamp(0.0, 1.0);
    let trust_eased = trust_progress * trust_progress * (3.0 - 2.0 * trust_progress);
    let spatial_weight = 0.35 + trust_eased * 0.65;
    let visible_scale = lerp(0.5, estimate.visible_scale, spatial_weight).clamp(0.0, 1.0);
    let mut center_x = estimate.center_x * context.width;
    let mut center_y = estimate.center_y * context.height;
    if let Some(topwear) = context.topwear {
        if let Some((minimum_x, maximum_x)) = chest_horizontal_bounds(context, topwear) {
            center_x = center_x.clamp(minimum_x, maximum_x);
        }
        if let Some((minimum_y, maximum_y)) = chest_vertical_bounds(context, topwear) {
            center_y = center_y.clamp(minimum_y, maximum_y);
        }
    }
    center_x = lerp(fallback_x, center_x, spatial_weight);
    center_y = lerp(fallback_y, center_y, spatial_weight);
    center_y = center_y.max(minimum_ai_center_y(context, visible_scale));
    let face_width = (context.face_x1 - context.face_x0).abs().max(1.0);
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    // At least 1, as the player takes no smaller radius (a canvas lower than
    // 1 / 0.22 or narrower than 1 / 0.32 caps it below that); still within
    // half of a canvas of 2 or more.
    let maximum_radius_x = (face_width * 0.82).min(context.width * 0.32).max(1.0);
    let maximum_radius_y = (face_height * 0.42).min(context.height * 0.22).max(1.0);
    let minimum_radius_x = minimum_ai_radius_x(context, visible_scale).clamp(1.0, maximum_radius_x);
    let minimum_radius_y = minimum_ai_radius_y(context, visible_scale).clamp(1.0, maximum_radius_y);
    let radius_x = (estimate.radius_x * context.width).clamp(minimum_radius_x, maximum_radius_x);
    let radius_y = (estimate.radius_y * context.height).clamp(minimum_radius_y, maximum_radius_y);
    let radius_x = lerp(fallback_rx, radius_x, spatial_weight).max(minimum_radius_x);
    let radius_y = lerp(fallback_ry, radius_y, spatial_weight).max(minimum_radius_y);
    let support_scale = lerp(0.45, estimate.support_scale, spatial_weight).clamp(0.0, 1.0);
    let garment_motion_scale =
        lerp(0.65, estimate.garment_motion_scale, spatial_weight).clamp(0.0, 1.0);
    let motion_scale = motion_scale_from_visible(visible_scale);
    Some(json!({
        "version": PROFILE_VERSION,
        "enabled": true,
        "source": "ai-vision",
        "centerX": center_x,
        "centerY": center_y,
        "radiusX": radius_x,
        "radiusY": radius_y,
        "visibleScale": visible_scale,
        // AI supplies apparent size, not displacement. A smooth conservative
        // ramp prevents small profiles from inheriting near-full motion.
        "motionScale": motion_scale,
        "frequencyScale": 1.10 - visible_scale * 0.20,
        "supportScale": support_scale,
        "garmentMotionScale": garment_motion_scale,
        "confidence": estimate.confidence,
    }))
}

fn fallback_geometry(context: PlaybackContext) -> (f32, f32, f32, f32) {
    let face_width = (context.face_x1 - context.face_x0).abs().max(1.0);
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    let mut center_x = context.neck_x.clamp(0.0, context.width);
    let mut center_y = (context.neck_bottom + face_height * 0.5).clamp(0.0, context.height);
    if let Some(topwear) = context.topwear {
        if let Some((minimum_x, maximum_x)) = chest_horizontal_bounds(context, topwear) {
            center_x = center_x.clamp(minimum_x, maximum_x);
        }
        if let Some((minimum_y, maximum_y)) = chest_vertical_bounds(context, topwear) {
            center_y = center_y.clamp(minimum_y, maximum_y);
        }
    }
    // Capped first, then at least 1: on a canvas lower than 1 / 0.22 the cap
    // is below 1 (a `clamp` there panics), and 1 is still within half of it.
    (
        center_x,
        center_y,
        (face_width * 0.6).min(context.width * 0.5).max(1.0),
        (face_height * 0.32).min(context.height * 0.22).max(1.0),
    )
}

/// The middle of the top across, as much of it as lies on the canvas. None of
/// it there (a top running off the canvas sideways) and the top says nothing
/// of where the chest is on the picture: the neck alone places it, as when
/// there is no top.
fn chest_horizontal_bounds(context: PlaybackContext, topwear: Rect) -> Option<(f32, f32)> {
    let minimum = (topwear.x + topwear.width * 0.15).max(0.0);
    let maximum = (topwear.x + topwear.width * 0.85).min(context.width);
    (minimum <= maximum).then_some((minimum, maximum))
}

/// Where the chest may sit down the picture: within the middle of the top
/// (20%–62% of its height) and the band below the neck, on the canvas. None
/// when that middle of the top is not on the canvas at all (a top above or
/// below it): as across, the top then says nothing of where the chest is, and
/// the neck alone places it.
fn chest_vertical_bounds(context: PlaybackContext, topwear: Rect) -> Option<(f32, f32)> {
    let top = topwear.y + topwear.height * 0.20;
    let bottom = topwear.y + topwear.height * 0.62;
    if top > context.height || bottom < 0.0 {
        return None;
    }
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    let minimum = top
        .max(context.neck_bottom + face_height * 0.12)
        .clamp(0.0, context.height);
    let maximum = bottom
        .min(context.neck_bottom + face_height * 0.78)
        .clamp(minimum, context.height);
    Some((minimum, maximum))
}

fn lerp(from: f32, to: f32, amount: f32) -> f32 {
    from + (to - from) * amount
}

fn minimum_ai_center_y(context: PlaybackContext, visible_scale: f32) -> f32 {
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    let minimum = (context.neck_bottom + face_height * (0.44 + 0.20 * visible_scale))
        .clamp(0.0, context.height);
    match context
        .topwear
        .and_then(|topwear| chest_vertical_bounds(context, topwear))
    {
        Some((_, maximum)) => minimum.min(maximum),
        None => minimum,
    }
}

fn minimum_ai_radius_x(context: PlaybackContext, visible_scale: f32) -> f32 {
    let face_width = (context.face_x1 - context.face_x0).abs().max(1.0);
    face_width * (0.48 + 0.25 * visible_scale)
}

fn minimum_ai_radius_y(context: PlaybackContext, visible_scale: f32) -> f32 {
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    face_height * (0.26 + 0.14 * visible_scale)
}

fn motion_scale_from_visible(visible_scale: f32) -> f32 {
    let progress = ((visible_scale - AI_MOTION_RAMP_START)
        / (AI_MOTION_RAMP_END - AI_MOTION_RAMP_START))
        .clamp(0.0, 1.0);
    let eased = progress * progress * (3.0 - 2.0 * progress);
    MIN_AI_MOTION_SCALE + (MAX_AI_MOTION_SCALE - MIN_AI_MOTION_SCALE) * eased
}

fn valid_profile(profile: &Value, context: PlaybackContext, require_enabled: bool) -> bool {
    let number = |name: &str| {
        profile
            .get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
    };
    let source = profile.get("source").and_then(Value::as_str);
    let face_height = (context.face_y1 - context.face_y0).abs().max(1.0);
    let (minimum_center_y, maximum_center_y) = context
        .topwear
        .and_then(|topwear| chest_vertical_bounds(context, topwear))
        .unwrap_or((0.0, context.height));
    let maximum_radius_y = (face_height * 0.42).min(context.height * 0.22).max(1.0);
    let ai_spatial_region_is_valid = || {
        let Some(visible_scale) = number("visibleScale").map(|value| value as f32) else {
            return false;
        };
        source != Some("ai-vision")
            || (number("centerY").is_some_and(|value| {
                value + 0.5 >= f64::from(minimum_ai_center_y(context, visible_scale))
            }) && number("radiusX").is_some_and(|value| {
                value + 0.5 >= f64::from(minimum_ai_radius_x(context, visible_scale))
            }) && number("radiusY").is_some_and(|value| {
                value + 0.5 >= f64::from(minimum_ai_radius_y(context, visible_scale))
            }))
    };
    profile.get("version").and_then(Value::as_u64) == Some(u64::from(PROFILE_VERSION))
        && profile.get("enabled").and_then(Value::as_bool) == Some(require_enabled)
        && matches!(source, Some("ai-vision" | "geometry-fallback"))
        && number("centerX").is_some_and(|value| (0.0..=f64::from(context.width)).contains(&value))
        && number("centerY").is_some_and(|value| {
            (f64::from(minimum_center_y)..=f64::from(maximum_center_y)).contains(&value)
        })
        && number("radiusX")
            .is_some_and(|value| (1.0..=f64::from(context.width * 0.5)).contains(&value))
        && number("radiusY")
            .is_some_and(|value| (1.0..=f64::from(maximum_radius_y)).contains(&value))
        && number("visibleScale").is_some_and(|value| (0.0..=1.0).contains(&value))
        && number("motionScale").is_some_and(|value| (0.0..=1.25).contains(&value))
        && number("frequencyScale").is_some_and(|value| (0.75..=1.25).contains(&value))
        && number("supportScale").is_some_and(|value| (0.0..=1.0).contains(&value))
        && number("garmentMotionScale").is_some_and(|value| (0.0..=1.0).contains(&value))
        && number("confidence").is_some_and(|value| (0.0..=1.0).contains(&value))
        && ai_spatial_region_is_valid()
}

fn reusable_ai_profile(profile: &Value, context: PlaybackContext) -> bool {
    valid_profile(profile, context, true)
        && profile.get("source").and_then(Value::as_str) == Some("ai-vision")
}

fn insert_profile(playback: &mut Value, profile: Value) -> bool {
    let Some(object) = playback.as_object_mut() else {
        return false;
    };
    object.insert("chestProfile".to_string(), profile);
    true
}

fn analysis_prompt(context: PlaybackContext) -> String {
    let topwear = context.topwear.map_or_else(
        || "unknown".to_string(),
        |rect| {
            format!(
                "x={:.4}, y={:.4}, width={:.4}, height={:.4}",
                rect.x / context.width,
                rect.y / context.height,
                rect.width / context.width,
                rect.height / context.height,
            )
        },
    );
    format!(
        r#"Task version: {PROMPT_VERSION}
Analyze this front-facing anime character image only for subtle 2D upper-torso secondary motion. Do not classify gender and do not return anatomical labels. Judge the visible construction instead of assuming behavior from a garment category name.

All coordinates must be normalized to the full image: x from left to right, y from top to bottom. Return the center and radii of one conservative ellipse enclosing the left and right upper-torso volumes together. It is a shared pair envelope, not an ellipse around one side, the cleavage, exposed sternum, neckline, or a central ornament. Put its center at the shared volume centroid; radiusX must span the main curved surface on both sides, and radiusY must cover the main vertical volume rather than only its upper edge. Its vertical center must never sit on the collar, necktie, under-bust seam, belt, waistline, or abdomen. Keep the envelope inside the torso, but do not collapse it to a small central patch merely because seams, bands, ornaments, rigid cups, armor, or loose folds overlap the volume; express those restraints through `supportScale` and `garmentMotionScale`. Never include shoulders, arms, sleeves, cape, or hanging accessories.

`visibleScale` is the apparent underlying volume from 0 (flat/minimal) to 1 (very prominent); it is not a cup size. Estimate it from the paired silhouette, curvature, occupied torso width, and projected volume. Do not lower `visibleScale` merely because clothing is tight, structured, layered, armored, or highly supportive: record those restraints only in `supportScale` and `garmentMotionScale`, otherwise the same garment would suppress motion twice. `supportScale` is the visible mechanical restraint from 0 (little restraint and more delayed motion) to 1 (structured, compressed, or effectively locked to the torso). `garmentMotionScale` is how much localized soft-tissue response should remain visible on the outer topwear: use higher values for soft close-fitting material and lower values for loose draped layers, thick structured panels, rigid armor, or heavy occlusion. A close-fitting garment may have both high support and high surface transmission; a rigid garment may have high support but low surface transmission. `confidence` measures whether silhouette, clothing structure, and pose allow a reliable estimate.

Known rig hints: body center x={:.4}; neck bottom y={:.4}; face box x0={:.4}, y0={:.4}, x1={:.4}, y1={:.4}; topwear box {topwear}.

Return exactly one JSON object and no Markdown:
{{"centerX":0.0,"centerY":0.0,"radiusX":0.0,"radiusY":0.0,"visibleScale":0.0,"supportScale":0.0,"garmentMotionScale":0.0,"confidence":0.0}}"#,
        context.neck_x / context.width,
        context.neck_bottom / context.height,
        context.face_x0 / context.width,
        context.face_y0 / context.height,
        context.face_x1 / context.width,
        context.face_y1 / context.height,
    )
}

/// One picture and one prompt to the configured vision model, answered within
/// `timeout`: each caller knows how long it can wait (the chest estimate holds
/// a request up, the part inventory runs in the background).
pub(crate) async fn request_estimate(
    config: &AiConfig,
    reference: &ImageReference,
    prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    let client = get_long_running_client().await;
    let encoded = BASE64.encode(&reference.bytes);
    let (url, request) = match config.provider {
        AiProvider::Gemini => (
            gemini_media::generate_content_url(
                config.base_url.as_deref().unwrap_or_default(),
                &config.model,
            ),
            {
                let request = client
                    .post(gemini_media::generate_content_url(
                        config.base_url.as_deref().unwrap_or_default(),
                        &config.model,
                    ))
                    .json(&json!({
                        "contents": [{ "parts": [
                            { "inlineData": { "mimeType": reference.media_type, "data": encoded } },
                            { "text": prompt }
                        ]}],
                        "generationConfig": { "responseMimeType": "application/json" }
                    }));
                if config.api_key.trim().is_empty() {
                    request
                } else {
                    request.header("x-goog-api-key", &config.api_key)
                }
            },
        ),
        AiProvider::OpenAI => {
            let url = openai_chat_completions_url(config.base_url.as_deref());
            let data_url = format!("data:{};base64,{encoded}", reference.media_type);
            (url.clone(), {
                let request = client.post(url).json(&json!({
                "model": config.model,
                "messages": [{
                    "role": "user",
                    "content": [
                        { "type": "text", "text": prompt },
                        { "type": "image_url", "image_url": { "url": data_url } }
                    ]
                }],
                "response_format": { "type": "json_object" }
                }));
                if config.api_key.trim().is_empty() {
                    request
                } else {
                    request.bearer_auth(&config.api_key)
                }
            })
        }
        AiProvider::OpenAIResponses => {
            let url = crate::services::analyzer::text_protocol::endpoint(
                config.provider,
                config.base_url.as_deref(),
            );
            let data_url = format!("data:{};base64,{encoded}", reference.media_type);
            let request = client.post(&url).json(&json!({
                "model": config.model,
                "store": false,
                "input": [{ "role": "user", "content": [
                    { "type": "input_text", "text": prompt },
                    { "type": "input_image", "image_url": data_url }
                ]}],
                "text": { "format": { "type": "json_object" } }
            }));
            let request = if config.api_key.trim().is_empty() {
                request
            } else {
                request.bearer_auth(&config.api_key)
            };
            (url, request)
        }
        AiProvider::Anthropic => {
            let url = crate::services::analyzer::text_protocol::endpoint(
                config.provider,
                config.base_url.as_deref(),
            );
            let request = client.post(&url).header("anthropic-version", "2023-06-01").json(&json!({
                "model": config.model,
                "max_tokens": 4096,
                "messages": [{ "role": "user", "content": [
                    { "type": "image", "source": {
                        "type": "base64",
                        "media_type": reference.media_type,
                        "data": encoded
                    } },
                    { "type": "text", "text": format!(
                        "{prompt}\n\nReturn one valid JSON object only, without Markdown fences."
                    ) }
                ]}]
            }));
            let request = if config.api_key.trim().is_empty() {
                request
            } else {
                request.header("x-api-key", &config.api_key)
            };
            (url, request)
        }
    };
    // The whole round trip, body included: a provider that sends headers and
    // then stalls would otherwise hold the caller until the client gives up.
    let (status, bytes) = tokio::time::timeout(timeout, async {
        let response = request.send().await?;
        let status = response.status();
        response.bytes().await.map(|bytes| (status, bytes))
    })
    .await
    .map_err(|_| "vision request timed out".to_string())?
    .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_RESPONSE_BYTES {
        return Err("vision response exceeds size limit".to_string());
    }
    if !status.is_success() {
        let preview = String::from_utf8_lossy(&bytes)
            .chars()
            .take(400)
            .collect::<String>();
        return Err(format!(
            "vision provider returned HTTP {status} from {url}: {preview}"
        ));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    match config.provider {
        AiProvider::Gemini => value
            .pointer("/candidates/0/content/parts")
            .and_then(Value::as_array)
            .and_then(|parts| {
                parts
                    .iter()
                    .find_map(|part| part.get("text").and_then(Value::as_str))
            })
            .map(str::to_string)
            .ok_or_else(|| "Gemini vision response contained no text".to_string()),
        AiProvider::OpenAI => openai_text(&value).map(str::to_string).ok_or_else(|| {
            format!(
                "OpenAI-compatible vision response contained no text (finish_reason={}, refusal={})",
                value.pointer("/choices/0/finish_reason").unwrap_or(&Value::Null),
                value.pointer("/choices/0/message/refusal").unwrap_or(&Value::Null),
            )
        }),
        AiProvider::OpenAIResponses | AiProvider::Anthropic => {
            crate::services::analyzer::text_protocol::response_text(config.provider, &value)
                .map_err(|error| error.to_string())
        }
    }
}

fn openai_text(value: &Value) -> Option<&str> {
    let content = value.pointer("/choices/0/message/content")?;
    if let Some(text) = content.as_str() {
        return Some(text);
    }
    content.as_array()?.iter().find_map(|part| {
        part.get("text")
            .and_then(Value::as_str)
            .or_else(|| part.pointer("/text/value").and_then(Value::as_str))
    })
}

pub(crate) fn parse_json_object(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if let Ok(value @ Value::Object(_)) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    serde_json::from_str(&extract_json_object_from_ai_response(trimmed)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback() -> Value {
        json!({
            "pixelCanvas": { "width": 1041, "height": 1388 },
            "anchors": {
                "face": { "x0": 340, "x1": 703, "y0": 170, "y1": 658 },
                "faceScale": 1.09009,
                "neckPivot": { "x": 525.84, "y": 723.45 },
                "neckBottom": 750
            },
            "layers": [{
                "role": "topwear", "x": 234, "y": 637, "w": 613, "h": 697
            }]
        })
    }

    #[test]
    fn fallback_targets_the_upper_torso_instead_of_the_waist() {
        let context = playback_context(&playback()).expect("context");
        let profile = fallback_profile(context);
        assert!((profile["centerY"].as_f64().unwrap() - 994.0).abs() < 0.001);
        assert!((profile["radiusY"].as_f64().unwrap() - 156.16).abs() < 0.001);
        assert!((profile["radiusX"].as_f64().unwrap() - 217.8).abs() < 0.001);
        assert_eq!(profile["motionScale"], 1.0);
        assert_eq!(profile["supportScale"], 0.45);
        assert_eq!(profile["garmentMotionScale"], 0.65);
    }

    #[test]
    fn male_policy_disables_secondary_motion() {
        let mut value = playback();
        assert!(apply_male_policy(&mut value));
        assert_eq!(value["chestProfile"]["enabled"], false);
        assert_eq!(value["chestProfile"]["motionScale"], 0.0);
        assert_eq!(value["chestProfile"]["supportScale"], 1.0);
        assert_eq!(value["chestProfile"]["garmentMotionScale"], 0.0);
        assert_eq!(value["chestProfile"]["source"], "gender-policy");
    }

    #[test]
    fn ai_size_and_garment_map_to_separate_bounded_controls() {
        let context = playback_context(&playback()).expect("context");
        let profile = profile_from_estimate(
            context,
            AiChestEstimate {
                center_x: 0.51,
                center_y: 0.72,
                radius_x: 0.18,
                radius_y: 0.13,
                visible_scale: 0.8,
                support_scale: 0.25,
                garment_motion_scale: 0.9,
                confidence: 0.9,
            },
        )
        .expect("profile");
        assert_eq!(profile["source"], "ai-vision");
        assert!(profile["motionScale"].as_f64().unwrap() > 1.1);
        assert!(profile["motionScale"].as_f64().unwrap() <= 1.14);
        assert!(profile["frequencyScale"].as_f64().unwrap() >= 0.9);
        assert_eq!(profile["supportScale"], 0.25);
        assert!((profile["garmentMotionScale"].as_f64().unwrap() - 0.9).abs() < 1e-6);
        assert!(valid_profile(&profile, context, true));
    }

    #[test]
    fn incomplete_profile_without_garment_dynamics_is_not_reused() {
        let context = playback_context(&playback()).expect("context");
        let mut profile = fallback_profile(context);
        profile["version"] = json!(1);
        profile.as_object_mut().unwrap().remove("supportScale");
        profile
            .as_object_mut()
            .unwrap()
            .remove("garmentMotionScale");
        assert!(!valid_profile(&profile, context, true));
    }

    #[test]
    fn small_ai_size_gets_conservative_continuous_motion() {
        let small = motion_scale_from_visible(0.35);
        let medium = motion_scale_from_visible(0.5);
        let large = motion_scale_from_visible(0.8);
        assert!((small - 0.4585).abs() < 0.001);
        assert!(small < medium);
        assert!(medium < large);
        assert_eq!(motion_scale_from_visible(0.0), MIN_AI_MOTION_SCALE);
        assert_eq!(motion_scale_from_visible(1.0), MAX_AI_MOTION_SCALE);
    }

    #[test]
    fn marginal_confidence_ai_result_is_blended_with_safe_geometry() {
        let context = playback_context(&playback()).expect("context");
        let profile = profile_from_estimate(
            context,
            AiChestEstimate {
                center_x: 0.5,
                center_y: 0.9,
                radius_x: 0.2,
                radius_y: 0.1,
                visible_scale: 0.5,
                support_scale: 0.5,
                garment_motion_scale: 0.6,
                confidence: 0.3,
            },
        )
        .expect("blended profile");
        assert_eq!(profile["source"], "ai-vision");
        assert!(profile["centerY"].as_f64().unwrap() < 1_070.0);
        assert!(profile["centerY"].as_f64().unwrap() > 994.0);
    }

    #[test]
    fn unusably_low_confidence_ai_result_is_rejected() {
        let context = playback_context(&playback()).expect("context");
        assert!(
            profile_from_estimate(
                context,
                AiChestEstimate {
                    center_x: 0.5,
                    center_y: 0.7,
                    radius_x: 0.2,
                    radius_y: 0.1,
                    visible_scale: 0.5,
                    support_scale: 0.5,
                    garment_motion_scale: 0.6,
                    confidence: 0.2,
                },
            )
            .is_none()
        );
    }

    fn region(playback: &Value) -> Option<[f64; 4]> {
        let profile = fallback_profile(playback_context(playback)?);
        Some(
            ["centerX", "centerY", "radiusX", "radiusY"]
                .map(|name| profile[name].as_f64().unwrap()),
        )
    }

    fn with_layers(layers: Value) -> Value {
        let mut value = playback();
        value["layers"] = layers;
        value
    }

    #[test]
    fn a_lining_before_the_top_is_passed_by() {
        let top =
            json!({ "name": "topwear", "role": "topwear", "x": 234, "y": 637, "w": 613, "h": 697 });
        let alone = region(&with_layers(json!([top]))).unwrap();
        // A coat's lining down by the legs, and one tucked behind the neck.
        for lining in [
            json!({ "name": "topwear-lining", "role": "topwear", "x": 300, "y": 1100, "w": 400, "h": 280 }),
            json!({ "name": "topwear-lining-2", "role": "topwear", "x": 480, "y": 700, "w": 90, "h": 40 }),
        ] {
            assert_eq!(region(&with_layers(json!([lining, top]))).unwrap(), alone);
        }
        // A lining alone is no top: the face and the neck place the chest.
        let lining = json!({ "name": "topwear-lining", "role": "topwear", "x": 300, "y": 1100, "w": 400, "h": 280 });
        assert_eq!(
            region(&with_layers(json!([lining]))).unwrap(),
            region(&with_layers(json!([]))).unwrap()
        );
        for name in ["-lining", "topwear-lining-12"] {
            assert!(is_lining_piece(name), "{name}");
        }
        for name in [
            "topwear",
            "lining-topwear",
            "topwear-lining-",
            "topwear-linings",
            "topwear-Lining",
            "topwear-lining-x",
            "topwear-lining-2-3",
        ] {
            assert!(!is_lining_piece(name), "{name}");
        }
    }

    #[test]
    fn a_top_off_the_canvas_leaves_the_chest_on_it() {
        // None of the top's middle on the canvas: the neck places the chest.
        let off = json!([{ "name": "topwear", "role": "topwear", "x": 1000, "y": 637, "w": 600, "h": 697 }]);
        assert_eq!(
            region(&with_layers(off.clone())).unwrap()[0],
            f64::from(525.84_f32)
        );
        // Some of it there: the chest stays in that part.
        let some = json!([{ "name": "topwear", "role": "topwear", "x": 700, "y": 637, "w": 600, "h": 697 }]);
        assert_eq!(region(&with_layers(some)).unwrap()[0], 790.0);
        // So too down it: a top below or above the canvas leaves the neck to
        // place the chest (the edge it would be pinned to is far from it)...
        for y in [1400, -800] {
            let away = json!([{ "name": "topwear", "role": "topwear", "x": 234, "y": y, "w": 613, "h": 697 }]);
            assert_eq!(region(&with_layers(away)).unwrap()[1], 994.0, "{y}");
        }
        // ...and one whose middle reaches onto it still holds it there.
        let low = json!([{ "name": "topwear", "role": "topwear", "x": 234, "y": 1200, "w": 613, "h": 697 }]);
        assert_eq!(
            region(&with_layers(low)).unwrap()[1],
            f64::from(1200.0_f32 + 697.0_f32 * 0.20)
        );
        // The model's estimate is held the same way: on the canvas.
        let context = playback_context(&with_layers(off)).expect("context");
        let estimate = AiChestEstimate {
            center_x: 1.0,
            center_y: 0.5,
            radius_x: 0.2,
            radius_y: 0.1,
            visible_scale: 0.5,
            support_scale: 0.5,
            garment_motion_scale: 0.5,
            confidence: 1.0,
        };
        let profile = profile_from_estimate(context, estimate).expect("profile");
        let center_x = profile["centerX"].as_f64().unwrap();
        assert!((0.0..=1041.0).contains(&center_x), "{center_x}");
        // A canvas edge f32 rounds up is read as the f32 below it.
        let mut tall = with_layers(json!([]));
        tall["pixelCanvas"]["height"] = json!(4096.0 / 3.0);
        tall["anchors"]["neckBottom"] = json!(1360);
        assert!(region(&tall).unwrap()[1] <= 4096.0 / 3.0);
    }

    #[test]
    fn no_canvas_is_too_small_to_read() {
        for (width, height) in [
            (1.0, 1.0),
            (1.99, 1388.0),
            (1041.0, 1.99),
            (2.0, 2.0),
            (1041.0, 3.0),
            (1041.0, 4.5),
            (2.5, 4.55),
        ] {
            let mut small = playback();
            small["pixelCanvas"] = json!({ "width": width, "height": height });
            let made = region(&small);
            assert_eq!(
                made.is_some(),
                width >= 2.0 && height >= 2.0,
                "{width} x {height}"
            );
            if let Some([x, y, radius_x, radius_y]) = made {
                assert!((0.0..=width).contains(&x) && (0.0..=height).contains(&y));
                assert!(
                    (1.0..=width / 2.0).contains(&radius_x)
                        && (1.0..=height / 2.0).contains(&radius_y)
                );
            }
        }
    }

    /// Any canvas, face, neck and top, and any answer from the model: no
    /// panic, and every region the player's check takes (its ranges, from the
    /// canvas as the playback has it).
    #[test]
    fn every_region_made_is_one_the_player_takes() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut pick = |values: &[f64]| {
            let index = next() as usize % (values.len() + 1);
            values
                .get(index)
                .copied()
                .unwrap_or_else(|| (next() % 1_000_000) as f64 / 97.0 - 2_000.0)
        };
        let edges = [
            0.5,
            1.0,
            1.99,
            2.0,
            3.0,
            4.5,
            4.55,
            5.0,
            1041.0,
            4096.0 / 3.0,
            4096.0,
            3.4e38,
        ];
        let spots = [-3.4e38, -1e6, -1.0, 0.0, 0.5, 1.0, 600.0, 1e6, 3.4e38];
        let mut other = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..20_000 {
            let value = json!({
                "pixelCanvas": { "width": pick(&edges), "height": pick(&edges) },
                "anchors": {
                    "face": { "x0": pick(&spots), "x1": pick(&spots), "y0": pick(&spots), "y1": pick(&spots) },
                    "neckPivot": { "x": pick(&spots) },
                    "neckBottom": pick(&spots)
                },
                "layers": [
                    { "name": "topwear-lining", "role": "topwear", "x": pick(&spots), "y": pick(&spots), "w": pick(&spots), "h": pick(&spots) },
                    { "name": "topwear", "role": "topwear", "x": pick(&spots), "y": pick(&spots), "w": pick(&spots), "h": pick(&spots) }
                ]
            });
            let Some(context) = playback_context(&value) else {
                continue;
            };
            let width = value["pixelCanvas"]["width"].as_f64().unwrap();
            let height = value["pixelCanvas"]["height"].as_f64().unwrap();
            let takes = |profile: &Value| {
                let number = |name: &str| profile[name].as_f64().filter(|value| value.is_finite());
                number("centerX").is_some_and(|value| (0.0..=width).contains(&value))
                    && number("centerY").is_some_and(|value| (0.0..=height).contains(&value))
                    && number("radiusX").is_some_and(|value| (1.0..=width / 2.0).contains(&value))
                    && number("radiusY").is_some_and(|value| (1.0..=height / 2.0).contains(&value))
            };
            assert!(takes(&fallback_profile(context)), "{value}");
            // The vision model's estimate, as the preview keeps it before
            // the import checks it again: every one made is one the player
            // takes too.
            let shares = [0.0, 1e-7, 0.25, 0.5, 0.75, 1.0];
            for _ in 0..4 {
                let mut share = || {
                    other ^= other << 13;
                    other ^= other >> 7;
                    other ^= other << 17;
                    shares[other as usize % shares.len()] as f32
                };
                let estimate = AiChestEstimate {
                    center_x: share(),
                    center_y: share(),
                    radius_x: share().max(1e-7),
                    radius_y: share().max(1e-7),
                    visible_scale: share(),
                    support_scale: share(),
                    garment_motion_scale: share(),
                    confidence: 0.75 + share() * 0.25,
                };
                if let Some(profile) = profile_from_estimate(context, estimate) {
                    assert!(takes(&profile), "{value} {profile}");
                }
            }
        }
    }

    /// The geometry on the cases in `rig_chest_geometry_cases.json`: each
    /// case's playback and the region this code makes of it, the four numbers
    /// to the bit (or none). Other copies of this formula carry the same file
    /// and are held to the same numbers. With `RIG_CHEST_CASES_WRITE=1` this
    /// code's numbers are written into it.
    #[test]
    fn the_geometry_cases_are_this_codes() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/services/rig_chest_geometry_cases.json"
        );
        let mut file: Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let write = std::env::var_os("RIG_CHEST_CASES_WRITE").is_some();
        let cases = file["cases"].as_array_mut().unwrap();
        assert!(cases.len() > 500);
        for case in cases {
            let made = playback_context(&case["playback"]).map_or(Value::Null, |context| {
                let profile = fallback_profile(context);
                json!(
                    ["centerX", "centerY", "radiusX", "radiusY"].map(|name| profile[name].clone())
                )
            });
            if write {
                case["expected"] = made;
            } else {
                assert_eq!(made, case["expected"], "{}", case["name"]);
            }
        }
        if write {
            std::fs::write(path, serde_json::to_string_pretty(&file).unwrap() + "\n").unwrap();
        }
    }
}
