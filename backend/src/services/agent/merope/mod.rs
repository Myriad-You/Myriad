//! Merope: site persona, per-addressee state, hidden proactive speech.

pub mod api;
mod appraisal;
mod asked;
pub(in crate::services::agent) mod background;
pub(in crate::services::agent) mod bits;
mod call;
pub(crate) mod cards;
pub(in crate::services::agent) mod chat_days;
pub(in crate::services::agent) mod chat_lines;
pub(in crate::services::agent) mod chat_near;
pub mod clock;
pub(in crate::services::agent) mod chat_remember;
pub(crate) mod chat_typing;
pub(in crate::services::agent) mod curiosity;
pub(in crate::services::agent) mod doing;
pub mod draft;
pub(in crate::services::agent) mod explore;
pub(in crate::services::agent) mod gates;
pub mod group;
pub(in crate::services::agent) mod heard;
pub(in crate::services::agent) mod hearing;
pub(in crate::services::agent) mod ingest;
pub(in crate::services::agent) mod inner;
pub(in crate::services::agent) mod joining;
pub(in crate::services::agent) mod jargon;
mod keeping;
pub(in crate::services::agent) mod kept;
pub(in crate::services::agent) mod left_alone;
mod library;
pub(in crate::services::agent) mod life;
pub mod lifecycle;
mod likeness;
mod making;
pub(in crate::services::agent) mod making_sense;
pub(in crate::services::agent) mod memes;
#[cfg(test)]
mod memory_bench;
#[cfg(test)]
mod size_guard_tests;
pub(in crate::services::agent) mod memory_jobs;
pub(crate) mod memory_nodes;
pub(in crate::services::agent) mod motion;
pub(in crate::services::agent) mod motion_preview;
pub(in crate::services::agent) mod nodes;
pub(in crate::services::agent) mod observe;
mod on_mind;
pub(in crate::services::agent) mod onboarding_ai;
mod other_groups;
pub(in crate::services::agent) mod others;
mod outfit_overlay;
mod pace;
pub(crate) mod past;
pub(in crate::services::agent) mod playing;
mod priming;
pub(in crate::services::agent) mod reach;
pub(crate) mod readings;
pub(in crate::services::agent) mod recognizing;
pub(in crate::services::agent) mod remembering;
pub(in crate::services::agent) mod report_dna;
pub(in crate::services::agent) mod seeing;
pub(in crate::services::agent) mod self_state;
pub(in crate::services::agent) mod self_story;
mod senses;
pub(in crate::services::agent) mod serial;
pub(crate) mod sessions;
pub(in crate::services::agent) mod sharing;
pub(in crate::services::agent) mod sore;
pub(in crate::services::agent) mod soup;
mod sources;
mod speaking_context;
mod speaking_prompts;
pub(in crate::services::agent) mod stage;
pub mod standing;
pub(in crate::services::agent) mod state;
pub(in crate::services::agent) mod stickers;
pub(in crate::services::agent) mod store;
pub(in crate::services::agent) mod strangers;
pub(in crate::services::agent) mod threads;
pub(in crate::services::agent) mod timing;
pub(in crate::services::agent) mod touch;
mod undertone;
mod upkeep;
pub(in crate::services::agent) mod views;
mod vitals;
pub(in crate::services::agent) mod wander;
mod wants;

pub use chat_remember::enqueue_chat_remember;
pub use curiosity::spawn_curiosity;
pub use ingest::{
    allow_existing_notify, is_enabled, spawn as spawn_ingest, spawn_presence,
    tick_speak_intents,
};
/// How many of her answers of each kind were cut off at their output limit.
pub(crate) use asked::counts as not_to_keep_counts;
pub(in crate::services::agent) use asked::{anything as asked_anything, to_keep};
pub(crate) use call::cut_off as answers_cut_off;
pub(crate) use keeping::beside_counts as settling_beside_counts;
pub(crate) use remembering::counts as remembering_counts;
pub(crate) use ingest::{InPerson, Told, in_person, spawn_told};
#[cfg(test)]
pub(crate) use ingest::{apply_task_mood, switch_in_test};
pub use motion::{
    MotionContext, MotionPhase, PerformanceDirective, direct_motion, local_directive,
    refine_motion, resolve_round_motion_style,
};
pub use outfit_overlay::{apply_model_wear_directive, chat_wardrobe_section, overlay_outfit_id};
pub use store::{
    AffectChange, JsonDocumentUpdate, PersonaContractUpdate, PortraitGenerationUpdate,
    PortraitUpdate, acquire_avatar_generation, acquire_portrait_generation,
    avatar_generation_is_pending, clear_persona_on, clear_sealed_on,
    complete_avatar_generation, complete_portrait_generation, credit_music_listening,
    get_or_create_state, get_persona, get_persona_on, insert_diary, latest_diary,
    list_diary_from_sources, portrait_generation_is_pending, promote_activity,
    release_avatar_generation, release_portrait_generation, retire_her_on, rewrite_persona_media_urls,
    set_activity, set_dnd_schedule, set_do_not_disturb, sticker_avatar_asset_id, update_affect,
    upsert_persona_on,
};

/// Logged-in users only. Guests use negative ids; heartbeat is `SYSTEM_USER_ID` (0).
pub fn is_logged_in_addressee(user_id: i32) -> bool {
    user_id > 0
}

pub async fn mark_activity(db: &sea_orm::DatabaseConnection, user_id: i32, activity: &str) {
    if !is_logged_in_addressee(user_id) {
        return;
    }
    if !is_enabled().await {
        return;
    }
    let executing = crate::services::agent::run_hub::user_executing_run_count(user_id).await;
    if activity == "idle" && executing > 1 {
        return;
    }
    if executing > 1 {
        let _ = promote_activity(db, user_id, activity).await;
    } else {
        let _ = set_activity(db, user_id, activity).await;
    }
}

use crate::models::entities::agent_persona;

/// Soul text for user-facing speech: site persona when the flag is on, else SOUL.md.
pub async fn resolve_speaking_soul() -> Option<String> {
    if let Some(soul) = her_soul().await {
        return Some(soul);
    }
    crate::services::agent::identity::get_identity()
        .await
        .and_then(|id| id.soul)
}

/// Her own soul, from the site persona: only while she is on here and her
/// persona has a name and a personality. None: there is no her on this site
/// to speak or work as, only the plain assistant.
pub async fn her_soul() -> Option<String> {
    // Not on the site: what speaks here is the plain assistant (H3e-9).
    let (enabled, site) = {
        let config = crate::GLOBAL_DYNAMIC_CONFIG.read().await;
        (
            crate::services::persona_sync::lease::place().here()
                && config.merope_enabled_resolved(),
            myriad_merope::speaking::site_name(config.site_title.as_deref()),
        )
    };
    if enabled {
        if let Ok(db) = crate::services::process_db::database() {
            if let Ok(Some(persona)) = get_persona(&db).await {
                // Put together once, in the core: she lives on this site,
                // called by its name.
                if let Some(soul) = myriad_merope::speaking::soul(
                    &persona.name,
                    &persona.personality,
                    &myriad_merope::speaking::Home::site(&site),
                ) {
                    return Some(soul);
                }
            }
        }
    }
    None
}

/// How what was said in a turn is kept as theirs: at work (`true`) or in
/// talk; none for a piece she handed off. That one's input is the tail of
/// their message, quoting all of it (what they forwarded from someone else
/// and their files' text too), and their message is kept already where
/// they said it, their own words as theirs and what they passed on as
/// passed on (`chat_remember::settle_raw`): kept again from the piece, all
/// of it would be theirs.
fn kept_as_said(context: Option<&crate::services::agent::RequestContext>) -> Option<bool> {
    match context {
        Some(context) if context.handed_off => None,
        Some(context) => {
            Some(context.interaction_mode != crate::services::agent::AgentInteractionMode::Chat)
        }
        None => Some(true),
    }
}

/// Returns the persisted mood transition for this utterance, if Merope applied.
/// Their words only let her settle as they land; how they made her feel is
/// hers to judge, after ([`appraisal::spawn`]), never read off the words by a
/// rule.
pub async fn note_user_turn(
    db: &sea_orm::DatabaseConnection,
    request: &crate::services::agent::UserRequest,
) -> Option<(MoodTransition, chrono::DateTime<chrono::FixedOffset>)> {
    let user_id = request.user_id;
    let text = &request.raw_input;
    if !is_logged_in_addressee(user_id) {
        return None;
    }
    // Her saying something first in a group: no one said anything to her.
    if request
        .context
        .as_ref()
        .is_some_and(|context| context.nobody_said)
    {
        return None;
    }
    // Off, or not on this site (H3e-9: the site's Work runs without her
    // then, and moves nothing of her).
    if !is_enabled().await {
        return None;
    }
    let (previous, saved) = update_affect(db, user_id, true, AffectChange::utterance())
        .await
        .ok()?;
    let after = store::affect_from_state(&saved);
    if !text.trim().is_empty() {
        appraisal::spawn(db.clone(), request, &saved);
    }
    // Held for what she keeps of them as they land: a line she does not get
    // to answer (they said more first) is still gone over.
    if let Some(input_at) = saved.last_user_message_at
        && let Some(work) = kept_as_said(request.context.as_ref())
    {
        chat_remember::hold_chat_words(
            db,
            user_id,
            text.clone(),
            input_at,
            audience_for(request),
            turn_context(request),
            work,
        )
        .await;
    }
    // What to try to remember is thought of while the words land.
    if !text.trim().is_empty() {
        let venue = audience_for(request).venue();
        remembering::recall_last_heard(db, user_id, &venue).await;
        remembering::begin(user_id, &venue, text);
    }
    if !is_extremely_low(previous.mood) && is_extremely_low(after.mood) {
        spawn_ingest(
            user_id,
            "agent.merope.mood_floor",
            "跟这个人的心情掉到了极低",
        );
    }
    let transition = MoodTransition::from_affect(
        &previous,
        &store::affect_from_state(&saved),
        "user_turn",
        saved
            .updated_at
            .with_timezone(&chrono::Utc)
            .timestamp_millis(),
    );
    // Carry the actual persisted input anchor, not a later mood revision.
    Some((transition, saved.last_user_message_at?))
}

/// What surrounded a chat turn, for the calls that follow it: what she said
/// just before, what was on their screen or playing, whether it was a move in
/// a game, and how many images came with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TurnContext {
    pub before: Option<String>,
    pub scene: Option<String>,
    pub in_game: bool,
    pub images: usize,
    /// Her reply is to be heard (`aloud`).
    #[serde(default)]
    pub aloud: bool,
}

/// Whether her reply to `context` is to be heard: on a live voice call, in
/// her own voice, or read aloud by the panel that asked (`customData.spoken`).
pub(crate) fn aloud(context: Option<&crate::services::agent::RequestContext>) -> bool {
    context
        .and_then(|context| context.custom_data.as_ref())
        .is_some_and(|data| {
            data.get("voice").and_then(serde_json::Value::as_str) == Some("realtime")
                || data.get("voiceOut").is_some()
                || data.get("spoken").and_then(serde_json::Value::as_bool) == Some(true)
        })
}

pub fn turn_context(request: &crate::services::agent::UserRequest) -> TurnContext {
    let context = request.context.as_ref();
    let before = context
        .and_then(|context| context.conversation_history.as_ref())
        .and_then(|history| {
            history
                .iter()
                .rev()
                .find(|message| message.role == "assistant")
        })
        .map(|message| {
            crate::services::agent::chat_prompt::chat_safe_content(&message.content)
                .chars()
                .take(300)
                .collect::<String>()
        })
        .filter(|line| !line.trim().is_empty());
    let custom = context.and_then(|context| context.custom_data.as_ref());
    let scene = crate::services::agent::chat_prompt::format_chat_scene(
        custom.and_then(|data| data.get("perception")),
        None,
        &request.raw_input,
    );
    TurnContext {
        before,
        scene: (!scene.trim().is_empty()).then(|| scene.chars().take(600).collect()),
        in_game: soup::in_game(request),
        images: context.map(|context| context.images.len()).unwrap_or(0),
        aloud: aloud(context),
    }
}

/// After the persona is deleted: nothing of her stays in memory either, so
/// the next one does not carry on her song, game, state or thoughts.
/// She is back on the site: what the site's Work did for the owner while
/// she lived elsewhere reaches her now (H3e-9).
pub async fn replay_kept_for_her(db: sea_orm::DatabaseConnection) {
    kept::replay(db).await;
}

pub fn forget_in_memory() {
    readings::forget_held();
    doing::forget();
    soup::forget();
    inner::forget();
    views::forget();
    self_story::forget();
    priming::forget();
    wander::forget();
    remembering::forget();
    past::forget();
}

/// After a chat reply, let her state catch up with the exchange; the next
/// turn starts from it without waiting.
pub fn spawn_inner_after(
    db: sea_orm::DatabaseConnection,
    request: &crate::services::agent::UserRequest,
    reply: &str,
) {
    if is_logged_in_addressee(request.user_id) {
        inner::spawn_after(db, request, reply);
    }
}

/// Chat writes this before the model; Work writes after `plan_for`.
pub async fn note_chat_diary(db: &sea_orm::DatabaseConnection, user_id: i32, text: &str) {
    if !is_logged_in_addressee(user_id) {
        return;
    }
    if !is_enabled().await {
        return;
    }
    maybe_write_chat_diary(db, user_id, text).await;
}

pub use myriad_merope::diary::should_write_chat_diary;

async fn maybe_write_chat_diary(db: &sea_orm::DatabaseConnection, user_id: i32, text: &str) {
    let last_age = match latest_diary(db, user_id, store::DIARY_SOURCE_CHAT).await {
        Ok(Some(last)) => {
            Some((crate::clock::now() - last.created_at.with_timezone(&chrono::Utc)).num_minutes())
        }
        Ok(None) => None,
        Err(_) => return,
    };
    if !should_write_chat_diary(text, last_age) {
        return;
    }
    let summary = crate::services::agent::merope::ingest::compact_summary(text);
    // One who asked her not to keep something: not a request about that,
    // told beside the work, which waits for nothing here.
    if asked::anything(db, user_id).await {
        let db = db.clone();
        let taken = background::spawn("a request's line in her diary", async move {
            let kept = asked::to_keep(&db, user_id, vec![summary], String::clone).await;
            if let Some(summary) = kept.and_then(|mut kept| kept.pop()) {
                let _ = insert_diary(&db, user_id, &summary, store::DIARY_SOURCE_CHAT).await;
            }
        });
        // No room to tell: not written, and counted.
        if !taken {
            asked::diary_not_told();
        }
        return;
    }
    let _ = insert_diary(db, user_id, &summary, store::DIARY_SOURCE_CHAT).await;
}

/// Public face: 人设 off → Agent (product). Empty 人设 name → Arael.
pub fn public_persona_name(is_enabled: bool, stored_name: Option<&str>) -> String {
    if !is_enabled {
        return "Agent".to_string();
    }
    stored_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Arael")
        .to_string()
}

pub use speaking_prompts::{
    addressee_speaking_section, format_activity_section, format_bits_section,
    format_brought_to_mind_section, format_curious_section, format_doing_section,
    format_emotion_section, format_found_out_section, format_group_days_section,
    format_inner_moment_ago_section, format_mood_section, format_on_your_mind_section,
    format_own_days_section, format_persona, format_playing_section, format_recent_section,
    format_remembered_section, format_self_story_section, format_since_section,
    format_taste_section, format_us_section, format_views_section, group_speaking_first_section,
    group_speaking_section,
    guest_speaking_section, mood_tone_instruction,
};

pub use speaking_context::{
    audience_for, her_openers, her_state_for_anyone, resolve_addressee_label, speaking_prompt,
    speaking_prompt_for_event, speaking_prompt_first_in_group,
    speaking_prompt_in_group, speaking_prompt_plain, speaking_prompt_to_reach,
    speaking_parts_with_query, their_typing, with_said_unprompted,
    Part,
};
#[cfg(test)]
pub use speaking_context::{format_addressee_label, merge_said_unprompted, said_as_heard};

pub fn has_custom_persona(persona: &agent_persona::Model) -> bool {
    format_persona(persona).is_some()
}

#[cfg(test)]
pub use gates::{IngestSight, decide_ingest};
#[cfg(test)]
pub use state::Affect;
pub use state::{
    MUSIC_LISTENING_MIN_SECS, MoodTransition, clamp_mood, effective_activity,
    is_extremely_low, mood_band,
};

/// The activity to act on, with a stale one read as idle.
pub fn current_activity(state: &crate::models::entities::agent_addressee_state::Model) -> &str {
    let age =
        (crate::clock::now() - state.activity_updated_at.with_timezone(&chrono::Utc)).num_seconds();
    effective_activity(&state.activity, age)
}

/// Her mood moved outside a run (a run carries its own): the person hears it
/// wherever they are with her, the site's page or an app's link, whichever
/// process serves that.
pub async fn announce_mood(
    db: &sea_orm::DatabaseConnection,
    user_id: i32,
    mood: MoodTransition,
    saved: &crate::models::entities::agent_addressee_state::Model,
) {
    crate::services::agent::notifications::announce_merope_state(
        db,
        user_id,
        mood,
        current_activity(saved).to_string(),
    )
    .await;
}

pub fn activity_is_busy(activity: &str) -> bool {
    matches!(activity, "thinking" | "talking" | "working")
}

pub fn parse_clock_minute(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    let (hour, minute) = raw.split_once(':')?;
    let hour: i32 = hour.parse().ok()?;
    let minute: i32 = minute.parse().ok()?;
    if (0..24).contains(&hour) && (0..60).contains(&minute) {
        Some(hour * 60 + minute)
    } else {
        None
    }
}

pub fn format_clock_minute(minute: i32) -> Option<String> {
    if !(0..1440).contains(&minute) {
        return None;
    }
    Some(format!("{:02}:{:02}", minute / 60, minute % 60))
}

pub fn minute_in_window(now: i32, start: i32, end: i32) -> bool {
    if start == end {
        return false;
    }
    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

pub fn effective_do_not_disturb(
    state: &crate::models::entities::agent_addressee_state::Model,
) -> bool {
    if state.do_not_disturb {
        return true;
    }
    match (state.dnd_start_minute, state.dnd_end_minute) {
        (Some(start), Some(end)) if (0..1440).contains(&start) && (0..1440).contains(&end) => {
            use chrono::Timelike;
            let now = clock::local_now();
            let minute = (now.hour() * 60 + now.minute()) as i32;
            minute_in_window(minute, start, end)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{activity_is_busy, minute_in_window, parse_clock_minute, should_write_chat_diary};

    #[test]
    fn every_live_agent_activity_blocks_proactive_speech() {
        assert!(activity_is_busy("thinking"));
        assert!(activity_is_busy("talking"));
        assert!(activity_is_busy("working"));
        assert!(!activity_is_busy("idle"));
    }

    #[test]
    fn chat_diary_skips_short_and_recent_turns() {
        assert!(!should_write_chat_diary("嗯", None));
        assert!(should_write_chat_diary("今天晚上想打会独立游戏", None));
        assert!(!should_write_chat_diary("今天晚上想打会独立游戏", Some(5)));
        assert!(should_write_chat_diary("今天晚上想打会独立游戏", Some(20)));
    }

    #[test]
    fn addressee_label_prefers_display_name() {
        assert_eq!(
            super::format_addressee_label(7, Some("  瞳  "), Some("hitomi")),
            "瞳"
        );
        assert_eq!(
            super::format_addressee_label(7, Some("   "), Some("hitomi")),
            "hitomi"
        );
        assert_eq!(super::format_addressee_label(7, None, None), "User#7");
        assert_eq!(
            super::format_addressee_label(-12, Some("瞳"), None),
            "Guest"
        );
        assert_eq!(super::public_persona_name(false, Some("瞳")), "Agent");
        assert_eq!(super::public_persona_name(true, Some("  瞳  ")), "瞳");
        assert_eq!(super::public_persona_name(true, Some("   ")), "Arael");
        assert_eq!(super::public_persona_name(true, None), "Arael");
        assert!(!super::is_logged_in_addressee(0));
        assert!(!super::is_logged_in_addressee(-1));
        assert!(super::is_logged_in_addressee(1));
    }

    #[test]
    fn dnd_window_covers_same_day_and_overnight() {
        assert_eq!(parse_clock_minute("22:30"), Some(22 * 60 + 30));
        assert!(minute_in_window(23 * 60, 22 * 60, 7 * 60));
        assert!(minute_in_window(6 * 60, 22 * 60, 7 * 60));
        assert!(!minute_in_window(12 * 60, 22 * 60, 7 * 60));
        assert!(minute_in_window(13 * 60, 12 * 60, 14 * 60));
        assert!(!minute_in_window(14 * 60, 12 * 60, 14 * 60));
        assert!(!minute_in_window(12 * 60, 12 * 60, 12 * 60));
    }

    #[test]
    fn empty_persona_is_not_custom() {
        let blank = crate::models::entities::agent_persona::Model {
            id: "site".into(),
            name: "  ".into(),
            personality: String::new(),
            persona_json: None,
            visual_profile: None,
            portrait_asset_id: None,
            portrait_generation: None,
            avatar_asset_id: None,
            avatar_generation: None,
            updated_by: None,
            updated_at: crate::clock::now().into(),
            zone: String::new(),
            field_revs: serde_json::json!({}),
        };
        assert!(super::format_persona(&blank).is_none());
        assert!(!super::has_custom_persona(&blank));
        let named = crate::models::entities::agent_persona::Model {
            name: "瞳".into(),
            ..blank.clone()
        };
        let named_text = super::format_persona(&named).unwrap();
        assert!(named_text.starts_with("You are 瞳."));
        assert!(named_text.contains(super::speaking_prompts::PERSONA_SPEAKING_CONTRACT));
        assert!(super::has_custom_persona(&named));
    }

    #[test]
    fn persona_fields_trim_whitespace() {
        let (name, personality) =
            crate::services::agent::merope::store::normalize_persona_fields("  瞳  ", "  认真  ");
        assert_eq!(name, "瞳");
        assert_eq!(personality, "认真");
        let (empty, _) =
            crate::services::agent::merope::store::normalize_persona_fields(" \t ", "");
        assert!(empty.is_empty());
    }

    #[test]
    fn mood_tone_stays_quiet_about_the_number() {
        assert!(
            super::speaking_prompts::PERSONA_SPEAKING_CONTRACT.contains("Do not name the mood")
        );
        assert!(super::mood_tone_instruction(8.0, 48.0).contains("very low"));
        assert!(super::mood_tone_instruction(30.0, 40.0).contains("a bit low"));
        assert!(super::mood_tone_instruction(30.0, 70.0).contains("on edge"));
        assert!(super::mood_tone_instruction(90.0, 48.0).contains("at ease"));
        assert!(super::mood_tone_instruction(90.0, 70.0).contains("bright"));
        let section = super::format_mood_section(72.4, 48.0);
        assert!(!section.contains("72/100"));
        assert!(!section.contains("72.4"));
    }

    #[test]
    fn diary_section_skips_empty_and_compacts() {
        assert!(super::format_recent_section(&[]).is_none());
        let block = super::format_remembered_section(&["今天晚上想打独立游戏".into()]).unwrap();
        assert!(block.contains("## About this person"));
        assert!(block.contains("Facts you kept"));
        assert!(block.contains("- 今天晚上想打独立游戏"));
        assert!(
            super::format_recent_section(&["Steam 解锁了成就".into()])
                .unwrap()
                .contains("## Recently")
        );
    }

    #[test]
    fn speaking_recent_omits_event_diary_and_keeps_remembered() {
        assert_eq!(
            super::speaking_context::RECENT_SPEAKING_DIARY_SOURCES,
            &[super::store::DIARY_SOURCE_CHAT]
        );
        assert!(
            !super::speaking_context::RECENT_SPEAKING_DIARY_SOURCES
                .contains(&super::store::DIARY_SOURCE_EVENT)
        );
        let remembered = super::format_remembered_section(&["晚上想打独立游戏".into()]).unwrap();
        let event_line = "正在收尾一篇文章，还差最后一段";
        let prompt = super::speaking_prompt_plain(&[remembered]);
        assert!(prompt.contains("## About this person"));
        assert!(prompt.contains("晚上想打独立游戏"));
        assert!(!prompt.contains(event_line));
        // Every section of the speaking prompt is built there.
        let recent_src = include_str!("speaking_context/sections.rs");
        assert!(recent_src.contains("RECENT_SPEAKING_DIARY_SOURCES"));
        assert!(recent_src.contains("format_remembered_section"));
        assert!(!recent_src.contains("DIARY_SOURCE_EVENT"));
    }

    /// One diary table is safe only while every read names its source.
    ///
    /// `remember` holds facts the user stated; `event` and `chat` hold
    /// summaries the platform wrote about them. An unscoped "latest row" would
    /// let one arrive where the other is expected, which is the only way the
    /// shared table could actually hurt — so the query cannot express it.
    #[test]
    fn every_diary_read_names_its_source() {
        let store = include_str!("store/diary.rs");
        assert!(
            !store.contains("source: Option<&str>"),
            "latest_diary accepts an unscoped read again"
        );
        for signature in [
            "pub async fn latest_diary(",
            "pub async fn list_diary_from_sources(",
        ] {
            let body = store
                .split(signature)
                .nth(1)
                .unwrap_or_else(|| panic!("{signature} is gone"));
            assert!(
                body.contains("Column::Source"),
                "{signature} no longer filters by source"
            );
        }
    }

    #[test]
    fn what_she_said_on_her_own_sits_in_the_history_by_time() {
        use crate::services::agent::ConversationMessage;
        let at = |minute: u32| {
            chrono::DateTime::parse_from_rfc3339(&format!("2026-09-25T10:{minute:02}:00Z"))
                .unwrap()
                .with_timezone(&chrono::Utc)
        };
        let message = |role: &str, content: &str, minute: u32| ConversationMessage {
            role: role.into(),
            content: content.into(),
            created_at: Some(at(minute).to_rfc3339()),
        };
        let history = vec![
            message("user", "早", 0),
            message("assistant", "早啊", 1),
            message("user", "我去忙了", 2),
        ];
        let said = [
            (at(20), "周报理好了，放资料库了".to_string()),
            (at(1), "早啊".to_string()),
        ];
        let merged = super::merge_said_unprompted(&history, &said);
        let lines: Vec<(&str, &str)> = merged
            .iter()
            .map(|message| (message.role.as_str(), message.content.as_str()))
            .collect();
        assert_eq!(
            lines,
            vec![
                ("user", "早"),
                ("assistant", "早啊"),
                ("user", "我去忙了"),
                ("assistant", "周报理好了，放资料库了"),
            ],
            "by time, and never twice"
        );
        let untimed = vec![ConversationMessage {
            role: "user".into(),
            content: "在吗".into(),
            created_at: None,
        }];
        let merged = super::merge_said_unprompted(&untimed, &said[..1]);
        assert_eq!(merged.last().unwrap().content, "周报理好了，放资料库了");
    }

    /// A line of hers cut off on the app reads as a cut-off reply does.
    #[test]
    fn a_line_she_was_cut_off_saying_reads_as_maybe_not_heard() {
        let cut = serde_json::json!({ "cutOff": "unheard_end", "heardChars": 3 });
        assert_eq!(
            super::said_as_heard("嗨，在忙吗？".into(), Some(&cut)),
            "嗨，在忙吗？ [cut off while saying this: they spoke over you and may not have heard the end]"
        );
        assert_eq!(super::said_as_heard("嗨".into(), None), "嗨");
        assert_eq!(
            super::said_as_heard("嗨".into(), Some(&serde_json::json!({}))),
            "嗨"
        );
    }

    #[test]
    fn guest_and_addressee_sections_name_the_other_person() {
        assert!(super::guest_speaking_section().contains("guest"));
        assert!(super::addressee_speaking_section("瞳").contains("speaking to 瞳"));
        assert_eq!(
            super::speaking_prompt_plain(&[
                super::addressee_speaking_section("瞳"),
                super::format_mood_section(70.0, 48.0)
            ]),
            format!(
                "{}\n\n{}",
                super::addressee_speaking_section("瞳"),
                super::format_mood_section(70.0, 48.0)
            )
        );
    }
}

#[cfg(test)]
mod kept_as_said_tests {
    use super::kept_as_said;
    use crate::services::agent::{AgentInteractionMode, RequestContext};

    /// A piece she handed off is not kept again as theirs: its input quotes
    /// their whole message, what they forwarded with it, and that message is
    /// kept where they said it. Their own Work, and talk, are kept as ever.
    #[test]
    fn a_piece_she_handed_off_is_not_kept_again_as_theirs() {
        let context = |interaction_mode, handed_off| RequestContext {
            interaction_mode,
            handed_off,
            ..Default::default()
        };
        assert_eq!(kept_as_said(Some(&context(AgentInteractionMode::Work, true))), None);
        assert_eq!(kept_as_said(Some(&context(AgentInteractionMode::Work, false))), Some(true));
        assert_eq!(kept_as_said(Some(&context(AgentInteractionMode::Chat, false))), Some(false));
        assert_eq!(kept_as_said(None), Some(true));
    }
}
