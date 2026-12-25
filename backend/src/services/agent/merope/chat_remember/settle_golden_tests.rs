//! The old way of going over private talks, recorded: a made-up script of
//! several people talking with her over several days
//! (`settle_golden_script.json`, every word of it invented, with the model's
//! answers written in it by kind of call and in order) is played through
//! the queue as the site plays it (`hold_chat_words`, her reply through
//! `enqueue_chat_remember`, `memory_jobs::tick`), on a database of its own,
//! in one g0 world on paused time. What it leaves behind is exported as one
//! manifest that compares byte for byte: what she keeps, her nodes, the
//! jobs left waiting, and a hash of every prompt she was asked, in order,
//! each with how it was asked (the cache, the output limit, the schema, the
//! voice).
//! Step 4 moves this into the core; the new way is held to the same script
//! and the same manifest.
//!
//! The manifest is not in the repository: `MYRIAD_SETTLE_GOLDEN` names it
//! (compared, and missing is a failure), `MYRIAD_SETTLE_GOLDEN_WRITE=1`
//! writes it there. With neither, the script is played and the manifest
//! only has to say something. No model is ever called: an answer the script
//! does not give is a failure of the script.

use std::collections::{BTreeMap, BTreeSet};

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::services::agent::memory::unified::{self, Audience};
use crate::services::agent::merope::TurnContext;
use crate::services::agent::merope::chat_remember::{enqueue_chat_remember, hold_chat_words};
use crate::services::agent::merope::keeping::{self, Lane};
use crate::services::agent::merope::store::memory_jobs::{ASKED_NAMESPACE, NAMESPACE};
use crate::services::channel_group::g0;

type At = chrono::DateTime<chrono::FixedOffset>;

/// Where the script is: read as the test runs, so it is changed without a
/// build.
const SCRIPT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/services/agent/merope/chat_remember/settle_golden_script.json"
);
/// Her day's zone in a g0 world, and the script's.
const ZONE: &str = "+08:00";
/// A stretch is gone over once they have been quiet this long
/// (`myriad_merope::settle_raw::QUIET_SECS`), unless a segment says when.
const QUIET: i64 = myriad_merope::settle_raw::QUIET_SECS as i64;
/// How long, after a segment's jobs are done, what they left running is
/// given to finish (paused time).
const SETTLE_DOWN: u64 = 60;
/// Ticks one segment may take before it is taken to go on for ever.
const TICKS_AT_MOST: usize = 12;

#[derive(Deserialize)]
struct Script {
    start: String,
    people: Vec<Person>,
    #[serde(default)]
    known: Vec<Seed>,
    segments: Vec<Segment>,
}

#[derive(Deserialize)]
struct Person {
    id: i32,
    name: String,
    #[serde(default)]
    owner: bool,
}

/// Something she knew of them before the script begins.
#[derive(Deserialize)]
struct Seed {
    who: i32,
    content: String,
    #[serde(default)]
    evidence: Option<String>,
}

#[derive(Deserialize)]
struct Segment {
    day: u32,
    seg: u32,
    date: String,
    who: i32,
    /// What it is there to show (the cases of the step-4 brief).
    #[allow(dead_code)]
    tests: Vec<String>,
    /// She is off for all of it: their lines are kept as said without her,
    /// none is held, and nothing is taken up; on again with the next
    /// segment that is not.
    #[serde(default)]
    away: bool,
    /// What she came to know by then some other way, before its lines.
    #[serde(default)]
    known: Vec<Seed>,
    #[serde(default)]
    lines: Vec<Line>,
    /// Statements run before its jobs are taken up (signing out everywhere,
    /// a try before that never came back).
    #[serde(default)]
    sql: Vec<String>,
    /// Statements run while its jobs are being done (a line forgotten).
    #[serde(default)]
    meanwhile: Option<Meanwhile>,
    /// Whether its jobs are taken up at its end; not, and the next
    /// segment's lines join them.
    #[serde(default = "yes")]
    tick: bool,
    /// When its jobs are taken up (`HH:MM:SS` of its date): by default
    /// [`QUIET`] after its last line.
    #[serde(default)]
    tick_at: Option<String>,
    /// The model's answers, by kind of call, in order; `null` is none.
    #[serde(default)]
    answers: BTreeMap<String, Vec<Value>>,
    /// How long the model takes over its answers, by kind of call.
    #[serde(default)]
    delays: BTreeMap<String, Vec<f64>>,
    /// How many of the answers, by kind of call, stop at their output limit:
    /// the first of them that come at all.
    #[serde(default)]
    cut_off: BTreeMap<String, u32>,
    /// She goes off this many seconds after its jobs are taken up.
    #[serde(default)]
    away_after: Option<f64>,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct Meanwhile {
    /// This many seconds after its jobs are taken up.
    after: f64,
    sql: Vec<String>,
}

/// Words of a line that are not theirs but passed on, from someone else.
#[derive(Deserialize)]
struct Passed {
    from: String,
    words: String,
}

#[derive(Deserialize)]
struct Line {
    at: String,
    #[serde(default)]
    them: Option<String>,
    #[serde(default)]
    her: Option<String>,
    /// The text said this many times over, as one message.
    #[serde(default)]
    times: Option<usize>,
    /// Kept, but not held for her yet (it comes in with a later segment).
    #[serde(default)]
    late: bool,
    /// Said in a game they were playing.
    #[serde(default)]
    game: bool,
    #[serde(default)]
    passed: Vec<Passed>,
}

impl Line {
    fn text(&self) -> String {
        let text = self.them.as_deref().or(self.her.as_deref()).unwrap_or("");
        text.repeat(self.times.unwrap_or(1))
    }

    /// What is kept beside its text (`sessions::PASSED`, where in it).
    fn meta(&self, away: bool) -> Option<Value> {
        let mut meta = serde_json::Map::new();
        if away {
            meta.insert("withoutHer".into(), true.into());
        }
        if !self.passed.is_empty() {
            let text = self.text();
            let passed = self.passed.iter().map(|one| {
                let start = text.find(&one.words).expect("passed on in the line");
                json!({ "from": one.from, "start": start, "end": start + one.words.len() })
            });
            meta.insert("passed".into(), passed.collect());
        }
        (!meta.is_empty()).then(|| meta.into())
    }

    fn turn(&self) -> TurnContext {
        TurnContext {
            in_game: self.game,
            ..TurnContext::default()
        }
    }
}

fn at(date: &str, time: &str) -> At {
    chrono::DateTime::parse_from_rfc3339(&format!("{date}T{time}{ZONE}")).unwrap()
}

/// Moves the world's paused clock on to `to`.
async fn until(to: At) {
    let now = g0::now().expect("in the world").fixed_offset();
    assert!(
        to >= now,
        "the script goes back in time: {to} is before {now}"
    );
    tokio::time::advance((to - now).to_std().unwrap()).await;
}

async fn run(db: &DatabaseConnection, sql: &str, values: Vec<sea_orm::Value>) {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        sql,
        values,
    ))
    .await
    .unwrap_or_else(|failure| panic!("{sql}: {failure}"));
}

async fn rows(db: &DatabaseConnection, sql: &str) -> Vec<Value> {
    let sql = format!("SELECT row_to_json(t)::text AS r FROM ({sql}) t");
    db.query_all_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        sql.clone(),
    ))
    .await
    .unwrap_or_else(|failure| panic!("{sql}: {failure}"))
    .iter()
    .map(|row| serde_json::from_str(&row.try_get::<String>("", "r").unwrap()).unwrap())
    .collect()
}

async fn message(
    db: &DatabaseConnection,
    who: i32,
    role: &str,
    text: &str,
    at: At,
    meta: Option<Value>,
) {
    run(
        db,
        "INSERT INTO agent_messages (session_id, role, content, metadata, created_at) \
         VALUES ($1, $2, $3, $4::jsonb, $5)",
        vec![
            format!("talk-{who}").into(),
            role.into(),
            text.into(),
            meta.map(|meta| meta.to_string()).into(),
            at.into(),
        ],
    )
    .await;
}

/// What she knows of them already, each a second after the one before by
/// her clock, which stamps them here.
async fn know(db: &DatabaseConnection, seeds: &[Seed]) {
    for seed in seeds {
        unified::remember(
            db,
            unified::NewMemory {
                user_id: seed.who,
                kind: unified::MemoryKind::Fact,
                content: seed.content.clone(),
                evidence: seed.evidence.clone(),
                speaker: unified::Speaker::User,
                source: "chat",
                audience: Audience::private(seed.who),
                importance: 0.6,
                concepts: Vec::new(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        tokio::time::advance(std::time::Duration::from_secs(1)).await;
    }
}

/// The queue's jobs with work in them, oldest first.
async fn waiting(db: &DatabaseConnection) -> Vec<String> {
    rows(
        db,
        &format!(
            "SELECT record_id FROM runtime_registry WHERE namespace IN ('{NAMESPACE}', '{ASKED_NAMESPACE}') \
             AND payload->'data' <> 'null'::jsonb ORDER BY updated_at, record_id"
        ),
    )
    .await
    .into_iter()
    .map(|row| row["record_id"].as_str().unwrap().to_string())
    .collect()
}

/// One job due now and none other (`store::memory_jobs_tests::due`, and the
/// rest put off past it): `tick` takes up to four at once and their answers
/// would come in no set order.
async fn one_due(db: &DatabaseConnection, id: &str) {
    run(
        db,
        &format!(
            "UPDATE runtime_registry SET payload = jsonb_set(jsonb_set(payload, '{{ready}}', \
               CASE WHEN record_id = $1 THEN '0' ELSE '4000000000' END::jsonb), '{{lease}}', '0') \
             WHERE namespace IN ('{NAMESPACE}', '{ASKED_NAMESPACE}')"
        ),
        vec![id.into()],
    )
    .await;
}

/// What the model was asked so far.
fn asked() -> Vec<Value> {
    g0::with(|world| world.log.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|entry| entry["kind"] == "model")
        .map(|entry| entry["what"].clone())
        .collect()
}

/// Plays one segment: its lines as they land and as she answers, then its
/// jobs taken up one at a time until none waits.
async fn play(db: &DatabaseConnection, segment: &Segment) {
    let present = Audience::private(segment.who);
    // Off or on for the whole of it, as it says.
    g0::with(|world| world.away = segment.away);
    know(db, &segment.known).await;
    let mut theirs: Option<(String, At)> = None;
    let mut last = None;
    for line in &segment.lines {
        let said = at(&segment.date, &line.at);
        until(said).await;
        last = Some(said);
        let text = line.text();
        let meta = line.meta(segment.away);
        if line.them.is_some() {
            message(db, segment.who, "user", &text, said, meta).await;
            if segment.away || line.late {
                continue;
            }
            // As the site notes it: a moment after it is kept.
            let noted = said + chrono::Duration::milliseconds(800);
            until(noted).await;
            hold_chat_words(
                db,
                segment.who,
                text.clone(),
                noted,
                present.clone(),
                line.turn(),
                false,
            )
            .await;
            theirs = Some((text, noted));
        } else {
            message(db, segment.who, "assistant", &text, said, meta).await;
            if segment.away || line.late {
                continue;
            }
            let Some((heard, noted)) = theirs.clone() else {
                continue;
            };
            enqueue_chat_remember(
                db,
                segment.who,
                heard,
                text,
                Some(noted),
                present.clone(),
                line.turn(),
            )
            .await;
        }
    }
    for sql in &segment.sql {
        run(db, sql, Vec::new()).await;
    }
    if !segment.tick {
        return;
    }
    let tick_at = match &segment.tick_at {
        Some(time) => at(&segment.date, time),
        None => last.expect("a segment taken up has lines") + chrono::Duration::seconds(QUIET),
    };
    until(tick_at).await;
    g0::with(|world| {
        for (operation, answers) in &segment.answers {
            let answers = answers.iter().map(|answer| match answer {
                Value::Null => None,
                Value::String(raw) => Some(raw.clone()),
                other => Some(other.to_string()),
            });
            world
                .models
                .entry(operation.clone())
                .or_default()
                .extend(answers);
        }
        world.cut_off.extend(segment.cut_off.clone());
        for (operation, delays) in &segment.delays {
            world
                .delays
                .entry(operation.clone())
                .or_default()
                .extend(delays);
        }
    });
    if let Some(after) = segment.away_after {
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs_f64(after)).await;
            g0::with(|world| world.away = true);
        });
    }
    if let Some(meanwhile) = &segment.meanwhile {
        let (db, sql) = (db.clone(), meanwhile.sql.clone());
        let after = std::time::Duration::from_secs_f64(meanwhile.after);
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            // The world's clock stands still over these (`g0::Throwaway`).
            for sql in &sql {
                run(&db, sql, Vec::new()).await;
            }
        });
    }
    for _ in 0..TICKS_AT_MOST {
        let Some(first) = waiting(db).await.into_iter().next() else {
            break;
        };
        one_due(db, &first).await;
        crate::services::agent::merope::memory_jobs::tick(db.clone()).await;
        if g0::away() == Some(true) {
            break;
        }
    }
    tokio::time::sleep(std::time::Duration::from_secs(SETTLE_DOWN)).await;
}

/// Whether each answer the segment gave was asked for, and nothing else.
fn all_answered(segment: &Segment, before: usize, look: Option<&std::path::Path>) -> Vec<String> {
    let calls = asked();
    let calls = &calls[before..];
    let mut counted: BTreeMap<String, usize> = BTreeMap::new();
    for call in calls {
        *counted
            .entry(call["operation"].as_str().unwrap().to_string())
            .or_default() += 1;
    }
    let given: BTreeMap<String, usize> = (segment.answers.iter())
        .map(|(operation, answers)| (operation.clone(), answers.len()))
        .collect();
    let left: BTreeMap<String, usize> = g0::with(|world| {
        (world.models.iter())
            .filter(|(_, answers)| !answers.is_empty())
            .map(|(operation, answers)| (operation.clone(), answers.len()))
            .collect()
    })
    .unwrap_or_default();
    // Delays and answers cut off the segment gave and no call took.
    let unspent = g0::with(|world| {
        let delays: usize = world.delays.values().map(|left| left.len()).sum();
        let cut_off: u32 = world.cut_off.values().sum();
        world.delays.clear();
        world.cut_off.clear();
        (delays, cut_off)
    })
    .unwrap_or_default();
    let mut wrong = Vec::new();
    if unspent != (0, 0) {
        wrong.push(format!(
            "day {} segment {}: delays and cut-offs left unspent {unspent:?}",
            segment.day, segment.seg
        ));
    }
    if counted != given || !left.is_empty() {
        wrong.push(format!(
            "day {} segment {}: asked {counted:?}, answers given {given:?}, left {left:?}",
            segment.day, segment.seg
        ));
    }
    if let Some(look) = look {
        let name = format!("d{}s{}.json", segment.day, segment.seg);
        let shown = serde_json::to_string_pretty(&json!(calls)).unwrap();
        std::fs::write(look.join(name), shown).unwrap();
    }
    g0::with(|world| world.models.clear());
    wrong
}

#[tokio::test(start_paused = true)]
async fn the_old_way_of_going_over_a_private_talk_as_recorded() {
    let Some(url) = crate::db::test_url(&["MYRIAD_MEROPE_TEST_DATABASE_URL"]) else {
        // Asked to write or compare the manifest, a run with nothing to
        // play it on is a failure, not a pass.
        let asked = ["MYRIAD_SETTLE_GOLDEN", "MYRIAD_SETTLE_GOLDEN_WRITE"]
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some())
            .collect::<Vec<_>>();
        assert!(
            asked.is_empty(),
            "settle golden: {} set, but MYRIAD_MEROPE_TEST_DATABASE_URL names no throwaway database",
            asked.join(" and ")
        );
        eprintln!(
            "settle golden: skipped, MYRIAD_MEROPE_TEST_DATABASE_URL names no throwaway database"
        );
        return;
    };
    let script: Script =
        serde_json::from_str(&std::fs::read_to_string(SCRIPT).unwrap()).expect("the script reads");
    let start = chrono::DateTime::parse_from_rfc3339(&script.start).unwrap();
    let mut world = g0::World::new(0.5);
    world.base = start.with_timezone(&chrono::Utc);
    // Pinned before anything is written: this database is the world's alone.
    world.pins = Some(crate::services::channel_group::g0_pins::Pins::default());
    let throwaway = Dropped(Some(g0::Throwaway::open(&url)));
    world.db = Some(throwaway.db().clone());
    world.owner = script
        .people
        .iter()
        .find(|person| person.owner)
        .map(|person| person.id);
    g0::enter(world);
    keeping::asked_on();
    let db = throwaway.db();
    for person in &script.people {
        run(
            db,
            "INSERT INTO users (id, username, is_owner) VALUES ($1, $2, $3)",
            vec![
                person.id.into(),
                person.name.clone().into(),
                person.owner.into(),
            ],
        )
        .await;
        run(
            db,
            "INSERT INTO agent_sessions (id, user_id, title, context, message_count, archived, \
             created_at, last_active_at) VALUES ($1, $2, 't', '{\"mode\":\"chat\"}'::jsonb, 0, false, $3, $3)",
            vec![format!("talk-{}", person.id).into(), person.id.into(), start.into()],
        )
        .await;
    }
    know(db, &script.known).await;
    let look = std::env::var("MYRIAD_SETTLE_GOLDEN_LOOK")
        .ok()
        .map(std::path::PathBuf::from);
    let mut wrong = Vec::new();
    for segment in &script.segments {
        let before = asked().len();
        play(db, segment).await;
        wrong.extend(all_answered(segment, before, look.as_deref()));
    }
    let end = g0::now().unwrap().fixed_offset();
    let calls = asked();
    let asked_how = g0::with(|world| world.asked_how.clone()).unwrap_or_default();
    let asked_on = keeping::asked_on();
    let got = manifest::of(db, start, end, &calls, &asked_how).await;
    g0::leave();
    drop(throwaway);
    let text = serde_json::to_string_pretty(&got).unwrap() + "\n";
    if let Some(look) = &look {
        std::fs::write(look.join("manifest.json"), &text).unwrap();
    }
    assert!(
        wrong.is_empty(),
        "the script and what was asked differ:\n{}",
        wrong.join("\n")
    );
    let memories = got["memories"].as_array().map_or(0, Vec::len);
    assert!(memories > 0, "the script kept nothing");
    eprintln!(
        "settle golden: {} entries ({memories} memories), {} bytes, {} model calls",
        manifest::entries(&got),
        text.len(),
        calls.len()
    );
    compare(&text);
    on_their_lanes(&asked_on, &asked_how);
}

/// Each ask on the lane it is part of (`keeping::Lane`), beside the manifest
/// and not in it: the way before had none.
fn on_their_lanes(asked_on: &[(&'static str, Option<Lane>)], asked_how: &[Value]) {
    let mut lanes: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (operation, lane) in asked_on {
        let lane = lane.map_or("none".to_string(), |lane| format!("{lane:?}"));
        lanes.entry(*operation).or_default().insert(lane);
    }
    let want: [(&str, &[&str]); 7] = [
        ("chat_already", &["Pass"]),
        // Over the stretch, and over the lines it left out.
        ("chat_settle", &["Again", "Pass"]),
        ("memory_node_place", &["Pass"]),
        ("memory_standing_build", &["Nodes"]),
        ("memory_standing_step", &["Nodes"]),
        // On none in a job of its own (`Payload::NotKept`).
        ("not_to_keep", &["Pass", "none"]),
        // On none for what waited until it was committed.
        ("take_back_check", &["Doubts", "Pass", "none"]),
    ];
    let want: BTreeMap<&str, BTreeSet<String>> = want
        .into_iter()
        .map(|(operation, lanes)| {
            (
                operation,
                lanes.iter().map(|lane| lane.to_string()).collect(),
            )
        })
        .collect();
    assert_eq!(lanes, want, "asked on other lanes");
    for operation in want.keys() {
        let through = asked_on.iter().filter(|(asked, _)| asked == operation);
        let all = asked_how
            .iter()
            .filter(|how| how["operation"] == *operation);
        assert_eq!(
            through.count(),
            all.count(),
            "{operation}: asked past the port"
        );
    }
}

/// The script's schema, dropped however the test ends: a failed assert
/// unwinds through it too.
struct Dropped(Option<g0::Throwaway>);

impl Dropped {
    fn db(&self) -> &DatabaseConnection {
        &self.0.as_ref().expect("kept until dropped").db
    }
}

impl Drop for Dropped {
    fn drop(&mut self) {
        if let Some(throwaway) = self.0.take() {
            throwaway.drop_schema();
        }
    }
}

/// Written, compared, or neither, as the environment says.
fn compare(text: &str) {
    let path = std::env::var("MYRIAD_SETTLE_GOLDEN").ok();
    if std::env::var("MYRIAD_SETTLE_GOLDEN_WRITE").as_deref() == Ok("1") {
        let path = path.expect("MYRIAD_SETTLE_GOLDEN names where to write the manifest");
        let path = std::path::Path::new(&path);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(path, text).unwrap();
        return;
    }
    let Some(path) = path else {
        return;
    };
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|failure| panic!("no manifest at {path}: {failure}"));
    if want == text {
        return;
    }
    let first = (text.lines().zip(want.lines()))
        .position(|(got, want)| got != want)
        .unwrap_or_else(|| text.lines().count().min(want.lines().count()));
    let around = |all: &str| {
        (all.lines().skip(first.saturating_sub(5)).take(20))
            .collect::<Vec<_>>()
            .join("\n")
    };
    panic!(
        "the manifest differs from {path} at line {}\n--- got\n{}\n--- want\n{}",
        first + 1,
        around(text),
        around(&want)
    );
}

#[path = "settle_golden_manifest_tests.rs"]
mod manifest;

#[path = "settle_golden_steps_tests.rs"]
mod steps;

/// What the manifest makes of times, on its own; ids stay as they are spelt.
#[test]
fn times_are_put_after_the_start_and_ids_kept() {
    let start = chrono::DateTime::parse_from_rfc3339("2026-10-05T09:00:00+08:00").unwrap();
    let times = manifest::Times::new(start, start + chrono::Duration::days(3));
    let memory = "mem_0123456789abcdef0123456789abcdef";
    let value = json!({
        "a": memory,
        "b": ["2026-10-05T01:00:01.5+00:00", "2026-12-01 10:00:00+00", 5, 1791162002],
        (memory): format!("{{\"on\":\"{memory}\"}}"),
        "d": "001791162002000-000003-site",
    });
    assert_eq!(
        times.normal(&value),
        json!({
            "a": memory,
            "b": ["+1.500000s", "wall", 5, "+2.000000s"],
            (memory): { "json": { "on": memory } },
            "d": "+2.000000s 000003-site",
        })
    );
}
