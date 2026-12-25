//! The manifest a played script leaves (`settle_golden_tests`): every row it
//! wrote, as one JSON that compares byte for byte. The world it is played in
//! pins the times and ids that reach the model (`channel_group::g0_pins`), so
//! what the model was asked is hashed as it was, nothing put in order first,
//! and ids are kept as they are spelt: how a row's id is worked out, and what
//! it begins with, are held to as well. In the rows, times are put as how long
//! after the script began (or `wall`, when the site's own clock or the
//! database's wrote them, as when a row was put in), and every set is sorted by
//! what it says.

use std::collections::BTreeMap;

use regex::Regex;
use sea_orm::DatabaseConnection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::rows;

type At = chrono::DateTime<chrono::FixedOffset>;

/// Of her tables (`agent_…`), those the manifest has on their own, or not
/// at all (the clock her log rows are stamped by: each row has its stamp).
const APART: &[&str] = &[
    "agent_memories",
    "agent_messages",
    "agent_sessions",
    "agent_log_clock",
];

/// What in a job the site's own clock gives: when it is due, when its last
/// line came by that clock, and how long its claim holds. Kept as whether
/// there is any (none is 0).
const JOB_WALL: &[&str] = &["ready", "last_arrival", "lease"];

/// Her node rows are counted in order as they are written, by audience and
/// where they were written (`dseq`): each count is checked to run 1..n with
/// no gap, then kept as it is in the row and in its envelope. A gap is put
/// in the manifest (`dseqGaps`).
fn dseq_checked(rows: &[Value]) -> Vec<Value> {
    let mut counts: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
    for row in rows {
        if let Some(dseq) = row["dseq"].as_i64() {
            let audience = row["audience"].as_str().unwrap_or("").to_string();
            let origin = row["origin"].as_str().unwrap_or("").to_string();
            counts.entry((audience, origin)).or_default().push(dseq);
        }
    }
    counts
        .into_iter()
        .filter_map(|((audience, origin), mut seen)| {
            seen.sort_unstable();
            let whole = seen.iter().copied().eq(1..=seen.len() as i64);
            (!whole).then(|| json!({ "audience": audience, "origin": origin, "dseq": seen }))
        })
        .collect()
}

static TIME: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}(?::?\d{2})?)")
        .unwrap()
});

/// A stamp of her log's clock (`agent_log_clock`): milliseconds, a counter
/// and where.
static HLC: std::sync::LazyLock<Regex> =
    std::sync::LazyLock::new(|| Regex::new(r"\b(\d{15})-(\d{6}-[a-z0-9_]+)\b").unwrap());

/// Times put after the start.
pub(super) struct Times {
    start: At,
    end: At,
}

impl Times {
    pub(super) fn new(start: At, end: At) -> Self {
        Self { start, end }
    }

    fn time(&self, at: At) -> String {
        let early = self.start - chrono::Duration::days(400);
        let late = self.end + chrono::Duration::days(1);
        if at < early || at > late {
            return "wall".into();
        }
        let micros = (at - self.start).num_microseconds().unwrap();
        let sign = if micros < 0 { "-" } else { "+" };
        let micros = micros.abs();
        format!("{sign}{}.{:06}s", micros / 1_000_000, micros % 1_000_000)
    }

    fn parse_time(text: &str) -> Option<At> {
        let mut text = text.replacen(' ', "T", 1);
        // `+00` as Postgres writes it.
        if text.len() > 3 && text.as_bytes()[text.len() - 3] == b'+' {
            text.push_str(":00");
        }
        chrono::DateTime::parse_from_rfc3339(&text).ok()
    }

    /// `text` with its times put after the start.
    fn text(&self, text: &str) -> String {
        let timed = TIME.replace_all(text, |found: &regex::Captures| {
            Self::parse_time(&found[0]).map_or_else(|| found[0].to_string(), |at| self.time(at))
        });
        HLC.replace_all(&timed, |found: &regex::Captures| {
            let at = chrono::DateTime::from_timestamp_millis(found[1].parse().unwrap()).unwrap();
            format!("{} {}", self.time(at.fixed_offset()), &found[2])
        })
        .into_owned()
    }

    fn number(&self, number: &serde_json::Number) -> Value {
        let Some(n) = number.as_i64() else {
            return Value::Number(number.clone());
        };
        let micros = match n {
            1_500_000_000..=2_500_000_000 => n * 1_000_000,
            1_500_000_000_000..=2_500_000_000_000 => n * 1_000,
            1_500_000_000_000_000..=2_500_000_000_000_000 => n,
            _ => return Value::Number(number.clone()),
        };
        let at = chrono::DateTime::from_timestamp_micros(micros).unwrap();
        Value::String(self.time(at.fixed_offset()))
    }

    /// `value` with its times put after the start; text that is JSON read as
    /// what it says.
    pub(super) fn normal(&self, value: &Value) -> Value {
        match value {
            Value::Object(map) => (map.iter())
                .map(|(key, inner)| (self.text(key), self.normal(inner)))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            Value::Array(items) => {
                Value::Array(items.iter().map(|item| self.normal(item)).collect())
            }
            Value::String(text) => {
                let trimmed = text.trim_start();
                if trimmed.starts_with('{') || trimmed.starts_with('[') {
                    if let Ok(inner) = serde_json::from_str::<Value>(text) {
                        return json!({ "json": self.normal(&inner) });
                    }
                }
                Value::String(self.text(text))
            }
            Value::Number(number) => self.number(number),
            other => other.clone(),
        }
    }
}

/// `rows`, their times put after the start, in order of what they say.
fn sorted(times: &Times, rows: Vec<Value>) -> Vec<Value> {
    let mut rows: Vec<Value> = rows.iter().map(|row| times.normal(row)).collect();
    rows.sort_by_cached_key(Value::to_string);
    rows
}

/// How many entries the manifest has, all its lists together.
pub(super) fn entries(manifest: &Value) -> usize {
    match manifest {
        Value::Object(map) => map.values().map(entries).sum(),
        Value::Array(items) => items.len(),
        _ => 0,
    }
}

/// How a call was asked beside its words, its schema kept as a hash of the
/// bytes sent.
fn how(asked: &Value) -> Value {
    let mut how = asked.clone();
    how["schema"] = hex::encode(Sha256::digest(asked["schema"].to_string().as_bytes())).into();
    how
}

/// The manifest of what the script left in `db`: `calls`, what the model
/// was asked in order, kept as hashes, each with how it was asked
/// (`asked_how`: the cache, the output limit, the schema, the voice).
pub(super) async fn of(
    db: &DatabaseConnection,
    start: At,
    end: At,
    calls: &[Value],
    asked_how: &[Value],
) -> Value {
    let times = Times::new(start, end);
    assert_eq!(
        calls.len(),
        asked_how.len(),
        "a call without how it was asked"
    );
    let prompts: Vec<Value> = calls
        .iter()
        .zip(asked_how)
        .map(|(call, asked)| {
            assert_eq!(call["operation"], asked["operation"]);
            let mut hash = Sha256::new();
            hash.update(call["system"].as_str().unwrap_or("").as_bytes());
            hash.update([0]);
            hash.update(call["input"].as_str().unwrap_or("").as_bytes());
            json!({
                "operation": call["operation"],
                "sha256": hex::encode(hash.finalize()),
                "how": how(asked),
            })
        })
        .collect();
    // What she keeps, in the order of when it was said.
    let memories = rows(
        db,
        "SELECT m.id, m.user_id, m.kind, m.content, m.evidence, m.speaker, m.source, m.venue, \
           m.audience, m.concepts, m.importance, m.happened, m.refs, m.written_by, m.origin, \
           m.invalid_at IS NULL AS active, m.invalid_reason, m.superseded_by, m.valid_from, \
           m.created_at, m.access_count, m.last_accessed_at IS NOT NULL AS accessed, \
           (SELECT array_agg(c.cues ORDER BY c.cues) FROM agent_memory_cues c WHERE c.memory_id = m.id) AS cues \
         FROM agent_memories m ORDER BY m.valid_from, m.content, m.user_id, m.id",
    )
    .await;
    let memories: Vec<Value> = memories.iter().map(|row| times.normal(row)).collect();
    let messages = rows(
        db,
        "SELECT id, session_id, role, metadata, created_at FROM agent_messages \
         WHERE metadata IS NOT NULL ORDER BY created_at, id",
    )
    .await;
    let messages: Vec<Value> = messages.iter().map(|row| times.normal(row)).collect();
    let jobs = rows(
        db,
        "SELECT namespace, record_id, payload, subject_id FROM runtime_registry \
         WHERE namespace IN ('merope_memory_jobs', 'merope_asked_jobs')",
    )
    .await;
    let jobs: Vec<Value> = jobs
        .into_iter()
        .map(|mut row| {
            if let Some(payload) = row["payload"].as_object_mut() {
                for wall in JOB_WALL {
                    let any = payload[*wall].as_i64().is_some_and(|at| at != 0);
                    payload.insert((*wall).to_string(), any.into());
                }
            }
            row
        })
        .collect();
    let jobs = sorted(&times, jobs);
    // What else was noted there: nodes built to nothing, talk not placed yet.
    let noted = rows(
        db,
        "SELECT namespace, record_id, payload, subject_id FROM runtime_registry \
         WHERE namespace NOT IN ('merope_memory_jobs', 'merope_asked_jobs')",
    )
    .await;
    let registry = sorted(&times, noted);
    let tables = rows(
        db,
        "SELECT table_name AS name FROM information_schema.tables \
         WHERE table_schema = current_schema() AND table_type = 'BASE TABLE' ORDER BY table_name",
    )
    .await;
    let mut other = BTreeMap::new();
    let mut gaps = Vec::new();
    for table in tables {
        let name = table["name"].as_str().unwrap().to_string();
        if !name.starts_with("agent_") || APART.contains(&name.as_str()) {
            continue;
        }
        let found = rows(db, &format!("SELECT * FROM \"{name}\"")).await;
        if name == "agent_node_rows" {
            gaps = dseq_checked(&found);
        }
        if !found.is_empty() {
            other.insert(name, sorted(&times, found));
        }
    }
    json!({
        "start": start.to_rfc3339(),
        "now": times.time(end),
        "memories": memories,
        "messagesNoted": messages,
        "jobs": jobs,
        "registry": registry,
        "tables": other,
        "dseqGaps": gaps,
        "prompts": prompts,
    })
}
