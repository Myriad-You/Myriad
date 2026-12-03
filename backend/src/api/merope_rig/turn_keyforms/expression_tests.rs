use super::*;

fn passed() -> see_through::TurnJudgement {
    see_through::TurnJudgement {
        fringe: Some(1.02),
        eyes: Some(0.81),
        badness: 0.0,
        ..Default::default()
    }
}

fn answer(raw: &'static str) -> impl FnOnce() -> std::future::Ready<Result<String, String>> {
    move || std::future::ready(Ok(raw.to_string()))
}

const SAME: &str = r#"{"sameExpression": true, "changed": []}"#;
const CHANGED: &str =
    "```json\n{\"sameExpression\": false, \"changed\": [\"mouth\", \"brows\"]}\n```";

#[tokio::test]
async fn a_turn_the_model_sees_with_the_same_expression_is_left_as_judged() {
    let cache = TurnCache::scratch();
    let judged = judged(
        passed(),
        false,
        "plus",
        &cache,
        "expression-a",
        answer(SAME),
    )
    .await
    .0;
    assert!(judged.faults.is_empty());
    assert_eq!(judged.badness, 0.0);
    cache.remove();
}

#[tokio::test]
async fn a_changed_expression_is_a_fault_drawn_again() {
    let cache = TurnCache::scratch();
    let judged = judged(
        passed(),
        false,
        "down",
        &cache,
        "expression-a",
        answer(CHANGED),
    )
    .await
    .0;
    assert_eq!(judged.faults, ["expression"]);
    assert_eq!(judged.badness, BADNESS);
    // What the Space measured is kept beside it.
    assert_eq!(judged.eyes, Some(0.81));
    cache.remove();
}

#[tokio::test]
async fn a_model_that_fails_or_gives_no_verdict_leaves_the_turn_as_judged() {
    let cache = TurnCache::scratch();
    let failed = || std::future::ready(Err("vision provider returned HTTP 503".to_string()));
    let (judged_failed, checked) =
        judged(passed(), false, "up", &cache, "expression-a", failed).await;
    assert!(judged_failed.faults.is_empty() && judged_failed.badness == 0.0 && !checked);
    let rambling = answer("I think they look alike.");
    let (judged_rambling, _) =
        judged(passed(), false, "up", &cache, "expression-a", rambling).await;
    assert!(judged_rambling.faults.is_empty() && judged_rambling.badness == 0.0);
    // Neither is kept: the next run asks again.
    assert!(cache.read("expression-a").await.is_none());
    cache.remove();
}

#[tokio::test]
async fn a_turn_the_space_faulted_is_asked_about_only_against_a_checked_one() {
    let cache = TurnCache::scratch();
    let faulted = see_through::TurnJudgement {
        fringe: Some(1.4),
        faults: vec!["fringe".into()],
        badness: 0.12,
        ..Default::default()
    };
    let never = || -> std::future::Ready<Result<String, String>> { panic!("asked") };
    let (kept, checked) = judged(
        faulted.clone(),
        false,
        "minus",
        &cache,
        "expression-a",
        never,
    )
    .await;
    assert_eq!(kept.faults, ["fringe"]);
    assert_eq!(kept.badness, 0.12);
    assert!(!checked);
    // Weighed against a drawing that was checked, it is asked too.
    let (weighed, checked) =
        judged(kept, true, "minus", &cache, "expression-b", answer(CHANGED)).await;
    assert_eq!(weighed.faults, ["fringe", "expression"]);
    assert_eq!(weighed.badness, 0.12 + BADNESS);
    assert!(checked);
    // Taken up again, a faulted one with its verdict kept is checked from
    // there, without asking.
    let (resumed, checked) = judged(faulted, false, "minus", &cache, "expression-b", never).await;
    assert_eq!(resumed.faults, ["fringe", "expression"]);
    assert!(checked);
    cache.remove();
}

#[tokio::test]
async fn an_answer_is_kept_and_a_run_taken_up_again_does_not_ask_again() {
    let cache = TurnCache::scratch();
    judged(
        passed(),
        false,
        "plus",
        &cache,
        "expression-a",
        answer(CHANGED),
    )
    .await;
    let never = || -> std::future::Ready<Result<String, String>> { panic!("asked again") };
    let (again, _) = judged(passed(), false, "plus", &cache, "expression-a", never).await;
    assert_eq!(again.faults, ["expression"]);
    assert_eq!(again.badness, BADNESS);
    cache.remove();
}

#[test]
fn verdicts_are_read_from_the_answer() {
    assert_eq!(
        Verdict::parse(CHANGED),
        Some(Verdict {
            same: false,
            changed: vec!["mouth".into(), "brows".into()],
        })
    );
    assert_eq!(Verdict::parse(SAME).map(|v| v.same), Some(true));
    assert_eq!(Verdict::parse(r#"{"changed": ["eyes"]}"#), None);
    assert_eq!(Verdict::parse("no"), None);
    let shadowed =
        "{\"sameExpression\": false, \"changed\": []} then {\"sameExpression\": \"maybe\"}";
    assert_eq!(Verdict::parse(shadowed).map(|v| v.same), Some(false));
    // Words before a fenced answer, braces among them, are passed over.
    let fenced = "The mouth {left} is closed; the right one smiles.\n```json\n{\"sameExpression\": false, \"changed\": [\"mouth\"]}\n```";
    assert_eq!(
        Verdict::parse(fenced).map(|v| (v.same, v.changed)),
        Some((false, vec!["mouth".into()]))
    );
    // A fault is added once, however often it is checked.
    let changed = Verdict::parse(CHANGED);
    let twice = with_verdict(with_verdict(passed(), changed.as_ref()), changed.as_ref());
    assert_eq!(twice.faults, ["expression"]);
    assert_eq!(twice.badness, BADNESS);
}

#[test]
fn each_drawing_and_side_has_its_own_answer() {
    let name = cache_name("plus", b"front", b"turned");
    assert_eq!(name.len(), "expression-".len() + 24);
    assert_eq!(name, cache_name("plus", b"front", b"turned"));
    assert_ne!(name, cache_name("minus", b"front", b"turned"));
    assert_ne!(name, cache_name("plus", b"front", b"turned again"));
    assert_ne!(name, cache_name("plus", b"fron", b"tturned"));
}

/// A PSD with only its layer records, as See-through writes them: `(name,
/// [left, top, right, bottom])` on a `canvas` (width, height).
fn psd(canvas: (u32, u32), layers: &[(&str, [i32; 4])]) -> Vec<u8> {
    let mut out = b"8BPS".to_vec();
    out.extend(1u16.to_be_bytes());
    out.extend([0u8; 6]);
    out.extend(4u16.to_be_bytes());
    out.extend(canvas.1.to_be_bytes());
    out.extend(canvas.0.to_be_bytes());
    out.extend(8u16.to_be_bytes());
    out.extend(3u16.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    out.extend(0u32.to_be_bytes());
    // A first alpha channel holding the merged transparency: the count is negative.
    let mut records = (-(layers.len() as i16)).to_be_bytes().to_vec();
    for (name, [left, top, right, bottom]) in layers {
        for value in [top, left, bottom, right] {
            records.extend(value.to_be_bytes());
        }
        records.extend(1u16.to_be_bytes());
        records.extend((-1i16).to_be_bytes());
        records.extend(2u32.to_be_bytes());
        records.extend(b"8BIMnorm");
        records.extend([255, 0, 0, 0]);
        let mut extra = 0u32.to_be_bytes().to_vec();
        extra.extend(0u32.to_be_bytes());
        extra.push(name.len() as u8);
        extra.extend(name.as_bytes());
        while (extra.len() - 8) % 4 != 0 {
            extra.push(0);
        }
        extra.extend(b"8BIMluni");
        extra.extend(0u32.to_be_bytes());
        records.extend((extra.len() as u32).to_be_bytes());
        records.extend(extra);
    }
    let mut info = (records.len() as u32).to_be_bytes().to_vec();
    info.extend(records);
    out.extend((info.len() as u32).to_be_bytes());
    out.extend(info);
    out
}

#[test]
fn the_face_is_cut_where_the_decomposition_put_it_on_the_picture() {
    // A 1086x1448 picture on See-through's 1088x1664 canvas: scaled 1.0018
    // and centred, 106.7 px down; its face at 321..802 x 244..825 there.
    let layers = [
        ("back hair", [200, 100, 900, 1300]),
        ("face", [321, 244, 802, 825]),
        ("eyewhite-l", [400, 500, 480, 540]),
        ("front hair", [300, 150, 820, 600]),
    ];
    let [x, y, w, h] = face_box(&psd((1088, 1664), &layers), 1086, 1448).unwrap();
    // 320..801 x 137..717 on the picture, a fifth higher above for the brows,
    // an eighth wider for the eyes' corners.
    let near = |a: u32, b: u32| a.abs_diff(b) <= 2;
    assert!(near(x, 263) && near(y, 21), "{x} {y}");
    assert!(near(w, 595) && near(h, 731), "{w} {h}");
    // A face's pieces count together; one at the picture's edge is clipped to it.
    let parts = [
        ("face-1", [0, 300, 500, 700]),
        ("face-2", [400, 244, 802, 825]),
    ];
    let [x, _, w, _] = face_box(&psd((1088, 1664), &parts), 1086, 1448).unwrap();
    assert_eq!(x, 0);
    assert!(near(x + w, 896), "{w}");
    // No face, or no PSD: none.
    assert_eq!(face_box(&psd((1088, 1664), &layers[..1]), 1086, 1448), None);
    assert_eq!(face_box(b"8BPS", 1086, 1448), None);
}

#[test]
fn faces_without_a_face_layer_are_cut_where_a_bust_has_its_head() {
    let picture = |width: u32, height: u32| {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba([200, 180, 170, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    assert_eq!(head_box(1000, 1500), [200, 45, 600, 780]);
    let front = (
        psd((1088, 1664), &[("face", [321, 244, 802, 825])]),
        picture(1086, 1448),
    );
    // The turned decomposition names no face: both are cut at the head's usual place.
    let turned = (
        psd((1088, 1664), &[("front hair", [0, 0, 10, 10])]),
        picture(1086, 1448),
    );
    let pair = image::load_from_memory(&faces(front, turned).unwrap()).unwrap();
    assert_eq!(pair.height(), 1024);
    let half = 652 * 1024 / 753;
    assert!(
        pair.width().abs_diff(2 * half + 24) <= 2,
        "{}",
        pair.width()
    );
    assert!(
        faces(
            (b"x".to_vec(), b"x".to_vec()),
            (b"x".to_vec(), b"x".to_vec())
        )
        .is_none()
    );
}
