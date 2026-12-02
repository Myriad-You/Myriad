//! What one model answer cost, in dollars, from what the answer itself
//! says: the source's own figure when it gives one (OpenRouter's
//! `usage.cost`), else the token counts it reported (`usage`) at the list
//! prices below. An answer that reports no usage has no cost here: the
//! ledger then falls back to its length/4 estimate and says so.
//!
//! Usage in the two shapes the site's sources answer in:
//! - Anthropic (and OpenAI Responses): `usage.input_tokens`,
//!   `usage.output_tokens`, with `cache_creation_input_tokens` and
//!   `cache_read_input_tokens` beside them when a prompt was cached, and in
//!   `cache_creation` how long what was written is kept;
//! - OpenAI-compatible chat: `usage.prompt_tokens`,
//!   `usage.completion_tokens`.

use serde_json::Value;

/// Dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub input: f64,
    pub output: f64,
    /// What a token read from the cache costs against `input`.
    pub cache_read: f64,
    /// Past this many prompt tokens (input, cache writes and reads
    /// together), the whole call is billed at `long`.
    pub long_after: Option<u64>,
    pub long: Option<(f64, f64)>,
}

/// Anthropic's list prices, as kept on 2026-10-06 (checked against the
/// published table by the coordinating session, 2026-11-11; what a cache
/// read costs, on 2026-11-24). A model not
/// here has no price: a capped run refuses to start on it, and the ledger
/// keeps its cost empty unless its provider reported one (`answered`).
pub const PRICES: &[(&str, Price)] = &[
    (
        "claude-haiku-5-5",
        Price {
            input: 0.10,
            output: 0.50,
            cache_read: 0.1,
            long_after: Some(100_000),
            long: Some((0.50, 2.50)),
        },
    ),
    (
        "claude-sonnet-5-5",
        Price {
            input: 2.0,
            output: 10.0,
            cache_read: 0.05,
            long_after: None,
            long: None,
        },
    ),
    (
        "claude-opus-5-5",
        Price {
            input: 4.0,
            output: 20.0,
            cache_read: 0.05,
            long_after: None,
            long: None,
        },
    ),
];

/// What a cache write costs against the input price, kept five minutes and
/// kept an hour: the same for every model (Anthropic's prompt caching page,
/// 2026-11-24; what a read costs is each model's own).
const CACHE_WRITE: f64 = 1.25;
const CACHE_WRITE_HOUR: f64 = 2.0;

/// The token counts an answer reported.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    /// Of `cache_write`, what is kept for an hour.
    pub cache_write_hour: u64,
    pub cache_read: u64,
}

impl Usage {
    /// Every prompt token, cached or not.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }

    pub fn add(&mut self, other: Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_write += other.cache_write;
        self.cache_write_hour += other.cache_write_hour;
        self.cache_read += other.cache_read;
    }

    /// The larger: a stream says its counts more than once, each time as
    /// they stand so far. The prompt's are one count in parts, taken
    /// together (the same prompt said once whole and once in parts is not
    /// both): the larger prompt's, and of the same prompt, the one saying
    /// more of it was cached.
    pub fn widen(&mut self, other: Usage) {
        let prompt = |usage: &Usage| (usage.prompt(), usage.cache_write + usage.cache_read);
        if prompt(&other) > prompt(self) {
            self.input = other.input;
            self.cache_write = other.cache_write;
            self.cache_read = other.cache_read;
        }
        // An event that says the totals again may leave out how long what
        // was written is kept.
        self.cache_write_hour = self.cache_write_hour.max(other.cache_write_hour);
        self.output = self.output.max(other.output);
    }
}

/// The usage an answer (or one event of a stream) reports, if any.
pub fn usage_of(answer: &Value) -> Option<Usage> {
    let usage = answer.get("usage")?;
    let count = |name: &str| usage.get(name).and_then(Value::as_u64);
    if let Some(input) = count("input_tokens") {
        return Some(Usage {
            input,
            output: count("output_tokens").unwrap_or(0),
            cache_write: count("cache_creation_input_tokens").unwrap_or(0),
            cache_write_hour: usage
                .get("cache_creation")
                .and_then(|kept| kept.get("ephemeral_1h_input_tokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_read: count("cache_read_input_tokens").unwrap_or(0),
        });
    }
    if let Some(output) = count("output_tokens") {
        // A stream's later event: only how far the output has got.
        return Some(Usage {
            output,
            ..Usage::default()
        });
    }
    // OpenAI-shaped (OpenRouter): what was read from a cache or written to
    // one is inside `prompt_tokens`, told apart in `prompt_tokens_details`.
    let prompt = count("prompt_tokens")?;
    let details = |name: &str| {
        usage
            .get("prompt_tokens_details")
            .and_then(|details| details.get(name))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let cache_read = details("cached_tokens").min(prompt);
    let cache_write = details("cache_write_tokens").min(prompt - cache_read);
    Some(Usage {
        input: prompt - cache_read - cache_write,
        output: count("completion_tokens").unwrap_or(0),
        cache_write,
        // OpenRouter tells the cost itself.
        cache_write_hour: 0,
        cache_read,
    })
}

/// The price of `model`: its own name, or its name with a date after it
/// (`claude-haiku-5-5-20260901`).
pub fn price_of(model: &str) -> Option<Price> {
    let model = model.trim();
    PRICES.iter().find_map(|(name, price)| {
        (model == *name
            || model
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('-')))
        .then_some(*price)
    })
}

/// What `usage` of `model` costs at the list price, in dollars.
pub fn cost_usd(model: &str, usage: &Usage) -> Option<f64> {
    let price = price_of(model)?;
    let (input, output) = match (price.long_after, price.long) {
        (Some(after), Some(long)) if usage.prompt() > after => long,
        _ => (price.input, price.output),
    };
    let hour = usage.cache_write_hour.min(usage.cache_write);
    let prompt = usage.input as f64
        + (usage.cache_write - hour) as f64 * CACHE_WRITE
        + hour as f64 * CACHE_WRITE_HOUR
        + usage.cache_read as f64 * price.cache_read;
    Some((prompt * input + usage.output as f64 * output) / 1_000_000.0)
}

/// What one answer says about its cost.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answered {
    pub usage: Option<Usage>,
    /// Dollars: the source's figure within bounds, else priced from `usage`.
    pub cost_usd: Option<f64>,
    /// The model it names, or the one asked for.
    pub model: String,
}

/// The most one call is taken to have cost, in dollars: a provider's figure
/// past it is kept as this much (`reported_cost`).
pub const MAX_CALL_COST_USD: f64 = 50.0;

/// How often a model's out-of-range costs are each written to the log at
/// most; the next line says how many went unwritten meanwhile.
const OUT_OF_RANGE_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

/// A cost a provider reported for one call of `model`, as the ledger keeps
/// it: one below zero as zero, one past `MAX_CALL_COST_USD` as that much.
/// Each one out of range is written to the log with the call it was for
/// (its task, its paid call's id when it has one) and the figure reported,
/// at most one line per model and kind every `OUT_OF_RANGE_EVERY`, and
/// `OUT_OF_RANGE_LINES` over all models.
fn reported_cost(cost: f64, model: &str) -> f64 {
    let (kept, what) = if cost < 0.0 {
        (0.0, "below zero")
    } else if cost > MAX_CALL_COST_USD {
        (MAX_CALL_COST_USD, "past the most one call is taken to cost")
    } else {
        return cost;
    };
    if let Some((unwritten, held_back)) = out_of_range_due(model, what) {
        let call = crate::services::ai_cost_ledger::current_ai_attribution();
        tracing::warn!(
            cost,
            kept,
            model,
            task = call.as_ref().map(|call| call.task_id.as_str()),
            call = call.as_ref().and_then(|call| call.call_id.as_deref()),
            unwritten,
            held_back,
            "a provider reported a call's cost {what}; kept within bounds"
        );
    }
    kept
}

/// Out-of-range cost lines written at most every `OUT_OF_RANGE_EVERY`, over
/// every model: answers naming a new model each time are still bounded.
const OUT_OF_RANGE_LINES: u32 = 20;

/// What has been written to the log of out-of-range costs.
#[derive(Default)]
struct OutOfRange {
    /// By model and kind: when one was last written, and how many since not.
    by_model: std::collections::HashMap<(String, &'static str), (std::time::Instant, u64)>,
    /// Over every model: when the current window began, and lines written in it.
    window: Option<(std::time::Instant, u32)>,
    /// Lines held back by `OUT_OF_RANGE_LINES` since the last written.
    held_back: u64,
}

/// Whether an out-of-range cost of `model` of the kind `what` is written to
/// the log now: with how many of its model and kind went unwritten since its
/// last line, and how many of any were held back by `OUT_OF_RANGE_LINES`.
fn out_of_range_due(model: &str, what: &'static str) -> Option<(u64, u64)> {
    static WRITTEN: std::sync::Mutex<Option<OutOfRange>> = std::sync::Mutex::new(None);
    WRITTEN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_with(OutOfRange::default)
        .due(model, what)
}

impl OutOfRange {
    /// `out_of_range_due`, of what this has written.
    fn due(&mut self, model: &str, what: &'static str) -> Option<(u64, u64)> {
        use std::time::Instant;
        let written = self;
        // A bounded list: past it, every model starts afresh.
        if written.by_model.len() >= 256 {
            written.by_model.clear();
        }
        let key = (model.to_owned(), what);
        let (unwritten, due) = match written.by_model.get(&key) {
            Some((at, unwritten)) => (*unwritten, at.elapsed() >= OUT_OF_RANGE_EVERY),
            None => (0, true),
        };
        let window = match written.window {
            Some((began, lines)) if began.elapsed() < OUT_OF_RANGE_EVERY => (began, lines),
            _ => (Instant::now(), 0),
        };
        let full = window.1 >= OUT_OF_RANGE_LINES;
        if !due || full {
            if due {
                written.held_back += 1;
            }
            written
                .by_model
                .entry(key)
                .and_modify(|(_, unwritten)| *unwritten += 1)
                .or_insert((Instant::now(), 1));
            written.window = Some(window);
            return None;
        }
        written.window = Some((window.0, window.1 + 1));
        written.by_model.insert(key, (Instant::now(), 0));
        Some((unwritten, std::mem::take(&mut written.held_back)))
    }
}

/// An answer's usage and cost: the cost its provider reported
/// (`reported_cost`), else, when it reported usage, its model's list price
/// (`PRICES`) for that usage; none when neither is known. `asked` is the
/// model the call named, for an answer that does not say which model answered.
pub fn answered(answer: &Value, asked: Option<&str>) -> Answered {
    let model = answer
        .get("model")
        .and_then(Value::as_str)
        .or(asked)
        .unwrap_or_default()
        .to_string();
    let usage = usage_of(answer);
    let said = answer
        .get("usage")
        .and_then(|usage| usage.get("cost"))
        .and_then(Value::as_f64)
        .map(|cost| reported_cost(cost, &model));
    let cost_usd = said.or_else(|| usage.as_ref().and_then(|usage| cost_usd(&model, usage)));
    Answered {
        usage,
        cost_usd,
        model,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_anthropic_answer_is_priced_from_its_own_usage() {
        let answer = json!({
            "model": "claude-haiku-5-5",
            "usage": {"input_tokens": 2000, "output_tokens": 100,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0},
        });
        let got = answered(&answer, None);
        assert_eq!(
            got.usage,
            Some(Usage {
                input: 2000,
                output: 100,
                ..Usage::default()
            })
        );
        // 2000 × $0.10 + 100 × $0.50, per million.
        let cost = got.cost_usd.unwrap();
        assert!((cost - 0.00025).abs() < 1e-12, "{cost}");
    }

    #[test]
    fn a_long_prompt_and_a_cache_are_priced_as_billed() {
        let long = Usage {
            input: 100_001,
            output: 1000,
            ..Usage::default()
        };
        let cost = cost_usd("claude-haiku-5-5-20260901", &long).unwrap();
        assert!((cost - (100_001.0 * 0.5 + 1000.0 * 2.5) / 1e6).abs() < 1e-12);
        let cached = Usage {
            input: 100,
            output: 0,
            cache_write: 1000,
            cache_read: 10_000,
            ..Usage::default()
        };
        // A read costs a twentieth on Sonnet and Opus, a tenth on Haiku.
        let cost = cost_usd("claude-opus-5-5", &cached).unwrap();
        assert!((cost - (100.0 + 1250.0 + 500.0) * 4.0 / 1e6).abs() < 1e-12);
        let cost = cost_usd("claude-sonnet-5-5", &cached).unwrap();
        assert!((cost - (100.0 + 1250.0 + 500.0) * 2.0 / 1e6).abs() < 1e-12);
        let cost = cost_usd("claude-haiku-5-5", &cached).unwrap();
        assert!((cost - (100.0 + 1250.0 + 1000.0) * 0.1 / 1e6).abs() < 1e-12);
    }

    /// What is written to be kept an hour costs twice the input price, and
    /// is told apart from what is kept five minutes.
    #[test]
    fn what_is_kept_an_hour_is_priced_as_written_for_one() {
        let answer = json!({
            "model": "claude-sonnet-5-5",
            "usage": {"input_tokens": 100, "output_tokens": 0,
                "cache_creation_input_tokens": 3000, "cache_read_input_tokens": 0,
                "cache_creation": {"ephemeral_5m_input_tokens": 1000,
                    "ephemeral_1h_input_tokens": 2000}},
        });
        let got = answered(&answer, None);
        let cost = got.cost_usd.unwrap();
        assert!(
            (cost - (100.0 + 1250.0 + 4000.0) * 2.0 / 1e6).abs() < 1e-12,
            "{cost}"
        );
        assert_eq!(got.usage.unwrap().prompt(), 3100);
        // A stream that says the totals again, or larger ones, without how
        // long they are kept.
        let mut usage = Usage::default();
        usage.widen(got.usage.unwrap());
        for more in [0, 50] {
            let again = Usage {
                input: 100 + more,
                cache_write: 3000,
                ..Usage::default()
            };
            usage.widen(again);
            assert_eq!(usage.cache_write_hour, 2000, "{more}");
        }
        // Answers added up.
        usage.add(got.usage.unwrap());
        assert_eq!(usage.cache_write_hour, 4000);
        // Never more than was written.
        let odd = Usage {
            cache_write: 1000,
            cache_write_hour: 5000,
            ..Usage::default()
        };
        let cost = cost_usd("claude-sonnet-5-5", &odd).unwrap();
        assert!((cost - 2000.0 * 2.0 / 1e6).abs() < 1e-12);
    }

    #[test]
    fn openrouter_tells_what_its_prompt_read_from_and_wrote_to_a_cache() {
        let answer = json!({"usage": {"prompt_tokens": 3000, "completion_tokens": 500,
            "prompt_tokens_details": {"cached_tokens": 2200, "cache_write_tokens": 0}}});
        assert_eq!(
            usage_of(&answer),
            Some(Usage {
                input: 800,
                output: 500,
                cache_write: 0,
                cache_read: 2200,
                ..Usage::default()
            })
        );
        let first = json!({"usage": {"prompt_tokens": 3000, "completion_tokens": 5,
            "prompt_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 2200}}});
        let first = usage_of(&first).unwrap();
        assert_eq!(
            (first.input, first.cache_write, first.prompt()),
            (800, 2200, 3000)
        );
    }

    /// A stream that says its prompt whole first and in parts at its end (or
    /// the other way round) has one prompt, and every event's output.
    #[test]
    fn a_prompt_said_twice_in_a_stream_is_one_prompt() {
        let whole = Usage {
            input: 3000,
            output: 1,
            ..Usage::default()
        };
        let parts = Usage {
            input: 800,
            output: 500,
            cache_write: 0,
            cache_read: 2200,
            ..Usage::default()
        };
        for (first, then) in [(whole, parts), (parts, whole)] {
            let mut usage = Usage::default();
            usage.widen(first);
            usage.widen(then);
            assert_eq!(usage, parts);
            assert_eq!(usage.prompt(), 3000);
        }
        // An event saying only how far the output has got.
        let mut usage = parts;
        usage.widen(Usage {
            output: 900,
            ..Usage::default()
        });
        assert_eq!((usage.prompt(), usage.output), (3000, 900));
    }

    /// What `tracing` writes while it is in place, as text.
    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn each_out_of_range_cost_is_logged_with_its_call_at_most_once_a_minute_a_model() {
        let log = Captured::default();
        let writer = log.clone();
        let _logging = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(move || writer.clone())
                .with_ansi(false)
                .finish(),
        );
        // A model of this test's own: no other test's lines count against it.
        let model = format!("misreporting-{}", uuid::Uuid::new_v4().simple());
        let answer =
            |cost: f64| json!({"model": model, "usage": {"input_tokens": 1, "cost": cost}});
        let attribution = crate::services::ai_cost_ledger::AiLedgerAttribution {
            call_id: Some("call_misreported".into()),
            ..crate::services::ai_cost_ledger::AiLedgerAttribution::site(7, "test", "out-of-range")
        };
        let kept =
            crate::services::ai_cost_ledger::with_ai_ledger_attribution(attribution, async {
                [
                    answered(&answer(-3.0), None),
                    answered(&answer(-4.0), None),
                    answered(&answer(1.0e9), None),
                ]
            })
            .await;
        assert_eq!(
            kept.map(|got| got.cost_usd),
            [Some(0.0), Some(0.0), Some(MAX_CALL_COST_USD)]
        );
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let below: Vec<_> = text
            .lines()
            .filter(|line| line.contains("below zero"))
            .collect();
        assert_eq!(
            below.len(),
            1,
            "the second within the minute is counted, not written: {text}"
        );
        assert!(
            below[0].contains("call_misreported") && below[0].contains("out-of-range"),
            "{text}"
        );
        assert!(
            below[0].contains(&model) && below[0].contains("cost=-3"),
            "{text}"
        );
        assert_eq!(
            text.lines()
                .filter(|line| line.contains("past the most"))
                .count(),
            1,
            "another kind has its own: {text}"
        );
    }

    #[test]
    fn answers_naming_a_new_model_each_time_are_still_held_to_a_ceiling() {
        let mut written = OutOfRange::default();
        let lines: Vec<_> = (0..OUT_OF_RANGE_LINES + 10)
            .map(|n| written.due(&format!("model-{n}"), "below zero"))
            .collect();
        assert!(
            lines[..OUT_OF_RANGE_LINES as usize]
                .iter()
                .all(Option::is_some)
        );
        assert!(
            lines[OUT_OF_RANGE_LINES as usize..]
                .iter()
                .all(Option::is_none)
        );
        assert_eq!(written.held_back, 10, "said on the next line written");
        // Past the limit of models remembered, the ceiling still holds.
        let more = (0..300)
            .filter_map(|n| written.due(&format!("other-{n}"), "below zero"))
            .count();
        assert_eq!(more, 0);
    }

    #[test]
    fn the_sources_own_figure_wins_and_an_unknown_model_has_no_price() {
        let routed = json!({"model": "anthropic/claude-haiku-5.5",
            "usage": {"prompt_tokens": 10, "completion_tokens": 2, "cost": 0.0003}});
        assert_eq!(answered(&routed, None).cost_usd, Some(0.0003));
        let unknown = json!({"usage": {"prompt_tokens": 10, "completion_tokens": 2}});
        let got = answered(&unknown, Some("someone/else"));
        assert_eq!(got.model, "someone/else");
        assert!(got.usage.is_some() && got.cost_usd.is_none());
        assert_eq!(price_of("claude-haiku-5-50"), None);
        assert_eq!(answered(&json!({"choices": []}), None).usage, None);
    }
}
