//! The long back hair a decomposition may make up under the clothes of a
//! character whose hair ends above them, taken out before the fit.
//!
//! A bob came back with a waist-long fan of hair under its cardigan
//! (2026-12-27): the fit then matched long hair to the turned drawings' short
//! hair, and the back of the head went up over the crown. The layers alone do
//! not always tell such hair from real; the portrait does. So the Space is
//! asked what it would take out of each decomposition were the hair short
//! (`short_hair`), and only when that is something is the vision model asked,
//! once a portrait, how far down the hair goes. Of 118 decompositions seen
//! before that one, none had any to take: a job asks nothing, as a rule.
//!
//! The drawings are fitted to one another, so they lose such hair together or
//! not at all: short hair fitted onto long is worse than long onto long
//! (outlines 76 px apart, not 6). One that cannot be looked at, or has a large
//! piece the Space does not tell from real hair, leaves all as they were; so
//! does a question that cannot be asked. A turn drawn again later is held to
//! what became of the set (`like_the_set`): which drawing is kept is told by
//! the front hair alone, which says nothing of the back hair's length.

use super::{TurnCache, live, retried};
use crate::services::{
    agent::merope::api::onboarding_ai,
    image_generation,
    see_through::{SeeThroughClient, SeeThroughError, ShortHair},
};

/// Where the answer is kept, in the portrait's cache. Bumped with the
/// question, so an answer to an older one is not read back.
const KEPT_AS: &str = "hair-length-v1";
/// What the ledger is told of a call that never answered: the portrait and
/// the question in, one word out.
const ESTIMATE: (i32, i32) = (2_000, 50);

const PROMPT: &str = r#"Look at this character picture and answer one question about the hair. Answer with JSON only:
{"hair": "above_shoulders" | "at_shoulders" | "below_shoulders" | "unclear"}

hair: how far down the longest hair of the head goes, loose or tied (ponytails, braids and twintails count as they hang).
above_shoulders: all of it ends before it touches the shoulders. at_shoulders: it reaches the shoulders or the collar and ends about there. below_shoulders: some of it goes on down the chest, the arms or the back. unclear: it goes in under the clothes, a hood or a hat, or behind the body, and where it ends cannot be told."#;

/// Whether the hair ends no lower than the shoulders, from the model's
/// answer; None when it gives none. The last object that says `hair` is the
/// answer: a model may write a few lines first and fence the JSON.
fn short(raw: &str) -> Option<bool> {
    raw.match_indices('{').rev().find_map(|(start, _)| {
        let answer = serde_json::Deserializer::from_str(&raw[start..])
            .into_iter::<serde_json::Value>()
            .next()?
            .ok()?;
        match answer.get("hair")?.as_str()?.trim() {
            "above_shoulders" | "at_shoulders" => Some(true),
            "below_shoulders" | "unclear" => Some(false),
            _ => None,
        }
    })
}

/// The answer kept in the cache, or else the one `ask` gets (kept there for a
/// run taken up again, and for the next fit of the portrait). Hair is short
/// only when the model says so.
async fn told_short<F, Fut>(cache: &TurnCache, ask: F) -> bool
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let kept = cache.read(KEPT_AS).await;
    if let Some(short) = kept
        .as_deref()
        .and_then(|kept| std::str::from_utf8(kept).ok())
        .and_then(short)
    {
        return short;
    }
    match ask().await {
        Ok(raw) => match short(&raw) {
            Some(answer) => {
                cache.write(KEPT_AS, raw.as_bytes()).await;
                answer
            }
            None => {
                tracing::warn!("the hair's length was not answered; the hair is kept");
                false
            }
        },
        Err(error) => {
            tracing::warn!(%error, "the hair's length could not be asked; the hair is kept");
            false
        }
    }
}

/// The vision model asked about the portrait, as a paid call of the job's.
async fn ask(portrait: image_generation::ImageReference) -> Result<String, String> {
    let Some(target) = onboarding_ai::vision_target().await else {
        return Err("no vision model is set up".into());
    };
    let attribution = live::drawing_attribution().map_err(|_| "outside its job".to_string())?;
    let call = async move {
        onboarding_ai::run_vision_call("hair-length", PROMPT, &portrait)
            .await
            .map_err(|error| error.to_string())
    };
    live::detached(attribution, KEPT_AS, &target, ESTIMATE, Result::is_ok, call)
        .await
        .map_err(|(status, _)| format!("the call was not made ({status})"))?
        .ok_or_else(|| "the call stopped".to_string())?
}

/// What became of the long hair made up under the clothes of a set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Hair {
    /// None was there.
    #[default]
    Clear,
    TakenOut,
    /// Left in, all of it.
    Left,
}

/// `psds`, of one portrait or of it turned, each without the long hair made up
/// under the clothes when the portrait's is short, or all as they were.
/// `look` is what the Space makes of one.
async fn cleaned<F, Fut, A, Answer>(
    psds: &mut [Vec<u8>],
    look: F,
    cache: &TurnCache,
    ask: A,
) -> Hair
where
    F: Fn(Vec<u8>) -> Fut,
    Fut: Future<Output = Result<ShortHair, SeeThroughError>>,
    A: FnOnce() -> Answer,
    Answer: Future<Output = Result<String, String>>,
{
    let looks = futures::future::join_all(psds.iter().map(|psd| look(psd.clone()))).await;
    let mut without = Vec::new();
    for (index, look) in looks.into_iter().enumerate() {
        match look {
            Ok(ShortHair::Clear) => {}
            Ok(ShortHair::Without(psd)) => without.push((index, psd)),
            Ok(ShortHair::Untold) => return Hair::Left,
            Err(error) => {
                tracing::warn!(%error, "hair made up under the clothes could not be looked for");
                return Hair::Left;
            }
        }
    }
    if without.is_empty() {
        return Hair::Clear;
    }
    if !told_short(cache, ask).await {
        return Hair::Left;
    }
    let count = without.len();
    for (index, psd) in without {
        psds[index] = psd;
    }
    tracing::info!(count, "long hair made up under the clothes taken out");
    Hair::TakenOut
}

/// A turn drawn again, `psd`, as the set it is to join: as it is where the
/// set was left as it was, and otherwise without such hair; None when it
/// keeps some the set has not, and is of no use.
async fn like_the_set<F, Fut, A, Answer>(
    set: Hair,
    psd: Vec<u8>,
    look: F,
    cache: &TurnCache,
    ask: A,
) -> Option<Vec<u8>>
where
    F: Fn(Vec<u8>) -> Fut,
    Fut: Future<Output = Result<ShortHair, SeeThroughError>>,
    A: FnOnce() -> Answer,
    Answer: Future<Output = Result<String, String>>,
{
    let mut psds = [psd];
    if set != Hair::Left && cleaned(&mut psds, look, cache, ask).await == Hair::Left {
        return None;
    }
    let [psd] = psds;
    Some(psd)
}

/// The decompositions of `portrait` and of it turned, before they are fitted.
pub(super) async fn take_out_made_up(
    client: &SeeThroughClient,
    cache: &TurnCache,
    portrait: &image_generation::ImageReference,
    psds: &mut [Vec<u8>],
) -> Hair {
    let look = |psd: Vec<u8>| retried("short hair", move || client.short_hair(psd.clone()));
    cleaned(psds, look, cache, || ask(portrait.clone())).await
}

/// The decomposition of a turn drawn again, for a set `hair` became of; None
/// when it does not go with it (`like_the_set`).
pub(super) async fn drawn_again(
    client: &SeeThroughClient,
    cache: &TurnCache,
    portrait: &image_generation::ImageReference,
    hair: Hair,
    psd: Vec<u8>,
) -> Option<Vec<u8>> {
    let look = |psd: Vec<u8>| retried("short hair", move || client.short_hair(psd.clone()));
    like_the_set(hair, psd, look, cache, || ask(portrait.clone())).await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    const SHORT: &str = r#"{"hair": "above_shoulders"}"#;

    /// Takes the hair out of an even decomposition, finds none in an odd one.
    async fn even(psd: Vec<u8>) -> Result<ShortHair, SeeThroughError> {
        Ok(if psd[0] % 2 == 0 {
            ShortHair::Without(vec![psd[0], 0])
        } else {
            ShortHair::Clear
        })
    }

    async fn answered(
        cache: &TurnCache,
        answer: Result<&str, &str>,
        times: &AtomicU32,
    ) -> Vec<Vec<u8>> {
        let mut psds = vec![vec![1], vec![2], vec![3], vec![4]];
        let answer = answer.map(str::to_string).map_err(str::to_string);
        let ask = || async {
            times.fetch_add(1, Ordering::Relaxed);
            answer
        };
        cleaned(&mut psds, even, cache, ask).await;
        psds
    }

    #[test]
    fn hair_is_short_when_it_ends_at_the_shoulders_or_above() {
        assert_eq!(short(SHORT), Some(true));
        assert_eq!(short(r#"{"hair":"at_shoulders"}"#), Some(true));
        assert_eq!(short(r#"{"hair":"below_shoulders"}"#), Some(false));
        assert_eq!(short(r#"{"hair":"unclear"}"#), Some(false));
        let fenced = "It ends at {the chin}.\n```json\n{\"hair\": \"above_shoulders\"}\n```";
        assert_eq!(short(fenced), Some(true));
        assert_eq!(short(r#"{"hair":"bald"}"#), None);
        assert_eq!(short("short"), None);
    }

    #[tokio::test]
    async fn only_what_had_hair_made_up_changes_and_the_model_is_asked_once() {
        let (cache, times) = (TurnCache::scratch(), AtomicU32::new(0));
        let taken = [vec![1], vec![2, 0], vec![3], vec![4, 0]];
        assert_eq!(answered(&cache, Ok(SHORT), &times).await, taken);
        // The next fit of the portrait reads the answer kept.
        assert_eq!(answered(&cache, Err("not asked"), &times).await, taken);
        assert_eq!(times.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn the_hair_stays_unless_the_model_says_it_is_short() {
        let as_they_were = [vec![1], vec![2], vec![3], vec![4]];
        for answer in [
            Ok(r#"{"hair":"below_shoulders"}"#),
            Ok(r#"{"hair":"unclear"}"#),
            Ok("I cannot tell."),
            Err("no vision model is set up"),
        ] {
            let (cache, times) = (TurnCache::scratch(), AtomicU32::new(0));
            assert_eq!(answered(&cache, answer, &times).await, as_they_were);
        }
    }

    #[tokio::test]
    async fn nothing_is_asked_when_there_is_nothing_to_take() {
        let cache = TurnCache::scratch();
        let mut psds = vec![vec![1], vec![3]];
        cleaned(&mut psds, even, &cache, || async { panic!("asked") }).await;
        assert_eq!(psds, [vec![1], vec![3]]);
    }

    #[tokio::test]
    async fn one_that_cannot_be_told_or_looked_at_leaves_them_all() {
        let cache = TurnCache::scratch();
        cache.write(KEPT_AS, SHORT.as_bytes()).await;
        let but_the_last = |last: fn() -> Result<ShortHair, SeeThroughError>| {
            move |psd: Vec<u8>| async move { if psd[0] == 4 { last() } else { even(psd).await } }
        };
        for last in [(|| Ok(ShortHair::Untold)) as fn() -> _, || {
            Err(SeeThroughError::Timeout)
        }] {
            let mut psds = vec![vec![2], vec![3], vec![4]];
            cleaned(&mut psds, but_the_last(last), &cache, || async {
                panic!("asked")
            })
            .await;
            assert_eq!(psds, [vec![2], vec![3], vec![4]]);
        }
    }

    #[tokio::test]
    async fn a_turn_drawn_again_has_long_hair_only_where_its_set_has() {
        let cache = TurnCache::scratch();
        cache.write(KEPT_AS, SHORT.as_bytes()).await;
        let ask = || async { panic!("asked") };
        let untold = |_: Vec<u8>| async { Ok(ShortHair::Untold) };
        // The set kept its long hair: so does the turn.
        let as_it_is = like_the_set(Hair::Left, vec![2], even, &cache, ask).await;
        assert_eq!(as_it_is, Some(vec![2]));
        for set in [Hair::Clear, Hair::TakenOut] {
            let without = like_the_set(set, vec![2], even, &cache, ask).await;
            assert_eq!(without, Some(vec![2, 0]));
            assert_eq!(like_the_set(set, vec![4], untold, &cache, ask).await, None);
        }
    }
}
