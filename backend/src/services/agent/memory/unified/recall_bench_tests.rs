use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::{Json, Router, http::StatusCode, routing::post};
use sea_orm::{Database, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow};
use serde_json::{Value, json};

use super::super::super::meaning::{self, bench};
use super::*;

#[derive(Debug, Default)]
struct MemoryDb {
    embeddings: Mutex<HashMap<(String, String), (String, Vec<u8>)>>,
    access_updates: Mutex<u64>,
}

#[derive(Debug)]
struct DbProxy(Arc<MemoryDb>);

fn extract_string(val: &sea_orm::Value) -> Option<String> {
    match val {
        sea_orm::Value::String(Some(s)) => Some(s.as_str().to_string()),
        _ => None,
    }
}

fn extract_bytes(val: &sea_orm::Value) -> Option<Vec<u8>> {
    match val {
        sea_orm::Value::Bytes(Some(b)) => Some(b.to_vec()),
        _ => None,
    }
}

#[async_trait::async_trait]
impl ProxyDatabaseTrait for DbProxy {
    async fn query(&self, statement: sea_orm::Statement) -> Result<Vec<ProxyRow>, DbErr> {
        if statement.sql.contains("FROM agent_memory_cues") {
            return Ok(Vec::new());
        }
        if statement.sql.contains("FROM agent_memory_embeddings") {
            let values = statement.values.map(|v| v.0).unwrap_or_default();
            let model = values.first().and_then(extract_string).unwrap_or_default();
            let ids: Vec<String> = match values.get(1) {
                Some(sea_orm::Value::Array(_, Some(items))) => {
                    items.iter().filter_map(extract_string).collect()
                }
                _ => Vec::new(),
            };
            let guard = self.0.embeddings.lock().unwrap();
            let mut rows = Vec::new();
            for id in ids {
                if let Some((digest, vec_bytes)) = guard.get(&(model.clone(), id.clone())) {
                    rows.push(ProxyRow {
                        values: BTreeMap::from([
                            ("memory_id".to_string(), sea_orm::Value::from(id)),
                            ("digest".to_string(), sea_orm::Value::from(digest.clone())),
                            (
                                "vector".to_string(),
                                sea_orm::Value::from(vec_bytes.clone()),
                            ),
                        ]),
                    });
                }
            }
            return Ok(rows);
        }
        Ok(Vec::new())
    }

    async fn execute(&self, statement: sea_orm::Statement) -> Result<ProxyExecResult, DbErr> {
        if statement
            .sql
            .contains("INSERT INTO agent_memory_embeddings")
        {
            let values = statement.values.map(|v| v.0).unwrap_or_default();
            if values.len() >= 4 {
                let memory_id = extract_string(&values[0]).unwrap_or_default();
                let model = extract_string(&values[1]).unwrap_or_default();
                let digest = extract_string(&values[2]).unwrap_or_default();
                let bytes = extract_bytes(&values[3]).unwrap_or_default();
                self.0
                    .embeddings
                    .lock()
                    .unwrap()
                    .insert((model, memory_id), (digest, bytes));
            }
            return Ok(ProxyExecResult {
                last_insert_id: 0,
                rows_affected: 1,
            });
        }
        if statement.sql.contains("agent_memories") {
            *self.0.access_updates.lock().unwrap() += 1;
            return Ok(ProxyExecResult {
                last_insert_id: 0,
                rows_affected: 1,
            });
        }
        Ok(ProxyExecResult {
            last_insert_id: 0,
            rows_affected: 0,
        })
    }
}

fn memory_row(id: &str, content: &str) -> agent_memories::Model {
    let at = crate::clock::now().fixed_offset();
    agent_memories::Model {
        id: id.into(),
        user_id: Some(7),
        kind: "fact".into(),
        content: content.into(),
        evidence: None,
        speaker: "user".into(),
        source: "chat".into(),
        venue: "private".into(),
        audience: json!([]),
        concepts: json!([]),
        importance: 0.5,
        access_count: 0,
        last_accessed_at: None,
        valid_from: at,
        invalid_at: None,
        invalid_reason: None,
        created_at: at,
        updated_at: at,
        superseded_by: None,
        origin: super::ORIGIN_SITE.into(),
        happened: None,
        refs: None,
        written_by: None,
        words_at: None,
    }
}

async fn start_mock_embeddings<F, Fut>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(Value) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = (StatusCode, Value)> + Send + 'static,
{
    let app = Router::new().route(
        "/v1/embeddings",
        post(move |Json(body): Json<Value>| {
            let handler = handler.clone();
            async move {
                let (status, resp) = handler(body).await;
                (status, Json(resp))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{address}/v1"), server)
}

#[tokio::test]
async fn served_here_splits_doc_and_query_models_stores_under_bare_name_and_is_free() {
    let seen_models = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_models_srv = seen_models.clone();
    let (url, server) = start_mock_embeddings(move |body| {
        let seen_models_srv = seen_models_srv.clone();
        async move {
            let model = body["model"].as_str().unwrap_or_default().to_string();
            seen_models_srv.lock().unwrap().push(model.clone());
            let inputs = body["input"].as_array().cloned().unwrap_or_default();
            let data: Vec<Value> = inputs
                .iter()
                .enumerate()
                .map(|(i, inp)| {
                    let s = inp.as_str().unwrap_or_default();
                    let emb = if s.contains("espresso") || s.contains("coffee") {
                        vec![1.0f32, 0.0]
                    } else {
                        vec![0.0f32, 1.0]
                    };
                    json!({"index": i, "embedding": emb})
                })
                .collect();
            // No usage.cost returned, just like local servers.
            (StatusCode::OK, json!({"data": data}))
        }
    })
    .await;

    let db_inner = Arc::new(MemoryDb::default());
    let db = Database::connect_proxy(
        DbBackend::Postgres,
        Arc::new(Box::new(DbProxy(db_inner.clone()))),
    )
    .await
    .unwrap();
    let model = format!("local-bge-{}", uuid::Uuid::new_v4());
    let rows = vec![
        memory_row("m-coffee", "prefers morning espresso"),
        memory_row("m-tea", "dislikes green tea"),
    ];

    let switches = bench::Switches {
        meaning_only: true,
        fill_meaning: false,
        served_here: Some((url, model.clone())),
    };
    let ((recalled, _), failed) =
        crate::services::ai_cost_ledger::spent::failures_in(bench::with(switches.clone(), async {
            recall_among(
                &db,
                rows.clone(),
                Some("coffee drink"),
                1,
                &Priming::default(),
                1.0,
            )
            .await
            .unwrap()
        }))
        .await;

    server.abort();
    assert!(failed.is_empty(), "unexpected failures: {failed:?}");
    assert_eq!(recalled.len(), 1);
    assert_eq!(recalled[0].id, "m-coffee");
    // Meaning-only must not count as recalled (no access_count DB update).
    assert_eq!(*db_inner.access_updates.lock().unwrap(), 0);

    // Server saw both `<model>#d` (documents) and `<model>#q` (query).
    let seen = seen_models.lock().unwrap().clone();
    assert!(seen.iter().any(|m| m == &format!("{model}#d")), "{seen:?}");
    assert!(seen.iter().any(|m| m == &format!("{model}#q")), "{seen:?}");

    // Vectors in DB are stored under the bare model name, not `#d`/`#q`.
    let keys: Vec<(String, String)> = db_inner
        .embeddings
        .lock()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    assert!(
        keys.contains(&(model.clone(), "m-coffee".into())),
        "{keys:?}"
    );
    assert!(keys.contains(&(model.clone(), "m-tea".into())), "{keys:?}");
    assert!(!keys.iter().any(|(m, _)| m.contains('#')), "{keys:?}");

    // Local `#d` / `#q` models must never be marked unpriced.
    assert!(!crate::services::ai_cost_ledger::spent::unpriced(&format!(
        "{model}#d"
    )));
    assert!(!crate::services::ai_cost_ledger::spent::unpriced(&format!(
        "{model}#q"
    )));

    // `closeness_alone` ranks with fewer than AT_LEAST vectors; regular `closeness` still gates on AT_LEAST
    // even when `meaning_only` is true.
    for meaning_only_flag in [false, true] {
        bench::with(
            bench::Switches {
                meaning_only: meaning_only_flag,
                fill_meaning: false,
                ..switches.clone()
            },
            async {
                let alone = meaning::closeness_alone(&db, &rows, "coffee drink")
                    .await
                    .unwrap();
                assert_eq!(alone.len(), 2);
                let regular = meaning::closeness(&db, &rows, "coffee drink", 0).await;
                assert!(
                    regular.is_empty(),
                    "expected < AT_LEAST to return empty (meaning_only={meaning_only_flag})"
                );
            },
        )
        .await;
    }

    // A second DB / round with the same model and memory text hits `KNOWN`:
    // `fill` persists into the new DB with zero new `/embeddings` calls and zero shortfall,
    // and `recall_among` succeeds via `closeness_alone`.
    let calls_before_second_db = seen_models.lock().unwrap().len();
    let db2_inner = Arc::new(MemoryDb::default());
    let db2 = Database::connect_proxy(
        DbBackend::Postgres,
        Arc::new(Box::new(DbProxy(db2_inner.clone()))),
    )
    .await
    .unwrap();
    let rows2 = vec![
        memory_row("m2-coffee", "prefers morning espresso"),
        memory_row("m2-tea", "dislikes green tea"),
    ];
    let ((recalled2, _), failed2) =
        crate::services::ai_cost_ledger::spent::failures_in(bench::with(switches, async {
            recall_among(
                &db2,
                rows2,
                Some("coffee drink"),
                1,
                &Priming::default(),
                1.0,
            )
            .await
            .unwrap()
        }))
        .await;
    assert!(
        failed2.is_empty(),
        "unexpected shortfall on cached round: {failed2:?}"
    );
    assert_eq!(recalled2.len(), 1);
    assert_eq!(recalled2[0].id, "m2-coffee");
    assert_eq!(seen_models.lock().unwrap().len(), calls_before_second_db);
    assert!(
        db2_inner
            .embeddings
            .lock()
            .unwrap()
            .contains_key(&(model, "m2-coffee".into()))
    );
}

#[tokio::test]
async fn fill_meaning_uses_fill_timeout_and_records_shortfall_on_failure() {
    bench::with(bench::Switches::default(), async {
        assert_eq!(
            meaning::current_fill_timeout(),
            std::time::Duration::from_secs(2)
        );
        meaning::FILLING_FOR_TEST
            .scope((), async {
                assert_eq!(
                    meaning::current_fill_timeout(),
                    std::time::Duration::from_secs(60)
                );
            })
            .await;
    })
    .await;
    bench::with(
        bench::Switches {
            meaning_only: true,
            ..Default::default()
        },
        async {
            assert_eq!(
                meaning::current_fill_timeout(),
                std::time::Duration::from_secs(60)
            );
        },
    )
    .await;

    let (url, server) = start_mock_embeddings(move |_body| async move {
        (StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "down"}))
    })
    .await;
    let db_inner = Arc::new(MemoryDb::default());
    let db = Database::connect_proxy(DbBackend::Postgres, Arc::new(Box::new(DbProxy(db_inner))))
        .await
        .unwrap();
    let model = format!("broken-embed-{}", uuid::Uuid::new_v4());
    let rows = vec![memory_row("m1", "alpha"), memory_row("m2", "beta")];
    let switches = bench::Switches {
        meaning_only: true,
        fill_meaning: true,
        served_here: Some((url, model)),
    };

    let ((recalled, _), failed) =
        crate::services::ai_cost_ledger::spent::failures_in(bench::with(switches, async {
            assert_eq!(meaning::fill(&db, &rows).await, 2);
            recall_among(&db, rows, Some("alpha"), 2, &Priming::default(), 1.0)
                .await
                .unwrap()
        }))
        .await;
    server.abort();
    assert!(recalled.is_empty());
    assert!(
        failed
            .iter()
            .any(|msg| msg.contains("2 of 2 memories left without a vector")),
        "{failed:?}"
    );
    assert!(
        failed
            .iter()
            .any(|msg| msg.contains("what was asked got no vector")),
        "{failed:?}"
    );
}
