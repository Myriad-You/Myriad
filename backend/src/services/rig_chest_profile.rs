//! A figure's chest region in its playback (`chestProfile`): where the paired
//! upper-torso volume sits, and how it moves. Packages carry the one they were
//! made with; what this site does with it is the visual profile's policy,
//! applied as a package is read.

use serde_json::{Value, json};

const PROFILE_VERSION: u8 = 2;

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

/// Apply the authoritative visual-profile policy: the region stays where the
/// geometry puts it, and nothing of it moves on its own.
pub fn apply_male_policy(playback: &mut Value) -> bool {
    let Some(context) = playback_context(playback) else {
        return false;
    };
    let Some(object) = playback.as_object_mut() else {
        return false;
    };
    object.insert("chestProfile".to_string(), still_profile(context));
    true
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

fn still_profile(context: PlaybackContext) -> Value {
    let (center_x, center_y, radius_x, radius_y) = geometry(context);
    json!({
        "version": PROFILE_VERSION,
        "enabled": false,
        "source": "gender-policy",
        "centerX": center_x,
        "centerY": center_y,
        "radiusX": radius_x,
        "radiusY": radius_y,
        "visibleScale": 0.0,
        "motionScale": 0.0,
        "frequencyScale": 1.0,
        "supportScale": 1.0,
        "garmentMotionScale": 0.0,
        "confidence": 1.0,
    })
}

fn geometry(context: PlaybackContext) -> (f32, f32, f32, f32) {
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
    fn the_region_is_the_upper_torso_instead_of_the_waist() {
        let context = playback_context(&playback()).expect("context");
        let profile = still_profile(context);
        assert!((profile["centerY"].as_f64().unwrap() - 994.0).abs() < 0.001);
        assert!((profile["radiusY"].as_f64().unwrap() - 156.16).abs() < 0.001);
        assert!((profile["radiusX"].as_f64().unwrap() - 217.8).abs() < 0.001);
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

    fn region(playback: &Value) -> Option<[f64; 4]> {
        let profile = still_profile(playback_context(playback)?);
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

    /// Any canvas, face, neck and top: no panic, and every region the player's check takes (its ranges, from the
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
            assert!(takes(&still_profile(context)), "{value}");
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
                let profile = still_profile(context);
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
