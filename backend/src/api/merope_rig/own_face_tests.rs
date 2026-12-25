//! Her own eyes and mouth through the site's own routes (`create_routes`), on
//! a real database (an isolated schema; skipped without
//! `MYRIAD_MEDIA_TEST_DATABASE_URL`), with an image provider at a local address.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering},
};

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::own_face_daily;
use crate::{
    config::{AiVendorSource, settings_turn::SettingsTurn},
    db::IsolatedSchema,
    middleware::auth::{encode_session_token, mint_session_claims, with_test_session_secret},
    state::AppState,
};

const OWNER: i32 = 7;
const VISITOR: i32 = 8;
const OTHER_ADMIN: i32 = 9;
const SECRET: &str = "own-face-test-secret-0123456789abcdef";
const MASTER: &str = "/media/assets/portrait/master.png";
const BOUNDARY: &str = "own-face-test";
/// A player that reads the version, and one that does not.
const NEW_PLAYER: &str = "?reads=7,8,9,10";
const OLD_PLAYER: &str = "?reads=7,8,9";

/// A picture of one colour as a PNG packed by `packing`: the same pixels in other bytes.
fn png(side: u32, shade: u8, packing: image::codecs::png::CompressionType) -> Vec<u8> {
    use image::{ImageEncoder, codecs::png};
    let mut bytes = Vec::new();
    png::PngEncoder::new_with_quality(&mut bytes, packing, png::FilterType::NoFilter)
        .write_image(
            &[shade].repeat((side * side * 4) as usize),
            side,
            side,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes
}

fn face(shade: u8) -> Vec<u8> {
    png(256, shade, image::codecs::png::CompressionType::Fast)
}

/// An image provider that counts what it is asked, and refuses, or does not
/// take a request up, or keeps it waiting, while told to. It draws a face of
/// one `shade`.
struct Provider {
    base_url: String,
    asked: Arc<AtomicUsize>,
    refuses: Arc<AtomicBool>,
    unserved: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
    shade: Arc<AtomicU8>,
}

impl Provider {
    async fn start() -> Self {
        use base64::Engine;
        let asked = Arc::new(AtomicUsize::new(0));
        let refuses = Arc::new(AtomicBool::new(false));
        let unserved = Arc::new(AtomicBool::new(false));
        let held = Arc::new(AtomicBool::new(false));
        let shade = Arc::new(AtomicU8::new(200));
        let answer = {
            let (asked, refuses, unserved) = (asked.clone(), refuses.clone(), unserved.clone());
            let (held, shade) = (held.clone(), shade.clone());
            move |_: axum::body::Bytes| {
                asked.fetch_add(1, Ordering::SeqCst);
                let refused = refuses.load(Ordering::SeqCst);
                let unserved = unserved.load(Ordering::SeqCst);
                let held = held.clone();
                let picture = base64::engine::general_purpose::STANDARD
                    .encode(face(shade.load(Ordering::SeqCst)));
                let usage = json!({ "input_tokens": 1200, "output_tokens": 4000, "cost": 0.06 });
                let drawn = json!({ "data": [{ "b64_json": picture }], "usage": usage });
                async move {
                    while held.load(Ordering::SeqCst) {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                    if unserved {
                        (
                            StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({ "error": "busy" })),
                        )
                    } else if refused {
                        (
                            StatusCode::BAD_REQUEST,
                            axum::Json(json!({ "error": "no" })),
                        )
                    } else {
                        (StatusCode::OK, axum::Json(drawn))
                    }
                }
            }
        };
        let app = Router::new().route("/v1/images/edits", axum::routing::post(answer));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            base_url,
            asked,
            refuses,
            unserved,
            held,
            shade,
        }
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    /// Waits until it was asked `times`.
    async fn reached(&self, times: usize) {
        for _ in 0..2000 {
            if self.asked() >= times {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("asked {} of {times} times", self.asked());
    }
}

struct Site {
    schema: IsolatedSchema,
    app: Router,
    session: String,
    provider: Provider,
}

impl Site {
    /// The site with its owner, her portrait and the provider; the switch as it comes.
    async fn open(settings: &mut SettingsTurn) -> Option<Self> {
        let url = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"])?;
        let schema = IsolatedSchema::migrated(&url, "own_face").await;
        for (sql, values) in [
            (
                "INSERT INTO users (id, username, is_admin, is_owner) VALUES ($1, 'owner', true, true)",
                vec![OWNER.into()],
            ),
            (
                "INSERT INTO users (id, username, is_admin, is_owner) \
                 VALUES ($1, 'visitor', false, false), ($2, 'helper', true, false)",
                vec![VISITOR.into(), OTHER_ADMIN.into()],
            ),
            (
                "INSERT INTO agent_persona (id, name, personality, portrait_asset_id, updated_at) \
                 VALUES ('site', 'Nova', '', $1, NOW())",
                vec![MASTER.into()],
            ),
        ] {
            schema
                .db
                .execute_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Postgres,
                    sql,
                    values,
                ))
                .await
                .unwrap();
        }
        let provider = Provider::start().await;
        settings.her_on().await;
        let source: AiVendorSource = serde_json::from_value(json!({
            "slug": "drawer", "kind": "openai_compatible", "display_name": "Drawer", "enabled": true,
            "credential_mode": "own", "api_key": "k", "base_url": provider.base_url,
        }))
        .unwrap();
        settings
            .set(|config| &mut config.ai_vendor_sources, vec![source])
            .await;
        settings
            .set(|config| &mut config.ai_image_source, "drawer".to_string())
            .await;
        settings
            .set(|config| &mut config.ai_image_model, "drawer-1".to_string())
            .await;
        let state = AppState::new(
            schema.db.clone(),
            crate::config::AppConfig::default(),
            crate::config::DynamicConfig::default(),
        );
        let session = with_test_session_secret(SECRET, async {
            encode_session_token(&mint_session_claims(OWNER, "owner", true, true, 0)).unwrap()
        })
        .await;
        Some(Self {
            app: super::create_routes(state.clone()).with_state(state),
            session,
            schema,
            provider,
        })
    }

    async fn send(&self, method: Method, path: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
        self.send_as(Some(&self.session), method, path, body).await
    }

    async fn send_as(
        &self,
        session: Option<&str>,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> (StatusCode, Vec<u8>) {
        let mut request = Request::builder().method(method).uri(path).header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        );
        if let Some(session) = session {
            request = request.header(header::AUTHORIZATION, format!("Bearer {session}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 24)
            .await
            .unwrap();
        (status, bytes.to_vec())
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let (status, body) = self.send(Method::GET, path, Vec::new()).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    async fn post(&self, path: &str, body: Vec<u8>) -> (StatusCode, Value) {
        let (status, body) = self.send(Method::POST, path, body).await;
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// Asks for a drawing of `picture`.
    async fn ask(&self, player: &str, attempt: &str, picture: &[u8]) -> (StatusCode, Value) {
        self.post(
            &format!("/own-face/drawings{player}"),
            drawing_of(attempt, picture, &[]),
        )
        .await
    }

    /// Asks for a drawing of `picture` anew, whatever is kept.
    async fn ask_again(&self, picture: &[u8]) -> (StatusCode, Value) {
        let body = drawing_of("1", picture, &[("again", None, b"1")]);
        self.post(&format!("/own-face/drawings{NEW_PLAYER}"), body)
            .await
    }

    /// How many drawings are counted today.
    async fn counted(&self) -> i32 {
        self.schema
            .db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT used FROM ai_quota_usage WHERE scope = 'site:own-face' AND period_end > NOW()",
            ))
            .await
            .unwrap()
            .map_or(0, |row| row.try_get("", "used").unwrap())
    }

    /// Lets go of every picture kept.
    async fn forget_pictures(&self) {
        let media = crate::services::media::MediaService::from_data_paths(
            crate::services::data_paths::paths(),
        );
        for row in self
            .schema
            .db
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT id FROM media_assets",
            ))
            .await
            .unwrap()
        {
            media
                .delete(&self.schema.db, row.try_get("", "id").unwrap())
                .await
                .unwrap();
        }
    }

    /// How a drawing stands once it is no longer being drawn.
    async fn ended(&self, id: &Value) -> Value {
        let path = format!("/own-face/drawings/{}", id.as_str().unwrap());
        for _ in 0..400 {
            let (status, stands) = self.get(&path).await;
            assert_eq!(status, StatusCode::OK, "{stands}");
            if stands["state"] != "drawing" {
                return stands;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("the drawing did not end");
    }

    /// Offers an import whose playback has `version`, written so, at `path`:
    /// what it is turned away with.
    async fn offer(&self, path: &str, version: &str) -> (StatusCode, Value) {
        let source = json!({
            "characterAssetContractVersion": 1, "profile": "bust", "sourceMasterAssetId": MASTER,
            "canvas": { "width": 1024.0, "height": 1024.0 },
            "atlas": { "id": "atlas", "width": 512, "height": 512 },
            "bones": [], "layers": [], "anime25dPlayback": { "version": "as written" },
        })
        .to_string()
        .replace("\"as written\"", version);
        let atlas = png(512, 0, image::codecs::png::CompressionType::Fast);
        let body = form(&[
            ("source", None, source.as_bytes()),
            ("atlas", Some("image/png"), &atlas),
            ("analysisReference", Some("image/png"), &face(0)),
        ]);
        self.post(path, body).await
    }

    /// The operations the ledger has, as many times as each was charged.
    async fn charged(&self) -> Vec<String> {
        self.schema
            .db
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT source || '/' || operation || '/' || status AS charged FROM ai_cost_ledger ORDER BY id",
            ))
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get("", "charged").unwrap())
            .collect()
    }
}

type Field<'a> = (&'a str, Option<&'a str>, &'a [u8]);

/// The request for a drawing of `picture`, with `more` in it.
fn drawing_of(attempt: &str, picture: &[u8], more: &[Field]) -> Vec<u8> {
    let mut fields: Vec<Field> = vec![
        ("drawing", None, b"smileAh".as_slice()),
        ("attempt", None, attempt.as_bytes()),
        ("picture", Some("image/png"), picture),
    ];
    if !more.iter().any(|(name, ..)| *name == "prompt") {
        fields.push(("prompt", None, b"draw it".as_slice()));
    }
    fields.extend_from_slice(more);
    form(&fields)
}

fn form(fields: &[Field]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, file, bytes) in fields {
        let disposition =
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"");
        body.extend_from_slice(disposition.as_bytes());
        if let Some(mime) = file {
            body.extend_from_slice(
                format!("; filename=\"{name}.png\"\r\nContent-Type: {mime}").as_bytes(),
            );
        }
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn off_as_it_comes_nothing_is_drawn_answered_or_imported() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    assert!(
        !crate::config::DynamicConfig::default().merope_own_face_enabled,
        "off unless the owner turns it on"
    );
    settings
        .set(|config| &mut config.merope_own_face_enabled, false)
        .await;
    with_test_session_secret(SECRET, async {
        let (status, offered) = site.get(&format!("/own-face{NEW_PLAYER}")).await;
        assert_eq!(
            (status, offered),
            (StatusCode::OK, json!({ "offered": false }))
        );
        let id = "a".repeat(64);
        for (status, body) in [
            site.ask(NEW_PLAYER, "1", &face(1)).await,
            site.get(&format!("/own-face/drawings/{id}")).await,
            site.get(&format!("/own-face/drawings/{id}/picture")).await,
        ] {
            assert_eq!(
                (status, &body["code"]),
                (StatusCode::FORBIDDEN, &json!("own_face_disabled"))
            );
        }
        let cancelled = site
            .send(
                Method::DELETE,
                &format!("/own-face/drawings/{id}"),
                Vec::new(),
            )
            .await;
        assert_eq!(cancelled.0, StatusCode::FORBIDDEN);
        // Turned away in the words it was before the contract took version 10;
        // the versions before it go on to be looked at.
        // The version is what the number is, however it is written.
        for path in ["/import/preview", "/import"] {
            for version in ["10", "10.0", "1e1", "100e-1", "11"] {
                let (status, refused) = site.offer(path, version).await;
                assert_eq!(
                    (status, &refused["error"]),
                    (StatusCode::BAD_REQUEST, &json!("Rig compilation failed")),
                    "{path} {version}"
                );
            }
            for version in ["9", "9.0"] {
                let (_, looked_at) = site.offer(path, version).await;
                assert_eq!(
                    looked_at["error"],
                    json!("Rig character asset is invalid"),
                    "{path} {version}"
                );
            }
        }
        assert_eq!(site.provider.asked(), 0);
        assert!(site.charged().await.is_empty());
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn a_player_that_cannot_play_it_has_nothing_drawn() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        // One that does not say what it reads is taken for one that does not read it.
        for player in [OLD_PLAYER, ""] {
            let (_, offered) = site.get(&format!("/own-face{player}")).await;
            assert_eq!(offered, json!({ "offered": false }));
            let (status, refused) = site.ask(player, "1", &face(1)).await;
            assert_eq!(
                (status, &refused["code"]),
                (StatusCode::CONFLICT, &json!("own_face_unread"))
            );
        }
        assert_eq!(site.provider.asked(), 0);
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn a_drawing_is_paid_for_once_and_given_again_for_the_same_pixels() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    // The ledger writes to the process's database.
    let pointed = crate::services::process_db::pointed_for_test(site.schema.db.clone()).await;
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        let (_, offered) = site.get(&format!("/own-face{NEW_PLAYER}")).await;
        assert_eq!(offered, json!({ "offered": true }));
        // Turned on, version 10 goes on to be looked at like the others.
        for (path, version) in [("/import/preview", "10"), ("/import", "1e1")] {
            let (_, looked_at) = site.offer(path, version).await;
            assert_eq!(looked_at["error"], json!("Rig character asset is invalid"));
        }

        // Two asked at once are one drawing.
        let picture = face(1);
        let (one, two) = tokio::join!(
            site.ask(NEW_PLAYER, "1", &picture),
            site.ask(NEW_PLAYER, "1", &picture)
        );
        let id = one.1["id"].clone();
        assert_eq!(id, two.1["id"]);
        assert_eq!(site.ended(&id).await["state"], "ready");
        let path = format!("/own-face/drawings/{}/picture", id.as_str().unwrap());
        let (status, drawn) = site.send(Method::GET, &path, Vec::new()).await;
        assert_eq!((status, drawn), (StatusCode::OK, face(200)));
        assert_eq!(site.provider.asked(), 1);

        // The same pixels packed by another browser: what is there, and nothing spent.
        let repacked = png(256, 1, image::codecs::png::CompressionType::Best);
        assert_ne!(repacked, picture);
        let (status, again) = site.ask(NEW_PLAYER, "1", &repacked).await;
        assert_eq!(
            (status, again),
            (StatusCode::OK, json!({ "id": id, "state": "ready" }))
        );
        assert_eq!(site.provider.asked(), 1);

        // Another face, and the second try at the same one, are other drawings.
        for (attempt, picture) in [("1", face(2)), ("2", face(1))] {
            let (_, other) = site.ask(NEW_PLAYER, attempt, &picture).await;
            assert_ne!(other["id"], id);
            assert_eq!(site.ended(&other["id"]).await["state"], "ready");
        }
        assert_eq!(site.provider.asked(), 3);

        // No second try at a face whose first was never drawn: four at most, of one face.
        let (status, _) = site.ask(NEW_PLAYER, "2", &face(9)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(site.provider.asked(), 3);

        // One the provider refused is not kept: it says why, and can be asked for again.
        site.provider.refuses.store(true, Ordering::SeqCst);
        let (_, refused) = site.ask(NEW_PLAYER, "1", &face(3)).await;
        let ended = site.ended(&refused["id"]).await;
        assert_eq!(ended["state"], "failed");
        assert_eq!(ended["failure"]["code"], "image_provider_rejected");
        site.provider.refuses.store(false, Ordering::SeqCst);
        let (_, again) = site.ask(NEW_PLAYER, "1", &face(3)).await;
        assert_eq!(site.ended(&again["id"]).await["state"], "ready");

        // Every request made of the provider is in the ledger, and nothing else.
        let charged = site.charged().await;
        assert_eq!(charged.len(), site.provider.asked());
        assert_eq!(charged.len(), 5);
        assert!(
            charged
                .iter()
                .all(|charged| charged.starts_with("merope/own-face/"))
        );
        // One this process never drew.
        assert_eq!(
            site.get(&format!("/own-face/drawings/{}", "b".repeat(64)))
                .await
                .1["state"],
            "lost"
        );
    })
    .await;
    site.forget_pictures().await;
    drop(pointed);
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn a_cancelled_drawing_is_not_asked_of_the_provider_again() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        // Not taken up, a request is made once more after a wait of seconds: cancelled meanwhile, it is not.
        site.provider.unserved.store(true, Ordering::SeqCst);
        let (_, begun) = site.ask(NEW_PLAYER, "1", &face(4)).await;
        site.provider.reached(1).await;
        let path = format!("/own-face/drawings/{}", begun["id"].as_str().unwrap());
        let (status, _) = site.send(Method::DELETE, &path, Vec::new()).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let ended = site.ended(&begun["id"]).await;
        assert_eq!(ended["failure"]["code"], "own_face_cancelled");
        assert_eq!(site.provider.asked(), 1);
        // Asked for anew, it is asked of the provider again.
        site.provider.refuses.store(true, Ordering::SeqCst);
        site.provider.unserved.store(false, Ordering::SeqCst);
        let (_, again) = site.ask(NEW_PLAYER, "1", &face(4)).await;
        let ended = site.ended(&again["id"]).await;
        assert_eq!(ended["failure"]["code"], "image_provider_rejected");
        assert_eq!(site.provider.asked(), 2);
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn what_is_not_a_square_face_is_turned_away_before_anything_is_spent() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        let mut wide = Vec::new();
        image::DynamicImage::new_rgba8(512, 256)
            .write_to(
                &mut std::io::Cursor::new(&mut wide),
                image::ImageFormat::Png,
            )
            .unwrap();
        let small = png(64, 0, image::codecs::png::CompressionType::Fast);
        for (attempt, picture) in [
            ("1", wide),
            ("1", small),
            ("1", b"not a picture".to_vec()),
            ("3", face(1)),
        ] {
            let (status, _) = site.ask(NEW_PLAYER, attempt, &picture).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        // Nor more words than the postprocess has, nor `again` said otherwise than it is.
        let longest = "a".repeat(4096);
        let longer = "a".repeat(4097);
        for (more, answered) in [
            (("prompt", None, longer.as_bytes()), StatusCode::BAD_REQUEST),
            (("again", None, b"0".as_slice()), StatusCode::BAD_REQUEST),
            (("prompt", None, longest.as_bytes()), StatusCode::ACCEPTED),
        ] {
            assert_eq!(
                site.provider.asked(),
                0,
                "nothing was spent before {answered}"
            );
            let body = drawing_of("1", &face(1), &[more]);
            let (status, begun) = site
                .post(&format!("/own-face/drawings{NEW_PLAYER}"), body)
                .await;
            assert_eq!(status, answered, "{begun}");
            if status == StatusCode::ACCEPTED {
                site.ended(&begun["id"]).await;
            }
        }
    })
    .await;
    site.forget_pictures().await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn only_the_owner_has_any_of_it() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        let as_user = |id: i32, name: &str, admin: bool| {
            encode_session_token(&mint_session_claims(id, name, admin, false, 0)).unwrap()
        };
        let visitor = as_user(VISITOR, "visitor", false);
        let helper = as_user(OTHER_ADMIN, "helper", true);
        let id = "a".repeat(64);
        for (method, path) in [
            (Method::GET, format!("/own-face{NEW_PLAYER}")),
            (Method::POST, format!("/own-face/drawings{NEW_PLAYER}")),
            (Method::GET, format!("/own-face/drawings/{id}")),
            (Method::DELETE, format!("/own-face/drawings/{id}")),
            (Method::GET, format!("/own-face/drawings/{id}/picture")),
        ] {
            for (session, answered) in [
                (None, StatusCode::UNAUTHORIZED),
                (Some(visitor.as_str()), StatusCode::FORBIDDEN),
                (Some(helper.as_str()), StatusCode::FORBIDDEN),
            ] {
                let body = drawing_of("1", &face(1), &[]);
                let (status, said) = site.send_as(session, method.clone(), &path, body).await;
                let said = String::from_utf8_lossy(&said).into_owned();
                assert_eq!(status, answered, "{method} {path}: {said}");
                if session.is_some() {
                    assert!(
                        said.contains("site_owner_required"),
                        "{method} {path}: {said}"
                    );
                }
            }
        }
        assert_eq!(site.provider.asked(), 0);
        assert_eq!(site.counted().await, 0);
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn turned_off_halfway_no_more_is_asked_of_the_provider() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        // Not taken up, it would be asked once more after a wait of seconds: by then it is off.
        site.provider.unserved.store(true, Ordering::SeqCst);
        let (_, begun) = site.ask(NEW_PLAYER, "1", &face(5)).await;
        site.provider.reached(1).await;
        settings
            .set(|config| &mut config.merope_own_face_enabled, false)
            .await;
        tokio::time::sleep(std::time::Duration::from_secs(7)).await;
        settings
            .set(|config| &mut config.merope_own_face_enabled, true)
            .await;
        let ended = site.ended(&begun["id"]).await;
        assert_eq!(ended["failure"]["code"], "own_face_disabled");
        assert_eq!(site.provider.asked(), 1);
    })
    .await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn so_many_wait_at_once_and_one_that_never_went_out_is_not_counted() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        // Six are with the provider, two wait for their place: that is all there may be.
        site.provider.held.store(true, Ordering::SeqCst);
        let mut begun = Vec::new();
        for shade in 1..=8 {
            let (status, taken) = site.ask(NEW_PLAYER, "1", &face(shade)).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{shade}: {taken}");
            begun.push(taken["id"].clone());
        }
        site.provider.reached(6).await;
        let (status, refused) = site.ask(NEW_PLAYER, "1", &face(9)).await;
        assert_eq!(
            (status, &refused["code"]),
            (StatusCode::TOO_MANY_REQUESTS, &json!("own_face_busy"))
        );
        // One under way already is answered as such, not turned away.
        let (status, same) = site.ask(NEW_PLAYER, "1", &face(8)).await;
        assert_eq!((status, &same["id"]), (StatusCode::ACCEPTED, &begun[7]));
        assert_eq!(site.counted().await, 8);
        // Cancelled while it waits, the last never goes out, and is not counted.
        let last = format!("/own-face/drawings/{}", begun[7].as_str().unwrap());
        let (status, _) = site.send(Method::DELETE, &last, Vec::new()).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        site.provider.held.store(false, Ordering::SeqCst);
        for id in &begun[..7] {
            assert_eq!(site.ended(id).await["state"], "ready");
        }
        let ended = site.ended(&begun[7]).await;
        assert_eq!(ended["failure"]["code"], "own_face_cancelled");
        assert_eq!(site.provider.asked(), 7);
        assert_eq!(site.counted().await, 7);
        // There is room again.
        let (status, taken) = site.ask(NEW_PLAYER, "1", &face(9)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(site.ended(&taken["id"]).await["state"], "ready");
    })
    .await;
    site.forget_pictures().await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn so_many_are_drawn_in_a_day_and_no_more() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        let kept = face(1);
        let (_, first) = site.ask(NEW_PLAYER, "1", &kept).await;
        assert_eq!(site.ended(&first["id"]).await["state"], "ready");
        for _ in 0..own_face_daily::MOST_A_DAY - 2 {
            let counted = own_face_daily::count(&site.schema.db, OWNER).await.unwrap();
            assert!(counted.is_some());
        }
        // One is left of the day, and two faces are asked for at once.
        let (second, third) = (face(2), face(3));
        let (one, two) = tokio::join!(
            site.ask(NEW_PLAYER, "1", &second),
            site.ask(NEW_PLAYER, "1", &third)
        );
        let (taken, refused) = if one.0 == StatusCode::ACCEPTED {
            (one, two)
        } else {
            (two, one)
        };
        assert_eq!(taken.0, StatusCode::ACCEPTED);
        assert_eq!(
            (refused.0, &refused.1["code"], &refused.1["limit"]),
            (
                StatusCode::TOO_MANY_REQUESTS,
                &json!("own_face_daily_limit"),
                &json!(40)
            )
        );
        assert_eq!(site.ended(&taken.1["id"]).await["state"], "ready");
        assert_eq!(site.provider.asked(), 2);
        // What is there is given still; anew it would be one more.
        let (status, there) = site.ask(NEW_PLAYER, "1", &kept).await;
        assert_eq!((status, &there["state"]), (StatusCode::OK, &json!("ready")));
        let (status, _) = site.ask_again(&kept).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(site.provider.asked(), 2);
        assert_eq!(site.counted().await, own_face_daily::MOST_A_DAY);
        // Another day, another count.
        site.schema
            .db
            .execute_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "UPDATE ai_quota_usage SET period_start = period_start - INTERVAL '1 day', \
                 period_end = period_end - INTERVAL '1 day'",
            ))
            .await
            .unwrap();
        let (status, taken) = site.ask(NEW_PLAYER, "1", &face(4)).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(site.ended(&taken["id"]).await["state"], "ready");
        assert_eq!(site.counted().await, 1);
    })
    .await;
    site.forget_pictures().await;
    settings.put_back().await;
    site.schema.drop().await;
}

#[tokio::test]
async fn drawn_again_only_when_asked_and_the_new_one_takes_the_old_one_s_place() {
    let mut settings = SettingsTurn::take().await;
    let Some(site) = Site::open(&mut settings).await else {
        return;
    };
    settings
        .set(|config| &mut config.merope_own_face_enabled, true)
        .await;
    with_test_session_secret(SECRET, async {
        let picture = face(1);
        let (_, first) = site.ask(NEW_PLAYER, "1", &picture).await;
        let id = first["id"].clone();
        assert_eq!(site.ended(&id).await["state"], "ready");
        let path = format!("/own-face/drawings/{}/picture", id.as_str().unwrap());

        // One that could not be drawn again is said to have failed, and the old one stays.
        site.provider.refuses.store(true, Ordering::SeqCst);
        let (status, again) = site.ask_again(&picture).await;
        assert_eq!((status, &again["id"]), (StatusCode::ACCEPTED, &id));
        assert_eq!(site.ended(&id).await["state"], "failed");
        site.provider.refuses.store(false, Ordering::SeqCst);
        let (_, drawn) = site.send(Method::GET, &path, Vec::new()).await;
        assert_eq!(drawn, face(200));

        // Nor does it go when the new one could be drawn but not kept: not
        // stored at all, or not put in its place.
        for (when, at) in [
            ("INSERT", "TRUE"),
            (
                "UPDATE",
                "OLD.producer_key IS NULL AND NEW.producer_key IS NOT NULL",
            ),
        ] {
            let lose = format!(
                "CREATE FUNCTION lose() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN RAISE EXCEPTION 'no room'; END $$; \
                 CREATE TRIGGER lose BEFORE {when} ON media_assets \
                 FOR EACH ROW WHEN ({at}) EXECUTE FUNCTION lose()"
            );
            site.schema.db.execute_unprepared(&lose).await.unwrap();
            assert_eq!(site.ask_again(&picture).await.0, StatusCode::ACCEPTED);
            assert_eq!(site.ended(&id).await["state"], "failed", "{when}");
            let (status, drawn) = site.send(Method::GET, &path, Vec::new()).await;
            assert_eq!((status, drawn), (StatusCode::OK, face(200)), "{when}");
            site.schema
                .db
                .execute_unprepared("DROP FUNCTION lose CASCADE")
                .await
                .unwrap();
        }

        // While it is drawn the old one is not given for it.
        site.provider.shade.store(90, Ordering::SeqCst);
        site.provider.held.store(true, Ordering::SeqCst);
        assert_eq!(site.ask_again(&picture).await.0, StatusCode::ACCEPTED);
        site.provider.reached(5).await;
        let standing = format!("/own-face/drawings/{}", id.as_str().unwrap());
        assert_eq!(site.get(&standing).await.1["state"], "drawing");
        site.provider.held.store(false, Ordering::SeqCst);
        assert_eq!(site.ended(&id).await["state"], "ready");
        let (_, drawn) = site.send(Method::GET, &path, Vec::new()).await;
        assert_eq!(drawn, face(90));

        // From then on the new one is what there is, and nothing is spent.
        let (status, there) = site.ask(NEW_PLAYER, "1", &picture).await;
        assert_eq!((status, &there["id"]), (StatusCode::OK, &id));
        assert_eq!(site.provider.asked(), 5);
        assert_eq!(site.counted().await, 5);
        // The one before, and the one that did not get its place, are not kept beside it.
        let ready = site
            .schema
            .db
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Postgres,
                "SELECT id FROM media_assets WHERE state = 'ready'",
            ))
            .await
            .unwrap();
        assert_eq!(ready.len(), 1);
    })
    .await;
    site.forget_pictures().await;
    settings.put_back().await;
    site.schema.drop().await;
}
