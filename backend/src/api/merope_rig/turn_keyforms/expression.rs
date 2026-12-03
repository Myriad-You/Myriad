//! A turned drawing's face held against the front's by a vision model: the
//! Space measures the eyes' openness from the layers, not a changed look (a
//! frown, a smile, brows raised). A drawing the Space passed is asked about,
//! and a redraw weighed against one that was asked (so that both badnesses
//! count the expression); one it sees with another expression gets the
//! fault `expression` and is drawn again like any faulted turn. A model that is not there or
//! does not answer leaves the drawing as the Space judged it.
//!
//! The question is a paid call of the job's (`live::detached`), one artefact
//! a drawing, and its answer kept in the cache by both pictures: a run taken
//! up again reads it there and never asks again.

use sha2::{Digest, Sha256};

use super::{TurnCache, live};
use crate::services::{agent::merope::api::onboarding_ai, image_generation, see_through};

/// The fault a changed expression is.
pub(super) const FAULT: &str = "expression";
/// Added to the badness of a turn whose expression changed: as much as eyes
/// shut outright weigh in the Space's measure, past any fringe or head size
/// seen on a drawing kept so far.
pub(super) const BADNESS: f64 = 1.0;
/// Bumped with the question, so an answer to an older one is not read back.
const ASKED: &str = "v1";
/// What the ledger is told of a call that never answered: the two faces
/// (about 1,600 tokens as a picture) and the question in, a short verdict out.
const ESTIMATE: (i32, i32) = (2_000, 300);

/// How each side's drawing was asked to move, for the question.
fn movement(side: &str) -> &'static str {
    match side {
        "plus" => "turned about 30 degrees toward the viewer's right",
        "minus" => "turned about 30 degrees toward the viewer's left",
        "up" => "tilted back about 30 degrees, the face looking upward",
        _ => "lowered about 30 degrees, the face looking downward",
    }
}

fn prompt(side: &str) -> String {
    format!(
        r#"The image shows two crops of one illustrated character's face side by side. LEFT is the original, facing the viewer. RIGHT is a redraw in which only the head was {movement}; the facial expression was to stay exactly the same. Answer with JSON only:
{{"sameExpression": true | false, "changed": ["brows" | "eyes" | "mouth" | "other"]}}

sameExpression — false only when the expression itself clearly changed: eyes closed, half-closed, squinting or opened wider than on the left; eyebrows raised, lowered, furrowed or angled differently; the mouth opened, closed, smiling, frowning or pouting where the left one is not; tears or a new blush. Allow for what the movement alone changes in how the face looks: eyes and mouth foreshortened or seen at an angle, the far eye partly hidden, eyelids that look lower on a face looking down and higher on one looking up, hair now covering a brow. A difference the movement explains is not a change.
changed — the parts whose expression changed; empty when sameExpression is true."#,
        movement = movement(side)
    )
}

/// The vision model's verdict on one turned drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Verdict {
    pub(super) same: bool,
    pub(super) changed: Vec<String>,
}

impl Verdict {
    /// The answer's JSON object, or None when it gives no verdict. The last
    /// object that says `sameExpression` is the answer: through OpenRouter the
    /// model often writes a few lines first (braces and all) and fences the
    /// JSON (28 of 114 answers on 12-03).
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let answer = raw.match_indices('{').rev().find_map(|(start, _)| {
            serde_json::Deserializer::from_str(&raw[start..])
                .into_iter::<serde_json::Value>()
                .next()?
                .ok()
                .filter(|value| {
                    value
                        .get("sameExpression")
                        .is_some_and(|same| same.is_boolean())
                })
        })?;
        let same = answer.get("sameExpression")?.as_bool()?;
        let changed = answer
            .get("changed")
            .and_then(serde_json::Value::as_array)
            .map(|parts| {
                parts
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(|part| part.trim().chars().take(16).collect::<String>())
                    .filter(|part| !part.is_empty())
                    .take(4)
                    .collect()
            })
            .unwrap_or_default();
        Some(Self { same, changed })
    }

    fn cached(&self) -> String {
        serde_json::json!({ "sameExpression": self.same, "changed": self.changed }).to_string()
    }
}

/// `judgement` with the verdict on its expression: a changed one is the
/// fault `expression` and `BADNESS` more; none leaves it as judged.
pub(super) fn with_verdict(
    mut judgement: see_through::TurnJudgement,
    verdict: Option<&Verdict>,
) -> see_through::TurnJudgement {
    if verdict.is_some_and(|verdict| !verdict.same) && !judgement.faults.iter().any(|f| f == FAULT)
    {
        judgement.faults.push(FAULT.to_string());
        judgement.badness += BADNESS;
    }
    judgement
}

/// The verdict kept under `name` in the cache, or else the one `ask` gets
/// (kept there for a run taken up again); None when the model gave none.
pub(super) async fn verdict<F, Fut>(cache: &TurnCache, name: &str, ask: F) -> Option<Verdict>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    if let Some(kept) = cache.read(name).await
        && let Some(verdict) = std::str::from_utf8(&kept).ok().and_then(Verdict::parse)
    {
        return Some(verdict);
    }
    match ask().await {
        Ok(raw) => {
            let verdict = Verdict::parse(&raw);
            match &verdict {
                Some(verdict) => cache.write(name, verdict.cached().as_bytes()).await,
                None => tracing::warn!("the expression check gave no verdict; judged without it"),
            }
            verdict
        }
        Err(error) => {
            tracing::warn!(%error, "the expression check could not be asked; judged without it");
            None
        }
    }
}

/// `judgement` of `side` with its expression checked, and whether it was:
/// asked when the Space found nothing wrong with it (a faulted one is drawn
/// again anyway) or `always` (a redraw weighed against a drawing that was
/// checked). A faulted one whose verdict is in the cache (a run taken up
/// again) is checked from there, at no cost. `ask` is only called when the
/// verdict is not in the cache.
pub(super) async fn judged<F, Fut>(
    judgement: see_through::TurnJudgement,
    always: bool,
    side: &str,
    cache: &TurnCache,
    name: &str,
    ask: F,
) -> (see_through::TurnJudgement, bool)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let verdict = if always || judgement.faults.is_empty() {
        verdict(cache, name, ask).await
    } else {
        let kept = cache.read(name).await;
        let Some(verdict) = kept
            .as_deref()
            .and_then(|kept| std::str::from_utf8(kept).ok())
            .and_then(Verdict::parse)
        else {
            return (judgement, false);
        };
        Some(verdict)
    };
    if let Some(Verdict {
        same: false,
        changed,
    }) = &verdict
    {
        tracing::info!(side, ?changed, "the turned drawing changed the expression");
    }
    let checked = verdict.is_some();
    (with_verdict(judgement, verdict.as_ref()), checked)
}

/// The cache's name for the verdict on `turned` against `front` for `side`.
pub(super) fn cache_name(side: &str, front: &[u8], turned: &[u8]) -> String {
    let mut hasher = Sha256::new();
    for part in [ASKED.as_bytes(), side.as_bytes(), front, turned] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    let digest = hasher.finalize();
    let hex: String = digest[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("expression-{hex}")
}

/// Asks the vision model whether the turned face kept the front's
/// expression, as a paid call of the job's making `artefact`: the raw
/// answer, or why there is none (no model set up, a picture that could not
/// be cut, an earlier run's call not to be made again, a failed call).
pub(super) async fn ask(
    artefact: String,
    side: &'static str,
    front: (Vec<u8>, Vec<u8>),
    turned: (Vec<u8>, Vec<u8>),
) -> Result<String, String> {
    let Some(target) = onboarding_ai::vision_target().await else {
        return Err("no vision model is set up".into());
    };
    let pair = faces(front, turned).ok_or("the faces could not be cut out")?;
    let pair = image_generation::ImageReference::new(pair, "image/png")
        .map_err(|_| "the faces could not be put side by side".to_string())?;
    let attribution = live::drawing_attribution().map_err(|_| "outside its job".to_string())?;
    let call = async move {
        onboarding_ai::run_vision_call("turn-expression", &prompt(side), &pair)
            .await
            .map_err(|error| error.to_string())
    };
    live::detached(
        attribution,
        &artefact,
        &target,
        ESTIMATE,
        Result::is_ok,
        call,
    )
    .await
    .map_err(|(status, _)| format!("the call was not made ({status})"))?
    .ok_or_else(|| "the call stopped".to_string())?
}

/// The front and turned faces, each cut from its picture where its
/// decomposition has the face, side by side.
fn faces(
    (front_psd, front_picture): (Vec<u8>, Vec<u8>),
    (turned_psd, turned_picture): (Vec<u8>, Vec<u8>),
) -> Option<Vec<u8>> {
    let front = image::load_from_memory(&front_picture).ok()?;
    let turned = image::load_from_memory(&turned_picture).ok()?;
    let boxes = face_box(&front_psd, front.width(), front.height()).zip(face_box(
        &turned_psd,
        turned.width(),
        turned.height(),
    ));
    // Both cut the same way: without a face in either, the head's usual place in both.
    let (front_box, turned_box) = boxes.unwrap_or_else(|| {
        (
            head_box(front.width(), front.height()),
            head_box(turned.width(), turned.height()),
        )
    });
    let png = |picture: &image::DynamicImage, [x, y, w, h]: [u32; 4]| {
        let mut out = std::io::Cursor::new(Vec::new());
        picture
            .crop_imm(x, y, w, h)
            .write_to(&mut out, image::ImageFormat::Png)
            .ok()?;
        Some(out.into_inner())
    };
    onboarding_ai::side_by_side(&png(&front, front_box)?, &png(&turned, turned_box)?)
}

/// Where a bust's head usually is when the decomposition names no face:
/// the middle three fifths across, the top half down. `[x, y, w, h]`.
fn head_box(width: u32, height: u32) -> [u32; 4] {
    let (w, h) = (width as f64, height as f64);
    let at = |v: f64| v.round().max(0.0) as u32;
    [
        at(w * 0.2),
        at(h * 0.03),
        at(w * 0.6).max(1),
        at(h * 0.52).max(1),
    ]
}

/// The face on a `width` x `height` picture, from its decomposition's face
/// layers, with room above for the brows under a fringe and beside for the
/// eyes' outer corners: `[x, y, w, h]`. The picture sits on the
/// decomposition's canvas scaled to fit and centred (See-through's
/// `fit_pad_resize`). None without a face layer.
pub(super) fn face_box(psd: &[u8], width: u32, height: u32) -> Option<[u32; 4]> {
    let ((canvas_w, canvas_h), layers) = psd_layers(psd)?;
    let [left, top, right, bottom] = layers
        .iter()
        .filter(|(name, _)| name.split('-').next().map(str::trim) == Some("face"))
        .map(|(_, bounds)| *bounds)
        .filter(|[l, t, r, b]| r > l && b > t)
        .reduce(|[l, t, r, b], [l2, t2, r2, b2]| [l.min(l2), t.min(t2), r.max(r2), b.max(b2)])?;
    let (pw, ph) = (f64::from(width.max(1)), f64::from(height.max(1)));
    let scale = (f64::from(canvas_w) / pw).min(f64::from(canvas_h) / ph);
    let (ox, oy) = (
        (f64::from(canvas_w) - pw * scale) / 2.0,
        (f64::from(canvas_h) - ph * scale) / 2.0,
    );
    let x = |v: i32| (f64::from(v) - ox) / scale;
    let y = |v: i32| (f64::from(v) - oy) / scale;
    let (x0, x1, y0, y1) = (x(left), x(right), y(top), y(bottom));
    let (fw, fh) = (x1 - x0, y1 - y0);
    let x0 = (x0 - fw * 0.12).clamp(0.0, pw - 1.0);
    let x1 = (x1 + fw * 0.12).clamp(x0 + 1.0, pw);
    let y0 = (y0 - fh * 0.2).clamp(0.0, ph - 1.0);
    let y1 = (y1 + fh * 0.06).clamp(y0 + 1.0, ph);
    Some([
        x0 as u32,
        y0 as u32,
        ((x1 - x0) as u32).max(1),
        ((y1 - y0) as u32).max(1),
    ])
}

/// A PSD's canvas (width, height) and its layers' names and bounds
/// (left, top, right, bottom), from its layer records; None when it is not
/// a PSD whose records can be read.
fn psd_layers(psd: &[u8]) -> Option<((u32, u32), Vec<(String, [i32; 4])>)> {
    let mut at = Reader(psd);
    if at.take(4)? != b"8BPS" || at.u16()? != 1 {
        return None;
    }
    at.take(8)?;
    let (height, width) = (at.u32()?, at.u32()?);
    at.take(4)?;
    at.section()?; // colour mode data
    at.section()?; // image resources
    at.u32()?; // layer and mask information
    let info = at.u32()? as usize;
    let mut records = Reader(at.take(info)?);
    let count = records.u16()? as i16;
    let mut layers = Vec::new();
    for _ in 0..count.unsigned_abs() {
        let (top, left, bottom, right) = (
            records.i32()?,
            records.i32()?,
            records.i32()?,
            records.i32()?,
        );
        let channels = records.u16()? as usize;
        records.take(channels * 6)?;
        records.take(12)?; // blend signature and mode, opacity, clipping, flags, filler
        let length = records.u32()? as usize;
        let mut extra = Reader(records.take(length)?);
        extra.section()?; // layer mask
        extra.section()?; // blending ranges
        let name_length = usize::from(extra.take(1)?[0]);
        let name = String::from_utf8_lossy(extra.take(name_length)?).into_owned();
        layers.push((name, [left, top, right, bottom]));
    }
    Some(((width, height), layers))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = rest;
        Some(head)
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    /// A section its length leads, skipped.
    fn section(&mut self) -> Option<()> {
        let length = self.u32()? as usize;
        self.take(length).map(|_| ())
    }
}

#[cfg(test)]
#[path = "expression_tests.rs"]
mod tests;
