//! The turned references judged before they are fitted (the Space's
//! `judge_turn`): a drawing that redrew what a turn keeps (its fringe, the
//! head's size, the body, how open the eyes are), or that a vision model
//! sees with another expression (`expression`), is drawn again, up to
//! `JUDGED_REDRAWS` times while it is still faulted, and the best judged kept.
//! A turn drawn again later for its front hair (`fit_turns`) is judged the
//! same way before its hair is weighed (`Judging::redraw`).

use std::collections::BTreeMap;

use futures::future::join_all;

use super::{
    Stage, TURN_SIDES, TURNED_REDOS, TurnCache, decompose_checked, draw_turn, expression,
    fit_turns::Turns, turn_prompts, update,
};
use crate::{
    api::merope_rig::ApiResult,
    services::{image_generation, see_through},
};

/// Each turned drawing's judgement, as kept; a side the Space could not judge is left out.
pub(super) type Judgements = BTreeMap<String, see_through::TurnJudgement>;

/// How many times a faulted turn is drawn again. One redraw left a fringe
/// still grown on two sets of the blind test (10-26, h00 and h06 plus: 1.37 and
/// 1.33); each more costs one drawing and one decomposition.
const JUDGED_REDRAWS: u32 = 2;

/// How many times a side was drawn again, from its cache marker (written
/// before each drawing, so a rerun never draws past the limit). The marker of
/// a job from before the limit was raised reads as one.
fn redraws_done(marker: Option<Vec<u8>>) -> u32 {
    match marker {
        None => 0,
        Some(bytes) => std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(1),
    }
}

/// A turned drawing's decomposition and the drawing itself.
pub(super) type Turned = (Vec<u8>, (Vec<u8>, String));

/// How judging one side ended.
enum Side {
    /// Not judged (the Space has no judge, or could not judge it just now):
    /// fitted as drawn, left out of the judgements.
    Unjudged,
    /// Its judgement as kept, and the drawing that replaced it when one drawn again was kept.
    Judged {
        best: see_through::TurnJudgement,
        replaced: Option<Turned>,
    },
}

/// How a turn drawn again for its front hair was judged.
#[derive(Clone, Debug)]
pub(super) enum Redraw {
    /// Not judged (the Space has no judge, or could not judge it just now):
    /// weighed on its hair alone, and kept with no judgement of its own.
    Unjudged,
    /// Nothing found wrong: weighed on its hair, its judgement the side's when it is kept.
    Passed(see_through::TurnJudgement),
    /// It redrew what a turn keeps: never kept, whatever its hair.
    Faulted(see_through::TurnJudgement),
}

/// What judging any side needs.
pub(super) struct Judging<'a> {
    id: &'a str,
    generation: &'a image_generation::ImageGenerationConfig,
    reference: &'a image_generation::ImageReference,
    size: (u32, u32),
    client: &'a see_through::SeeThroughClient,
    cache: &'a TurnCache,
    options: see_through::DecomposeOptions,
    front: Turned,
}

/// Judges the four turned drawings against the front one, draws a faulty one
/// again (decomposed and judged in turn) while it is still faulted, up to
/// `JUDGED_REDRAWS` times, and keeps whichever is judged best.
/// `decompositions` and `pictures` are the front's and the four turns', in
/// `TURN_SIDES` order after the front; replaced drawings go into the cache and
/// `redrawn`. The four sides are judged together: each reads and writes only
/// its own drawing, decomposition and markers.
#[allow(clippy::too_many_arguments)]
pub(super) async fn judge_turns(
    id: &str,
    generation: &image_generation::ImageGenerationConfig,
    reference: &image_generation::ImageReference,
    size: (u32, u32),
    client: &see_through::SeeThroughClient,
    cache: &TurnCache,
    options: see_through::DecomposeOptions,
    decompositions: &mut [Vec<u8>; 5],
    pictures: &mut [(Vec<u8>, String); 5],
    redrawn: &mut Vec<String>,
) -> ApiResult<Judgements> {
    let judging = Judging {
        id,
        generation,
        reference,
        size,
        client,
        cache,
        options,
        front: (decompositions[0].clone(), pictures[0].clone()),
    };
    // Every side is judged to its end before any failure is looked at: a
    // drawing made again beside a failed one is in the cache for the next job.
    let sides: Vec<_> = (0..TURN_SIDES.len())
        .map(|index| {
            let turned = (
                decompositions[index + 1].clone(),
                pictures[index + 1].clone(),
            );
            judging.side(index, turned)
        })
        .collect();
    let sides = join_all(sides).await;
    settle(sides, decompositions, pictures, redrawn)
}

/// The sides' outcomes taken in their order, as when they were judged one
/// after another: the first failure ends it, a replaced drawing takes its
/// place. A side that was not judged does not end it for the others: what
/// they kept is already in the cache.
fn settle(
    sides: Vec<ApiResult<Side>>,
    decompositions: &mut [Vec<u8>; 5],
    pictures: &mut [(Vec<u8>, String); 5],
    redrawn: &mut Vec<String>,
) -> ApiResult<Judgements> {
    let mut judged = Judgements::new();
    for (index, (side, outcome)) in TURN_SIDES.iter().zip(sides).enumerate() {
        match outcome? {
            Side::Unjudged => continue,
            Side::Judged { best, replaced } => {
                if let Some((psd, picture)) = replaced {
                    if !redrawn.iter().any(|known| known == side) {
                        redrawn.push((*side).to_string());
                    }
                    decompositions[index + 1] = psd;
                    pictures[index + 1] = picture;
                }
                judged.insert((*side).to_string(), best);
            }
        }
    }
    Ok(judged)
}

impl<'a> Judging<'a> {
    /// Judging against `front` (the front's decomposition and drawing) with a job's own steps.
    pub(super) fn of(turns: &Turns<'a>, front: Turned) -> Self {
        Self {
            id: turns.id,
            generation: turns.generation,
            reference: turns.reference,
            size: turns.size,
            client: turns.client,
            cache: turns.cache,
            options: turns.options,
            front,
        }
    }

    /// Side `index`'s drawing `turned`, drawn again for its front hair,
    /// judged as a judged turn is before it is weighed: by the Space, then
    /// its expression when the Space found nothing wrong. The question is
    /// the judged turns' own (one artefact a drawing, its answer cached by
    /// both pictures), so a run taken up again never asks it twice.
    pub(super) async fn redraw(&self, index: usize, turned: &Turned) -> Redraw {
        let side = TURN_SIDES[index];
        let space = self
            .client
            .judge_turn(self.front.clone(), turned.clone(), side)
            .await;
        self.redraw_judged(index, space, turned).await
    }

    /// `redraw` from the Space's answer `space`.
    async fn redraw_judged(
        &self,
        index: usize,
        space: Result<Option<see_through::TurnJudgement>, see_through::SeeThroughError>,
        turned: &Turned,
    ) -> Redraw {
        let side = TURN_SIDES[index];
        let judgement = match space {
            Ok(Some(judgement)) => judgement,
            Ok(None) => return Redraw::Unjudged,
            Err(error) => {
                tracing::warn!(side, %error, "turn drawn again for its hair could not be judged; weighed on its hair alone");
                return Redraw::Unjudged;
            }
        };
        let (judgement, _) = self.expression(index, false, judgement, turned).await;
        if judgement.faults.is_empty() {
            Redraw::Passed(judgement)
        } else {
            Redraw::Faulted(judgement)
        }
    }

    /// `judgement` of side `index`'s drawing `turned`, with its expression
    /// checked against the front's, and whether it was (`expression::judged`;
    /// `always` as there).
    async fn expression(
        &self,
        index: usize,
        always: bool,
        judgement: see_through::TurnJudgement,
        (psd, (picture, _)): &Turned,
    ) -> (see_through::TurnJudgement, bool) {
        let side = TURN_SIDES[index];
        let (front_psd, (front_picture, _)) = &self.front;
        let name = expression::cache_name(side, front_picture, picture);
        let ask = || {
            // One artefact a drawing: a drawing judged again in a later run
            // finds its answer in the cache, never in a second call.
            let artefact = format!("expression-{index}-{}", &name[11..23]);
            let front = (front_psd.clone(), front_picture.clone());
            expression::ask(artefact, side, front, (psd.clone(), picture.clone()))
        };
        expression::judged(judgement, always, side, self.cache, &name, ask).await
    }

    /// One side judged, and drawn again while it is still faulted.
    async fn side(&self, index: usize, turned: Turned) -> ApiResult<Side> {
        let Self {
            id,
            generation,
            reference,
            size: (width, height),
            client,
            cache,
            options,
            ref front,
        } = *self;
        let side = TURN_SIDES[index];
        let judge = |psd: Vec<u8>, picture: (Vec<u8>, String)| {
            client.judge_turn(front.clone(), (psd, picture), side)
        };
        let (mut best, mut best_checked) = match judge(turned.0.clone(), turned.1.clone()).await {
            Ok(Some(judgement)) => self.expression(index, false, judgement, &turned).await,
            Ok(None) => return Ok(Side::Unjudged),
            Err(error) => {
                tracing::warn!(side, %error, "turned drawing could not be judged; fitted as drawn");
                return Ok(Side::Unjudged);
            }
        };
        let mut replaced = None;
        let marker = format!("turned-{index}.judged-again");
        let mut done = redraws_done(cache.read(&marker).await);
        while !best.faults.is_empty() && done < JUDGED_REDRAWS {
            done += 1;
            cache.write(&marker, done.to_string().as_bytes()).await;
            tracing::info!(side, attempt = done, faults = ?best.faults, fringe = ?best.fringe, head = ?best.head, eyes = ?best.eyes, "turned drawing redrew what a turn keeps; drawing it again");
            let again = match draw_turn(
                generation,
                // One artefact a redraw: an earlier run's answered redraw is
                // never taken for this one (`rig_jobs::call_sent`).
                &format!("judged-redraw-{index}-{done}"),
                &turn_prompts()[index],
                reference,
                width,
                height,
            )
            .await
            {
                Ok(png) => png,
                Err(error) => {
                    tracing::warn!(side, ?error, "turned drawing could not be drawn again");
                    break;
                }
            };
            update(id, |job| job.stage = Stage::Decomposing);
            let bytes = axum::body::Bytes::from(again.clone());
            let (psd, settled) =
                decompose_checked(client, &bytes, "image/png", options, &TURNED_REDOS, None)
                    .await?;
            let turned = (psd, (again.clone(), "image/png".to_string()));
            let Ok(Some(next)) = judge(turned.0.clone(), turned.1.clone()).await else {
                break;
            };
            // Weighed against a drawing whose expression was checked, the
            // redraw's is checked too, whatever the Space found.
            let (next, next_checked) = self.expression(index, best_checked, next, &turned).await;
            if next.badness >= best.badness {
                tracing::info!(
                    side,
                    kept = best.badness,
                    drawn = next.badness,
                    "the turn drawn again was no better; kept the one before"
                );
                continue;
            }
            tracing::info!(side, kept = best.badness, drawn = next.badness, faults = ?next.faults, "the turn drawn again keeps more; kept it");
            cache.write(&format!("turned-{index}.png"), &again).await;
            cache
                .write(&format!("decomposition-{}.psd", index + 1), &turned.0)
                .await;
            if settled {
                cache
                    .write(&format!("decomposition-{}.checked", index + 1), b"checked")
                    .await;
            }
            cache
                .write(&format!("turned-{index}.redrawn"), b"redrawn")
                .await;
            replaced = Some(turned);
            best = next;
            best_checked = next_checked;
        }
        Ok(Side::Judged { best, replaced })
    }
}

/// The keys JSON with each turned drawing's judgement beside the fit's report
/// (`references`), to read back what the keys were fitted to.
pub(super) fn with_judgements(keyforms: Vec<u8>, judged: &Judgements) -> Vec<u8> {
    if judged.is_empty() {
        return keyforms;
    }
    let Ok(mut keys) = serde_json::from_slice::<serde_json::Value>(&keyforms) else {
        return keyforms;
    };
    let Some(object) = keys.as_object_mut() else {
        return keyforms;
    };
    object.insert(
        "references".to_string(),
        serde_json::to_value(judged).unwrap_or_default(),
    );
    serde_json::to_vec(&keys).unwrap_or(keyforms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redraws_are_counted_from_the_marker() {
        assert_eq!(redraws_done(None), 0);
        assert_eq!(redraws_done(Some(b"2".to_vec())), 2);
        // A job's marker from before the count was kept: drawn again once.
        assert_eq!(redraws_done(Some(b"judged".to_vec())), 1);
    }

    fn judgement(badness: f64) -> see_through::TurnJudgement {
        see_through::TurnJudgement {
            badness,
            ..Default::default()
        }
    }

    fn five<T: Clone>(of: impl Fn(u8) -> T) -> [T; 5] {
        [0, 1, 2, 3, 4].map(of)
    }

    #[test]
    fn sides_judged_together_settle_in_their_order() {
        let mut decompositions = five(|n| vec![n]);
        let mut pictures = five(|n| (vec![n + 10], "image/png".to_string()));
        // "down" was replaced before a rerun: it is listed once.
        let mut redrawn = vec!["down".to_string()];
        let replaced = |n: u8| Some((vec![n], (vec![n + 10], "image/png".to_string())));
        let sides = vec![
            Ok(Side::Judged {
                best: judgement(0.0),
                replaced: None,
            }),
            // Could not be judged: fitted as drawn, no judgement kept.
            Ok(Side::Unjudged),
            Ok(Side::Judged {
                best: judgement(0.25),
                replaced: replaced(93),
            }),
            Ok(Side::Judged {
                best: judgement(0.5),
                replaced: replaced(94),
            }),
        ];
        let judged = settle(sides, &mut decompositions, &mut pictures, &mut redrawn).unwrap();
        assert_eq!(
            judged.keys().collect::<Vec<_>>(),
            ["down", "plus", "up"],
            "every judged side, by name"
        );
        assert_eq!(judged["up"].badness, 0.25);
        // The replaced drawings sit at their own sides; the others are untouched.
        assert_eq!(
            decompositions,
            [vec![0], vec![1], vec![2], vec![93], vec![94]]
        );
        assert_eq!(pictures[3].0, [103]);
        assert_eq!(pictures[4].0, [104]);
        assert_eq!(pictures[1].0, [11]);
        assert_eq!(redrawn, ["down", "up"]);
    }

    #[test]
    fn a_failure_ends_judging_and_a_space_without_a_judge_judges_nothing() {
        let failed = || {
            (
                axum::http::StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({ "code": "see_through_upstream_failed" })),
            )
        };
        let judged_side = |badness| {
            Ok(Side::Judged {
                best: judgement(badness),
                replaced: None,
            })
        };
        let settle_plain = |sides| {
            let mut decompositions = five(|n| vec![n]);
            let mut pictures = five(|n| (vec![n], "image/png".to_string()));
            settle(sides, &mut decompositions, &mut pictures, &mut Vec::new())
        };
        // No judge on the Space: no side is judged, the drawings are fitted as drawn.
        let unjudged = || (0..4).map(|_| Ok(Side::Unjudged)).collect();
        assert!(settle_plain(unjudged()).unwrap().is_empty());
        // A decomposition that failed for a drawing made again fails the job,
        // whatever the sides after it came to.
        let failure = settle_plain(vec![
            judged_side(0.0),
            Err(failed()),
            Ok(Side::Unjudged),
            judged_side(0.0),
        ]);
        assert!(failure.is_err());
        // A side not judged is only left out.
        let judged = settle_plain(vec![
            judged_side(0.0),
            Ok(Side::Unjudged),
            judged_side(0.0),
            judged_side(0.0),
        ])
        .unwrap();
        assert_eq!(judged.keys().collect::<Vec<_>>(), ["down", "plus", "up"]);
    }

    #[test]
    fn judgements_go_beside_the_fit_report() {
        let mut judged = Judgements::new();
        judged.insert(
            "minus".to_string(),
            see_through::TurnJudgement {
                fringe: Some(1.38),
                faults: vec!["fringe".to_string()],
                badness: 0.104,
                ..Default::default()
            },
        );
        // A Space that measures the eyes, and a turn the vision model saw
        // with another expression.
        let space: see_through::TurnJudgement = serde_json::from_str(
            r#"{"fringe":1.0,"head":0.95,"body":0.04,"eyes":0.82,"faults":[],"badness":0.0}"#,
        )
        .unwrap();
        let verdict = expression::Verdict::parse(r#"{"sameExpression":false,"changed":["mouth"]}"#);
        judged.insert(
            "up".to_string(),
            expression::with_verdict(space, verdict.as_ref()),
        );
        let keys = with_judgements(br#"{"fit":{}}"#.to_vec(), &judged);
        let keys: serde_json::Value = serde_json::from_slice(&keys).unwrap();
        assert_eq!(keys["references"]["minus"]["faults"][0], "fringe");
        assert_eq!(keys["references"]["minus"]["eyes"], serde_json::Value::Null);
        assert_eq!(keys["references"]["up"]["eyes"], 0.82);
        assert_eq!(
            keys["references"]["up"]["faults"],
            serde_json::json!(["expression"])
        );
        assert_eq!(keys["references"]["up"]["badness"], expression::BADNESS);
        assert_eq!(keys["fit"], serde_json::json!({}));
        assert_eq!(with_judgements(b"null".to_vec(), &judged), b"null");
    }

    #[test]
    fn a_judgement_from_a_space_without_eyes_reads_none() {
        let older: see_through::TurnJudgement = serde_json::from_str(
            r#"{"fringe":1.1,"head":1.0,"body":null,"faults":[],"badness":0}"#,
        )
        .unwrap();
        assert_eq!(older.eyes, None);
        assert_eq!(older.fringe, Some(1.1));
    }

    #[tokio::test]
    async fn a_turn_drawn_again_for_its_hair_is_judged_as_the_judged_turns_are() {
        let client = see_through::SeeThroughClient::offline();
        let cache = TurnCache::scratch();
        let generation = image_generation::ImageGenerationConfig {
            provider: "openai".into(),
            model: "m".into(),
            api_key: String::new(),
            base_url: String::new(),
        };
        let reference = image_generation::ImageReference {
            bytes: axum::body::Bytes::from_static(b"master"),
            media_type: "image/png".to_string(),
        };
        let front: Turned = (vec![0], (b"front".to_vec(), "image/png".to_string()));
        let judging = Judging {
            id: "none",
            generation: &generation,
            reference: &reference,
            size: (1, 1),
            client: &client,
            cache: &cache,
            options: see_through::DecomposeOptions::default(),
            front: front.clone(),
        };
        let index = 1;
        let side = TURN_SIDES[index];
        let turned = |png: &[u8]| -> Turned { (vec![9], (png.to_vec(), "image/png".to_string())) };
        let passed = || Ok(Some(judgement(0.0)));

        // No judge on the Space, or one that failed: weighed on its hair alone.
        let unjudged = judging.redraw_judged(index, Ok(None), &turned(b"a")).await;
        assert!(matches!(unjudged, Redraw::Unjudged));
        let failed = Err(see_through::SeeThroughError::Timeout);
        let failed = judging.redraw_judged(index, failed, &turned(b"a")).await;
        assert!(matches!(failed, Redraw::Unjudged));

        // Faulted by the Space: faulted, with nothing asked of the vision model.
        let shut = see_through::TurnJudgement {
            faults: vec!["eyes".to_string()],
            badness: 0.8,
            ..Default::default()
        };
        let faulted = judging
            .redraw_judged(index, Ok(Some(shut)), &turned(b"a"))
            .await;
        let Redraw::Faulted(faulted) = faulted else {
            panic!("a turn with its eyes shut is faulted");
        };
        assert_eq!(faulted.faults, ["eyes"]);

        // Taken up again with the vision model's answers in the cache (under
        // the judged turns' own names): read there, never asked again. One
        // that changed the expression is faulted; one that kept it passes.
        let name = |png: &[u8]| expression::cache_name(side, b"front", png);
        let changed = r#"{"sameExpression":false,"changed":["eyes"]}"#;
        cache.write(&name(b"changed"), changed.as_bytes()).await;
        let kept = r#"{"sameExpression":true,"changed":[]}"#;
        cache.write(&name(b"kept"), kept.as_bytes()).await;
        let Redraw::Faulted(changed) = judging
            .redraw_judged(index, passed(), &turned(b"changed"))
            .await
        else {
            panic!("a turn that changed the expression is faulted");
        };
        assert_eq!(changed.faults, [expression::FAULT]);
        assert_eq!(changed.badness, expression::BADNESS);
        let Redraw::Passed(sound) = judging
            .redraw_judged(index, passed(), &turned(b"kept"))
            .await
        else {
            panic!("a turn that kept everything passes");
        };
        assert!(sound.faults.is_empty());
        cache.remove();
    }
}
