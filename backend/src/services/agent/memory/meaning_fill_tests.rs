//! [`fill_every`] on a migrated schema, against a model served here that
//! records what it was asked; and what the site's config has the model
//! asked as.

use std::sync::{Arc, Mutex};

use super::*;
use crate::services::agent::memory::unified::{
    self, Audience, MemoryKind, NewMemory, Speaker, keep_cues,
};
use crate::services::agent::merope::chat_lines::tests::schema;
use sea_orm::FromQueryResult;

/// The site owner `schema` makes.
const OWNER: i32 = 1;

fn fact(content: String) -> NewMemory {
    NewMemory {
        user_id: OWNER,
        kind: MemoryKind::Fact,
        content: content.clone(),
        evidence: Some(content),
        speaker: Speaker::User,
        source: "chat",
        audience: Audience::private(OWNER),
        importance: 0.5,
        concepts: Vec::new(),
    }
}

/// [`fill_every`] runs one at a time over the whole process: these tests
/// take turns, or one would find another's run under way.
static ONE_RUN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A server at `/v1/embeddings` that keeps (model, how many) of each request.
async fn served() -> (
    String,
    Arc<Mutex<Vec<(String, usize)>>>,
    tokio::task::JoinHandle<()>,
) {
    served_refusing(|_| false).await
}

/// [`served`], answering 500 to a request with any text `refused` is true
/// of.
async fn served_refusing(
    refused: fn(&str) -> bool,
) -> (
    String,
    Arc<Mutex<Vec<(String, usize)>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
    let asked: Arc<Mutex<Vec<(String, usize)>>> = Arc::default();
    let kept = asked.clone();
    let app = Router::new().route(
        "/v1/embeddings",
        post(move |Json(body): Json<serde_json::Value>| {
            let kept = kept.clone();
            async move {
                let texts = body["input"].as_array().unwrap();
                let inputs = texts.len();
                kept.lock()
                    .unwrap()
                    .push((body["model"].as_str().unwrap().to_string(), inputs));
                if texts
                    .iter()
                    .any(|text| refused(text.as_str().unwrap_or("")))
                {
                    return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                }
                Json(serde_json::json!({
                    "data": (0..inputs).map(|index| serde_json::json!({
                        "index": index, "embedding": [1.0, index as f32]
                    })).collect::<Vec<_>>()
                }))
                .into_response()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/v1"), asked, server)
}

async fn count(db: &sea_orm::DatabaseConnection, sql: &str) -> i64 {
    db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap()
}

/// After a change of model every memory in use is given a vector, in pieces
/// of the model's size, as recall embeds it (with its cues); one no longer
/// in use is not; a second run asks for nothing.
#[tokio::test]
async fn every_memory_in_use_is_given_a_vector_in_pieces_once() {
    let _turn = ONE_RUN.lock().await;
    let Some(schema) = schema("meaning_fill_every").await else {
        return;
    };
    let db = &schema.db;
    let mut ids = Vec::new();
    for index in 0..41 {
        let id = unified::remember(
            db,
            fact(format!("第{index}件事：周末去了第{index}家咖啡店")),
        )
        .await
        .unwrap()
        .unwrap();
        ids.push(id);
    }
    // One no longer in use; one with cues.
    db.execute_unprepared(&format!(
        "UPDATE agent_memories SET invalid_at = now() WHERE id = '{}'",
        ids[0]
    ))
    .await
    .unwrap();
    assert!(keep_cues(db, &ids[1], &["咖啡".to_string()]).await.unwrap());
    // What they asked her not to keep, and to be left alone: not sent.
    for source in unified::HOLDS_BACK {
        let mut asked = fact(format!("别记这件事（{source}）"));
        asked.source = source;
        unified::remember(db, asked).await.unwrap().unwrap();
    }
    // A vector kept under another model, as the site's model left it.
    db.execute_unprepared(&format!(
        "INSERT INTO agent_memory_embeddings (memory_id, model, digest, vector, created_at) \
         VALUES ('{}', 'pplx', 'old', '\\x0000803f'::bytea, now())",
        ids[2]
    ))
    .await
    .unwrap();

    let (url, asked, server) = served().await;
    let switches = bench::Switches {
        served_here: Some((url, "mneme-x".into())),
        ..Default::default()
    };
    let given = bench::with(switches.clone(), fill_every(db)).await;
    assert_eq!(given, 40);
    let requests = asked.lock().unwrap().clone();
    assert!(
        requests.iter().all(|(model, _)| model == "mneme-x#d"),
        "{requests:?}"
    );
    assert_eq!(
        requests.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        vec![FILL_PIECE_BY_KIND, 40 - FILL_PIECE_BY_KIND]
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) AS n FROM agent_memory_embeddings WHERE model = 'mneme-x'"
        )
        .await,
        40
    );
    assert_eq!(
        count(
            db,
            &format!(
                "SELECT COUNT(*) AS n FROM agent_memory_embeddings WHERE memory_id = '{}'",
                ids[0]
            )
        )
        .await,
        0,
        "not in use, not given one"
    );
    // The one with cues is kept by what recall embeds: it with its cues.
    let row = agent_memories::Model::find_by_statement(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT * FROM agent_memories WHERE id = $1",
        [ids[1].clone().into()],
    ))
    .one(db)
    .await
    .unwrap()
    .unwrap();
    let (cued, _) = unified::with_cues(db, vec![row.clone()]).await;
    assert_ne!(cued[0].content, row.content);
    let kept: String = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT digest FROM agent_memory_embeddings WHERE memory_id = $1",
            [ids[1].clone().into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "digest")
        .unwrap();
    assert_eq!(kept, digest(&cued[0].content));

    // Nothing left: nothing asked.
    asked.lock().unwrap().clear();
    assert_eq!(bench::with(switches, fill_every(db)).await, 0);
    assert!(asked.lock().unwrap().is_empty());
    server.abort();
    schema.drop().await;
}

/// `n` memories in use, the last the newest.
async fn memories(db: &sea_orm::DatabaseConnection, n: usize, said: fn(usize) -> String) {
    for index in 0..n {
        unified::remember(db, fact(said(index)))
            .await
            .unwrap()
            .unwrap();
    }
}

fn switches(url: String) -> bench::Switches {
    bench::Switches {
        served_here: Some((url, "mneme-x".into())),
        ..Default::default()
    }
}

/// A model that does not answer is asked for a piece and then a memory at a
/// time until it fails [`FAILED_ALONE_IN_A_ROW`] times with none taken: four
/// requests a run, not one for each memory, and not again and again.
#[tokio::test]
async fn a_model_that_does_not_answer_is_asked_a_few_times_a_run() {
    let _turn = ONE_RUN.lock().await;
    let Some(schema) = schema("meaning_fill_down").await else {
        return;
    };
    let db = &schema.db;
    memories(db, 40, |index| format!("第{index}次散步")).await;
    let (url, asked, server) = served_refusing(|_| true).await;
    assert_eq!(bench::with(switches(url.clone()), fill_every(db)).await, 0);
    let requests = asked.lock().unwrap().clone();
    assert_eq!(
        requests.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        vec![FILL_PIECE_BY_KIND, 1, 1, 1],
        "{requests:?}"
    );
    // The next run starts again, as few.
    asked.lock().unwrap().clear();
    assert_eq!(bench::with(switches(url), fill_every(db)).await, 0);
    assert_eq!(asked.lock().unwrap().len(), 1 + FAILED_ALONE_IN_A_ROW);
    server.abort();
    schema.drop().await;
}

/// One memory the model will not take, among the newest, is passed: the
/// rest of its piece and every older one are given vectors.
#[tokio::test]
async fn one_memory_the_model_will_not_take_does_not_hold_up_the_rest() {
    let _turn = ONE_RUN.lock().await;
    let Some(schema) = schema("meaning_fill_passed").await else {
        return;
    };
    let db = &schema.db;
    memories(db, 40, |index| {
        if index == 39 {
            "坏的一条".to_string()
        } else {
            format!("第{index}次散步")
        }
    })
    .await;
    let (url, asked, server) = served_refusing(|text| text.contains("坏")).await;
    assert_eq!(bench::with(switches(url), fill_every(db)).await, 39);
    let sizes: Vec<usize> = asked.lock().unwrap().iter().map(|(_, n)| *n).collect();
    // The piece with it, then it and the rest alone, then the older piece.
    assert_eq!(sizes.len(), 1 + FILL_PIECE_BY_KIND + 1, "{sizes:?}");
    assert_eq!(sizes[0], FILL_PIECE_BY_KIND);
    assert_eq!(sizes[sizes.len() - 1], 40 - FILL_PIECE_BY_KIND);
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) AS n FROM agent_memory_embeddings e JOIN agent_memories m \
             ON m.id = e.memory_id WHERE m.content = '坏的一条'"
        )
        .await,
        0
    );
    server.abort();
    schema.drop().await;
}

/// Two runs at once: the second finds the first under way and leaves the
/// memories to it; none is asked for twice.
#[tokio::test]
async fn a_run_under_way_is_not_joined_by_another() {
    let _turn = ONE_RUN.lock().await;
    let Some(schema) = schema("meaning_fill_once").await else {
        return;
    };
    let db = &schema.db;
    memories(db, 40, |index| format!("第{index}次散步")).await;
    let (url, asked, server) = served().await;
    let (first, second) = bench::with(switches(url), async {
        tokio::join!(fill_every(db), fill_every(db))
    })
    .await;
    assert_eq!((first, second), (40, 0));
    assert_eq!(
        asked.lock().unwrap().iter().map(|(_, n)| *n).sum::<usize>(),
        40
    );
    server.abort();
    schema.drop().await;
}

/// A run that did not end by itself, dropped part way or in a panic, is
/// over: the next one starts.
#[tokio::test]
async fn a_run_cut_off_does_not_keep_the_next_from_starting() {
    let _turn = ONE_RUN.lock().await;
    let cut = tokio::spawn(async {
        let _filling = Filling::begin().expect("none is under way");
        // Refused, and the run under way still is: the next is refused too.
        assert!(Filling::begin().is_none());
        assert!(Filling::begin().is_none());
        panic!("a run that panics");
    });
    assert!(cut.await.is_err());
    drop(Filling::begin().expect("the one that panicked is over"));
    assert!(Filling::begin().is_some());
}

/// What the site's config has its embedding model asked as, through the
/// requests that reach it: a model served by kind of text as `#q` for what
/// is asked and `#d` for what is kept, any other under its own name for
/// both; model and source from the one config.
#[tokio::test]
async fn the_sites_model_is_asked_as_its_config_has_it() {
    use crate::config::{AiVendorSource, DynamicConfig};
    let (url, asked, server) = served().await;
    let config = |model: &str| DynamicConfig {
        aux_embedding_model: model.to_string(),
        aux_embedding_source: "here".to_string(),
        ai_vendor_sources: vec![AiVendorSource {
            slug: "here".into(),
            kind: "custom".into(),
            display_name: "Here".into(),
            enabled: true,
            credential_mode: "none".into(),
            base_url: url.clone(),
            ..AiVendorSource::default()
        }],
        ..DynamicConfig::default()
    };
    for (model, asking, keeping) in [
        ("mneme-x", "mneme-x#q", "mneme-x#d"),
        ("pplx", "pplx", "pplx"),
    ] {
        asked.lock().unwrap().clear();
        let meaning = Meaning::reach(Meaning::reached_by(&config(model)).unwrap(), ASK_WITHIN)
            .await
            .unwrap();
        assert_eq!(meaning.model, model);
        meaning.asker().embed(&["问的".to_string()]).await.unwrap();
        meaning.analyzer.embed(&["记的".to_string()]).await.unwrap();
        let names: Vec<String> = asked
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect();
        assert_eq!(names, vec![asking.to_string(), keeping.to_string()]);
    }
    // No model, or its source off: none.
    assert!(Meaning::reached_by(&config("")).is_none());
    let mut off = config("mneme-x");
    off.ai_vendor_sources[0].enabled = false;
    assert!(Meaning::reached_by(&off).is_none());
    server.abort();
}
