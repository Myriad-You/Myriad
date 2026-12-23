//! The parts of the pieces a garment was split into, when a rig's moving parts are looked for
//! again. Each piece swings by a part of its own in the rig's profile, written when it was split
//! out; the vision model lists the parts it sees, and does not know which of them are pieces.

use serde_json::Value;

/// How much of two boxes' joint area they share when they are around the same thing.
const SAME_THING: f64 = 0.5;

/// `found`, what a search gave, with the parts of the rig's pieces kept as they are after its own.
/// A found part that is one of those pieces is left out: drawn in the piece's layer, or in the
/// garment it came out of (or in no layer) with a box that is the piece's. Past `most` parts the
/// last found ones go, the least visible as the model lists them; no piece's part is dropped to
/// make room.
pub(super) fn keep(playback: &Value, mut found: Value, most: usize) -> Value {
    let layers = list(playback.get("layers"));
    let pieces: Vec<(&Value, &Value)> = list(playback.pointer("/partProfile/parts"))
        .iter()
        .filter(|part| part.get("separate").and_then(Value::as_bool) == Some(true))
        .filter_map(|part| {
            let own = layers
                .iter()
                .find(|layer| text(layer, "name") == text(part, "layer") && is_split_out(layer))?;
            Some((part, own))
        })
        .collect();
    if let Some(parts) = found.get_mut("parts").and_then(Value::as_array_mut) {
        parts.retain(|part| {
            !pieces
                .iter()
                .any(|(piece, own)| is_piece(part, piece, own, layers))
        });
        parts.truncate(most.saturating_sub(pieces.len()));
        parts.extend(pieces.into_iter().map(|(piece, _)| piece.clone()));
    }
    found
}

fn list(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

/// Whether a layer is a piece split out of a garment, whose id is `<class>:<name>`: a class alone
/// is a garment not split, or what is left of one.
fn is_split_out(layer: &Value) -> bool {
    text(layer, "piece").is_some_and(|piece| piece.contains(':'))
}

/// Whether a found part is what a piece's part, drawn in the layer `own`, is of.
fn is_piece(found: &Value, piece: &Value, own: &Value, layers: &[Value]) -> bool {
    let Some(layer) = text(found, "layer") else {
        return same_thing(found, piece);
    };
    // The garment a piece came out of keeps its rectangle, which the piece's layer has too.
    let garment = |other: &Value| {
        text(other, "name") == Some(layer)
            && !is_split_out(other)
            && ["role", "x", "y", "w", "h"]
                .iter()
                .all(|key| other.get(key) == own.get(key))
    };
    text(own, "name") == Some(layer) || layers.iter().any(garment) && same_thing(found, piece)
}

fn same_thing(a: &Value, b: &Value) -> bool {
    shared(a, b).is_some_and(|share| share >= SAME_THING)
}

/// The area two parts' boxes share, of the area they cover together.
fn shared(a: &Value, b: &Value) -> Option<f64> {
    let corners = |part: &Value| -> Option<[f64; 4]> {
        let list = part.get("box")?.as_array()?;
        let read: Option<Vec<f64>> = list.iter().map(Value::as_f64).collect();
        read?.try_into().ok()
    };
    let (a, b) = (corners(a)?, corners(b)?);
    let area = |x0: f64, y0: f64, x1: f64, y1: f64| (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let both = area(
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    );
    let either = area(a[0], a[1], a[2], a[3]) + area(b[0], b[1], b[2], b[3]) - both;
    (either > 0.0).then(|| both / either)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn part(name: &str, layer: Option<&str>, separate: bool, bounds: [i32; 4]) -> Value {
        json!({ "name": name, "layer": layer, "separate": separate, "box": bounds,
            "anchor": [bounds[0], bounds[1]], "bone": "chest", "motion": "sway",
            "material": "knit", "stiffness": 0.4, "weight": 0.5 })
    }

    fn profile(parts: Vec<Value>) -> Value {
        json!({ "version": 1, "source": "ai-vision", "parts": parts })
    }

    const FRONT: &str = "topwear:cardigan-front@l";
    const COLLAR: &str = "topwear:sailor-collar";

    fn layer(name: &str, role: &str, piece: Option<&str>) -> Value {
        let top = if role == "topwear" { 440 } else { 890 };
        let mut layer =
            json!({ "name": name, "role": role, "x": 280, "y": top, "w": 440, "h": 600 });
        if let Some(piece) = piece {
            layer["piece"] = json!(piece);
        }
        layer
    }

    /// A blouse with a cardigan front and a collar split out of it, and a skirt left whole.
    fn split_rig() -> Value {
        json!({
            "layers": [
                layer("bottomwear", "bottomwear", Some("bottomwear")),
                layer("topwear", "topwear", None),
                layer(FRONT, "topwear", Some(FRONT)),
                layer(COLLAR, "topwear", Some(COLLAR)),
            ],
            "partProfile": profile(vec![
                part("old skirt", Some("bottomwear"), true, [300, 900, 700, 1300]),
                part(FRONT, Some(FRONT), true, [300, 500, 420, 1000]),
                part(COLLAR, Some(COLLAR), true, [350, 450, 650, 600]),
                part("topwear:gone", Some("topwear:gone"), true, [400, 600, 450, 700]),
            ]),
        })
    }

    fn names(profile: &Value) -> Vec<&str> {
        let parts = profile["parts"].as_array().unwrap();
        parts
            .iter()
            .map(|part| part["name"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn a_search_again_keeps_the_pieces_parts_and_replaces_the_rest() {
        let rig = split_rig();
        let found = profile(vec![part(
            "skirt",
            Some("bottomwear"),
            true,
            [310, 900, 690, 1300],
        )]);
        let kept = keep(&rig, found, 64);
        // The old skirt gives way to the new one; a part of a layer no longer there goes.
        assert_eq!(names(&kept), ["skirt", FRONT, COLLAR]);
        assert_eq!(kept["parts"][1], rig["partProfile"]["parts"][1]);
        assert_eq!(kept["source"], "ai-vision");
        // Nothing found is no reason to lose them either.
        assert_eq!(names(&keep(&rig, profile(vec![]), 64)), [FRONT, COLLAR]);
    }

    #[test]
    fn a_found_part_that_is_a_piece_gives_way_to_the_pieces_own() {
        let found = profile(vec![
            part("collar", Some(COLLAR), false, [350, 450, 650, 590]),
            part(
                "cardigan front",
                Some("topwear"),
                false,
                [305, 510, 425, 990],
            ),
            part("front, no layer", None, false, [300, 500, 420, 1000]),
            // In the collar's box, but not the collar.
            part("neck bow", Some("topwear"), false, [470, 560, 530, 640]),
            // Where the front is, but on the skirt.
            part("chain", Some("bottomwear"), false, [300, 500, 420, 1000]),
        ]);
        assert_eq!(
            names(&keep(&split_rig(), found, 64)),
            ["neck bow", "chain", FRONT, COLLAR]
        );
    }

    #[test]
    fn the_garment_a_piece_came_out_of_is_known_by_its_rectangle_not_its_name() {
        let piece = "bottomwear:pleated-skirt";
        let lining = json!({ "name": "bottomwear-lining", "role": "bottomwear",
            "x": 270, "y": 880, "w": 460, "h": 620 });
        let rig = json!({
            "layers": [
                lining,
                layer("recovered-bottomwear", "bottomwear", None),
                layer(piece, "bottomwear", Some(piece)),
            ],
            "partProfile": profile(vec![part(piece, Some(piece), true, [300, 900, 700, 1300])]),
        });
        let drawn_in = |layer| part(layer, Some(layer), false, [305, 900, 700, 1295]);
        let found = profile(vec![
            drawn_in("recovered-bottomwear"),
            drawn_in("bottomwear-lining"),
        ]);
        assert_eq!(names(&keep(&rig, found, 64)), ["bottomwear-lining", piece]);
    }

    #[test]
    fn a_part_that_only_lies_in_a_pieces_layer_is_replaced_like_any_other() {
        let mut rig = split_rig();
        rig["partProfile"]["parts"][1]["separate"] = json!(false);
        let front = part("cardigan front", Some(FRONT), true, [300, 500, 420, 1000]);
        let kept = keep(&rig, profile(vec![front]), 64);
        assert_eq!(names(&kept), ["cardigan front", COLLAR]);
    }

    #[test]
    fn with_no_room_for_all_the_last_found_go_and_no_piece() {
        let found = || {
            let skirts = (0..4).map(|at| {
                let name = format!("part {at}");
                part(&name, Some("bottomwear"), false, [300, 900, 700, 1300])
            });
            profile(skirts.collect())
        };
        assert_eq!(
            names(&keep(&split_rig(), found(), 4)),
            ["part 0", "part 1", FRONT, COLLAR]
        );
        assert_eq!(names(&keep(&split_rig(), found(), 1)), [FRONT, COLLAR]);
    }

    #[test]
    fn a_rig_with_no_pieces_takes_what_was_found_as_it_is() {
        let mut rig = split_rig();
        for layer in rig["layers"].as_array_mut().unwrap() {
            layer.as_object_mut().unwrap().remove("piece");
        }
        let found = profile(vec![part("skirt", None, false, [1, 2, 3, 4])]);
        assert_eq!(keep(&rig, found.clone(), 64), found);
        assert_eq!(keep(&json!({}), found.clone(), 64), found);
    }
}
