//! [`fill_every`] on a migrated schema, against a model served here that
//! records what it was asked.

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

/// A server at `/v1/embeddings` that keeps (model, how many) of each request.
async fn served() -> (
    String,
    Arc<Mutex<Vec<(String, usize)>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{Json, Router, routing::post};
    let asked: Arc<Mutex<Vec<(String, usize)>>> = Arc::default();
    let kept = asked.clone();
    let app = Router::new().route(
        "/v1/embeddings",
        post(move |Json(body): Json<serde_json::Value>| {
            let kept = kept.clone();
            async move {
                let inputs = body["input"].as_array().unwrap().len();
                kept.lock()
                    .unwrap()
                    .push((body["model"].as_str().unwrap().to_string(), inputs));
                Json(serde_json::json!({
                    "data": (0..inputs).map(|index| serde_json::json!({
                        "index": index, "embedding": [1.0, index as f32]
                    })).collect::<Vec<_>>()
                }))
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
        served_here: Some((url, "echo-x".into())),
        ..Default::default()
    };
    let given = bench::with(switches.clone(), fill_every(db)).await;
    assert_eq!(given, 40);
    let requests = asked.lock().unwrap().clone();
    assert!(
        requests.iter().all(|(model, _)| model == "echo-x#d"),
        "{requests:?}"
    );
    assert_eq!(
        requests.iter().map(|(_, n)| *n).collect::<Vec<_>>(),
        vec![FILL_PIECE_BY_KIND, 40 - FILL_PIECE_BY_KIND]
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) AS n FROM agent_memory_embeddings WHERE model = 'echo-x'"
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
