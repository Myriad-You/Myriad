//! Her self, kept up in the gaps of a conversation.
//!
//! After she answers, a fast model call writes what is going on inside her
//! now, in the first person: how the exchange left her, how she is after her
//! day, what is on her mind, what she feels like doing. The model judges all
//! of it from facts (the words, her reply, the conversation, how she feels
//! toward them, the hour and how many people she has seen, what she remembers
//! of them); no rule says "tired, so be brief". Her next line starts from it.
//!
//! Stating facts alone was not enough in testing: asked to answer a question,
//! the model never stopped to judge that 2 a.m. after five people means she is
//! worn out. This call is where that judgment happens.
//!
//! Nothing waits for it. Written before she answered, it came too late for
//! the reply almost every time (2.3 s and more, against a 1.5 s wait), so it
//! is written after, and a state lasts a while. The first words after a quiet
//! spell have none; she answers from the facts of her day.
//! It lives in process memory only: attention, not memory.
//!
//! The same reflection notes what she would want to come back to later, and
//! which earlier ones her reply took up (see `threads`): in private, with
//! them; in a group, there. What is on her mind about people is part of how
//! an exchange left her.

#[path = "inner_first.rs"]
mod first;
#[path = "inner_not_kept.rs"]
mod not_kept;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::services::agent::UserRequest;
use crate::services::agent::memory::unified::Audience;
use myriad_merope::inner::{
    MAX_INNER_CHARS, MAX_KEPT, SCHEMA_NAME, schema, schema_for, schema_for_group, system,
    system_for, system_for_group,
};

/// Generous: nothing waits for it.
const CALL_TIMEOUT: Duration = Duration::from_secs(25);
/// The whole reflection, reading included: past the call's own limit, so
/// the call gives up first and says so, rather than being cut off mid-write.
const REFLECTION_TIMEOUT: Duration = Duration::from_secs(45);
/// How long a state still counts as how she is.
const MOMENT: Duration = Duration::from_secs(5 * 60);

/// Whose state, and where: a state written in private may carry private
/// things, so a group turn never reads it (and the other way round).
type Key = (i32, String);

fn key(user_id: i32, present: &Audience) -> Key {
    (user_id, present.venue())
}

/// A new persona is in no state a former one was left in.
pub(super) fn forget() {
    if let Ok(mut after) = AFTER.lock() {
        after.clear();
    }
}

/// The state each person's last exchange left her in, and when.
static AFTER: LazyLock<Mutex<HashMap<Key, (String, Instant)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// When each person last had her forget something of theirs: a reflection
/// begun before then keeps nothing. Locked after [`AFTER`], never before.
static FORGOT: LazyLock<Mutex<HashMap<i32, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Something of `user_id`'s is forgotten (a line, a memory:
/// `memory::origins`): how talk with them left her goes, wherever it was,
/// for it may hold what went; and so does any reflection on it still being
/// written.
pub(crate) fn forget_of(user_id: i32) {
    // In tests, only where a test asks for it: the state is one for every
    // test at once, and their forgettings are many.
    #[cfg(test)]
    if !tests::FORGETTING.with(std::cell::Cell::get) {
        return;
    }
    let Ok(mut after) = AFTER.lock() else {
        return;
    };
    after.retain(|(whose, _), _| *whose != user_id);
    if let Ok(mut forgot) = FORGOT.lock() {
        forgot.retain(|_, at| at.elapsed() < MOMENT);
        forgot.insert(user_id, Instant::now());
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inner {
    inner: String,
    /// What to come back to later: with them in private, there in a group.
    #[serde(default)]
    keep: Vec<super::threads::Kept>,
    /// Which open threads her reply took up or that no longer matter
    /// (indexes into openThreads).
    #[serde(default)]
    done: Vec<usize>,
    /// In private: they showed her something she said was wrong.
    #[serde(default)]
    wrong: Option<super::self_story::Corrected>,
    /// In private: what they told her about herself.
    #[serde(default, rename = "toldYou")]
    told_you: Option<String>,
    /// In private: something they did that got to her.
    #[serde(default)]
    hurt: Option<Hurt>,
    /// In private: sore spots they apologized for or made right (indexes
    /// into soreSpots).
    #[serde(default)]
    mended: Vec<usize>,
    /// In private: what of it will keep turning over in her head after
    /// they go (see `on_mind`).
    #[serde(default, rename = "onMind")]
    on_mind: Option<serde_json::Value>,
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Hurt {
    what: String,
    weight: super::sore::Weight,
}

fn history_of(request: &UserRequest) -> Vec<Value> {
    let mut history: Vec<Value> = request
        .context
        .as_ref()
        .and_then(|context| context.conversation_history.as_ref())
        .into_iter()
        .flatten()
        .rev()
        .filter(|message| matches!(message.role.as_str(), "user" | "assistant"))
        .take(6)
        .map(|message| {
            json!({
                "role": message.role,
                "text": message.content.chars().take(300).collect::<String>(),
            })
        })
        .collect();
    history.reverse();
    history
}

/// After she has answered: how she is now, having heard them and said her
/// piece. Her next line starts from it.
pub fn spawn_after(db: DatabaseConnection, request: &UserRequest, reply: &str) {
    let user_id = request.user_id;
    let user_text: String = request.raw_input.chars().take(1_500).collect();
    let reply: String = reply.chars().take(1_500).collect();
    if user_id <= 0 || user_text.trim().is_empty() || reply.trim().is_empty() {
        return;
    }
    let history = history_of(request);
    let present = super::audience_for(request);
    let turn = super::turn_context(request);
    let at = request.timestamp;
    // She said something first in a group: there was no exchange with anyone.
    if request.context.as_ref().is_some_and(|context| context.nobody_said) {
        if let Some(venue) = present.group_id().map(str::to_string) {
            first::spawn(db, user_id, venue, reply, history, at);
        }
        return;
    }
    crate::services::agent::merope::background::spawn("inner state", async move {
        reflect(
            &db, user_id, &user_text, &reply, history, &present, &turn, at,
        )
        .await;
    });
}

/// [`spawn_after`], waited on: a simulated day goes turn by turn.
#[cfg(test)]
pub(crate) async fn reflect_now(db: &DatabaseConnection, request: &UserRequest, reply: &str) {
    let user_text: String = request.raw_input.chars().take(1_500).collect();
    let reply: String = reply.chars().take(1_500).collect();
    let present = super::audience_for(request);
    let turn = super::turn_context(request);
    reflect(
        db,
        request.user_id,
        &user_text,
        &reply,
        history_of(request),
        &present,
        &turn,
        request.timestamp,
    )
    .await;
}

/// `at` is when the exchange happened: what to come back to is due from
/// then, not from when the reflection got round to it.
#[allow(clippy::too_many_arguments)]
async fn reflect(
    db: &DatabaseConnection,
    user_id: i32,
    user_text: &str,
    reply: &str,
    history: Vec<Value>,
    present: &Audience,
    turn: &super::TurnContext,
    at: chrono::DateTime<chrono::Utc>,
) {
    if !super::is_enabled().await {
        return;
    }
    let began = Instant::now();
    let inner = match tokio::time::timeout(
        REFLECTION_TIMEOUT,
        compile(db, user_id, user_text, reply, history, present, turn, at),
    )
    .await
    {
        Ok(inner) => inner,
        Err(_) => {
            tracing::warn!(user_id, "[Merope] reflecting on the exchange took too long");
            None
        }
    };
    if let Some(inner) = inner {
        keep(user_id, present, inner, began);
    }
}

/// Keeps `inner` as how the exchange with `user_id` in `present` that she
/// began reflecting on at `began` left her: none of it when something of
/// theirs was forgotten since ([`forget_of`]).
fn keep(user_id: i32, present: &Audience, inner: String, began: Instant) {
    let Ok(mut after) = AFTER.lock() else {
        return;
    };
    let forgot = FORGOT.lock().ok().and_then(|forgot| forgot.get(&user_id).copied());
    if forgot.is_some_and(|forgot| forgot >= began) {
        return;
    }
    after.retain(|_, (_, at)| at.elapsed() < MOMENT);
    after.insert(key(user_id, present), (inner, Instant::now()));
}

#[allow(clippy::too_many_arguments)]
async fn compile(
    db: &DatabaseConnection,
    user_id: i32,
    user_text: &str,
    reply: &str,
    history: Vec<Value>,
    present: &Audience,
    turn: &super::TurnContext,
    at: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let soul = crate::services::agent::identity::get_speaking_soul()
        .await
        .unwrap_or_default();
    let no_priming = crate::services::agent::memory::unified::Priming::default();
    let (state, remembered, myself) = tokio::join!(
        super::get_or_create_state(db, user_id),
        // In a group, only what the group heard: this state is read back
        // into a reply everyone there can see.
        crate::services::agent::memory::unified::quietly(super::store::recall_remembered_primed(
            db,
            user_id,
            present,
            Some(user_text),
            4,
            &no_priming,
            1.0,
        )),
        super::self_state::current(db),
    );
    let feeling = state
        .ok()
        .map(|state| super::mood_tone_instruction(state.mood, state.arousal))
        .unwrap_or_default();
    let mut input = json!({
        "userText": user_text,
        "yourReply": reply,
        "history": history,
        "feelingTowardThem": feeling,
        "myself": myself.facts_view(),
        "remembered": remembered.map(|(facts, _)| facts).unwrap_or_default(),
    });
    if let Some(now) = super::doing::now_text(crate::clock::now()) {
        input["yourOwnTime"] = json!(now);
    }
    if let Some(scene) = &turn.scene {
        input["scene"] = json!(scene);
    }
    if turn.images > 0 {
        input["theySentImages"] = json!(turn.images);
    }
    if turn.in_game {
        input["playingTurtleSoup"] = json!(true);
    }
    let private = !present.is_group();
    // In a group, what the one she answered did there (never what they did
    // in private); in private, all of it.
    let in_group = present.group_id().map(str::to_string);
    let threads = match &in_group {
        None => super::threads::open(db, user_id).await,
        Some(venue) => super::threads::open_in_group(db, venue).await,
    };
    let sores = match &in_group {
        None => super::sore::open_all(db, user_id).await,
        Some(venue) => super::sore::open_in_group(db, venue, Some(user_id)).await,
    };
    if private || in_group.is_some() {
        input["openThreads"] = json!(super::threads::as_input(&threads));
    }
    if private && let Some(on_mind) = super::on_mind::seen_by(db, super::on_mind::Before::Private(user_id)).await {
        input[myriad_merope::on_mind::INPUT] = json!(on_mind);
    }
    input["soreSpots"] = json!(super::sore::as_input(&sores, crate::clock::now()));
    let input = input.to_string();
    let (system_prompt, answer_schema) = if private {
        private_contract(&soul)
    } else if in_group.is_some() {
        (system_for_group(&soul), schema_for_group())
    } else {
        (system(&soul), schema())
    };
    // Her own voice, thinking little.
    let raw = super::call::Ask::new(super::call::Voice::Hers, user_id, "inner")
        .within(CALL_TIMEOUT)
        .json_raw(&system_prompt, &input, SCHEMA_NAME, &answer_schema)
        .await
        .ok()?;
    let mut reflected = parse_reflection(&raw)?;
    not_kept::leave_out(db, user_id, &mut reflected).await;
    let done: Vec<String> = reflected
        .done
        .iter()
        .filter_map(|index| threads.get(*index).map(|thread| thread.id.clone()))
        .collect();
    if let Some(venue) = &in_group {
        come_back_in_group(db, venue, &reflected.keep, &done, at).await;
    }
    if private {
        // What they said this turn, which what she keeps grew from.
        let from = if reflected.keep.is_empty() {
            None
        } else {
            super::memory_nodes::home_intents::origin_of(db, user_id, user_text, at).await
        };
        for kept in reflected.keep.iter().take(MAX_KEPT) {
            super::threads::keep_from(db, user_id, kept, at, from.as_deref()).await;
        }
        super::threads::close(db, user_id, &done, "taken_up").await;
        // Being wrong about a public matter is part of her own story; about
        // them or their life, it stays out of it.
        if let Some(wrong) = reflected.wrong.as_ref().filter(|wrong| wrong.public) {
            super::self_story::remember_corrected(db, wrong).await;
        }
        // Told something about herself: she carries it with them.
        if let Some(told) = reflected.told_you.as_deref() {
            super::making_sense::remember_told_by(db, user_id, told).await;
        }
        let stays = myriad_merope::on_mind::read_ask(reflected.on_mind.as_ref());
        super::on_mind::offered(db, stays, Some(user_id), myriad_merope::on_mind::FROM_TALK).await;
    }
    // Made right first, then what got to her this time, kept where it
    // happened.
    super::sore::mend(db, &sores, &reflected.mended).await;
    if let Some(hurt) = &reflected.hurt {
        let at = match &in_group {
            None => Audience::private(user_id),
            Some(venue) => Audience::group(venue, user_id),
        };
        super::sore::keep(db, user_id, at, &hurt.what, hurt.weight).await;
    }
    Some(reflected.inner)
}

/// What she would come back to in the group `venue`, and what she just did.
async fn come_back_in_group(
    db: &DatabaseConnection,
    venue: &str,
    keep: &[super::threads::Kept],
    done: &[String],
    at: chrono::DateTime<chrono::Utc>,
) {
    for kept in keep.iter().take(MAX_KEPT) {
        super::threads::keep_in_group(db, venue, kept, at).await;
    }
    super::threads::close_in_group(db, venue, done, "taken_up").await;
}

/// Her reflection: how she is now, and in private the threads it keeps and
/// lets go.
struct Reflection {
    inner: String,
    keep: Vec<super::threads::Kept>,
    done: Vec<usize>,
    wrong: Option<super::self_story::Corrected>,
    told_you: Option<String>,
    hurt: Option<Hurt>,
    mended: Vec<usize>,
    on_mind: Option<serde_json::Value>,
}

/// The reflection in private: with threads, sore spots and what stays on
/// her mind.
fn private_contract(soul: &str) -> (String, Value) {
    (
        format!("{}{}", system_for(soul, true), myriad_merope::on_mind::IN_REFLECTION),
        myriad_merope::on_mind::with_ask(schema_for(true)),
    )
}

fn parse_reflection(raw: &str) -> Option<Reflection> {
    let json = myriad_agent_rules::extract_json_object_from_ai_response(raw.trim());
    let parsed: Inner = serde_json::from_str(json.as_deref().unwrap_or(raw.trim())).ok()?;
    let inner: String = parsed
        .inner
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_INNER_CHARS)
        .collect();
    (!inner.is_empty()).then_some(Reflection {
        inner,
        keep: parsed.keep,
        done: parsed.done,
        wrong: parsed.wrong,
        told_you: parsed
            .told_you
            .map(|told| told.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|told| !told.is_empty() && told != "null"),
        hurt: parsed.hurt.filter(|hurt| !hurt.what.trim().is_empty()),
        mended: parsed.mended,
        on_mind: parsed.on_mind,
    })
}

#[cfg(test)]
fn parse(raw: &str) -> Option<String> {
    parse_reflection(raw).map(|reflected| reflected.inner)
}

/// The inner-state call as production sends it, for the semantic suite.
#[cfg(test)]
pub(crate) fn probe_contract(soul: &str) -> (String, Value) {
    (system(soul), schema())
}

/// The private reflection, with threads, for the semantic suite.
#[cfg(test)]
pub(crate) fn threads_probe_contract(soul: &str) -> (String, Value) {
    private_contract(soul)
}

/// (inner, what the kept threads are about, done indexes), if the reflection
/// honors the contract.
#[cfg(test)]
pub(crate) fn parse_threads(raw: &str) -> Option<(String, Vec<String>, Vec<usize>)> {
    parse_reflection(raw).map(|reflected| {
        (
            reflected.inner,
            reflected
                .keep
                .into_iter()
                .map(|kept| kept.about)
                .collect(),
            reflected.done,
        )
    })
}

/// What the reflection says she was shown to be wrong about, as (about,
/// public, took), for the semantic suite.
#[cfg(test)]
pub(crate) fn parse_wrong(raw: &str) -> Option<Option<(String, bool, String)>> {
    parse_reflection(raw).map(|reflected| {
        reflected.wrong.map(|wrong| {
            let took = serde_json::to_value(wrong.took)
                .ok()
                .and_then(|took| took.as_str().map(str::to_string))
                .unwrap_or_default();
            (wrong.about, wrong.public, took)
        })
    })
}

#[cfg(test)]
pub(crate) fn parse_inner(raw: &str) -> Option<String> {
    parse(raw)
}

/// How her last exchange here left her, if that was a moment ago. It has not
/// heard their latest words.
pub fn current(user_id: i32, present: &Audience) -> Option<String> {
    AFTER
        .lock()
        .ok()?
        .get(&key(user_id, present))
        .filter(|(_, at)| at.elapsed() < MOMENT)
        .map(|(inner, _)| inner.clone())
}

/// When something they said last clearly landed with her (her appraisal of
/// it moved how she feels), by person.
static LANDED: LazyLock<Mutex<HashMap<i32, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
const LANDED_KEPT: usize = 4096;

/// Something they said just landed with her.
pub fn landed(user_id: i32) {
    if let Ok(mut landed) = LANDED.lock() {
        if landed.len() >= LANDED_KEPT {
            landed.retain(|_, at| at.elapsed() < MOMENT);
        }
        landed.insert(user_id, Instant::now());
    }
}

/// Whether their words landed with her after her state here was last
/// written, so how they landed is newer than it.
pub fn landed_since_reflection(user_id: i32, present: &Audience) -> bool {
    let Some(reflected) = AFTER
        .lock()
        .ok()
        .and_then(|after| after.get(&key(user_id, present)).map(|(_, at)| *at))
    else {
        return false;
    };
    LANDED
        .lock()
        .ok()
        .and_then(|landed| landed.get(&user_id).copied())
        .is_some_and(|landed| landed > reflected)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    thread_local! {
        /// Whether a forgetting on this thread lets go of how talk left her
        /// ([`forget_of`]).
        pub(super) static FORGETTING: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

    /// How she is with `user_id` in `present`, as a reflection just left
    /// her: for tests of what a turn then shows.
    pub(crate) fn hold(user_id: i32, present: &Audience, inner: &str) {
        AFTER
            .lock()
            .unwrap()
            .insert(key(user_id, present), (inner.into(), Instant::now()));
    }

    /// Lets go of what [`hold`] held.
    pub(crate) fn let_go(user_id: i32, present: &Audience) {
        AFTER.lock().unwrap().remove(&key(user_id, present));
    }

    #[test]
    fn what_they_said_after_her_state_was_written_is_newer_than_it() {
        let present = Audience::private(-77);
        // No state of hers here: nothing to be newer than.
        assert!(!landed_since_reflection(-77, &present));
        AFTER
            .lock()
            .unwrap()
            .insert(key(-77, &present), ("还挺开心".into(), Instant::now()));
        assert!(!landed_since_reflection(-77, &present));
        landed(-77);
        assert!(landed_since_reflection(-77, &present));
        // A new state of hers takes it in.
        AFTER.lock().unwrap().insert(
            key(-77, &present),
            ("被说了一句，有点闷".into(), Instant::now()),
        );
        assert!(!landed_since_reflection(-77, &present));
        AFTER.lock().unwrap().remove(&key(-77, &present));
        LANDED.lock().unwrap().remove(&-77);
    }

    #[test]
    fn what_got_to_her_and_what_they_made_right_come_back_from_her_reflection() {
        let reflected = parse_reflection(
            r#"{"inner":"还是有点不舒服","keep":[],"done":[],"wrong":null,"toldYou":null,"hurt":{"what":"他说我的歌单全是垃圾，挺伤人","weight":"hurt"},"mended":[1]}"#,
        )
        .unwrap();
        assert_eq!(
            reflected.hurt,
            Some(Hurt {
                what: "他说我的歌单全是垃圾，挺伤人".into(),
                weight: super::super::sore::Weight::Hurt
            })
        );
        assert_eq!(reflected.mended, vec![1]);
        let calm = parse_reflection(r#"{"inner":"还行","keep":[],"done":[],"wrong":null,"toldYou":null,"hurt":null,"mended":[]}"#).unwrap();
        assert_eq!(calm.hurt, None);
        let blank =
            parse_reflection(r#"{"inner":"还行","hurt":{"what":"  ","weight":"petty"}}"#).unwrap();
        assert_eq!(blank.hurt, None);
        let system = system_for("你是小灯。", true);
        assert!(system.contains("soreSpots") && system.contains("not teasing you both enjoy"));
        assert!(!system_for("你是小灯。", false).contains("soreSpots"));
        // In a group: only what the one she answered did there, and what to
        // come back to in that group; nothing that is only for private.
        let in_group = system_for_group("你是小灯。");
        assert!(in_group.contains("the one you just answered"));
        assert!(in_group.contains("come back to in this group") && !in_group.contains("toldYou"));
        assert_eq!(
            schema_for_group()["required"],
            json!(["inner", "keep", "done", "hurt", "mended"])
        );
        assert!(
            schema_for(true)["required"]
                .as_array()
                .unwrap()
                .contains(&json!("hurt"))
        );
    }

    /// In private, what they told her about herself comes out of her
    /// reflection, and nothing when they did not.
    #[test]
    fn what_they_told_her_about_herself_is_read_from_her_reflection() {
        let told = parse_reflection(
            r#"{"inner":"被说吵了，有点不服","keep":[],"done":[],"wrong":null,"toldYou":"他们嫌我句句带感叹号，听着太吵。"}"#,
        )
        .unwrap();
        assert_eq!(
            told.told_you.as_deref(),
            Some("他们嫌我句句带感叹号，听着太吵。")
        );
        let nothing =
            parse_reflection(r#"{"inner":"还行","keep":[],"done":[],"wrong":null,"toldYou":null}"#)
                .unwrap();
        assert_eq!(nothing.told_you, None);
        let (system, schema) = threads_probe_contract("你是小灯。");
        assert!(system.contains("toldYou"));
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("toldYou"))
        );
    }
    /// In private her reflection also keeps what to come back to, and lets
    /// go of what her reply took up; a group's keeps nothing.
    #[test]
    fn in_private_she_keeps_what_to_come_back_to() {
        let (system, schema) = threads_probe_contract("你是小灯。");
        assert!(system.contains("most exchanges keep nothing"));
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("keep"))
        );
        assert!(!system_for("你是小灯。", false).contains("openThreads"));
        assert_eq!(schema_for(false), super::schema());
        let (inner, kept, done) = parse_threads(
            r#"{"inner":"有点替他紧张。","keep":[{"about":"考试","then":"问他考得怎么样","when":"at","inHours":12}],"done":[0],"wrong":null}"#,
        )
        .unwrap();
        assert_eq!(inner, "有点替他紧张。");
        assert_eq!(kept, vec!["考试".to_string()]);
        assert_eq!(done, vec![0]);
        assert!(system.contains("not a difference of taste or opinion"));
        let wrong = parse_reflection(
            r#"{"inner":"记错了。","keep":[],"done":[],"wrong":{"about":"晴天的发行年份","note":"我说晴天是2005年的，其实是2003年。","public":true,"took":"took_it"}}"#,
        )
        .unwrap()
        .wrong
        .unwrap();
        assert!(wrong.public && wrong.about == "晴天的发行年份");
        // A group's reflection is just how she is.
        assert_eq!(
            parse(r#"{"inner":"群里好吵。"}"#).as_deref(),
            Some("群里好吵。")
        );
    }

    #[test]
    fn the_inner_state_is_bounded_plain_text() {
        assert_eq!(
            parse(r#"{"inner":"  凌晨两点了，  今晚陪了好几个人。 "}"#).as_deref(),
            Some("凌晨两点了， 今晚陪了好几个人。")
        );
        assert!(parse(r#"{"inner":"   "}"#).is_none());
        assert!(parse(r#"{"inner":"x","reply":"y"}"#).is_none());
        // What stays on her mind rides on the private reflection.
        let (system, schema) = private_contract("你是小灯。");
        assert!(system.contains(myriad_merope::on_mind::INPUT));
        assert!(schema["required"].as_array().unwrap().contains(&json!("onMind")));
        let stays = parse_reflection(r#"{"inner":"嗯。","onMind":"他说的那句话"}"#)
            .unwrap()
            .on_mind;
        assert_eq!(
            myriad_merope::on_mind::read_ask(stays.as_ref()).as_deref(),
            Some("他说的那句话")
        );
        let long = format!(r#"{{"inner":"{}"}}"#, "累".repeat(400));
        assert_eq!(parse(&long).unwrap().chars().count(), MAX_INNER_CHARS);
    }

    /// Something of theirs forgotten, how talk with them left her goes,
    /// in private and in a group alike; someone else's stays.
    #[tokio::test]
    async fn how_talk_left_her_goes_with_a_line_of_theirs_forgotten() {
        // The site owner's (1): no other test holds how talk with them left
        // her.
        use super::super::chat_lines::tests::{line, schema, session};
        let Some(schema) = schema("inner_forgotten").await else {
            return;
        };
        let db = &schema.db;
        session(db, "mine", 1, Some(r#"{"mode":"chat"}"#), false).await;
        let said = line(db, "mine", "user", "我上个月确诊了糖尿病", 2, None).await;
        line(db, "mine", "assistant", "那要好好照顾自己", 1, None).await;
        let private = Audience::private(1);
        let group = Audience::group("telegram:-1", 1);
        let someone = Audience::private(-95_003);
        hold(1, &private, "听说他确诊了糖尿病，有点担心");
        hold(1, &group, "他在群里提了糖尿病");
        hold(-95_003, &someone, "今天聊得很开心");
        FORGETTING.with(|on| on.set(true));
        let gone = crate::services::agent::memory::manage::forget_line(db, 1, "mine", said).await;
        FORGETTING.with(|on| on.set(false));
        assert!(gone.unwrap().is_some());
        assert!(current(1, &private).is_none());
        assert!(current(1, &group).is_none());
        assert_eq!(current(-95_003, &someone).as_deref(), Some("今天聊得很开心"));
        let_go(-95_003, &someone);
        schema.drop().await;
    }

    /// A reflection begun before something of theirs was forgotten keeps
    /// nothing; one begun after keeps what it wrote.
    #[test]
    fn a_reflection_begun_before_a_forgetting_keeps_nothing() {
        let user = -95_002;
        let private = Audience::private(user);
        let began = Instant::now();
        FORGETTING.with(|on| on.set(true));
        forget_of(user);
        FORGETTING.with(|on| on.set(false));
        keep(user, &private, "他说的那件事".into(), began);
        assert!(current(user, &private).is_none());
        keep(user, &private, "聊点别的".into(), Instant::now());
        assert_eq!(current(user, &private).as_deref(), Some("聊点别的"));
        let_go(user, &private);
    }

    #[test]
    fn a_state_belongs_to_its_person_and_place_and_fades() {
        let user = -95_001;
        let private = Audience::private(user);
        assert!(current(user, &private).is_none());
        AFTER.lock().unwrap().insert(
            key(user, &private),
            ("说完这句松了口气".into(), Instant::now()),
        );
        assert_eq!(current(user, &private).as_deref(), Some("说完这句松了口气"));
        // A group turn of the same person never hears it.
        assert!(current(user, &Audience::group("telegram:-1", user)).is_none());
        // A state from a while ago is no longer how she is.
        AFTER.lock().unwrap().insert(
            key(user, &private),
            ("早就过去了".into(), Instant::now() - MOMENT),
        );
        assert!(current(user, &private).is_none());
        AFTER.lock().unwrap().remove(&key(user, &private));
    }
}
