//! What a memory carries beside its words, as it crosses to her other ends
//! (`myriad_persona_sync::memory`: a snapshot's memory, a `memory.write`
//! of her log), and which of the site's write paths wrote it:
//!
//! - **when it would come to mind** is its `agent_memory_cues`, one a line
//!   ([`when_of`]);
//! - **when what it tells of happened** (`happened`) and **the originals it
//!   rests on** (`refs`, `message:<agent_messages.id>`) are columns of its
//!   own. The site writes `refs` beside the note on each line a memory was
//!   told by (`origins::tell`); `happened` only comes from another end;
//! - **which write path wrote it** (`written_by`): one fixed name for each
//!   path ([`written_by`]), for a later path to be told from these.
//!
//! None of it is read for what she says: recall and her prompt read a
//! memory as before.

use myriad_persona_sync::{
    memory::{Happened, MAX_REFS, is_original},
    token::{is_token, object_type},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, Statement};
use serde_json::Value;

/// The write path that wrote a memory (`agent_memories.written_by`), with
/// the version of it: `<path>@<version>`. Each of the site's paths writes
/// its own, fixed; a path written anew gets a version of its own.
pub mod written_by {
    /// Kept by [`super::super::remember`] and what goes through it: what was
    /// said in a talk, by Work, of an event, of a device that told her.
    pub const REMEMBER: &str = "remember@1";
    /// Her own day ([`super::super::write_own_day`]).
    pub const OWN_DAY: &str = "own_day@1";
    /// Her own, kept with no one ([`super::super::remember_own`]).
    pub const OWN: &str = "own@1";
    /// What a group shares ([`super::super::remember_in_venue`]).
    pub const GROUP: &str = "group@1";
    /// Brought in when she moved onto an empty site
    /// (`persona_sync::import`).
    pub const IMPORT: &str = "import@1";
    /// Brought in with a device's her, or her log's records
    /// (`persona_sync::merge`).
    pub const MERGE: &str = "merge@1";
    /// Taken in from a `memory.write` another end wrote (`her_log::memories`).
    pub const LOG: &str = "log@1";
}

/// How a line of a talk is named among what a memory rests on.
pub const MESSAGE_REF: &str = "message:";

/// When a memory comes to mind, from its `agent_memory_cues` (one a line,
/// kept to the same bounds as the core's), within the core's bounds.
pub fn when_of(cues: Option<&str>) -> Vec<String> {
    use myriad_persona_sync::memory::{MAX_WHEN, WHEN_CHARS};
    let mut when: Vec<String> = cues
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.chars().count() <= WHEN_CHARS)
        .map(str::to_string)
        .collect();
    when.truncate(MAX_WHEN);
    when
}

/// The originals a memory rests on, as kept (`refs`): each a name of an
/// original, not a memory, sorted, once each, at most [`MAX_REFS`]. What
/// does not read as one is left out.
pub fn refs_of(raw: Option<&Value>) -> Vec<String> {
    let mut refs: Vec<String> = raw
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|one| is_token(one) && object_type(one).is_some() && is_original(one))
        .map(str::to_string)
        .collect();
    refs.sort();
    refs.dedup();
    refs.truncate(MAX_REFS);
    refs
}

/// When what a memory tells of happened, as kept; none when it does not
/// hold.
pub fn happened_of(raw: Option<&Value>) -> Option<Happened> {
    let happened: Happened = serde_json::from_value(raw?.clone()).ok()?;
    happened.check().ok().map(|_| happened)
}

/// `refs` as the column keeps them: none when there are none.
pub fn refs_kept(refs: &[String]) -> Option<Value> {
    (!refs.is_empty()).then(|| Value::from(refs.to_vec()))
}

/// `happened` as the column keeps it.
pub fn happened_kept(happened: Option<&Happened>) -> Option<Value> {
    happened.and_then(|happened| serde_json::to_value(happened).ok())
}

/// The lines `lines` (`agent_messages.id`) are among what the memory `id`
/// rests on (`message:<id>`), beside the note on each that it comes from
/// them (`origins::tell`). Only on a memory the site wrote: another end's
/// names its own originals. In byte order, once each, at most
/// [`MAX_REFS`], in one statement. Past [`MAX_REFS`] the first in byte
/// order are kept, not the newest: the same as the core keeps them
/// (`refs_hold`), so every end keeps the same ones.
pub(crate) async fn tell_refs<C: ConnectionTrait>(
    db: &C,
    lines: &[i32],
    id: &str,
) -> Result<(), DbErr> {
    if lines.is_empty() {
        return Ok(());
    }
    let told: Vec<String> = lines
        .iter()
        .map(|line| format!("{MESSAGE_REF}{line}"))
        .collect();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "UPDATE agent_memories SET refs = ( \
           SELECT jsonb_agg(r ORDER BY r COLLATE \"C\") FROM ( \
             SELECT r FROM ( \
               SELECT jsonb_array_elements_text(COALESCE(refs, '[]'::jsonb)) AS r \
               UNION SELECT unnest($2::text[]) \
             ) every ORDER BY r COLLATE \"C\" LIMIT $3) kept) \
         WHERE id = $1 AND origin = $4",
        [
            id.into(),
            told.into(),
            (MAX_REFS as i64).into(),
            super::ORIGIN_SITE.into(),
        ],
    ))
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refs_kept_are_originals_sorted_once_and_bounded() {
        let raw = json!([
            "message:9",
            "message:10",
            "memory:m1",
            "message:9",
            "bare",
            3
        ]);
        assert_eq!(refs_of(Some(&raw)), ["message:10", "message:9"]);
        assert!(myriad_persona_sync::memory::refs_hold(&refs_of(Some(&raw))));
        let many: Vec<String> = (0..MAX_REFS + 5).map(|n| format!("message:{n}")).collect();
        let kept = refs_of(Some(&Value::from(many)));
        assert_eq!(kept.len(), MAX_REFS);
        assert!(myriad_persona_sync::memory::refs_hold(&kept));
        assert!(refs_of(None).is_empty());
        assert_eq!(refs_kept(&[]), None);
    }

    #[test]
    fn happened_kept_holds_or_is_none() {
        let kept = happened_of(Some(&json!({"from": "2026-10", "about": true}))).unwrap();
        assert_eq!(kept.from, "2026-10");
        assert!(kept.about);
        assert_eq!(happened_of(Some(&json!({"from": "上个月"}))), None);
        assert_eq!(
            happened_of(Some(&json!({"from": "2026", "extra": 1}))),
            None
        );
        assert_eq!(happened_of(None), None);
        assert_eq!(
            happened_kept(Some(&kept)),
            Some(json!({"from": "2026-10", "about": true}))
        );
    }

    #[test]
    fn when_is_its_cues_within_bounds() {
        let long = "长".repeat(myriad_persona_sync::memory::WHEN_CHARS + 1);
        let cues = format!("有人问周末去哪玩时\n\n{long}\n聊到学外语时\n第三条\n第四条");
        assert_eq!(
            when_of(Some(&cues)),
            ["有人问周末去哪玩时", "聊到学外语时", "第三条"]
        );
        assert!(when_of(None).is_empty());
    }
}
