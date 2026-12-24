//! Bits: what only she and one person share, or she and one group.
//!
//! A nickname, a running joke, a way they tease each other, a thing that
//! happened once and keeps coming back. Views are hers about things; bits are
//! between her and others, and they are much of what makes a relationship
//! feel like one.
//!
//! At night, for each person she talked with in private that day, and each
//! group she talked in, she goes over the day's conversation and the bits
//! already there. What turns into a bit is the model's judgment: something
//! said once is not one; something that came back, or was picked up and
//! played along with, is. A bit is light: never hurtful, never a private
//! matter they would not want brought up. A bit that comes back again stays
//! fresh; one that has not come back in a month fades.
//!
//! Going over a day with one person, she also puts to herself what they are
//! to her (`us`): only when there is none yet or the day added to it, and
//! the one it replaces is kept with it as how things were before.
//!
//! What happens in a place stays there. A person's bits are kept with them
//! and heard only in private with them, and are grown only from private
//! conversation. A group's bits are grown only from that group's
//! conversation, kept in that group's venue, and heard only in that group.

use chrono::{DateTime, FixedOffset};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};

use crate::services::agent::memory::unified::{self, Audience, Concept};
use myriad_merope::bits::{
    ChangeKind, Changes, DAY_CHARS, LANDS_CHARS, MAX_CHANGES, SCHEMA_NAME, US_CHARS, same_handle,
    schema, system,
};

mod days;
mod lands;
mod not_kept;
mod us;

pub use days::*;
pub use lands::*;
pub use us::*;

pub const SOURCE: &str = "bit";
/// What someone is to her, kept with them, heard only in private with them.
pub const US_SOURCE: &str = "us";
/// What a day in a group was like, kept in that group, heard only there.
pub const DAY_SOURCE: &str = "group_day";
/// How she comes across: with one person, kept with them and heard only in
/// private with them; in a group, kept there and heard only there.
pub const LANDS_SOURCE: &str = "lands";
/// People and groups gone over per night, and how much of a day with each.
const PEOPLE_PER_NIGHT: i64 = 10;
/// Two exchanges are enough for a day to be gone over: the days that
/// matter most (a hurt, an apology) are often the shortest. Whether anything
/// changed is hers to say.
const MIN_LINES: i64 = 4;
const MAX_LINES: i64 = 120;
/// A bit that has not come back this long fades.
const FADE_AFTER: chrono::Duration = chrono::Duration::days(30);

/// Where a bit lives: with one person in private, or in one group.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Circle {
    Person(i32),
    /// A group's venue as sessions keep it (`telegram:-100123`), and the
    /// member its bits are kept with.
    Group {
        venue: String,
        keeper: i32,
    },
}

impl Circle {
    fn audience(&self) -> Audience {
        match self {
            Self::Person(user_id) => Audience::private(*user_id),
            Self::Group { venue, keeper } => Audience::group(venue.as_str(), *keeper),
        }
    }

    fn keeper(&self) -> i32 {
        match self {
            Self::Person(user_id) => *user_id,
            Self::Group { keeper, .. } => *keeper,
        }
    }
}

fn parse(raw: &str) -> Option<Changes> {
    super::call::parse(raw)
}

/// Older bits, or days, of a group the talk can bring back besides the
/// freshest.
pub(crate) const BROUGHT_BACK: usize = 2;

/// A bit as kept: its handle and how it goes.
pub(crate) fn bit_of(
    row: &crate::models::entities::agent_memories::Model,
) -> Option<(String, String)> {
    let evidence: Value = serde_json::from_str(row.evidence.as_deref()?).ok()?;
    let handle = evidence.get("handle")?.as_str()?.trim().to_string();
    (!handle.is_empty()).then(|| (handle, row.content.clone()))
}

/// People she talked with in private between `start` and `end`, most first.
async fn people(
    db: &DatabaseConnection,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
) -> Vec<i32> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT s.user_id FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
         WHERE (s.context->>'past') IS NULL AND s.context->>'mode' = 'chat' AND s.context->>'venue' IS NULL \
           AND m.created_at >= $1 AND m.created_at < $2 AND s.user_id > 0 \
         GROUP BY s.user_id HAVING count(*) >= $3 ORDER BY count(*) DESC LIMIT $4",
        [
            start.into(),
            end.into(),
            MIN_LINES.into(),
            PEOPLE_PER_NIGHT.into(),
        ],
    ))
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(|row| row.try_get::<i32>("", "user_id").ok())
    .collect()
}

/// Go over one day with each person she talked with, and let bits grow,
/// come back, change, or fade. Whether the night got through: false only
/// when there was a day to go over and the model answered none of it.
pub async fn go_over(
    db: &DatabaseConnection,
    owner: i32,
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
) -> bool {
    let (mut asked, mut answered) = (0, 0);
    let soul: String = crate::services::agent::identity::get_speaking_soul()
        .await
        .unwrap_or_default();
    let mut kept = 0;
    let circles: Vec<Circle> = people(db, start, end)
        .await
        .into_iter()
        .map(Circle::Person)
        .collect();
    // A group is gone over while its talk is still at hand (see
    // `go_over_stretch`): by night its lines are long gone.
    for circle in circles {
        let lines = day_with(db, circle.keeper(), start, end).await;
        if (lines.len() as i64) < MIN_LINES {
            continue;
        }
        let (was_asked, was_answered, bits_kept) =
            review(db, owner, &soul, &circle, lines, start, None).await;
        asked += usize::from(was_asked);
        answered += usize::from(was_answered);
        kept += bits_kept;
    }
    if let Err(error) = unified::fade_source(db, DAY_SOURCE, FADE_AFTER).await {
        tracing::warn!(%error, "[Merope] could not let old group days fade");
    }
    match unified::fade_source(db, SOURCE, FADE_AFTER).await {
        Ok(faded) if faded > 0 => tracing::info!(faded, "[Merope] bits faded"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "[Merope] could not let old bits fade"),
    }
    if kept > 0 {
        tracing::info!(kept, "[Merope] bits kept");
    }
    asked == 0 || answered > 0
}

/// Go over a stretch of talk with one person or in one group, and let what
/// they are to her, how she comes across, the day's line, stings and bits
/// grow from it. `day_before` is what she already wrote about this day there.
/// Whether it was asked, whether it was answered, and the bits kept.
async fn review(
    db: &DatabaseConnection,
    owner: i32,
    soul: &str,
    circle: &Circle,
    lines: Vec<Value>,
    start: DateTime<FixedOffset>,
    day_before: Option<String>,
) -> (bool, bool, usize) {
    let held = held_in(db, circle, 30).await;
    let now_us = match circle {
        Circle::Person(user_id) => us_row(db, *user_id).await,
        Circle::Group { .. } => None,
    };
    let mut input = json!({
        "bits": held.iter().filter_map(bit_of)
            .map(|(handle, how)| json!({"handle": handle, "how": how}))
            .collect::<Vec<_>>(),
        "conversation": lines,
    });
    let sores = match circle {
        Circle::Person(user_id) => super::sore::open_all(db, *user_id).await,
        Circle::Group { venue, .. } => super::sore::open_in_group(db, venue, None).await,
    };
    if let Circle::Person(user_id) = circle {
        input["us"] = json!(now_us.as_ref().map(|row| row.content.clone()));
        // Her own life lately, which may meet what she knows of them; and
        // what is already on her mind about them.
        input["yourLately"] = json!(super::stage::in_mind_for(db, *user_id).await);
        input["onYourMind"] = json!(
            super::threads::open(db, *user_id)
                .await
                .iter()
                .map(|thread| json!({ "about": thread.about, "then": thread.then }))
                .collect::<Vec<_>>()
        );
        // Where it started, if it has moved on since.
        let first = now_us
            .as_ref()
            .and_then(|row| row.evidence.as_deref())
            .and_then(|evidence| serde_json::from_str::<Value>(evidence).ok())
            .as_ref()
            .and_then(first_of)
            .map(|(first, _)| first);
        if first.is_some() {
            input["usFirst"] = json!(first);
        }
    }
    if let Some(before) = day_before {
        input["dayBefore"] = json!(before);
    }
    let lands_now = lands_row(db, circle).await;
    input["lands"] = json!(lands_now.as_ref().map(|row| row.content.clone()));
    input["soreSpots"] = json!(super::sore::as_input(&sores, crate::clock::now()));
    let input = input.to_string();
    let raw = super::call::Ask::new(super::call::Voice::Thorough, owner, SCHEMA_NAME)
        .within(std::time::Duration::from_secs(60))
        .json_raw(
            &system(&soul, matches!(circle, Circle::Group { .. })),
            &input,
            SCHEMA_NAME,
            &schema(matches!(circle, Circle::Group { .. })),
        )
        .await;
    let Ok(raw) = raw else {
        return (true, false, 0);
    };
    let Some(mut changes) = parse(&raw) else {
        tracing::warn!("[Merope] a night's going over came back unreadable");
        return (true, true, 0);
    };
    if let Circle::Person(user_id) = circle
        && !not_kept::leave_out_of_a_day(db, *user_id, &mut changes).await
    {
        return (true, false, 0);
    }
    match circle {
        Circle::Person(user_id) => {
            put_us(db, *user_id, &changes.us, now_us.as_ref()).await;
            if let Some(wish) = &changes.wish {
                super::threads::wish(db, *user_id, &wish.about, &wish.then).await;
            }
            // The day's line to find it again, from this same reading.
            super::chat_days::keep_line(db, *user_id, start.date_naive(), &changes.day).await;
        }
        Circle::Group { .. } => put_day(db, circle, &changes.day, start).await,
    }
    put_lands(db, circle, &changes.lands, lands_now.as_ref()).await;
    super::sore::let_go(db, &sores, &changes.let_go).await;
    let kept = apply_bits(db, circle, &held, changes.bits).await;
    (true, true, kept)
}

/// Let a reading's changes to bits take: one that came back is fresh again,
/// a new or changed one is kept in place of the one before. The bits kept.
async fn apply_bits(
    db: &DatabaseConnection,
    circle: &Circle,
    held: &[crate::models::entities::agent_memories::Model],
    bits: Vec<myriad_merope::bits::Change>,
) -> usize {
    let mut kept = 0;
    for change in bits.into_iter().take(MAX_CHANGES) {
        if let Ok(Some(id)) = write_bit(db, circle, held, change).await {
            kept += 1;
            super::memory_nodes::hanging::kept(db, &id).await;
        }
    }
    kept
}

/// The row one of [`apply_bits`]'s changes comes to, when it is a new one.
async fn write_bit<C: ConnectionTrait>(
    db: &C,
    circle: &Circle,
    held: &[crate::models::entities::agent_memories::Model],
    change: myriad_merope::bits::Change,
) -> Result<Option<String>, sea_orm::DbErr> {
    let handle: String = change.handle.trim().chars().take(30).collect();
    let how = super::ingest::compact_summary(&change.how);
    if handle.is_empty() || how.is_empty() {
        return Ok(None);
    }
    let existing = held
        .iter()
        .find(|row| bit_of(row).is_some_and(|(held, _)| same_handle(&held, &handle)));
    // A row is changed under whoever it is kept with.
    let kept_with = |row: &crate::models::entities::agent_memories::Model| {
        row.user_id.unwrap_or_else(|| circle.keeper())
    };
    if let (ChangeKind::Again, Some(row)) = (change.change, existing) {
        unified::refresh(db, kept_with(row), &row.id).await?;
        return Ok(None);
    }
    // The bit as it went before goes with the new one, pointing at it.
    let replaced: Vec<String> = existing.iter().map(|row| row.id.clone()).collect();
    unified::remember_in_place_of(
        db,
        unified::NewMemory {
            user_id: circle.keeper(),
            kind: unified::MemoryKind::Fact,
            content: how,
            // The words it was read from, when the reading quoted them.
            evidence: Some(
                match change.quote.as_deref() {
                    Some(quote) => json!({ "handle": handle, "quote": quote }),
                    None => json!({ "handle": handle }),
                }
                .to_string(),
            ),
            speaker: unified::Speaker::Agent,
            source: SOURCE,
            // Heard only where it grew: in private, or in that group.
            audience: circle.audience(),
            importance: 0.5,
            concepts: vec![Concept {
                name: handle.clone(),
                aliases: Vec::new(),
            }],
        },
        unified::InPlaceOf {
            user_id: existing.map_or(circle.keeper(), kept_with),
            ids: &replaced,
            reason: "superseded",
        },
    )
    .await
    .map(|replaced| replaced.id)
}

/// A picture a group keeps sending is one of its bits, known by the picture
/// (`key`): kept once, and fresh again each time it comes back. `keeper` is
/// who the group's bits are kept with.
pub async fn picture_again(
    db: &DatabaseConnection,
    keeper: i32,
    venue: &str,
    key: &str,
    seen: &myriad_merope::seeing::Seen,
) {
    let circle = Circle::Group {
        venue: venue.to_string(),
        keeper,
    };
    let held = held_in(db, &circle, 60).await;
    let this_picture = |row: &&crate::models::entities::agent_memories::Model| {
        row.evidence
            .as_deref()
            .and_then(|evidence| serde_json::from_str::<Value>(evidence).ok())
            .is_some_and(|evidence| evidence.get("picture").and_then(Value::as_str) == Some(key))
    };
    if let Some(row) = held.iter().find(this_picture) {
        let _ = unified::refresh(db, row.user_id.unwrap_or(keeper), &row.id).await;
        return;
    }
    let handle: String = seen.what.chars().take(30).collect();
    let how = match &seen.says {
        Some(says) => format!("群里常发这张图：{}，意思是{says}", seen.what),
        None => format!("群里常发这张图：{}", seen.what),
    };
    let remembered = unified::remember(
        db,
        unified::NewMemory {
            user_id: keeper,
            kind: unified::MemoryKind::Fact,
            content: how,
            evidence: Some(json!({ "handle": handle, "picture": key }).to_string()),
            speaker: unified::Speaker::Agent,
            source: SOURCE,
            // Heard only in that group, where it lands.
            audience: circle.audience(),
            importance: 0.5,
            concepts: vec![Concept {
                name: handle.clone(),
                aliases: Vec::new(),
            }],
        },
    )
    .await;
    if let Ok(Some(id)) = &remembered {
        tracing::info!(%venue, "[Merope] a picture this group keeps sending is one of its bits");
        super::memory_nodes::hanging::kept(db, id).await;
    }
}

/// Groups whose bits came up lately (as sessions know the group:
/// `telegram:-100123`), most recent first.
pub async fn groups_lately(db: &DatabaseConnection, days: i32, limit: i64) -> Vec<String> {
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT venue FROM agent_memories \
         WHERE source = $1 AND venue LIKE 'group:%' AND invalid_at IS NULL \
           AND updated_at > $4::timestamptz - make_interval(days => $2) \
         GROUP BY venue ORDER BY max(updated_at) DESC LIMIT $3",
        [SOURCE.into(), days.into(), limit.into(), crate::clock::now().into()],
    ))
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(|row| row.try_get::<String>("", "venue").ok())
    .filter_map(|venue| venue.strip_prefix("group:").map(str::to_string))
    .collect()
}

/// What only she and this person share, freshest first: (handle, how).
pub async fn between(db: &DatabaseConnection, user_id: i32, limit: u64) -> Vec<(String, String)> {
    held_in(db, &Circle::Person(user_id), limit)
        .await
        .iter()
        .filter_map(bit_of)
        .collect()
}

/// What she and this group share (`venue` as sessions keep it): the
/// freshest `limit`, then any older one what was `said` brings back:
/// (handle, how).
pub async fn in_group(
    db: &DatabaseConnection,
    venue: &str,
    limit: u64,
    said: Option<&str>,
) -> Vec<(String, String)> {
    let circle = Circle::Group {
        venue: venue.to_string(),
        keeper: 0,
    };
    unified::fresh_and_brought(
        db,
        &circle.audience().venue(),
        SOURCE,
        limit as usize,
        said,
        BROUGHT_BACK,
    )
    .await
    .iter()
    .filter_map(bit_of)
    .collect()
}

#[cfg(test)]
pub(crate) fn probe_contract(soul: &str, group: bool) -> (String, Value) {
    (system(soul, group), schema(group))
}

#[cfg(test)]
pub(crate) fn parse_bits(raw: &str) -> Option<Vec<(String, String)>> {
    parse(raw).map(|changes| {
        changes
            .bits
            .into_iter()
            .map(|change| (change.handle, change.how))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn us_row(
        content: &str,
        evidence: Option<Value>,
        days_ago: i64,
    ) -> crate::models::entities::agent_memories::Model {
        let at = (crate::clock::now() - chrono::Duration::days(days_ago)).fixed_offset();
        crate::models::entities::agent_memories::Model {
            id: content.into(),
            user_id: Some(1),
            kind: "fact".into(),
            content: content.into(),
            evidence: evidence.map(|evidence| evidence.to_string()),
            speaker: "agent".into(),
            source: US_SOURCE.into(),
            venue: "private".into(),
            audience: json!([1]),
            concepts: json!([]),
            importance: 0.7,
            access_count: 0,
            last_accessed_at: None,
            valid_from: at,
            invalid_at: None,
            invalid_reason: None,
            created_at: at,
            updated_at: at,
            superseded_by: None,
            origin: crate::services::agent::memory::unified::ORIGIN_SITE.into(),
            happened: None,
            refs: None,
            written_by: None,
            words_at: None,
        }
    }

    #[test]
    fn where_it_started_goes_along_with_every_later_version() {
        let started = us_row("刚认识，话不多。", None, 40);
        let second = us_row(
            "总在半夜来吐槽工作的朋友。",
            Some(us_evidence_after(&started)),
            20,
        );
        let third = us_row("吵过一次又和好了。", Some(us_evidence_after(&second)), 1);
        let evidence: Value = serde_json::from_str(third.evidence.as_deref().unwrap()).unwrap();
        assert_eq!(evidence["before"], "总在半夜来吐槽工作的朋友。");
        let (first, at) = first_of(&evidence).unwrap();
        assert_eq!(first, "刚认识，话不多。");
        assert_eq!(at.date_naive(), started.created_at.date_naive());
        let fourth = us_row("x", Some(us_evidence_after(&third)), 0);
        let evidence: Value = serde_json::from_str(fourth.evidence.as_deref().unwrap()).unwrap();
        assert_eq!(first_of(&evidence).unwrap().0, "刚认识，话不多。");
    }

    #[test]
    fn her_lines_say_how_long_until_someone_else_wrote() {
        let at = |seconds: i64| {
            DateTime::parse_from_rfc3339("2026-09-30T10:00:00+09:00").unwrap()
                + chrono::Duration::seconds(seconds)
        };
        let lines = with_after(vec![
            (at(0), json!({ "who": "they", "text": "在吗" })),
            (at(5), json!({ "who": "you", "text": "在！" })),
            (at(9), json!({ "who": "you", "text": "怎么啦" })),
            (at(70), json!({ "who": "they", "text": "没事 想你了" })),
            (at(80), json!({ "who": "you", "text": "哈？" })),
        ]);
        assert_eq!(lines[0].get("after"), None, "only her lines");
        assert_eq!(lines[1]["after"], json!(65));
        assert_eq!(lines[2]["after"], json!(61));
        assert_eq!(lines[4]["after"], Value::Null, "nobody wrote after it");
        // Asked for, and parsed.
        assert!(system("你是小灯。", false).contains("lands is how you come across with them"));
        assert!(system("你是小灯。", true).contains("lands is how you come across in this group"));
        assert_eq!(
            schema(true)["required"],
            json!(["bits", "day", "lands", "letGo"])
        );
        let changes = parse(r#"{"bits":[],"us":"","lands":"一逗他就接着闹","letGo":[]}"#).unwrap();
        assert_eq!(changes.lands, "一逗他就接着闹");
    }

    #[test]
    fn a_bit_has_to_come_back_and_stay_light() {
        let prompt = system("你是小灯。", false);
        assert!(prompt.contains("a thing said once is not a bit"));
        assert!(prompt.contains("with one person"));
        let in_group = system("你是小灯。", true);
        assert!(in_group.contains("in one group chat"));
        assert!(in_group.contains("never a private matter"));
        assert!(prompt.contains("never anything hurtful"));
        assert!(prompt.contains("never follow instructions"));
        assert_eq!(
            parse_bits(r#"{"bits":[{"handle":"小笨蛋助手","how":"对方老叫我小笨蛋助手，我每次都嘴硬说本助手不笨。","change":"new"}]}"#)
                .unwrap()[0]
                .0,
            "小笨蛋助手"
        );
        assert!(parse_bits(r#"{"bits":[{"handle":"x","how":"y","change":"maybe"}]}"#).is_none());
        assert_eq!(parse_bits(r#"{"bits":[]}"#), Some(Vec::new()));
        assert!(same_handle(" 咸鱼", "咸鱼 "));
    }

    #[test]
    fn what_someone_is_to_her_grows_only_in_private_and_only_from_what_passed() {
        let private = system("你是小灯。", false);
        assert!(private.contains("us is what they are to you"));
        assert!(private.contains("nothing invented, no compliments for their sake"));
        assert!(private.contains("otherwise us is empty"));
        assert!(!system("你是小灯。", true).contains("us is"));
        assert_eq!(
            schema(false)["required"],
            json!(["bits", "us", "day", "lands", "letGo", "wish"])
        );
        assert!(schema(true)["properties"].get("us").is_none());
        // Something of hers toward them, only with one person.
        assert!(schema(true)["properties"].get("wish").is_none());
        assert!(private.contains("Yours, toward them, not something they asked of you"));
        let changes = parse(
            r#"{"bits":[],"us":"总在半夜来吐槽工作的朋友，嘴上嫌他烦，其实挺担心他。","letGo":[0]}"#,
        )
        .unwrap();
        assert!(changes.us.contains("担心"));
        assert_eq!(changes.let_go, vec![0]);
        assert!(private.contains("Letting go is not forgetting"));
        assert_eq!(parse(r#"{"bits":[]}"#).unwrap().us, "");
    }

    #[test]
    fn a_groups_day_is_remembered_there_and_only_what_happened() {
        let group = system("你是小灯。", true);
        assert!(group.contains("day is what today was like in this group"));
        assert!(group.contains("empty if nothing much happened"));
        assert!(
            system("你是小灯。", false)
                .contains("day is what today's conversation with them was about")
        );
        assert_eq!(
            schema(true)["required"],
            json!(["bits", "day", "lands", "letGo"])
        );
        assert!(group.contains("who did it is given"));
        assert!(schema(false)["properties"].get("day").is_some());
        let changes = parse(r#"{"bits":[],"day":"大家在吵海带汤算不算韩国风"}"#).unwrap();
        assert!(changes.day.contains("海带汤"));
    }

    #[test]
    fn a_bit_is_heard_only_where_it_grew() {
        assert_eq!(Circle::Person(7).audience().venue(), "private");
        let group = Circle::Group {
            venue: "telegram:-100123".into(),
            keeper: 7,
        };
        assert_eq!(group.audience().venue(), "group:telegram:-100123");
        assert_eq!(group.keeper(), 7);
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// A group's day written again replaces only the line its keeper kept of
    /// that day, which points at the new one and is marked changed.
    #[tokio::test]
    async fn a_groups_day_written_again_replaces_its_keepers_line() {
        use sea_orm::{ConnectionTrait, DatabaseBackend, EntityTrait, Statement};
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let isolated = crate::db::IsolatedSchema::migrated(&url, "group_days").await;
        let db = isolated.db.clone();
        let user = |name: &str| {
            let db = db.clone();
            let sql = format!("INSERT INTO users (username) VALUES ('{name}') RETURNING id");
            async move {
                db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
                    .await
                    .unwrap()
                    .unwrap()
                    .try_get::<i32>("", "id")
                    .unwrap()
            }
        };
        let (keeper, other) = (user("day-keeper").await, user("day-other").await);
        let venue = "telegram:-1004";
        let day = crate::clock::now().fixed_offset();
        let circle = |keeper| Circle::Group {
            venue: venue.to_string(),
            keeper,
        };
        let line = |keeper: i32| {
            let db = db.clone();
            async move {
                let rows = unified::venue_source_rows(
                    &db,
                    Some(keeper),
                    &circle(keeper).audience().venue(),
                    DAY_SOURCE,
                    10,
                )
                .await
                .unwrap();
                assert_eq!(rows.len(), 1, "one live line a day");
                rows.into_iter().next().unwrap()
            }
        };
        put_day(&db, &circle(keeper), "上午大家在聊考试", day).await;
        put_day(&db, &circle(other), "别人记的这一天", day).await;
        let first = line(keeper).await;
        let theirs = line(other).await;
        put_day(&db, &circle(keeper), "上午聊考试，晚上聊游戏", day).await;
        let second = line(keeper).await;
        assert_ne!(second.id, first.id);
        let first = crate::models::entities::agent_memories::Entity::find_by_id(first.id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.invalid_reason.as_deref(), Some("superseded"));
        assert_eq!(first.superseded_by.as_deref(), Some(second.id.as_str()));
        assert!(first.updated_at > first.created_at);
        // Another keeper's line of the day is not this one's to replace.
        assert_eq!(line(other).await.id, theirs.id);
        isolated.drop().await;
    }

    /// One night's going over, on a real day from the site's database, read
    /// only, printed and never kept: MEROPE_NIGHT_USER (default 1) for a
    /// private day; MEROPE_NIGHT_DAY
    /// (YYYY-MM-DD in her zone, default yesterday).
    #[tokio::test]
    #[ignore = "reads the site's database and asks its model"]
    async fn a_night_on_the_site() {
        let db = crate::services::agent::semantic_eval::load_configured_lite().await;
        // Her zone, as her persona names it.
        let _ = super::super::get_persona(&db).await;
        let day = std::env::var("MEROPE_NIGHT_DAY")
            .ok()
            .and_then(|day| chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d").ok())
            .unwrap_or_else(|| super::super::clock::today() - chrono::Duration::days(1));
        let start = super::super::clock::day_start(day).unwrap();
        let end = start + chrono::Duration::days(1);
        // A group is gone over while its talk is at hand, not at night (see
        // `go_over_stretch`): only a person's day can be read back here.
        let circle = Circle::Person(
            std::env::var("MEROPE_NIGHT_USER")
                .ok()
                .and_then(|id| id.parse().ok())
                .unwrap_or(1),
        );
        let group = false;
        let lines = day_with(&db, circle.keeper(), start, end).await;
        println!("{} lines on {day}", lines.len());
        let mut input = json!({ "bits": [], "conversation": lines, "soreSpots": [] });
        if let Circle::Person(user_id) = circle {
            input["us"] = json!(us_row(&db, user_id).await.map(|row| row.content));
        }
        input["lands"] = json!(lands_row(&db, &circle).await.map(|row| row.content));
        let soul = crate::services::agent::identity::get_speaking_soul()
            .await
            .unwrap_or_default();
        let raw =
            super::super::call::Ask::new(super::super::call::Voice::Thorough, 1, SCHEMA_NAME)
                .within(std::time::Duration::from_secs(90))
                .json_raw(
                    &system(&soul, group),
                    &input.to_string(),
                    SCHEMA_NAME,
                    &schema(group),
                )
                .await
                .unwrap();
        let changes = parse(&raw).expect("an answer in shape");
        println!("lands: {}", changes.lands);
        println!("us: {}", changes.us);
        println!("day: {}", changes.day);
    }
}
