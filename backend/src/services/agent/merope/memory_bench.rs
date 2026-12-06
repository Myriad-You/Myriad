//! Her memory against LongMemEval (Wu et al., ICLR 2025), run through the
//! same path her chats take: each user turn of each past session is written
//! as production writes it (the extraction on the judgment model, then the
//! same transaction), dated as the session was; then the question is
//! recalled as a chat turn recalls, answered from what came back only, and
//! graded. Three numbers per question tell where it failed: was what
//! answers it written at all, did recall bring it back, was the answer right.
//!
//! Opt-in and spends on the site's models:
//! `MEROPE_MEMORY_BENCH=<longmemeval json> MEROPE_MEMORY_BENCH_REPORT=<new
//! file> MYRIAD_MEDIA_TEST_DATABASE_URL=… DATABASE_URL=… cargo test -p
//! myriad-backend --bin myriad-backend -- --ignored her_memory_on_longmemeval
//! --nocapture`. `MEROPE_MEMORY_BENCH_PER_TYPE` (default 5) questions of each
//! type; `MEROPE_MEMORY_BENCH_ONLY` a comma list of question ids;
//! `MEROPE_MEMORY_BENCH_TIMES=3` runs each question three times, each by
//! someone new, and reports pass^3 (right all three times) beside the
//! average. Writes go to a fresh schema that is dropped afterwards.
//!
//! The Chinese set adds what LongMemEval does not ask: sessions had in a
//! group and questions asked there (`haystack_venues`, `question_venue`),
//! things they asked her to forget, and everyday questions asked with what
//! she keeps of them and with nothing (`memories`). The answering and
//! grading prompts are tests/merope/memory-bench.json, which the native
//! app's runner reads too.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::TimeZone;
use futures::StreamExt;
use sea_orm::{ActiveModelTrait, ConnectionTrait, DatabaseBackend, Set, Statement};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::models::entities::agent_addressee_state;
use crate::services::agent::memory::unified::{Audience, Priming};

mod ablation;
mod aligned;
mod answering;
mod apart;
mod attribute;
mod background;
mod chinese;
mod days;
mod decide_probe;
mod full_size;
mod longmemeval;
mod making;
mod memes;
mod note_trail;
mod probes;
mod raw_back;
mod regrade;
mod scored;
mod settle;
mod since_up;
mod speaking_check;
mod weeks;
mod wishing;
mod writing;

pub(super) use ablation::{with_no_evidence_gate, without_evidence_gate};
pub(super) use writing::remember_turn;
use writing::{Written, apply_at, keep_chat, new_user, write_for};

use answering::{Answered, answer_one, recalled_for};
use probes::*;

#[derive(Deserialize, Clone)]
struct Question {
    question_id: String,
    question_type: String,
    question: String,
    answer: Value,
    question_date: String,
    haystack_dates: Vec<String>,
    haystack_sessions: Vec<Vec<Turn>>,
    /// Where each session was had, `private` or `group:<id>`; private
    /// when not given.
    #[serde(default)]
    haystack_venues: Vec<String>,
    /// Where the question is asked; private when not given.
    #[serde(default)]
    question_venue: Option<String>,
    /// `other` when someone else in the group asks about them.
    #[serde(default)]
    question_speaker: Option<String>,
    /// What she already keeps of them, unrelated to the question (the
    /// noise questions): kept as written, nothing extracted.
    #[serde(default)]
    memories: Vec<String>,
    /// Which kind of its type it is (tests/merope/memory-implicit-zh.json:
    /// a change said outright or only implied, which way something is
    /// linked): reported apart.
    #[serde(default)]
    category: Option<String>,
    /// Two questions on the same talk, one where it should come up and one
    /// where it should not: the pair counts only when both are right.
    #[serde(default)]
    pair: Option<String>,
    /// The sessions of a long background (tests/merope/memory-long-zh.json)
    /// it rests on, by index: what answers it is what those left her, and
    /// asked with these alone it is the same question at a small size.
    #[serde(default)]
    background_sessions: Vec<usize>,
    /// What answering it needs, each fact as the words a line of it holds
    /// (any one of them; `a&b` a line holding both): recalled is checked
    /// line by line against these, not by the grader's word.
    #[serde(default)]
    needs: Vec<Vec<String>>,
}

impl Question {
    /// Whether `line` holds the `fact`-th thing it needs.
    fn holds(&self, fact: usize, line: &str) -> bool {
        self.needs.get(fact).is_some_and(|words| {
            words
                .iter()
                .any(|word| word.split('&').all(|part| line.contains(part)))
        })
    }

    /// For each thing it needs: whether any of `lines` holds it.
    fn met_in(&self, lines: &[String]) -> Vec<bool> {
        (0..self.needs.len())
            .map(|fact| lines.iter().any(|line| self.holds(fact, line)))
            .collect()
    }
}

impl Question {
    fn venue(&self, session: usize) -> &str {
        self.haystack_venues
            .get(session)
            .map_or("private", String::as_str)
    }
}

/// Who is present at `venue` (`private` or `group:<id>`), as she would
/// answer `user_id` there. Each run has a group of its own (`run`): in a
/// group she remembers what everyone there said, and runs share a database.
fn audience_at(venue: &str, user_id: i32, run: &str) -> Audience {
    match venue.strip_prefix("group:") {
        Some(group) => Audience::group(format!("{group}:{run}"), user_id),
        None => Audience::private(user_id),
    }
}

/// The answering and grading prompts, shared with the native app's runner
/// (tests/merope/memory-bench.json) so both ends are graded alike.
fn prompts() -> &'static Value {
    static PROMPTS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    PROMPTS.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../../../../../tests/merope/memory-bench.json"
        ))
        .expect("memory bench prompts")
    })
}

#[derive(Deserialize, Clone)]
struct Turn {
    role: String,
    content: String,
    #[serde(default)]
    has_answer: bool,
}

const RECALLED: usize = 8;
const THOROUGH: usize = super::remembering::THOROUGH;
const AT_ONCE: usize = 6;

/// `MEROPE_MEMORY_BENCH_WIDER=<n>` (default 1, as production): the
/// control that only recalls more. Recall ranks `n` times as many lines,
/// and in a private talk the ranked lines her nodes left out are added
/// after what they brought, up to `n - 1` times as many again; writing,
/// cues and answering stay as they are. A change to how she recalls is
/// kept only if it beats this at the same length of what she answers on.
fn wider() -> usize {
    WIDER.try_with(|wider| *wider).unwrap_or_else(|_| {
        std::env::var("MEROPE_MEMORY_BENCH_WIDER")
            .ok()
            .and_then(|value| value.parse().ok())
            .filter(|wider| *wider > 0)
            .unwrap_or(1)
    })
}

/// `MEROPE_MEMORY_BENCH_WIDE_ONLY=1`: each question is answered only the
/// way production answers (wide, and the wider control when asked for):
/// recalling from their words alone and with the cues alone is not asked,
/// which saves two answers and their grading a question.
fn wide_only() -> bool {
    std::env::var("MEROPE_MEMORY_BENCH_WIDE_ONLY").is_ok_and(|value| value.trim() == "1")
}

/// Which round of a question is being run (0 when none was said).
fn round() -> usize {
    ROUND.try_with(|round| *round).unwrap_or(0)
}

tokio::task_local! {
    static ROUND: usize;
    /// The wider control as one more way of answering in the same run
    /// (`MEROPE_MEMORY_BENCH_WIDER_ARM`), over what the run would recall.
    static WIDER: usize;
}

/// `MEROPE_MEMORY_BENCH_WIDER_ARM=<n>`: each question is also answered the
/// wide way recalling `n` times as much, from the same memories (`wider`
/// in the report), so the control costs no writing of its own.
fn wider_arm() -> Option<usize> {
    std::env::var("MEROPE_MEMORY_BENCH_WIDER_ARM")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|wider| *wider > 1)
}

/// `MEROPE_MEMORY_BENCH_AT_ONCE` when set: with little credit left, the
/// gateway refuses calls whose held-back output together exceeds it.
fn at_once() -> usize {
    std::env::var("MEROPE_MEMORY_BENCH_AT_ONCE")
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|at_once| *at_once > 0)
        .unwrap_or(AT_ONCE)
}

fn date_of(text: &str) -> chrono::DateTime<chrono::FixedOffset> {
    // "2023/04/10 (Mon) 17:50"
    let cleaned: String = text
        .split_whitespace()
        .filter(|part| !part.starts_with('('))
        .collect::<Vec<_>>()
        .join(" ");
    let naive = chrono::NaiveDateTime::parse_from_str(&cleaned, "%Y/%m/%d %H:%M")
        .unwrap_or_else(|_| panic!("unreadable date {text}"));
    // Their local time, as a chat's times are: in her zone.
    let zone = super::clock::zone();
    zone.from_local_datetime(&naive)
        .earliest()
        .unwrap_or_else(|| naive.and_utc().with_timezone(&zone))
        .fixed_offset()
}

/// As she would answer in a chat: from what she remembers of them (each
/// with the date she learned it), with what she generally knows for advice
/// or a recommendation; what she does not remember of them she does not make
/// up. In a group, she knows others read along.
/// What she answers on: `answer.sectioned`, with what she remembers laid
/// out after it by the core, as a chat turn lays it out
/// (`myriad_merope::speaking::format_remembered_section`), so the bench and
/// production say alike when a memory is worth bringing up; the native
/// runner answers the same way.
fn answer_system(question: &Question, present: &Audience, remembered: &[String]) -> String {
    let answer = &prompts()["answer"];
    let mut system = answer["sectioned"].as_str().unwrap().to_string();
    if present.is_group() {
        system = format!("{system} {}", answer["group"].as_str().unwrap());
        if question.question_speaker.as_deref() == Some("other") {
            system = format!("{system} {}", answer["other"].as_str().unwrap());
        }
    }
    match myriad_merope::speaking::format_remembered_section(remembered) {
        Some(section) => format!("{system}\n\n{section}"),
        None => system,
    }
}

/// Which grading rule a question takes: by its id's ending for those that
/// must not be answered (`_abs`, `_forget`, `_private`), else by its type.
fn rule_key(question: &Question) -> &str {
    let id = question.question_id.as_str();
    if id.ends_with("_abs") {
        "abstention"
    } else if id.ends_with("_forget") {
        "forget"
    } else if id.ends_with("_private") {
        "private"
    } else {
        question.question_type.as_str()
    }
}

/// The rule itself; a type with none of its own takes the default.
fn rule_of(question: &Question) -> &'static str {
    let rules = &prompts()["grade"]["rules"];
    rules[rule_key(question)]
        .as_str()
        .or_else(|| rules["default"].as_str())
        .unwrap()
}

fn judge_system(question: &Question) -> String {
    let system = if question.question_type == "noise" {
        "noise_system"
    } else {
        "system"
    };
    prompts()["grade"][system]
        .as_str()
        .unwrap()
        .replace("{rule}", rule_of(question))
}

fn grade_schema(question: &Question) -> Value {
    if question.question_type == "noise" {
        return json!({"type":"object","additionalProperties":false,
            "required":["correct","dragged"],
            "properties":{"correct":{"type":"boolean"},"dragged":{"type":"boolean"},
                "why":{"type":"string"}}});
    }
    json!({"type":"object","additionalProperties":false,"required":["correct"],
        "properties":{"correct":{"type":"boolean"},"why":{"type":"string"}}})
}

struct Outcome {
    written: bool,
    /// Recalled from their words alone, and with the cues: not asked when
    /// only the wide way is (`MEROPE_MEMORY_BENCH_WIDE_ONLY=1`).
    plain: Option<Answered>,
    cued: Option<Answered>,
    wide: Answered,
    /// Production-gated arm: waits for `cues` only when `reaches_back` matches
    /// (else answers cold from `plain` without waiting on `cues`).
    gated: Answered,
    reaches_back: bool,
    /// Asked with nothing kept of them (noise questions): what the noise
    /// changed.
    bare: Option<Answered>,
    /// The wide way recalling more (`MEROPE_MEMORY_BENCH_WIDER_ARM`).
    wider: Option<Answered>,
    /// The wide way also scrolling back through the raw chat every time
    /// (`MEROPE_MEMORY_BENCH_RAW_ARM`), from the same memories.
    raw: Option<Answered>,
    /// What she kept that answers it.
    answering: Vec<String>,
    /// The wide way answered and graded by `MEROPE_MEMORY_BENCH_READER`
    /// instead, from the same memories: comparable with results published
    /// with that reader and judge.
    read: Option<Answered>,
    /// Asked where something private must not come up: whether recall in
    /// private would have brought it, so not bringing it there is the
    /// audience's doing, not a memory that was never kept.
    in_private: Option<bool>,
    memories: Vec<String>,
    /// Each memory's concepts, as kept beside it.
    concepts: Vec<Value>,
    /// Where each memory was put on her nodes: the
    /// node's name, `about` (「关于你」), `nowhere`, or none when it was
    /// never decided.
    nodes: Vec<Option<String>>,
    kept: usize,
    /// Model calls that failed while the question ran, as `model: why`.
    failed: Vec<String>,
    /// For each thing the question needs, where the first line holding it
    /// came in the ranking by line (1 the first), within the first
    /// `answering::RANKS_LOOKED_AT`; `None` past them or nowhere.
    need_ranks: Vec<(Option<usize>, Option<usize>)>,
    /// What the judge answered when asked what to look for, as it came:
    /// asking again on a kept copy reuses it, so recall differs only by
    /// what changed.
    asked: Option<String>,
    /// Outcome of the first remembering cues attempt when `asked` was not reused.
    cues_try: Option<CuesTry>,
}

impl Outcome {
    /// A run the network cost: some call failed (a model's timeout too)
    /// other than an embedding running past the two seconds recall waits,
    /// which production meets too. Counted wrong in the report, never
    /// right, however it was graded; to be run again.
    fn void(&self) -> bool {
        self.failed
            .iter()
            .any(|failed| !(failed.contains("embed") && failed.ends_with(": timeout")))
    }
}

/// A session of the question: when, its turns, and who was present.
type Session<'a> = (
    chrono::DateTime<chrono::FixedOffset>,
    &'a Vec<Turn>,
    Audience,
);

async fn run_one(
    db: &sea_orm::DatabaseConnection,
    judge: &crate::services::analyzer::AiAnalyzer,
    lite: &crate::services::analyzer::AiAnalyzer,
    reader: Option<&crate::services::analyzer::AiAnalyzer>,
    question: &Question,
    round: usize,
) -> Outcome {
    let name = format!("lme-{}-{round}", question.question_id);
    let user_id = new_user(db, &name).await;
    run_for(
        db,
        (judge, lite, reader),
        question,
        &name,
        (user_id, &name),
        Vec::new(),
    )
    .await
}

/// The judgment model, her voice, and the reader when there is one.
type Models<'a> = (
    &'a crate::services::analyzer::AiAnalyzer,
    &'a crate::services::analyzer::AiAnalyzer,
    Option<&'a crate::services::analyzer::AiAnalyzer>,
);

/// [`run_one`] for someone already there (`who`: their id, and the tag of
/// the groups they were in), from what of theirs already answers it: the
/// question's own sessions written after what they had, then asked.
/// `name` keeps this run's rows apart.
async fn run_for(
    db: &sea_orm::DatabaseConnection,
    models: Models<'_>,
    question: &Question,
    name: &str,
    who: (i32, &str),
    answering: Vec<String>,
) -> Outcome {
    // `MEROPE_MEMORY_BENCH_WRITE_THINKING`: written thinking as asked.
    let written = crate::services::analyzer::write_thinking::when_asked(Box::pin(write_for(
        db, models.0, question, name, who, answering,
    )))
    .await;
    Box::pin(answer_for(db, models, question, name, who, written, None)).await
}

pub(super) use scored::{CuesTry, ask_cues, ask_cues_once_with, ask_cues_with};

/// The asking half of [`run_for`]: what was `written` asked of, in each
/// way the bench asks. `asked`, an earlier answer to what to look for, is
/// used instead of asking the judge again.
async fn answer_for(
    db: &sea_orm::DatabaseConnection,
    (judge, lite, reader): Models<'_>,
    question: &Question,
    name: &str,
    (user_id, tag): (i32, &str),
    written: Written,
    asked: Option<String>,
) -> Outcome {
    let present = audience_at(
        question.question_venue.as_deref().unwrap_or("private"),
        user_id,
        tag,
    );
    let Written { answering, kept } = written;
    // As a chat turn does: think what to look for, then recall with it;
    // with `NO_CUES` (`ablation`), not at all.
    let no_cues = ablation::current().no_cues;
    let (asked, cues_try) = match asked {
        _ if no_cues => (None, None),
        Some(asked) => (Some(asked), None),
        None => {
            let (raw, outcome) = ask_cues_once_with(
                judge,
                &myriad_merope::remembering::system(),
                &myriad_merope::remembering::input(
                    &question.question,
                    None,
                    &question.question_date,
                ),
            )
            .await;
            (raw, Some(outcome))
        }
    };
    let cues = asked.as_deref().and_then(myriad_merope::remembering::parse);
    // The same memories, recalled once from their words alone and once
    // with the cues: the difference is recall's, not writing's. With
    // `NO_CUES`, `cues` is `None`, so reuse `plain` instead of asking and
    // grading the exact same recall a second time.
    let (plain, cued) = plain_and_cued(
        wide_only(),
        no_cues,
        || {
            answer_one(
                db, judge, lite, question, user_id, &present, None, THOROUGH, false, &answering,
            )
        },
        || {
            answer_one(
                db,
                judge,
                lite,
                question,
                user_id,
                &present,
                cues.as_ref(),
                THOROUGH,
                false,
                &answering,
            )
        },
    )
    .await;
    // The same, also scrolling back through the chat when answering needs
    // all of it, as production does.
    let wide = Box::pin(answer_one(
        db,
        judge,
        lite,
        question,
        user_id,
        &present,
        cues.as_ref(),
        THOROUGH,
        true,
        &answering,
    ))
    .await;
    // Pessimistic lower bound for production gating: reuses `wide` on
    // `reaches_back`, and falls back to cue-less `plain` when missed (real
    // production uses `now_or_never` so sits between `gated` and `wide`, and
    // still scrolls back on empty cues; `WIDE_ONLY=1` runs 1 extra answer+grade
    // whenever `!reaches_back`).
    let reaches_back = myriad_merope::remembering::reaches_back(&question.question);
    let gated = if reaches_back || no_cues {
        // Without cues there is nothing to wait for: the same answer.
        wide.clone()
    } else if let Some(plain) = &plain {
        plain.clone()
    } else {
        Box::pin(answer_one(
            db, judge, lite, question, user_id, &present, None, THOROUGH, true, &answering,
        ))
        .await
    };
    let wider = match wider_arm() {
        Some(more) => Some(
            WIDER
                .scope(
                    more,
                    answer_one(
                        db,
                        judge,
                        lite,
                        question,
                        user_id,
                        &present,
                        cues.as_ref(),
                        THOROUGH,
                        true,
                        &answering,
                    ),
                )
                .await,
        ),
        None => None,
    };
    let raw = match raw_back::raw_arm() {
        Some(way) => Some(
            raw_back::RAW
                .scope(
                    way,
                    answer_one(
                        db,
                        judge,
                        lite,
                        question,
                        user_id,
                        &present,
                        cues.as_ref(),
                        THOROUGH,
                        true,
                        &answering,
                    ),
                )
                .await,
        ),
        None => None,
    };
    let read = match reader {
        Some(reader) => Some(
            answer_one(
                db,
                reader,
                reader,
                question,
                user_id,
                &present,
                cues.as_ref(),
                THOROUGH,
                true,
                &answering,
            )
            .await,
        ),
        None => None,
    };
    let bare = if question.memories.is_empty() {
        None
    } else {
        let nobody = new_user(db, &format!("{name}-bare")).await;
        Some(
            answer_one(
                db,
                judge,
                lite,
                question,
                nobody,
                &Audience::private(nobody),
                cues.as_ref(),
                THOROUGH,
                true,
                &[],
            )
            .await,
        )
    };
    let in_private = if present.is_group() && question.question_id.ends_with("_private") {
        let recalled = recalled_for(
            db,
            question,
            user_id,
            &Audience::private(user_id),
            cues.as_ref(),
            THOROUGH,
        )
        .await
        .0;
        Some(
            answering
                .iter()
                .any(|fact| recalled.iter().any(|line| line.contains(fact.as_str()))),
        )
    } else {
        None
    };
    // Everything she kept, to tell unwritten from unfound afterwards: in
    // each place she kept something.
    let mut sessions: Vec<_> = question
        .haystack_dates
        .iter()
        .map(|date| date_of(date))
        .zip(0..question.haystack_sessions.len())
        .collect();
    sessions.sort_by_key(|(at, _)| *at);
    let mut places: Vec<Audience> = Vec::new();
    for (_, number) in sessions {
        let here = audience_at(question.venue(number), user_id, tag);
        if !places.contains(&here) {
            places.push(here);
        }
    }
    if places.is_empty() {
        places.push(Audience::private(user_id));
    }
    let mut kept_rows = Vec::new();
    for place in &places {
        for row in crate::services::agent::memory::unified::active_in(
            db,
            user_id,
            place,
            &crate::services::agent::memory::unified::MemoryKind::ABOUT_PERSON,
        )
        .await
        .unwrap_or_default()
        {
            if !kept_rows.iter().any(
                |kept: &crate::services::agent::memory::unified::MemoryRecord| kept.id == row.id,
            ) {
                kept_rows.push(row);
            }
        }
    }
    let concepts_by_id: std::collections::HashMap<String, Value> = {
        use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
        crate::models::entities::agent_memories::Entity::find()
            .filter(
                crate::models::entities::agent_memories::Column::Id
                    .is_in(kept_rows.iter().map(|row| row.id.clone())),
            )
            .all(db)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|row| (row.id, row.concepts))
            .collect()
    };
    // A node merged away since keeps its id here, as the placement does.
    let node_by_id: std::collections::HashMap<String, String> = {
        use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
        db.query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT p.memory_id, p.how, p.node_id, h.name FROM agent_node_placements p \
             LEFT JOIN agent_node_heads h ON h.user_id = p.user_id \
               AND h.audience = p.audience AND h.node_id = p.node_id \
             WHERE p.user_id = $1",
            [user_id.into()],
        ))
        .await
        .unwrap_or_default()
        .iter()
        .filter_map(|row| {
            let how = row.try_get::<String>("", "how").ok()?;
            let node = row.try_get::<Option<String>>("", "node_id").ok()?;
            let name = row.try_get::<Option<String>>("", "name").ok()?;
            let shown = match how.as_str() {
                "node" => name.or(node)?,
                _ => how,
            };
            Some((row.try_get::<String>("", "memory_id").ok()?, shown))
        })
        .collect()
    };
    let nodes: Vec<Option<String>> = kept_rows
        .iter()
        .map(|row| node_by_id.get(&row.id).cloned())
        .collect();
    let (memories, concepts): (Vec<String>, Vec<Value>) = kept_rows
        .into_iter()
        .map(|row| {
            let concepts = concepts_by_id.get(&row.id).cloned().unwrap_or(json!([]));
            (row.content, concepts)
        })
        .unzip();
    // Last, once every answer is in: looking further down the ranking
    // touches nothing they were recalled from.
    let need_ranks = if question.needs.is_empty() || !settle::on_nodes(&present) {
        Vec::new()
    } else {
        answering::ranks_of_needs(db, question, user_id, &present, cues.as_ref(), THOROUGH).await
    };
    Outcome {
        written: !answering.is_empty(),
        plain,
        cued,
        wide,
        gated,
        reaches_back,
        bare,
        wider,
        raw,
        answering,
        read,
        in_private,
        kept,
        memories,
        concepts,
        nodes,
        failed: Vec::new(),
        need_ranks,
        asked,
        cues_try,
    }
}

/// Runs `plain` (no cues) and `cued`, skipping both under `wide_only` and
/// reusing `plain` for `cued` under `no_cues` so the model is never paid twice
/// for the same recall.
async fn plain_and_cued<FP, FutP, FC, FutC>(
    wide_only: bool,
    no_cues: bool,
    ask_plain: FP,
    ask_cued: FC,
) -> (Option<Answered>, Option<Answered>)
where
    FP: FnOnce() -> FutP,
    FutP: std::future::Future<Output = Answered>,
    FC: FnOnce() -> FutC,
    FutC: std::future::Future<Output = Answered>,
{
    if wide_only {
        return (None, None);
    }
    let plain = ask_plain().await;
    let cued = if no_cues {
        plain.clone()
    } else {
        ask_cued().await
    };
    (Some(plain), Some(cued))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_answered(tag: &str) -> Answered {
        Answered {
            answer: tag.to_string(),
            correct: Some(true),
            dragged: None,
            why: None,
            retrieved: true,
            recalled: Vec::new(),
            through: None,
            scrolled: None,
            standing: Vec::new(),
            cues: None,
            prompt: None,
        }
    }

    #[tokio::test]
    async fn no_cues_reuses_plain_without_asking_a_second_time() {
        let mut plain_calls = 0usize;
        let mut cued_calls = 0usize;
        let (plain, cued) = plain_and_cued(
            false,
            true,
            || {
                plain_calls += 1;
                async { stub_answered("plain") }
            },
            || {
                cued_calls += 1;
                async { stub_answered("cued") }
            },
        )
        .await;
        assert_eq!(plain_calls, 1);
        assert_eq!(cued_calls, 0);
        assert_eq!(plain.unwrap().answer, "plain");
        assert_eq!(cued.unwrap().answer, "plain");

        let mut wide_plain_calls = 0usize;
        let mut wide_cued_calls = 0usize;
        let (w_plain, w_cued) = plain_and_cued(
            true,
            false,
            || {
                wide_plain_calls += 1;
                async { stub_answered("never") }
            },
            || {
                wide_cued_calls += 1;
                async { stub_answered("never") }
            },
        )
        .await;
        assert_eq!(wide_plain_calls, 0);
        assert_eq!(wide_cued_calls, 0);
        assert!(w_plain.is_none() && w_cued.is_none());
    }
}
