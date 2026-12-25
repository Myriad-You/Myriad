//! 形象自己的眼睛和嘴：导入半身时，让生图模型照她的脸画一张闭眼笑张嘴、一张咧嘴，
//! 页面上的资产后处理再把画出来的切进包里（播放文档版本 10）。站长在设置里打开才有，
//! 缺省关；关着时这里不画、不答已画的，导入也照旧不收版本 10——这个开关是唯一的闸，
//! 在后端把。
//!
//! 画什么、怎么说由后处理给：脸的方图和提示词随请求来，这里只管把关、花钱、记账和
//! 留存。一张脸最多画四张：两种各一张，头一张用不上才各补一张。画好的按内容留着
//! （`content_id`）：同样的脸、同样的话、同一个模型再要，直接给那一张，不再花钱。站长
//! 点了「重画」（`again`）才画新的，画成了换掉旧的。请求被受理就答复，在后台画
//! （`turns`），页面走了也画完、存好；页面取消了，还没发给模型的就不再发。
//!
//! 花钱有总闸：换一个像素就是另一张脸，所以每天一共画多少张另有上限（`own_face_daily`），
//! 重画也算在内；同时排着的也有上限（`MOST_UNDER_WAY`）。

use std::{
    collections::BTreeSet,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Multipart, Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use sea_orm::DatabaseConnection;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    ApiError, ApiResult, bad_request, internal_error, not_found, own_face_daily,
    portrait_generation_config_error, portrait_generation_provider_error, require_merope_enabled,
    require_owner,
    turns::{Claimed, Turns},
};
use crate::{
    middleware::auth::Claims,
    services::{
        ai_cost_ledger, data_paths,
        image_generation::{self, ImageGenerationConfig, ImageReference},
        media::{
            MediaActor, MediaAsset, MediaContext, MediaExposure, MediaService, MediaSource,
            NewMediaBytes, ServeOutcome, decode_image, resolve_private_asset,
        },
    },
};

/// The first playback version that can hold eyes and a mouth of the figure's own.
pub(super) const OWN_FACE_VERSION: u64 = 10;

/// What is drawn: smiling eyes with the mouth open, and the wide mouth.
const DRAWINGS: [&str; 2] = ["smileAh", "ee"];
/// A drawing the page could not use is asked for once more, never twice.
const ATTEMPTS: [&str; 2] = ["1", "2"];
const MAX_PICTURE_BYTES: usize = 8 * 1024 * 1024;
/// The postprocess's own prompts are under 2.2 KB each.
const MAX_PROMPT_BYTES: usize = 4 * 1024;
const PICTURE_SIDE: std::ops::RangeInclusive<u32> = 256..=2048;
const MAX_KEPT_BYTES: usize = 10 * 1024 * 1024;
/// What the route lets through: the picture, the prompt and the framing around them.
pub(super) const MAX_BODY_BYTES: usize = MAX_PICTURE_BYTES + 64 * 1024;

/// One drawing of the same content at a time: it takes the model most of a
/// minute and is paid for.
static TURNS: Turns = Turns::new();
/// Drawings being made or waiting for their place, in all: an import asks for
/// two at a time, and each holds its picture until it is drawn.
const MOST_UNDER_WAY: usize = 8;

/// The drawings whose import was cancelled: no request is made for them any
/// more. One already with the provider is paid for, so it is let finish and
/// kept for the next import.
static CALLED_OFF: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn called_off() -> MutexGuard<'static, BTreeSet<String>> {
    CALLED_OFF.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The playback versions the page's player reads (`reads=7,8,9`), as the page
/// that would play the figure says them: only it knows which player it has.
#[derive(Debug, Default, Deserialize)]
pub struct PageReads {
    #[serde(default)]
    reads: String,
}

impl PageReads {
    /// Whether the player reads a package with her own eyes and mouth. Asked
    /// only with the switch on: one that does not is why nothing comes of it,
    /// and the log says so.
    fn own_face(&self) -> bool {
        let read = self
            .reads
            .split(',')
            .any(|version| version.trim().parse() == Ok(OWN_FACE_VERSION));
        if !read {
            tracing::warn!(
                reads = %self.reads,
                needs = OWN_FACE_VERSION,
                "her own eyes and mouth are turned on, but the site's figure player does not read that package version: nothing is drawn"
            );
        }
        read
    }
}

/// The owner's switch, off unless turned on.
pub(super) async fn switched_on() -> bool {
    crate::GLOBAL_DYNAMIC_CONFIG
        .read()
        .await
        .merope_own_face_enabled_resolved()
}

fn switched_off() -> ApiError {
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "error": "Eyes and a mouth of her own are off",
            "code": "own_face_disabled"
        })),
    )
}

fn cancelled() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({ "error": "The drawing was cancelled", "code": "own_face_cancelled" })),
    )
}

/// As many are under way as may be: one that could not be taken up is not
/// drawn, and nothing is spent.
fn busy() -> ApiError {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({ "error": "Too many drawings are under way", "code": "own_face_busy" })),
    )
}

/// As many were drawn today as may be in a day.
fn daily_limit() -> ApiError {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "error": "No more eyes and mouths are drawn today",
            "code": "own_face_daily_limit",
            "limit": own_face_daily::MOST_A_DAY
        })),
    )
}

/// Turned on, but the installed player cannot play what would be made: nothing
/// is drawn, so nothing of the kind is written.
fn unread_by_player() -> ApiError {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "The installed figure player cannot play eyes and a mouth of her own yet",
            "code": "own_face_unread"
        })),
    )
}

/// The version as the package's contract reads it (`version_number` of
/// `anime25d_contract` in core): a JSON number of that value however it is
/// written, `10.0` and `1e1` too. Read otherwise here, a version the contract
/// takes could go past the switch.
fn version_number(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(version) = value.as_u64() {
        return Some(version);
    }
    let version = value.as_f64()?;
    (version.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&version))
        .then_some(version as u64)
}

/// While the switch is off a package that could hold her own eyes and mouth is
/// turned away as it was before the contract took its version, and before
/// anything is spent on analysing it. One already stored is not looked at here.
pub(super) async fn require_importable(playback: Option<&Value>) -> ApiResult<()> {
    let version = version_number(playback.and_then(|playback| playback.get("version")));
    if version.is_none_or(|version| version < OWN_FACE_VERSION) || switched_on().await {
        return Ok(());
    }
    tracing::warn!(
        ?version,
        "rig import refused: this package version needs her own eyes and mouth turned on"
    );
    Err(bad_request("Rig compilation failed"))
}

/// Whether an import made now would have eyes and a mouth of its own drawn.
pub async fn own_face_offered(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Query(reads): Query<PageReads>,
) -> ApiResult<Json<Value>> {
    require_merope_enabled().await?;
    require_owner(&claims, &db).await?;
    let offered = switched_on().await && reads.own_face();
    Ok(Json(json!({ "offered": offered })))
}

/// What the page asks to have drawn.
struct Asked {
    drawing: &'static str,
    attempt: &'static str,
    /// The owner asked for a new one in the place of the one kept.
    again: bool,
    prompt: String,
    picture: ImageReference,
    side: u32,
    /// The digest of the picture's pixels (a browser may pack the same ones
    /// into other bytes): the pixels themselves are not kept while it waits.
    pixels: [u8; 32],
}

impl Asked {
    /// The name of what is drawn, by everything that decides it.
    fn content_id(&self, config: &ImageGenerationConfig) -> String {
        self.id_of(self.attempt, config)
    }

    fn id_of(&self, attempt: &str, config: &ImageGenerationConfig) -> String {
        let mut digest = Sha256::new();
        for part in [
            b"own-face-1".as_slice(),
            self.drawing.as_bytes(),
            attempt.as_bytes(),
            config.provider.as_bytes(),
            config.model.as_bytes(),
            self.prompt.as_bytes(),
            &self.side.to_be_bytes(),
            &self.pixels,
        ] {
            digest.update((part.len() as u64).to_be_bytes());
            digest.update(part);
        }
        digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

async fn parse_asked(mut multipart: Multipart) -> ApiResult<Asked> {
    let invalid = || bad_request("Invalid drawing request");
    let (mut drawing, mut attempt, mut prompt, mut picture) = (None, None, None, None::<Bytes>);
    let mut again = false;
    while let Some(field) = multipart.next_field().await.map_err(|_| invalid())? {
        let name = field.name().unwrap_or_default().to_owned();
        let bytes = field.bytes().await.map_err(|_| invalid())?;
        if name == "picture" && picture.is_none() {
            picture = Some(bytes);
            continue;
        }
        let text = || String::from_utf8(bytes.to_vec()).map_err(|_| invalid());
        match name.as_str() {
            "drawing" if drawing.is_none() => drawing = Some(text()?),
            "attempt" if attempt.is_none() => attempt = Some(text()?),
            "prompt" if prompt.is_none() => prompt = Some(text()?),
            "again" if !again && bytes.as_ref() == b"1" => again = true,
            _ => return Err(invalid()),
        }
    }
    let one_of = |known: [&'static str; 2], said: Option<String>| {
        known
            .into_iter()
            .find(|known| said.as_deref() == Some(known))
            .ok_or_else(invalid)
    };
    let prompt = prompt
        .filter(|prompt| !prompt.trim().is_empty() && prompt.len() <= MAX_PROMPT_BYTES)
        .ok_or_else(invalid)?;
    let picture = picture
        .filter(|picture| picture.len() <= MAX_PICTURE_BYTES)
        .ok_or_else(invalid)?;
    let picture = ImageReference::new(picture, "image/png").map_err(|_| invalid())?;
    let bytes = picture.bytes.clone();
    let (side, pixels) = tokio::task::spawn_blocking(move || {
        let decoded = decode_image(&bytes).ok()?.into_rgba8();
        let (width, height) = decoded.dimensions();
        (width == height && PICTURE_SIDE.contains(&width))
            .then(|| (width, <[u8; 32]>::from(Sha256::digest(decoded.as_raw()))))
    })
    .await
    .map_err(internal_error)?
    .ok_or_else(invalid)?;
    Ok(Asked {
        drawing: one_of(DRAWINGS, drawing)?,
        attempt: one_of(ATTEMPTS, attempt)?,
        again,
        prompt,
        picture,
        side,
        pixels,
    })
}

/// Where the drawings are kept: private media, found again by what they are of.
struct Kept {
    db: DatabaseConnection,
    media: MediaService,
    user_id: i32,
}

impl Kept {
    fn of(db: DatabaseConnection, user_id: i32) -> Self {
        Self {
            db,
            media: MediaService::from_data_paths(data_paths::paths()),
            user_id,
        }
    }

    fn actor(&self) -> ApiResult<MediaActor> {
        MediaActor::admin(self.user_id).map_err(internal_error)
    }

    fn context(&self, id: &str) -> ApiResult<MediaContext> {
        Ok(MediaContext::site(self.actor()?, MediaSource::Generated)
            .with_producer_key(format!("merope-own-face:{id}")))
    }

    async fn find(&self, id: &str) -> ApiResult<Option<MediaAsset>> {
        self.media
            .ready_by_producer(&self.db, &self.context(id)?)
            .await
            .map_err(internal_error)
    }

    async fn read(&self, asset: &MediaAsset) -> ApiResult<(Vec<u8>, String)> {
        let file = asset.url.rsplit('/').next().unwrap_or_default();
        let found = resolve_private_asset(
            &self.db,
            self.media.store(),
            asset.public_id,
            file,
            &self.actor()?,
        )
        .await
        .map_err(internal_error)?;
        let ServeOutcome::File(file) = found else {
            return Err(not_found("The drawing is gone"));
        };
        let bytes = tokio::fs::read(&file.path).await.map_err(internal_error)?;
        Ok((bytes, file.mime))
    }

    /// Draws what is `asked` and keeps it under `id`, in the place of the one
    /// there. `sent` is set once a request goes out to the provider.
    async fn draw(
        &self,
        id: &str,
        asked: &Asked,
        config: &ImageGenerationConfig,
        sent: &AtomicBool,
    ) -> ApiResult<()> {
        // A request the provider did not take up is made once more; the place among the drawings is kept meanwhile.
        // Looked at before each: cancelled or turned off by then, none is made.
        let generated = image_generation::once_more_when_unserved(|| async {
            if called_off().contains(id) {
                return Ok(Err(cancelled()));
            }
            if !switched_on().await {
                return Ok(Err(switched_off()));
            }
            sent.store(true, Ordering::Relaxed);
            let request = image_generation::generate_image(
                config,
                &asked.prompt,
                asked.side,
                asked.side,
                Some(&asked.picture),
            );
            ai_cost_ledger::with_site_ai_ledger(self.user_id, "merope", "own-face", request)
                .await
                .map(Ok)
        })
        .await
        .map_err(portrait_generation_provider_error)??;
        let (bytes, claimed_mime) = image_generation::load_generated_bytes(generated)
            .await
            .map_err(portrait_generation_provider_error)?;
        // Drawn again, the old one goes only once the new one is kept.
        self.media
            .replace_ready_bytes(
                &self.db,
                self.context(id)?,
                NewMediaBytes {
                    max_bytes: MAX_KEPT_BYTES,
                    claimed_mime,
                    filename: format!("own-face-{}", asked.drawing),
                    derived_from_id: None,
                    exposure: MediaExposure::Private,
                    bytes: bytes.into(),
                },
            )
            .await
            .map_err(internal_error)?;
        Ok(())
    }
}

/// How a drawing stands, for a page that asked for it.
fn stands(id: &str, state: &str) -> Json<Value> {
    Json(json!({ "id": id, "state": state }))
}

/// Takes a drawing up, unless it is there already or being drawn; how it
/// stands is asked after by its `id`.
pub async fn start_drawing(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Query(reads): Query<PageReads>,
    multipart: Multipart,
) -> ApiResult<(StatusCode, Json<Value>)> {
    require_merope_enabled().await?;
    let user_id = require_owner(&claims, &db).await?;
    if !switched_on().await {
        return Err(switched_off());
    }
    if !reads.own_face() {
        return Err(unread_by_player());
    }
    let asked = parse_asked(multipart).await?;
    let config = {
        let dynamic = crate::GLOBAL_DYNAMIC_CONFIG.read().await;
        image_generation::config_from_dynamic(&dynamic)
    }
    .map_err(portrait_generation_config_error)?;
    begin(Kept::of(db, user_id), asked, config).await
}

async fn begin(
    kept: Kept,
    asked: Asked,
    config: ImageGenerationConfig,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let id = asked.content_id(&config);
    // At most four are drawn of one face: each of the two once, and once more
    // only after its first was drawn and kept.
    if asked.attempt == ATTEMPTS[1]
        && kept
            .find(&asked.id_of(ATTEMPTS[0], &config))
            .await?
            .is_none()
    {
        return Err(bad_request("Invalid drawing request"));
    }
    // The turn first, then what is kept: one that ended in between is found
    // there, and none is drawn a second time.
    called_off().remove(&id);
    let turn = match TURNS.claim_among(&id, MOST_UNDER_WAY) {
        Claimed::Turn(turn) => turn,
        Claimed::Already => return Ok((StatusCode::ACCEPTED, stands(&id, "drawing"))),
        Claimed::Full => return Err(busy()),
    };
    if !asked.again && kept.find(&id).await?.is_some() {
        return Ok((StatusCode::OK, stands(&id, "ready")));
    }
    let Some(counted) = own_face_daily::count(&kept.db, kept.user_id)
        .await
        .map_err(internal_error)?
    else {
        tracing::warn!(
            limit = own_face_daily::MOST_A_DAY,
            "own face drawing refused: as many were drawn today as may be"
        );
        return Err(daily_limit());
    };
    tracing::info!(
        drawing = asked.drawing,
        attempt = asked.attempt,
        again = asked.again,
        provider = %config.provider,
        model = %config.model,
        "own face drawing started"
    );
    let of = id.clone();
    turn.run(id.clone(), async move {
        let sent = AtomicBool::new(false);
        let drawn = kept.draw(&of, &asked, &config, &sent).await;
        if !sent.load(Ordering::Relaxed) {
            counted.give_back(&kept.db).await;
        }
        called_off().remove(&of);
        drawn
    });
    Ok((StatusCode::ACCEPTED, stands(&id, "drawing")))
}

/// How a drawing asked for stands: `drawing`, `ready` (its picture can be had),
/// `failed` with what went wrong, or `lost` (this process never drew it, or
/// went away while it did).
pub async fn drawing_standing(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let kept = opened(db, &claims, &id).await?;
    // Read before the kept ones are, as `Turns::listed` says. How its last turn
    // stands comes first: one drawn again is not there yet while the old one is.
    let (drawing, failed) = TURNS.listed("", &id);
    if drawing.contains(&id) {
        return Ok(stands(&id, "drawing"));
    }
    if let Some(failure) = failed.get(&id) {
        return Ok(Json(
            json!({ "id": id, "state": "failed", "failure": failure }),
        ));
    }
    let there = kept.find(&id).await?.is_some();
    Ok(stands(&id, if there { "ready" } else { "lost" }))
}

/// The import that asked for a drawing was cancelled: whatever of it has not
/// gone to the provider yet does not go.
pub async fn call_drawing_off(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    opened(db, &claims, &id).await?;
    // Marked first: one that ends in between takes the mark away itself.
    called_off().insert(id.clone());
    if !TURNS.listed("", &id).0.contains(&id) {
        called_off().remove(&id);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A drawing's picture, as the provider made it.
pub async fn drawing_picture(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    let kept = opened(db, &claims, &id).await?;
    let asset = kept
        .find(&id)
        .await?
        .ok_or_else(|| not_found("The drawing is not there"))?;
    let (bytes, mime) = kept.read(&asset).await?;
    let headers = [
        (header::CONTENT_TYPE, mime),
        (header::CACHE_CONTROL, "no-store".to_owned()),
    ];
    Ok((headers, bytes).into_response())
}

/// What reading a drawing takes: the owner, and the switch still on.
async fn opened(db: DatabaseConnection, claims: &Claims, id: &str) -> ApiResult<Kept> {
    require_merope_enabled().await?;
    let user_id = require_owner(claims, &db).await?;
    if !switched_on().await {
        return Err(switched_off());
    }
    if !valid_id(id) {
        return Err(not_found("The drawing is not there"));
    }
    Ok(Kept::of(db, user_id))
}
