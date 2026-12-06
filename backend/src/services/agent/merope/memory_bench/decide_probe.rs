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
//!   known (no `usage.cost` in the response and no list price in `ai_pricing`);
//!   what is under way (`AT_ONCE`) finishes. Note: if the decisions model has
//!   no list price in `ai_pricing` and the endpoint omits `usage.cost`, the
//!   probe stops after at most the first batch.
//! - `MEROPE_DECIDE_PROBE_AT_ONCE` (default 4): positive integer cases asked at
//!   a time.
//!
//! One line per case is added to the report, tagged with `probeModel` and
//! `caseHash`; resuming refuses to mix different `probeModel`s in the same
//! report, and re-asks any case whose `caseHash` changed. Beside it,
//! `<report>.summary.json`: how often each question agreed with the case, and
//! how sure it was when it did and when it did not, over the latest answered
//! row per current case.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::*;

/// One case: what the model is shown, what it is asked, and what each
/// question is expected to be answered with (never sent).
#[derive(Deserialize, serde::Serialize)]
struct Case {
    id: String,
    state: Value,
    questions: Value,
    #[serde(default)]
    expected: BTreeMap<String, Value>,
}

fn case_hash(case: &Case) -> String {
    let bytes = serde_json::to_vec(case).expect("case serializes");
    let digest = Sha256::digest(&bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn cases(text: &str) -> Vec<Case> {
    serde_json::from_str(text).expect("the cases: [{id, state, questions, expected}]")
}

/// Whether `answer` is what was `expected`: a choice its option, a yes or
/// no the side it leans to (exact 0.5 is undecided and agrees with neither).
/// None when there is nothing to hold it to.
fn agrees(answer: &Value, expected: &Value) -> Option<bool> {
    match expected {
        Value::String(option) => Some(answer["choice"].as_str() == Some(option.as_str())),
        Value::Bool(yes) => Some(
            answer["noul"]
                .as_f64()
                .is_some_and(|noul| if *yes { noul > 0.5 } else { noul < 0.5 }),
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

/// The ids a report already holds a matching answer for (`probeModel == model`
/// and `caseHash == current case_hash`). Refuses if the report already holds
/// answered rows from a different (or missing) `probeModel`.
fn asked_before(report: &str, model: &str, cases: &[Case]) -> HashSet<String> {
    let expected_hashes: HashMap<&str, String> = cases
        .iter()
        .map(|case| (case.id.as_str(), case_hash(case)))
        .collect();
    let mut before = HashSet::new();
    for row in rows(&std::fs::read_to_string(report).unwrap_or_default()) {
        if !row["answers"].is_object() {
            continue;
        }
        let row_model = row["probeModel"].as_str();
        assert!(
            row_model == Some(model),
            "report {report} holds an answer written under model {row_model:?}, and this run \
             asks {model:?}: write a separate report or run with the same model"
        );
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        if let Some(expected) = expected_hashes.get(id)
            && row["caseHash"].as_str() == Some(expected.as_str())
        {
            before.insert(id.to_string());
        }
    }
    before
}

fn rows(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Over the latest matching answered line per case id: each question's
/// agreement with its case, and the mean sureness of the answers that agreed
/// and that did not.
fn summary_for(rows: &[Value], model: Option<&str>, cases: Option<&[Case]>) -> Value {
    #[derive(Default)]
    struct Tally {
        agreed: u64,
        total: u64,
        sure_right: Vec<f64>,
        sure_wrong: Vec<f64>,
    }
    let expected_hashes: Option<HashMap<&str, String>> = cases.map(|list| {
        list.iter()
            .map(|case| (case.id.as_str(), case_hash(case)))
            .collect()
    });
    // Keep only the latest matching answered row per id (or sequentially if id absent).
    let mut latest_by_id: BTreeMap<String, &Value> = BTreeMap::new();
    for (idx, row) in rows.iter().enumerate() {
        if !row["answers"].is_object() {
            continue;
        }
        if let Some(expected_model) = model
            && row["probeModel"].as_str() != Some(expected_model)
        {
            continue;
        }
        let id = row["id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("__anon_{idx}"));
        if let Some(hashes) = &expected_hashes {
            let Some(expected) = hashes.get(id.as_str()) else {
                continue;
            };
            if row["caseHash"].as_str() != Some(expected.as_str()) {
                continue;
            }
        }
        latest_by_id.insert(id, row);
    }
    let mut by_question: BTreeMap<String, Tally> = BTreeMap::new();
    for row in latest_by_id.into_values() {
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

fn parse_limit(raw: Option<&str>, default: f64) -> f64 {
    raw.and_then(|value| value.trim().parse().ok())
        .filter(|value: &f64| value.is_finite() && *value > 0.0)
        .unwrap_or(default)
}

fn parse_at_once(raw: Option<&str>, default: usize) -> usize {
    raw.and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&value| value > 0)
        .unwrap_or(default)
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

/// A case answered before is not asked again (one that failed, or whose
/// case contents changed, is), resuming under another model refuses, and
/// the summary holds only the latest answer per case.
#[test]
fn a_case_answered_before_is_not_asked_again() {
    let case_a = Case {
        id: "a".to_string(),
        state: json!({"line": "x"}),
        questions: json!({}),
        expected: BTreeMap::new(),
    };
    let case_c = Case {
        id: "c".to_string(),
        state: json!({"line": "edited"}),
        questions: json!({}),
        expected: BTreeMap::new(),
    };
    let stale_hash_c = case_hash(&Case {
        id: "c".to_string(),
        state: json!({"line": "old"}),
        questions: json!({}),
        expected: BTreeMap::new(),
    });
    let cases_list = [case_a, case_c];
    let path = std::env::temp_dir().join(format!("decide-probe-{}.jsonl", std::process::id()));
    let answered_old = json!({
        "id": "a",
        "probeModel": "m1",
        "caseHash": case_hash(&cases_list[0]),
        "answers": {
            "lasting": {"noul": 0.1},
            "against": {"choice": "none", "confidence": 0.9},
        },
        "agreed": {"lasting": false, "against": true},
    });
    let answered = json!({
        "id": "a",
        "probeModel": "m1",
        "caseHash": case_hash(&cases_list[0]),
        "answers": {
            "lasting": {"noul": 0.9},
            "against": {"choice": "f1", "confidence": 0.6},
        },
        "agreed": {"lasting": true, "against": false},
    });
    let edited_old = json!({
        "id": "c",
        "probeModel": "m1",
        "caseHash": stale_hash_c,
        "answers": {"lasting": {"noul": 0.1}},
        "agreed": {"lasting": false},
    });
    let failed = json!({"id": "b", "probeModel": "m1", "error": "decisions call failed: 402"});
    std::fs::write(
        &path,
        format!("{answered_old}\n{answered}\n{edited_old}\n{failed}\n"),
    )
    .unwrap();

    let before = asked_before(path.to_str().unwrap(), "m1", &cases_list);
    assert_eq!(before, HashSet::from(["a".to_string()]));

    let wrong_model = std::panic::catch_unwind(|| {
        asked_before(path.to_str().unwrap(), "m2", &cases_list);
    });
    std::fs::remove_file(&path).ok();
    assert!(wrong_model.is_err());

    let summed = summary_for(
        &[answered_old, answered, edited_old, failed],
        Some("m1"),
        Some(&cases_list),
    );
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
    // Exact 0.5 is undecided and agrees with neither side.
    assert_eq!(agrees(&json!({"noul": 0.5}), &json!(true)), Some(false));
    assert_eq!(agrees(&json!({"noul": 0.5}), &json!(false)), Some(false));
    // Unanswered is not agreed; nothing expected, nothing held to.
    assert_eq!(agrees(&Value::Null, &json!(true)), Some(false));
    assert_eq!(agrees(&choice, &json!(2)), None);
    assert_eq!(sure(&json!({"noul": 0.2})), Some(0.8));
}

#[test]
fn probe_env_parsers_reject_fractional_or_zero_concurrency() {
    assert_eq!(parse_at_once(Some("0.5"), 4), 4);
    assert_eq!(parse_at_once(Some("0"), 4), 4);
    assert_eq!(parse_at_once(Some("-2"), 4), 4);
    assert_eq!(parse_at_once(Some(" 3 "), 4), 3);
    assert_eq!(parse_limit(Some("0"), 1.0), 1.0);
    assert_eq!(parse_limit(Some("NaN"), 1.0), 1.0);
    assert_eq!(parse_limit(Some("0.25"), 1.0), 0.25);
}

#[tokio::test]
#[ignore = "spends on the site's judgment source; see the module docs"]
async fn what_a_decisions_model_makes_of_memory() {
    let Ok(path) = std::env::var("MEROPE_DECIDE_PROBE") else {
        return;
    };
    let report = std::env::var("MEROPE_DECIDE_PROBE_REPORT").expect("a report path");
    let limit = parse_limit(
        std::env::var("MEROPE_DECIDE_PROBE_LIMIT_USD")
            .ok()
            .as_deref(),
        1.0,
    );
    let at_once = parse_at_once(
        std::env::var("MEROPE_DECIDE_PROBE_AT_ONCE").ok().as_deref(),
        4,
    );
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
    let known_price = crate::services::ai_pricing::price_of(&source.model).is_some();
    let before = asked_before(&report, &source.model, &cases);
    let todo: Vec<&Case> = cases
        .iter()
        .filter(|case| !before.contains(&case.id))
        .collect();
    println!(
        "asking {} (list price known: {}): {} cases, {} answered before, at most ${limit}",
        source.model,
        known_price,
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
                let mut row = json!({
                    "id": case.id,
                    "probeModel": source.model,
                    "caseHash": case_hash(case),
                    "ms": started.elapsed().as_millis() as u64,
                });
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
                        if [
                            "decisions call failed: 401",
                            "decisions call failed: 402",
                            "decisions call failed: 403",
                        ]
                        .iter()
                        .any(|prefix| said.contains(prefix))
                        {
                            spent.lock().unwrap().1 =
                                Some(format!("decisions call refused: {said}"));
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
    let summed = summary_for(
        &rows(&std::fs::read_to_string(&report).unwrap()),
        Some(&source.model),
        Some(&cases),
    );
    println!("spent ${spent:.4} of ${limit}; {summed}");
    std::fs::write(
        format!("{report}.summary.json"),
        serde_json::to_string_pretty(&summed).unwrap(),
    )
    .expect("the summary");
}
