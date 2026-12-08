//! How names are read aloud (`agent_name_readings`): what she learned from
//! talk or looked up, read in place of the name only where her words go to a
//! voice (`standalone_tts`); what is shown, its subtitles and her mouth stay
//! as written. One list for the site, kept under the site owner.
//!
//! She learns once a stretch of talk is over (`memory_jobs::Payload::Readings`,
//! the shared core's `name_readings`): whose word to take is hers to weigh.
//! In another account's private talk only the name of the one she talks
//! with is learned there (the site owner's call, 12-08): who else they name
//! is not theirs to teach, and the owner's list never shows what else was
//! said there. A stretch with something they asked her not to keep in it is
//! not looked at.
//!
//! Her own state, like her memories: no permission is declared, approved or
//! granted for it. Not part of her move, backup or export yet.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use myriad_merope::name_readings::{self, Heard, LANGS, LearnedIn, Line, Noted, ToldBy};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement, TransactionTrait};
use serde::Serialize;

use super::call::{self, Voice};
use super::memory_jobs::Failure;
use crate::services::agent::memory::unified::Audience;

/// A little before a stretch began, as going over it reads.
const BEFORE: chrono::Duration = chrono::Duration::minutes(2);
/// The longest text a voice is given at once (`standalone_tts`): one that
/// would grow past it with readings in is read as written.
const VOICE_CHARS: usize = 150;
/// How long the list is held in memory without being read again; a write
/// here drops it at once.
const HELD: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// The most lines of a stretch she is shown at once: its latest.
const MOST_LINES: usize = 60;

/// One reading: a name as written, the language of her voice it is for, and
/// how that voice says it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Reading {
    pub(crate) written: String,
    pub(crate) lang: String,
    pub(crate) reading: String,
}

/// The list as held, with the language of her voice.
struct Held {
    at: Instant,
    lang: String,
    readings: Arc<Vec<Reading>>,
}

static HELD_LIST: Mutex<Option<Held>> = Mutex::new(None);
/// Counts each time the list is dropped: a read begun before is not held.
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Read again next time: the list (or her language) changed.
pub(crate) fn forget_held() {
    DROPPED.fetch_add(1, Ordering::SeqCst);
    *HELD_LIST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// The language of her voice: her persona's (`zh` when it names none, or
/// one her voice has no readings for).
pub(crate) async fn voice_lang(db: &DatabaseConnection) -> String {
    let named = super::store::get_persona(db)
        .await
        .ok()
        .flatten()
        .and_then(|persona| {
            serde_json::from_str::<serde_json::Value>(&persona.personality)
                .ok()?
                .get("language")?
                .as_str()
                .map(str::to_string)
        })
        .unwrap_or_default();
    lang_of(&named).to_string()
}

/// `zh`, `ja` or `en` for a language tag such as `ja-JP`; `zh` otherwise.
pub(crate) fn lang_of(tag: &str) -> &'static str {
    let tag = tag.trim().to_ascii_lowercase();
    LANGS
        .iter()
        .find(|lang| tag == **lang || tag.starts_with(&format!("{lang}-")))
        .copied()
        .unwrap_or("zh")
}

/// Every reading, as the site has it now.
pub(crate) async fn all(db: &impl ConnectionTrait) -> Result<Vec<Reading>, sea_orm::DbErr> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT DISTINCT ON (written, lang) written, lang, reading \
             FROM agent_name_readings ORDER BY written, lang, updated_at DESC, id DESC",
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Reading {
                written: row.try_get("", "written")?,
                lang: row.try_get("", "lang")?,
                reading: row.try_get("", "reading")?,
            })
        })
        .collect()
}

async fn held(db: &DatabaseConnection) -> Option<(String, Arc<Vec<Reading>>)> {
    {
        let held = HELD_LIST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(held) = held.as_ref().filter(|held| held.at.elapsed() < HELD) {
            return Some((held.lang.clone(), held.readings.clone()));
        }
    }
    let dropped = DROPPED.load(Ordering::SeqCst);
    let readings = Arc::new(all(db).await.ok()?);
    let lang = voice_lang(db).await;
    let mut held = HELD_LIST
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // Dropped while it was read: what was read may be from before.
    if DROPPED.load(Ordering::SeqCst) == dropped {
        *held = Some(Held {
            at: Instant::now(),
            lang: lang.clone(),
            readings: readings.clone(),
        });
    }
    Some((lang, readings))
}

/// `text` as her voice is to say it: each name she has a reading for, in
/// the language her voice speaks it, read as she learned. As written when
/// there is none, or when it would grow too long for a voice.
pub(crate) async fn read_aloud(text: &str) -> String {
    let Ok(db) = crate::services::process_db::database() else {
        return text.to_string();
    };
    let Some((lang, readings)) = held(&db).await else {
        return text.to_string();
    };
    let lang = spoken_in(text, &lang);
    let said = read_in(text, &readings, lang);
    if said.chars().count() > VOICE_CHARS.max(text.chars().count()) {
        return text.to_string();
    }
    said
}

/// The language `text` is said in by a voice that speaks `voice`: Japanese
/// when it has kana in it, else the voice's own.
pub(crate) fn spoken_in<'a>(text: &str, voice: &'a str) -> &'a str {
    let kana = text
        .chars()
        .any(|c| matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}'));
    if kana { "ja" } else { voice }
}

/// `text` with every name of `readings` for `lang` read as learned: the
/// longest first, a Latin name whole (not inside a word) and in any case,
/// any other as it is written.
pub(crate) fn read_in(text: &str, readings: &[Reading], lang: &str) -> String {
    let mut names: Vec<(Vec<char>, &str)> = readings
        .iter()
        .filter(|one| one.lang == lang && !one.written.is_empty())
        .map(|one| (one.written.chars().collect(), one.reading.as_str()))
        .collect();
    if names.is_empty() {
        return text.to_string();
    }
    names.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    let chars: Vec<char> = text.chars().collect();
    let mut said = String::with_capacity(text.len());
    let mut at = 0;
    'next: while at < chars.len() {
        for (name, reading) in &names {
            if names_here(&chars, at, name) {
                said.push_str(reading);
                at += name.len();
                continue 'next;
            }
        }
        said.push(chars[at]);
        at += 1;
    }
    said
}

fn names_here(chars: &[char], at: usize, name: &[char]) -> bool {
    let Some(here) = chars.get(at..at + name.len()) else {
        return false;
    };
    let latin = name.iter().any(char::is_ascii_alphanumeric);
    if !latin {
        return here == name;
    }
    let word = |c: Option<&char>| c.is_some_and(char::is_ascii_alphanumeric);
    here.iter()
        .zip(name)
        .all(|(a, b)| a.eq_ignore_ascii_case(b))
        && !(at > 0 && word(chars.get(at - 1)) && word(name.first()))
        && !(word(chars.get(at + name.len())) && word(name.last()))
}

/// Whether `written` is (part of) a name of `names` (what someone goes by on
/// the site), spaces and case aside.
pub(crate) fn of_their_name(written: &str, names: &[String]) -> bool {
    // A Latin one: whole words of a name, two letters at least.
    let latin: Vec<char> = written.trim().chars().collect();
    if latin.iter().any(char::is_ascii_alphanumeric) {
        return latin.len() >= 2
            && names.iter().any(|name| {
                let name: Vec<char> = name.chars().collect();
                (0..name.len()).any(|at| names_here(&name, at, &latin))
            });
    }
    let plain = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    };
    let written = plain(written);
    !written.is_empty()
        && names
            .iter()
            .map(|name| plain(name))
            .any(|name| name.contains(&written))
}

/// What `user_id` goes by on the site: their display name and username.
async fn names_of(db: &DatabaseConnection, user_id: i32) -> Result<Vec<String>, sea_orm::DbErr> {
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT COALESCE(btrim(display_name), '') AS display, COALESCE(username, '') AS username \
             FROM users WHERE id = $1",
            [user_id.into()],
        ))
        .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let names: Vec<String> = [row.try_get("", "display")?, row.try_get("", "username")?]
        .into_iter()
        .filter(|name: &String| !name.is_empty())
        .collect();
    Ok(names)
}

/// The lines of `user_id`'s stretch with her at `present` from `from` to
/// `last`, theirs and hers in order (`true`: theirs), without any judged as
/// what they asked her not to keep.
async fn stretch_lines(
    db: &DatabaseConnection,
    user_id: i32,
    present: &Audience,
    from: chrono::DateTime<chrono::FixedOffset>,
    last: chrono::DateTime<chrono::FixedOffset>,
) -> Result<Vec<(bool, String)>, Failure> {
    use super::chat_remember::settle_raw::{ELSEWHERE, SAID};
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            format!(
                "SELECT m.role, m.content, m.created_at, \
                   COALESCE(m.metadata->>'notKept', '') = 'true' \
                     OR COALESCE(m.metadata->>'notTold', '') = 'true' AS let_go \
                 FROM agent_messages m JOIN agent_sessions s ON s.id = m.session_id \
                 WHERE (s.context->>'past') IS NULL AND s.user_id = $1 \
                   AND COALESCE(s.context->>'mode', 'chat') = 'chat' \
                   AND (s.context->>'venue') IS NOT DISTINCT FROM $2 \
                   AND {SAID} AND NOT {ELSEWHERE} \
                   AND m.created_at >= $3 AND m.created_at <= $4 \
                 ORDER BY m.created_at, m.id"
            ),
            [
                user_id.into(),
                present.group_id().map(str::to_string).into(),
                (from - BEFORE).into(),
                (last + BEFORE).into(),
            ],
        ))
        .await
        .map_err(|_| Failure::Storage)?;
    let mut lines = Vec::new();
    for row in rows {
        let role: String = row.try_get("", "role").map_err(|_| Failure::Storage)?;
        let content: String = row.try_get("", "content").map_err(|_| Failure::Storage)?;
        let at: chrono::DateTime<chrono::FixedOffset> = row
            .try_get("", "created_at")
            .map_err(|_| Failure::Storage)?;
        // Their next line, and what came after, is the next stretch's.
        if at > last
            && role == "user"
            && super::chat_remember::settle_raw::words_of(&content).is_some()
        {
            break;
        }
        if row.try_get("", "let_go").map_err(|_| Failure::Storage)? {
            continue;
        }
        let text = crate::services::agent::chat_prompt::chat_safe_content(&content);
        if !text.trim().is_empty() {
            lines.push((role == "user", text));
        }
    }
    // A long stretch: its latest lines.
    let skip = lines.len().saturating_sub(MOST_LINES);
    Ok(lines.split_off(skip))
}

/// What she has of names said in `text`, with who told her and where.
async fn noted_in(
    db: &DatabaseConnection,
    text: &str,
    site_owner: i32,
) -> Result<Vec<Noted>, Failure> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT written, lang, reading, source, learned_from, learned_in \
             FROM agent_name_readings ORDER BY written, lang",
        ))
        .await
        .map_err(|_| Failure::Storage)?;
    let lower = text.to_lowercase();
    let mut noted = Vec::new();
    for row in rows {
        let written: String = row.try_get("", "written").map_err(|_| Failure::Storage)?;
        if !lower.contains(&written.to_lowercase()) {
            continue;
        }
        let source: String = row.try_get("", "source").map_err(|_| Failure::Storage)?;
        let from: Option<i32> = row
            .try_get("", "learned_from")
            .map_err(|_| Failure::Storage)?;
        let place: String = row
            .try_get("", "learned_in")
            .map_err(|_| Failure::Storage)?;
        noted.push(Noted {
            written,
            lang: row.try_get("", "lang").map_err(|_| Failure::Storage)?,
            reading: row.try_get("", "reading").map_err(|_| Failure::Storage)?,
            told_by: told_by(&source, &place, from, site_owner),
            learned_in: match place.as_str() {
                "group" => LearnedIn::Group,
                "web" => LearnedIn::Web,
                _ => LearnedIn::Private,
            },
        });
    }
    Ok(noted)
}

fn told_by(source: &str, place: &str, from: Option<i32>, site_owner: i32) -> ToldBy {
    match (source, place, from) {
        ("looked_up", ..) => ToldBy::LookedUp,
        (_, _, Some(from)) if from == site_owner => ToldBy::SiteOwner,
        // In another's private talk only their own name is learned.
        (_, "others_private", _) => ToldBy::NameOwner,
        _ => ToldBy::Someone,
    }
}

/// Where a reading is learned, in a stretch of `user_id`'s at `present`.
fn learned_in(present: &Audience, user_id: i32, site_owner: i32) -> &'static str {
    if present.is_group() {
        "group"
    } else if user_id == site_owner {
        "own_private"
    } else {
        "others_private"
    }
}

/// How long one stretch is looked at, asking included.
const LEARN_LIMIT: Duration = Duration::from_secs(120);

/// The stretch `job` (just gone over) looked at for how names are read
/// aloud, in the background: once, best effort, never holding up her memory.
pub(super) fn learn_later(job: &super::store::memory_jobs::Job) {
    let Some(super::memory_jobs::Payload::Settle {
        present,
        from,
        last,
        ..
    }) = &job.data
    else {
        return;
    };
    let (present, from, last) = (present.clone(), job.said_from.unwrap_or(*from), *last);
    let job = job.clone();
    super::background::spawn("name_readings", async move {
        let Ok(db) = crate::services::process_db::database() else {
            return;
        };
        let learned = tokio::time::timeout(
            LEARN_LIMIT,
            learn(&db, job.owner, &present, from, last, &job),
        )
        .await;
        if !matches!(learned, Ok(Ok(()))) {
            tracing::info!("[Merope] a stretch not looked at for how names are read");
        }
    });
}

/// The stretch of `user_id`'s talk with her at `present`, from `from` to
/// `last`, gone over for how names are read aloud; what she takes of it
/// written down.
pub(super) async fn learn(
    db: &DatabaseConnection,
    user_id: i32,
    present: &Audience,
    from: chrono::DateTime<chrono::FixedOffset>,
    last: chrono::DateTime<chrono::FixedOffset>,
    job: &super::store::memory_jobs::Job,
) -> Result<(), Failure> {
    let Some(site_owner) = crate::services::principal::site_owner_id(db)
        .await
        .map_err(|_| Failure::Storage)?
    else {
        return Ok(());
    };
    let lines = stretch_lines(db, user_id, present, from, last).await?;
    if !lines.iter().any(|(theirs, _)| *theirs) {
        return Ok(());
    }
    // Nothing of a stretch with what they asked her not to keep in it.
    if super::asked::anything(db, user_id).await {
        let theirs: Vec<String> = (lines.iter())
            .filter(|(theirs, _)| *theirs)
            .map(|(_, text)| text.clone())
            .collect();
        let count = theirs.len();
        let kept = super::asked::to_keep(db, user_id, theirs, String::clone).await;
        if kept.is_none_or(|kept| kept.len() < count) {
            return Ok(());
        }
    }
    let names = names_of(db, user_id).await.map_err(|_| Failure::Storage)?;
    let who = names.first().cloned().unwrap_or_default();
    let shown: Vec<Line> = lines
        .iter()
        .map(|(theirs, text)| Line {
            who: if *theirs { who.clone() } else { "you".into() },
            site_owner: *theirs && user_id == site_owner,
            text: text.clone(),
        })
        .collect();
    let said: String = lines
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let noted = noted_in(db, &said, site_owner).await?;
    let voice = voice_lang(db).await;
    let input = name_readings::input(&shown, present.is_group(), &voice, &noted);
    let soul = crate::services::agent::identity::get_speaking_soul()
        .await
        .unwrap_or_default();
    let answer = call::Ask::new(Voice::Judge, user_id, "name_readings")
        .within(CALL_TIMEOUT)
        .json::<serde_json::Value>(
            &name_readings::system(&soul),
            &input.to_string(),
            name_readings::SCHEMA_NAME,
            &name_readings::schema(),
        )
        .await
        .map_err(Failure::Model)?;
    let heard = name_readings::parse(&answer.to_string())
        .ok_or(Failure::Model(call::Failure::InvalidOutput))?;
    let place = learned_in(present, user_id, site_owner);
    let heard: Vec<Heard> = heard
        .into_iter()
        .filter(|one| place != "others_private" || of_their_name(&one.written, &names))
        .collect();
    if heard.is_empty() {
        return Ok(());
    }
    // Written only while what it was taken up under holds: not after her
    // persona was cleared while she was asked (clearing waits for this).
    let tx = db.begin().await.map_err(|_| Failure::Storage)?;
    if !super::store::memory_jobs::current(&tx, job, true)
        .await
        .map_err(|_| Failure::Storage)?
    {
        return Ok(());
    }
    for one in &heard {
        let source = if one.corrected { "corrected" } else { "told" };
        save(&tx, site_owner, one, source, Some(user_id), place)
            .await
            .map_err(|_| Failure::Storage)?;
    }
    tx.commit().await.map_err(|_| Failure::Storage)?;
    forget_held();
    tracing::info!(
        learned = heard.len(),
        place,
        "[Merope] how names are read aloud"
    );
    Ok(())
}

/// `heard` written down for the site (`site_owner`'s list), over what was
/// there for the same name and language.
pub(super) async fn save(
    db: &impl ConnectionTrait,
    site_owner: i32,
    heard: &Heard,
    source: &str,
    learned_from: Option<i32>,
    learned_in: &str,
) -> Result<(), sea_orm::DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_name_readings \
           (user_id, written, lang, reading, common_word, source, learned_from, learned_in, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, NOW()) \
         ON CONFLICT (user_id, written, lang) DO UPDATE SET reading = EXCLUDED.reading, \
           common_word = EXCLUDED.common_word, source = EXCLUDED.source, \
           learned_from = EXCLUDED.learned_from, learned_in = EXCLUDED.learned_in, \
           updated_at = NOW()",
        [
            site_owner.into(),
            heard.written.clone().into(),
            heard.lang.clone().into(),
            heard.reading.clone().into(),
            heard.common_word.into(),
            source.into(),
            learned_from.into(),
            learned_in.into(),
        ],
    ))
    .await?;
    forget_held();
    Ok(())
}

/// One reading as the site owner sees it: who told her only for what she
/// learned in a group, never for a private talk.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Listed {
    pub(crate) id: i32,
    pub(crate) written: String,
    pub(crate) lang: String,
    pub(crate) reading: String,
    pub(crate) common_word: bool,
    pub(crate) source: String,
    pub(crate) learned_in: String,
    pub(crate) told_by: Option<String>,
    pub(crate) updated_at: chrono::DateTime<chrono::FixedOffset>,
}

/// Every reading, for the site owner.
pub(crate) async fn listed(db: &DatabaseConnection) -> Result<Vec<Listed>, sea_orm::DbErr> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT r.id, r.written, r.lang, r.reading, r.common_word, r.source, r.learned_in, \
               r.updated_at, CASE WHEN r.learned_in = 'group' THEN \
                 COALESCE(NULLIF(btrim(u.display_name), ''), u.username) END AS told_by \
             FROM agent_name_readings r LEFT JOIN users u ON u.id = r.learned_from \
             ORDER BY r.updated_at DESC, r.id DESC",
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Listed {
                id: row.try_get("", "id")?,
                written: row.try_get("", "written")?,
                lang: row.try_get("", "lang")?,
                reading: row.try_get("", "reading")?,
                common_word: row.try_get("", "common_word")?,
                source: row.try_get("", "source")?,
                learned_in: row.try_get("", "learned_in")?,
                told_by: row.try_get("", "told_by")?,
                updated_at: row.try_get("", "updated_at")?,
            })
        })
        .collect()
}

/// The reading `id` let go of; whether there was one.
pub(crate) async fn delete(db: &DatabaseConnection, id: i32) -> Result<bool, sea_orm::DbErr> {
    let done = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_name_readings WHERE id = $1",
            [id.into()],
        ))
        .await?;
    forget_held();
    Ok(done.rows_affected() > 0)
}

#[cfg(test)]
#[path = "readings_tests.rs"]
mod tests;
