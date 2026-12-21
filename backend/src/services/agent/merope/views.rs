//! Her views: what grows out of her own time.
//!
//! At night she goes over what she listened to and read lately, with what
//! stayed with her each time, and the views she already holds. Where things
//! add up to a view of her own (about an artist, a kind of song, a subject)
//! she writes it down in a sentence; where something changed her mind she
//! says so, and the old view is kept as what she used to think. The model
//! judges all of it. She is told, as a fact, how many different works,
//! artists or authors, and sites the experiences come from, and each one's
//! site (`myriad_merope::views::where_from`); nothing sets a bar on it,
//! counts plays or scores tastes.
//!
//! A view is about public things and grew out of her own time, so every
//! conversation may hear it. When their words touch one she has it at hand
//! and answers from it: the same on Tuesday as on Friday, to one person as to
//! another, unless she changed her mind. Her views also go into what she picks
//! to do next, so a taste can grow.

use std::sync::{LazyLock, Mutex};

use chrono::{NaiveDate, Utc};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::models::entities::agent_memories;
use crate::services::agent::memory::unified::{self, Concept};
use myriad_merope::views::{
    CALL_WITHIN, Experience, FADE_AFTER, HELD, HeldView, PURGE_AFTER, Replaces, SCHEMA_NAME,
    TRIES_A_NIGHT, VIEW_FADES_AFTER, WINDOW_ROWS, material, parse, plan, schema, system,
};

/// The night her views were last gone over or tried, and how many tries it
/// took, so a night does it once and gives up on output it cannot read.
static DONE_ON: LazyLock<Mutex<Option<(NaiveDate, u32)>>> = LazyLock::new(|| Mutex::new(None));

/// A view she holds: what it is about, and what she thinks.
#[cfg(test)]
fn view_of(row: &agent_memories::Model) -> Option<(String, String)> {
    myriad_merope::views::view_of(&row.content, row.evidence.as_deref())
}

/// A view with what it grew out of, and what she thought before if she
/// changed her mind, as she holds it when it comes up.
fn grown_view(row: &agent_memories::Model) -> Option<(String, String)> {
    myriad_merope::views::grown_view(&row.content, row.evidence.as_deref())
}

/// A new persona has not gone over anything yet.
pub(super) fn forget() {
    if let Ok(mut done) = DONE_ON.lock() {
        *done = None;
    }
}

/// Go over her own time and let views grow or change. Once a night, and only
/// when she has done something since she last did. What is gone over, when
/// it is worth asking and what comes of the answer are
/// `myriad_merope::views`'s; reading and writing the rows are here.
pub async fn go_over(db: &DatabaseConnection, owner: i32) {
    let today = super::clock::today();
    match DONE_ON.lock() {
        Ok(mut done) => match *done {
            Some((day, tries)) if day == today && tries >= TRIES_A_NIGHT => return,
            Some((day, tries)) if day == today => *done = Some((today, tries + 1)),
            _ => *done = Some((today, 1)),
        },
        Err(_) => return,
    }
    let now = crate::clock::now();
    let Ok(rows) = unified::own_experiences(db, WINDOW_ROWS as u64).await else {
        return;
    };
    let experiences: Vec<Experience> = rows.iter().map(experience_of).collect();
    let Ok(held) = unified::own_views(db, HELD as u64).await else {
        return;
    };
    let held: Vec<HeldView> = held.iter().map(held_of).collect();
    // Done for the night once gone over, or once there is nothing to go
    // over; a call that fails is tried again on the next look, a few times.
    let done = || {
        if let Ok(mut done) = DONE_ON.lock() {
            *done = Some((today, TRIES_A_NIGHT));
        }
    };
    let material = material(now, &experiences, &held);
    if !material.go_over {
        done();
        return;
    }
    let soul: String = crate::services::agent::identity::get_speaking_soul()
        .await
        .unwrap_or_default();
    let raw = super::call::Ask::new(super::call::Voice::Hers, owner, SCHEMA_NAME)
        .within(CALL_WITHIN)
        .json_raw(&system(&soul), &material.input, SCHEMA_NAME, &schema())
        .await;
    let Some(changes) = raw.ok().and_then(|raw| parse(&raw)) else {
        tracing::info!("[Merope] could not go over her own time");
        return;
    };
    done();
    let plan = plan(&material, &experiences, &held, &changes);
    // Views the experiences bear out again stay fresh; the rest age.
    if !plan.refresh.is_empty() {
        let now = crate::clock::now().fixed_offset();
        if let Err(error) = agent_memories::Entity::update_many()
            .col_expr(
                agent_memories::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(agent_memories::Column::Id.is_in(plan.refresh.clone()))
            .filter(agent_memories::Column::Venue.eq(unified::OWN_VENUE))
            .exec(db)
            .await
        {
            tracing::warn!(%error, "[Merope] could not keep her borne-out views fresh");
        }
    }
    // The row each view of this plan was kept as, if it was.
    let mut written: Vec<Option<String>> = Vec::new();
    let mut kept = 0;
    for view in plan.views {
        let new = unified::remember_own(
            db,
            &view.view,
            &view.evidence,
            view.concepts,
            unified::OWN_VIEW,
        )
        .await;
        let new = new.ok().flatten();
        // She changed her mind: the view she held goes, pointing at this one.
        let old = match &view.replaces {
            Some(Replaces::Held(id)) => Some(id.clone()),
            Some(Replaces::Kept(at)) => written.get(*at).cloned().flatten(),
            None => None,
        };
        if let Some(old) = &old {
            let _ = unified::retire_own_in_favor_of(db, old, "changed_mind", new.as_deref()).await;
        }
        if new.is_some() {
            kept += 1;
        }
        written.push(new);
    }
    tracing::info!(kept, "[Merope] went over her own time");
}

/// A row of her own experience as a going-over reads it.
fn experience_of(row: &agent_memories::Model) -> Experience {
    Experience {
        id: row.id.clone(),
        at: row.created_at.with_timezone(&Utc),
        stayed: row.content.clone(),
        evidence: row.evidence.clone(),
        concepts: serde_json::from_value::<Vec<Concept>>(row.concepts.clone()).unwrap_or_default(),
        line: super::doing::experience_line(row),
    }
}

/// A view she holds as a going-over reads it.
fn held_of(row: &agent_memories::Model) -> HeldView {
    HeldView {
        id: row.id.clone(),
        at: row.created_at.with_timezone(&Utc),
        content: row.content.clone(),
        evidence: row.evidence.clone(),
    }
}

/// Her own time older than a month fades once its views are drawn; faded
/// rows go for good later. Runs each night, apart from going over.
pub async fn let_fade(db: &DatabaseConnection) {
    // A view nothing has borne out for this long is a taste no longer acted
    // on: it fades.
    match unified::fade_source(db, unified::OWN_VIEW, VIEW_FADES_AFTER).await {
        Ok(faded) if faded > 0 => tracing::info!(faded, "[Merope] views no longer borne out faded"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "[Merope] could not let old views fade"),
    }
    match unified::fade_own_experiences(db, FADE_AFTER, PURGE_AFTER).await {
        Ok((faded, purged)) if faded + purged > 0 => {
            tracing::info!(faded, purged, "[Merope] older own time faded")
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "[Merope] could not let her older own time fade"),
    }
}

/// The views their words touch, for a prompt: (about, view).
pub async fn touched(db: &DatabaseConnection, words: &str, limit: usize) -> Vec<(String, String)> {
    if words.trim().is_empty() {
        return Vec::new();
    }
    let Ok(rows) = unified::own_views(db, HELD as u64).await else {
        return Vec::new();
    };
    let concepts: Vec<Vec<Concept>> = rows
        .iter()
        .map(|row| serde_json::from_value(row.concepts.clone()).unwrap_or_default())
        .collect();
    let held: Vec<myriad_merope::views::Held> = rows
        .iter()
        .zip(&concepts)
        .map(|(row, concepts)| myriad_merope::views::Held {
            content: &row.content,
            evidence: row.evidence.as_deref(),
            concepts,
        })
        .collect();
    myriad_merope::views::touched(&held, words, limit)
}

/// The views she holds, most recent first, as "about: view".
pub async fn held(db: &DatabaseConnection, limit: u64) -> Vec<String> {
    unified::own_views(db, limit)
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(grown_view)
        .map(|(about, view)| format!("{about}: {view}"))
        .collect()
}

/// The going-over call as production sends it, for the semantic suite.
#[cfg(test)]
pub(crate) fn probe_contract(soul: &str) -> (String, serde_json::Value) {
    (system(soul), schema())
}

/// The views a going-over wrote, if it honors the contract.
#[cfg(test)]
pub(crate) fn parse_views(raw: &str) -> Option<Vec<(String, String)>> {
    parse(raw).map(|changes| {
        changes
            .views
            .into_iter()
            .map(|change| (change.about, change.view))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use myriad_merope::views::{same_subject, spread};
    use serde_json::{Value, json};
    fn view_row(evidence: Value) -> agent_memories::Model {
        let now = crate::clock::now().fixed_offset();
        agent_memories::Model {
            id: "v".into(),
            user_id: None,
            kind: "knowledge".into(),
            content: "ヨルシカ的歌越往后越有劲".into(),
            evidence: Some(evidence.to_string()),
            speaker: "agent".into(),
            source: unified::OWN_VIEW.into(),
            venue: unified::OWN_VENUE.into(),
            audience: json!([]),
            concepts: json!([]),
            importance: 0.5,
            access_count: 0,
            last_accessed_at: None,
            valid_from: now,
            invalid_at: None,
            invalid_reason: None,
            created_at: now,
            updated_at: now,
            superseded_by: None,
            origin: crate::services::agent::memory::unified::ORIGIN_SITE.into(),
            happened: None,
            refs: None,
            written_by: None,
            words_at: None,
        }
    }

    #[test]
    fn a_changed_mind_remembers_what_it_was() {
        let changed = view_row(json!({
            "about": "ヨルシカ",
            "was": "ヨルシカ的歌都太闷",
            "grewFrom": [{ "id": "e", "what": "listening to 「花に亡霊」" }],
        }));
        assert_eq!(
            grown_view(&changed).unwrap().1,
            "ヨルシカ的歌越往后越有劲 (you used to think: ヨルシカ的歌都太闷; it grew from: listening to 「花に亡霊」)"
        );
        let first = view_row(json!({ "about": "ヨルシカ", "was": null }));
        assert_eq!(grown_view(&first).unwrap().1, "ヨルシカ的歌越往后越有劲");
    }

    #[test]
    fn a_going_over_is_told_where_its_experiences_came_from() {
        let experience = |id: &str, thing: Value| agent_memories::Model {
            id: id.into(),
            source: unified::OWN_EXPERIENCE.into(),
            content: "stayed".into(),
            evidence: Some(json!({ "key": id, "thing": thing }).to_string()),
            ..view_row(json!({}))
        };
        let song = |name: &str, artist: &str| {
            json!({
                "kind": "song", "id": name, "source": "netease", "name": name,
                "artist": artist, "album": "", "cover": "", "durationMs": 200000,
            })
        };
        let experiences = [
            experience("a", song("晴天", "周杰伦")),
            experience("b", song("晴天", "周杰伦")),
            experience("c", song("夜に駆ける", "YOASOBI")),
            experience(
                "d",
                json!({
                    "kind": "chapter", "serial": "pg-2852", "title": "The Hound",
                    "author": "Arthur Conan Doyle", "index": 2, "total": 30,
                }),
            ),
        ];
        let shown = view_row(json!({ "about": "周杰伦" }));
        let shown = agent_memories::Model {
            content: "他的歌很暖".into(),
            created_at: shown.created_at - chrono::Duration::hours(1),
            ..shown
        };
        let experiences: Vec<Experience> = experiences.iter().map(experience_of).collect();
        let material = material(crate::clock::now(), &experiences, &[held_of(&shown)]);
        assert!(material.go_over);
        let input: Value = serde_json::from_str(&material.input).unwrap();
        assert_eq!(
            input["apart"],
            json!({ "works": 3, "makers": 3, "sites": 2 })
        );
        // Oldest first: read newest first, as they come from her memory.
        assert_eq!(input["experiences"][0]["site"], "gutenberg.org");
        assert_eq!(input["experiences"][3]["site"], "netease");
        assert_eq!(input["experiences"].as_array().unwrap().len(), 4);
        assert_eq!(input["views"][0]["about"], "周杰伦");
        assert!(system("你是小灯。").contains("apart says how many different works"));
    }

    #[test]
    fn a_going_over_sees_the_whole_window() {
        let rows: Vec<agent_memories::Model> = (0..300)
            .map(|index| agent_memories::Model {
                id: format!("own_{index}"),
                user_id: None,
                kind: "knowledge".into(),
                content: String::new(),
                evidence: None,
                speaker: "agent".into(),
                source: unified::OWN_EXPERIENCE.into(),
                venue: unified::OWN_VENUE.into(),
                audience: json!([]),
                concepts: json!([]),
                importance: 0.4,
                access_count: 0,
                last_accessed_at: None,
                valid_from: crate::clock::now().fixed_offset(),
                invalid_at: None,
                invalid_reason: None,
                created_at: crate::clock::now().fixed_offset(),
                updated_at: crate::clock::now().fixed_offset(),
                superseded_by: None,
                origin: crate::services::agent::memory::unified::ORIGIN_SITE.into(),
                happened: None,
                refs: None,
                written_by: None,
                words_at: None,
            })
            .collect();
        // Newest first in: own_0 is the newest, own_299 the oldest.
        let spread = spread(rows, 60);
        assert_eq!(spread.len(), 60);
        assert_eq!(
            spread[0].id, "own_299",
            "oldest first, from the start of the window"
        );
        assert_eq!(spread.last().unwrap().id, "own_4", "and on to its end");
    }
    #[test]
    fn views_grow_out_of_what_she_did_and_may_change() {
        let prompt = system("你是小灯。");
        assert!(prompt.contains("changed true"));
        assert!(prompt.contains("Only what these experiences support"));
        assert!(prompt.contains("nothing about any person you talk with"));
        assert!(prompt.contains("If nothing adds up, views is empty"));
        let parsed = parse_views(
            r#"{"views":[{"about":"amazarashi","view":"他们的歌冲得狠，但我总等不到收尾。","changed":false,"from":[0,2]}]}"#,
        )
        .unwrap();
        assert_eq!(parsed[0].0, "amazarashi");
        assert!(parse_views(r#"{"views":[{"about":"x","view":"y"}]}"#).is_none());
        assert_eq!(parse_views(r#"{"views":[]}"#), Some(Vec::new()));
        // A view the night's experiences bear out again is said so, by its i.
        assert!(prompt.contains("a view nothing bears out for a long while fades"));
        let changes = parse(r#"{"views":[],"borneOut":[{"i":1,"from":[0,3]}]}"#).expect("changes");
        assert_eq!(changes.borne_out[0].i, 1);
        assert_eq!(changes.borne_out[0].from, vec![0, 3]);
    }

    #[test]
    fn a_view_is_read_back_by_its_subject() {
        let row = agent_memories::Model {
            id: "own_1".into(),
            user_id: None,
            kind: "knowledge".into(),
            content: "他们的歌冲得狠。".into(),
            evidence: Some(r#"{"about":"amazarashi","changed":false}"#.into()),
            speaker: "agent".into(),
            source: unified::OWN_VIEW.into(),
            venue: unified::OWN_VENUE.into(),
            audience: json!([]),
            concepts: json!([]),
            importance: 0.4,
            access_count: 0,
            last_accessed_at: None,
            valid_from: crate::clock::now().fixed_offset(),
            invalid_at: None,
            invalid_reason: None,
            created_at: crate::clock::now().fixed_offset(),
            updated_at: crate::clock::now().fixed_offset(),
            superseded_by: None,
            origin: crate::services::agent::memory::unified::ORIGIN_SITE.into(),
            happened: None,
            refs: None,
            written_by: None,
            words_at: None,
        };
        assert_eq!(
            view_of(&row),
            Some(("amazarashi".into(), "他们的歌冲得狠。".into()))
        );
        assert!(same_subject(" Amazarashi", "amazarashi "));
        assert!(same_subject("灰色公路", "灰色公路的歌"));
        assert!(!same_subject("歌", "灰色公路的歌"));
        assert!(!same_subject("amazarashi", "Mili"));
        // Read back with what it grew out of, when that was kept.
        assert_eq!(grown_view(&row), view_of(&row));
        let grown = agent_memories::Model {
            evidence: Some(
                r#"{"about":"amazarashi","changed":false,"grewFrom":[{"id":"doing_1","what":"listened to the song 「スピードと摩擦」 by amazarashi (you liked it)"}]}"#
                    .into(),
            ),
            ..row
        };
        assert_eq!(
            grown_view(&grown).unwrap().1,
            "他们的歌冲得狠。 (it grew from: listened to the song 「スピードと摩擦」 by amazarashi (you liked it))"
        );
    }
}
