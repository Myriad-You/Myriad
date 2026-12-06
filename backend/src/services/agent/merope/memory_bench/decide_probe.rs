//! What a decisions model makes of memory: a line and the facts kept of
//! who said it, asked as typed questions (is there a lasting fact in it,
//! which kept fact it says no longer holds, whose it is). Each answer comes
//! with how sure it was; the probe adds how long it took, what it cost and
//! whether it agrees with what the case expects. Nothing is written or
//! recalled, and no chat model is asked: the site sends memory judgments
//! to a chat model, never to a decisions one
//! (`crate::config::DynamicConfig::resolve_lite_judge_ai_config`), and this
//! is what says whether a decisions model could take some of them.
//!
//! Asked as her acting asks its questions (`motion::decided`): the site's
//! judgment source, its key read from the site's configuration and never
//! said (a refusal is cut to its error fields, the key taken out). Opt-in,
//! and spends on that source:
//!
//! `MEROPE_DECIDE_PROBE=tests/merope/decide-probe-cases.json
//! MEROPE_DECIDE_PROBE_REPORT=/absolute/file.jsonl DATABASE_URL=… cargo test
//! -p myriad-backend --bin myriad-backend -- --ignored
//! what_a_decisions_model_makes_of_memory --nocapture`
//!
//! - `MEROPE_DECIDE_PROBE_MODEL`: another decisions model on the same
//!   source; unset, the site's judgment model, which must answer decisions.
//! - `MEROPE_DECIDE_PROBE_LIMIT_USD` (default 1): nothing more is started
//!   once the answers have cost this much, or once one answer's cost is not
//!   known (no cost and no list price); what is under way finishes.
//! - `MEROPE_DECIDE_PROBE_AT_ONCE` (default 4): cases asked at a time.
//!
//! One line per case is added to the report; a case already answered there
//! is not asked again. Beside it, `<report>.summary.json`: how often each
//! question agreed with the case, and how sure it was when it did and when
//! it did not, over every line answered.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use super::*;

/// One case: what the model is shown, what it is asked, and what each
/// question is expected to be answered with (never sent).
#[derive(Deserialize)]
struct Case {
    id: String,
    state: Value,
    questions: Value,
    #[serde(default)]
    expected: BTreeMap<String, Value>,
}

fn cases(text: &str) -> Vec<Case> {
    serde_json::from_str(text).expect("the cases: [{id, state, questions, expected}]")
}

/// Whether `answer` is what was `expected`: a choice its option, a yes or
/// no the side it leans to. None when there is nothing to hold it to.
fn agrees(answer: &Value, expected: &Value) -> Option<bool> {
    match expected {
        Value::String(option) => Some(answer["choice"].as_str() == Some(option.as_str())),
        Value::Bool(yes) => Some(
            answer["noul"]
                .as_f64()
                .is_some_and(|noul| (noul >= 0.5) == *yes),
        ),
        _ => None,
    }
}

/// How sure an answer was: its confidence, or for a yes or no how far it
/// leans from even.
fn sure(answer: &Value) -> Option<f64> {
    answer["confidence"]
        .as_f64()
        .or_else(|| answer["noul"].as_f64().map(|noul| noul.max(1.0 - noul)))
}

/// The ids a report already holds an answer for.
fn asked_before(report: &str) -> HashSet<String> {
    rows(&std::fs::read_to_string(report).unwrap_or_default())
        .into_iter()
        .filter(|row| row["answers"].is_object())
        .filter_map(|row| row["id"].as_str().map(str::to_owned))
        .collect()
}

fn rows(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Over every answered line: each question's agreement with its case, and
/// the mean sureness of the answers that agreed and that did not.
fn summary(rows: &[Value]) -> Value {
    #[derive(Default)]
    struct Tally {
        agreed: u64,
        total: u64,
        sure_right: Vec<f64>,
        sure_wrong: Vec<f64>,
    }
    let mut by_question: BTreeMap<String, Tally> = BTreeMap::new();
    for row in rows.iter().filter(|row| row["answers"].is_object()) {
        for (question, agreed) in row["agreed"].as_object().into_iter().flatten() {
            let Some(agreed) = agreed.as_bool() else {
                continue;
            };
            let tally = by_question.entry(question.clone()).or_default();
            tally.total += 1;
            tally.agreed += u64::from(agreed);
            if let Some(sure) = sure(&row["answers"][question]) {
                if agreed {
                    tally.sure_right.push(sure);
                } else {
                    tally.sure_wrong.push(sure);
                }
            }
        }
    }
    let mean = |all: &[f64]| (!all.is_empty()).then(|| all.iter().sum::<f64>() / all.len() as f64);
    let (agreed, total) = by_question.values().fold((0, 0), |(agreed, total), tally| {
        (agreed + tally.agreed, total + tally.total)
    });
    json!({
        "agreed": agreed,
        "total": total,
        "byQuestion": by_question.iter().map(|(question, tally)| (question.clone(), json!({
            "agreed": tally.agreed,
            "total": tally.total,
            "sureWhenAgreed": mean(&tally.sure_right),
            "sureWhenNot": mean(&tally.sure_wrong),
        }))).collect::<serde_json::Map<_, _>>(),
    })
}

/// The cases committed beside the bench read as the probe needs: unique
/// ids, every choice with two options or more (a decisions endpoint refuses
/// the whole call otherwise), and every expectation one its question can be
/// answered with.
#[test]
fn the_committed_cases_read_as_the_probe_needs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tests/merope/decide-probe-cases.json"
    );
    let cases = cases(&std::fs::read_to_string(path).unwrap());
    assert!(!cases.is_empty());
    let mut ids = HashSet::new();
    for case in &cases {
        assert!(ids.insert(case.id.clone()), "{} twice", case.id);
        assert!(case.state.is_object(), "{}", case.id);
        let questions = case.questions.as_object().expect("questions by name");
        for (name, question) in questions {
            let options = question["criteria"].as_object();
            match question["type"].as_str() {
                Some("choice") => assert!(options.is_some_and(|options| options.len() >= 2)),
                Some("noul") => assert!(options.is_some_and(|options| {
                    options.contains_key("true") && options.contains_key("false")
                })),
                kind => panic!("{} {name}: {kind:?}", case.id),
            }
            assert!(question["instructions"].is_string(), "{} {name}", case.id);
            let expected = case.expected.get(name).expect("an expectation");
            let held = match expected {
                Value::String(option) => {
                    question["type"] == "choice" && options.unwrap().contains_key(option)
                }
                Value::Bool(_) => question["type"] == "noul",
                _ => false,
            };
            assert!(held, "{} {name}: {expected}", case.id);
        }
        assert_eq!(case.expected.len(), questions.len(), "{}", case.id);
    }
}

/// A case answered before is not asked again (one that failed is), and
/// the summary holds each answer to its case.
#[test]
fn a_case_answered_before_is_not_asked_again() {
    let path = std::env::temp_dir().join(format!("decide-probe-{}.jsonl", std::process::id()));
    let answered = json!({"id": "a", "answers": {
            "lasting": {"noul": 0.9},
            "against": {"choice": "f1", "confidence": 0.6},
        },
        "agreed": {"lasting": true, "against": false}});
    let failed = json!({"id": "b", "error": "decisions call failed: 402"});
    std::fs::write(&path, format!("{answered}\n{failed}\n")).unwrap();
    let before = asked_before(path.to_str().unwrap());
    std::fs::remove_file(&path).ok();
    assert_eq!(before, HashSet::from(["a".to_string()]));
    let summed = summary(&[answered, failed]);
    assert_eq!(summed["agreed"], 1);
    assert_eq!(summed["total"], 2);
    assert_eq!(summed["byQuestion"]["lasting"]["sureWhenAgreed"], 0.9);
    assert_eq!(summed["byQuestion"]["against"]["sureWhenNot"], 0.6);
    assert_eq!(
        summed["byQuestion"]["against"]["sureWhenAgreed"],
        Value::Null
    );
}

#[test]
fn an_answer_agrees_only_with_what_was_expected() {
    let choice = json!({"choice": "f1", "confidence": 0.7});
    assert_eq!(agrees(&choice, &json!("f1")), Some(true));
    assert_eq!(agrees(&choice, &json!("none")), Some(false));
    assert_eq!(agrees(&json!({"noul": 0.2}), &json!(false)), Some(true));
    assert_eq!(agrees(&json!({"noul": 0.2}), &json!(true)), Some(false));
    // Unanswered is not agreed; nothing expected, nothing held to.
    assert_eq!(agrees(&Value::Null, &json!(true)), Some(false));
    assert_eq!(agrees(&choice, &json!(2)), None);
    assert_eq!(sure(&json!({"noul": 0.2})), Some(0.8));
}

#[tokio::test]
#[ignore = "spends on the site's judgment source; see the module docs"]
async fn what_a_decisions_model_makes_of_memory() {
    let Ok(path) = std::env::var("MEROPE_DECIDE_PROBE") else {
        return;
    };
    let report = std::env::var("MEROPE_DECIDE_PROBE_REPORT").expect("a report path");
    let number = |name: &str, default: f64| -> f64 {
        std::env::var(name)
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .filter(|value: &f64| *value > 0.0)
            .unwrap_or(default)
    };
    let limit = number("MEROPE_DECIDE_PROBE_LIMIT_USD", 1.0);
    let at_once = number("MEROPE_DECIDE_PROBE_AT_ONCE", 4.0) as usize;
    let cases = cases(&std::fs::read_to_string(&path).expect("the cases"));
    let config_db = super::super::super::semantic_eval::load_configured_lite().await;
    config_db.close().await.ok();
    crate::services::ai::learn_judge_model_kind().await;
    let mut source = crate::GLOBAL_DYNAMIC_CONFIG
        .read()
        .await
        .resolve_judge_model_source()
        .expect("a judgment model on a source");
    let asked_for = std::env::var("MEROPE_DECIDE_PROBE_MODEL")
        .ok()
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    println!(
        "site judgment model: {} (answers decisions: {})",
        source.model,
        crate::config::is_decisions_model(&source.model)
    );
    match asked_for {
        Some(model) => source.model = model,
        None => assert!(
            crate::config::is_decisions_model(&source.model),
            "the site's judgment model does not answer decisions: name one on its source in \
             MEROPE_DECIDE_PROBE_MODEL"
        ),
    }
    let key = source.api_key.clone().unwrap_or_default();
    let before = asked_before(&report);
    let todo: Vec<&Case> = cases
        .iter()
        .filter(|case| !before.contains(&case.id))
        .collect();
    println!(
        "asking {}: {} cases, {} answered before, at most ${limit}",
        source.model,
        todo.len(),
        cases.len() - todo.len()
    );
    // Dollars spent, and why nothing more is started.
    let spent = Arc::new(Mutex::new((0.0f64, None::<String>)));
    let out = Arc::new(Mutex::new(
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&report)
            .expect("the report"),
    ));
    futures::stream::iter(todo)
        .for_each_concurrent(at_once, |case| {
            let (source, key, spent, out) = (&source, &key, spent.clone(), out.clone());
            async move {
                if spent.lock().unwrap().1.is_some() {
                    return;
                }
                let started = std::time::Instant::now();
                let decided = super::super::motion::decided(
                    source,
                    case.state.clone(),
                    case.questions.clone(),
                    Duration::from_secs(30),
                )
                .await;
                let mut row = json!({"id": case.id,
                    "ms": started.elapsed().as_millis() as u64});
                match decided {
                    Ok(decided) => {
                        let cost = crate::services::ai_pricing::answered(
                            &decided.said,
                            Some(&source.model),
                        )
                        .cost_usd;
                        let mut spent = spent.lock().unwrap();
                        spent.0 += cost.unwrap_or(0.0);
                        if cost.is_none() {
                            spent.1 = Some("an answer's cost is not known".to_string());
                        } else if spent.0 >= limit {
                            spent.1 = Some(format!("${:.4} spent", spent.0));
                        }
                        let agreed: serde_json::Map<String, Value> = (case.expected.iter())
                            .filter_map(|(name, expected)| {
                                let agrees = agrees(&decided.answers[name], expected)?;
                                Some((name.clone(), json!(agrees)))
                            })
                            .collect();
                        row["answers"] = decided.answers;
                        row["agreed"] = json!(agreed);
                        row["costUsd"] = json!(cost);
                        row["usage"] = decided.said["usage"].clone();
                        row["model"] = decided.said["model"].clone();
                    }
                    Err(error) => {
                        let mut said = format!("{error:#}");
                        if !key.trim().is_empty() {
                            said = said.replace(key.trim(), "[key]");
                        }
                        row["error"] = json!(said);
                    }
                }
                use std::io::Write;
                writeln!(out.lock().unwrap(), "{row}").expect("the report");
            }
        })
        .await;
    let (spent, stopped) = spent.lock().unwrap().clone();
    if let Some(why) = stopped {
        println!("stopped starting: {why}");
    }
    let summed = summary(&rows(&std::fs::read_to_string(&report).unwrap()));
    println!("spent ${spent:.4} of ${limit}; {summed}");
    std::fs::write(
        format!("{report}.summary.json"),
        serde_json::to_string_pretty(&summed).unwrap(),
    )
    .expect("the summary");
}
