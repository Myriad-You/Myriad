//! What a Figure Studio key opens and what it does not, through the site's own routes
//! (`create_routes`) with their auth layers, on a real database (an isolated schema; skipped
//! without `MYRIAD_MEDIA_TEST_DATABASE_URL`).

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    db::IsolatedSchema,
    middleware::auth::{encode_session_token, mint_session_claims, with_test_session_secret},
    state::AppState,
};

const OWNER: i32 = 7;
const SECRET: &str = "figure-studio-test-secret-0123456789abcdef";

/// Every route of the owner's session alone.
const OWNERS_ONLY: &[(Method, &str)] = &[
    (Method::GET, "/"),
    (Method::POST, "/portrait"),
    (Method::GET, "/skeleton"),
    (Method::GET, "/full-body/x/skeleton"),
    (Method::GET, "/full-body/x"),
    (Method::POST, "/full-body/x/portrait"),
    (Method::GET, "/full-body/x/portrait"),
    (Method::POST, "/full-body/x/portrait/upload"),
    (Method::POST, "/full-body/x/import"),
    (Method::POST, "/full-body/x/import/preview"),
    (Method::POST, "/avatar"),
    (Method::GET, "/arm-variants"),
    (Method::POST, "/arm-variants/x"),
    (Method::GET, "/full-body/x/arm-variants"),
    (Method::POST, "/full-body/x/arm-variants/x"),
    (Method::GET, "/expressions"),
    (Method::POST, "/expressions/x"),
    (Method::GET, "/own-face"),
    (Method::POST, "/own-face/drawings"),
    (Method::GET, "/own-face/drawings/x"),
    (Method::DELETE, "/own-face/drawings/x"),
    (Method::GET, "/own-face/drawings/x/picture"),
    (Method::POST, "/outfits/x/portrait/upload"),
    (Method::POST, "/portrait/upload"),
    (Method::POST, "/portrait/upright"),
    (Method::GET, "/persona-style"),
    (Method::PATCH, "/persona-style"),
    (Method::POST, "/persona-style/probe"),
    (Method::GET, "/see-through/status"),
    (Method::PATCH, "/see-through/token"),
    (Method::PATCH, "/see-through/space"),
    (Method::POST, "/see-through/finer-picture"),
    (Method::GET, "/see-through/finer-picture"),
    (Method::POST, "/see-through/turn-keyforms"),
    (Method::GET, "/see-through/turn-keyforms"),
    (Method::POST, "/full-body/x/see-through/turn-keyforms"),
    (Method::GET, "/full-body/x/see-through/figure/picture"),
    (Method::GET, "/see-through/turn-keyforms/x"),
    (Method::GET, "/see-through/turn-keyforms/x/record"),
    (Method::POST, "/see-through/turn-keyforms/x/cancel"),
    (Method::POST, "/see-through/turn-keyforms/x/dismiss"),
    (Method::GET, "/see-through/turn-keyforms/x/psd"),
    (Method::GET, "/see-through/turn-keyforms/x/keyforms"),
    (Method::GET, "/see-through/turn-archives"),
    (Method::DELETE, "/see-through/turn-archives/x"),
    (Method::PUT, "/see-through/turn-archive-uploads/x"),
    (Method::POST, "/see-through/turn-archive-uploads/x"),
    (
        Method::POST,
        "/full-body/x/see-through/turn-archive-uploads/x",
    ),
    (Method::GET, "/see-through/turn-archives/x/zip"),
    (Method::POST, "/see-through/turn-archives/x/refit"),
    (Method::POST, "/see-through/turn-archives/x/load"),
    (Method::PATCH, "/full-body/x/stance"),
    (Method::POST, "/full-body/x/parts"),
    (Method::POST, "/parts"),
    (Method::GET, "/parts"),
    (Method::GET, "/parts/staged/x"),
    (Method::PATCH, "/full-body/x/pose-corrections"),
    (Method::PATCH, "/pose-corrections"),
    (Method::GET, "/studio/keys"),
    (Method::POST, "/studio/keys"),
    (Method::DELETE, "/studio/keys/x"),
    (Method::POST, "/import"),
    (Method::POST, "/import/preview"),
];

async fn site() -> Option<(IsolatedSchema, Router)> {
    let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
    let schema = IsolatedSchema::migrated(&url, "figure_studio_keys").await;
    schema
        .db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO users (id, username, is_admin, is_owner) VALUES ($1, 'owner', true, true)",
            [OWNER.into()],
        ))
        .await
        .unwrap();
    let state = state(&schema.db);
    let app = super::create_routes(state.clone()).with_state(state);
    Some((schema, app))
}

fn state(db: &DatabaseConnection) -> AppState {
    AppState::new(
        db.clone(),
        crate::config::AppConfig::default(),
        crate::config::DynamicConfig::default(),
    )
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    bearer: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(path)
                .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn a_key_opens_the_editing_routes_and_nothing_else() {
    let _turn = super::DYNAMIC_CONFIG_TURN.lock().await;
    let Some((schema, app)) = site().await else {
        return;
    };
    let before = {
        let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
        let before = (config.merope_enabled, config.pro_enabled);
        (config.merope_enabled, config.pro_enabled) = (true, true);
        before
    };
    with_test_session_secret(SECRET, async {
        let session =
            encode_session_token(&mint_session_claims(OWNER, "owner", true, true, 0)).unwrap();
        let (status, added) = call(
            &app,
            Method::POST,
            "/studio/keys",
            &session,
            json!({ "name": "Mac" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{added}");
        let key = added["token"].as_str().unwrap().to_owned();
        let id = added["key"]["id"].as_str().unwrap().to_owned();
        let (_, listed) = call(&app, Method::GET, "/studio/keys", &session, json!({})).await;
        assert_eq!(listed["keys"][0]["id"], json!(id));
        assert!(!listed.to_string().contains(&key), "the key is told once");

        // What the app reads and edits. No portrait here, so there is nothing to edit: each is
        // let in and answered by its handler.
        let (status, figures) = call(&app, Method::GET, "/studio/figures", &key, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{figures}");
        assert_eq!(figures["figures"], json!([]));
        assert!(
            figures["acceptedEdits"]
                .as_array()
                .unwrap()
                .contains(&json!("recolor"))
        );
        let hash = "a".repeat(64);
        let record = json!({ "assetId": hash, "record": {
            "recordVersion": 1, "basis": { "sourceMasterAssetId": "portrait" }, "steps": [] } });
        for (method, path) in [
            (Method::PATCH, "/edits".to_owned()),
            (Method::PATCH, "/full-body/set/edits".to_owned()),
            (Method::GET, "/versions".to_owned()),
            (Method::GET, "/full-body/set/versions".to_owned()),
            (Method::POST, "/versions/use".to_owned()),
            (Method::POST, "/full-body/set/versions/use".to_owned()),
            (Method::GET, format!("/edit-images/{hash}")),
            (Method::PUT, format!("/edit-images/{hash}")),
            (Method::GET, format!("/studio/packages/{hash}/manifest")),
        ] {
            let body = if path.ends_with("/use") {
                json!({ "assetId": hash, "version": hash })
            } else {
                record.clone()
            };
            let (status, body) = call(&app, method, &path, &key, body).await;
            assert!(
                status != StatusCode::UNAUTHORIZED && status.is_client_error(),
                "{path}: {status} {body}"
            );
            // The handler's own answer: a route that is not there answers with no body.
            assert!(body["error"].is_string(), "{path}: {status} {body}");
        }

        // Her other routes, what spends, imports or deletes, and the keys themselves: a session's.
        for (method, path) in OWNERS_ONLY {
            let (status, body) = call(
                &app,
                method.clone(),
                path,
                &key,
                json!({ "name": "another" }),
            )
            .await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}: {body}");
        }

        // The same routes still take a session, and nothing takes a key not kept.
        let (status, _) = call(&app, Method::GET, "/studio/figures", &session, json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(
            &app,
            Method::DELETE,
            "/studio/connection",
            &session,
            json!({}),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a session is no connection");
        let unknown = format!("mfs_{}", "0".repeat(64));
        let (status, body) = call(&app, Method::GET, "/studio/figures", &unknown, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], "figure_studio_key_invalid");

        // Given back by the app, or removed by the owner: it opens nothing.
        let (status, _) = call(&app, Method::DELETE, "/studio/connection", &key, json!({})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = call(&app, Method::GET, "/studio/figures", &key, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (_, added) = call(
            &app,
            Method::POST,
            "/studio/keys",
            &session,
            json!({ "name": "Mac" }),
        )
        .await;
        let key = added["token"].as_str().unwrap();
        let path = format!("/studio/keys/{}", added["key"]["id"].as_str().unwrap());
        let (status, left) = call(&app, Method::DELETE, &path, &session, json!({})).await;
        assert_eq!((status, &left["keys"]), (StatusCode::OK, &json!([])));
        let (status, _) = call(&app, Method::GET, "/studio/figures", key, json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    })
    .await;
    {
        let mut config = crate::GLOBAL_DYNAMIC_CONFIG.write().await;
        (config.merope_enabled, config.pro_enabled) = before;
    }
    schema.drop().await;
}
