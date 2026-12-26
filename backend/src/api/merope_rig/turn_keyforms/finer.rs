//! 半身立绘的细图：导入时头部（脸、五官、耳朵、前发、头饰）按 2 倍像素做，像素从这里来。
//!
//! 立绘本身够细（每个画布像素至少 1.8 个它的像素）就直接用立绘；不够的由 Space 的超分放大一次
//! （CPU 上跑，免费，约一分钟），存成站点的私有媒体，按立绘的字节认，每张立绘只做一次。站点的
//! 半身任务一开跑就在旁边做（`for_job`、`beside`）：任务不等它，它做不成也不影响任务。没赶上的，
//! 页面导入前问一声（`ask_finer_picture`），没有就现做。哪一步不成，页面都照 1 倍做包。
//!
//! 全身不做：全身的头够不够细由分块拆层管（`figure`）。

use std::pin::Pin;

use futures::FutureExt;
use myriad_figure_edit::{EditRecord, Step};

use super::{
    figure::{Enlarging, KeptEnlarged, enlarged_once, enlarging},
    *,
};
use crate::{
    api::merope_rig::{edits, package::load_stored_manifest},
    services::{
        agent::merope,
        data_paths,
        media::{
            MediaActor, MediaAsset, MediaContext, MediaExposure, MediaService, MediaSource,
            NewMediaBytes, ServeOutcome, resolve_private_asset,
        },
    },
};

/// The least pixels of the picture to one of the decomposition's canvas for
/// the head to be drawn from it (the import tool's own `FINER_LEAST`).
const FINE_ENOUGH: f64 = 1.8;
/// The longest an enlargement is waited for: it takes about a minute, and the
/// owner's other pictures wait behind it.
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// As much as the Space's client takes of a picture (`see_through`).
const MAX_BYTES: usize = 32 * 1024 * 1024;

/// Work beside a job, which nothing waits for.
pub(super) type Making = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Where a portrait's finer picture comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finer {
    /// The portrait has the pixels itself.
    Portrait,
    /// It is enlarged.
    Enlarged,
    /// There is none: the portrait cannot be read, or lies wide, and enlarged
    /// to 4096 px tall is more than the site's media holds.
    None,
}

fn canvas() -> (f64, f64) {
    let (width, height) = see_through::CANVAS
        .split_once('x')
        .expect("the canvas is a width and a height");
    let edge = |edge: &str| edge.parse().expect("the canvas's edges are numbers");
    (edge(width), edge(height))
}

fn finer_of((width, height): (u32, u32)) -> Finer {
    if width == 0 || height == 0 {
        return Finer::None;
    }
    let (across, down) = canvas();
    let (width, height) = (f64::from(width), f64::from(height));
    let placed = (width * (across / width).min(down / height)).round();
    if width >= placed * FINE_ENOUGH {
        Finer::Portrait
    } else if width <= height {
        Finer::Enlarged
    } else {
        Finer::None
    }
}

fn finer_for(portrait: &[u8]) -> Finer {
    image::ImageReader::new(Cursor::new(portrait))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map_or(Finer::None, finer_of)
}

/// A portrait's finer picture among the site's private media, found again by
/// the portrait's own bytes.
struct Kept {
    db: DatabaseConnection,
    media: MediaService,
    user_id: i32,
    portrait: String,
}

impl Kept {
    fn of(db: DatabaseConnection, user_id: i32, portrait: &[u8]) -> Self {
        Self {
            db,
            media: MediaService::from_data_paths(data_paths::paths()),
            user_id,
            portrait: input::sha256_hex(portrait),
        }
    }

    fn actor(&self) -> ApiResult<MediaActor> {
        MediaActor::admin(self.user_id).map_err(internal_error)
    }

    fn context(&self) -> ApiResult<MediaContext> {
        Ok(MediaContext::site(self.actor()?, MediaSource::Generated)
            .with_producer_key(format!("merope-finer-picture:{}", self.portrait)))
    }

    async fn asset(&self) -> ApiResult<Option<MediaAsset>> {
        self.media
            .ready_by_producer(&self.db, &self.context()?)
            .await
            .map_err(internal_error)
    }

    async fn store(&self, picture: Vec<u8>) -> ApiResult<MediaAsset> {
        let input = NewMediaBytes {
            max_bytes: MAX_BYTES,
            claimed_mime: "image/png".to_owned(),
            filename: "finer-picture".to_owned(),
            derived_from_id: None,
            exposure: MediaExposure::Private,
            bytes: picture.into(),
        };
        let (asset, _) = self
            .media
            .persist_ready_bytes(&self.db, self.context()?, input)
            .await
            .map_err(internal_error)?;
        Ok(asset)
    }

    async fn read(&self, asset: &MediaAsset) -> ApiResult<(Vec<u8>, String)> {
        let file = asset.url.rsplit('/').next().unwrap_or_default();
        let store = self.media.store();
        let found = resolve_private_asset(&self.db, store, asset.public_id, file, &self.actor()?)
            .await
            .map_err(internal_error)?;
        let ServeOutcome::File(file) = found else {
            return Err(missing());
        };
        let bytes = tokio::fs::read(&file.path).await.map_err(internal_error)?;
        Ok((bytes, file.mime))
    }
}

impl KeptEnlarged for Kept {
    type Kept = MediaAsset;

    async fn find(&self) -> Option<MediaAsset> {
        self.asset().await.ok().flatten()
    }

    async fn keep(&self, enlarged: Vec<u8>) -> Option<MediaAsset> {
        self.store(enlarged).await.ok()
    }
}

/// The portrait's finer picture, enlarged if it is not kept yet.
async fn made(
    kept: &Kept,
    client: &see_through::SeeThroughClient,
    portrait: &image_generation::ImageReference,
) -> Option<MediaAsset> {
    let upscale = || async {
        let picture = (portrait.bytes.to_vec(), portrait.media_type.clone());
        // Not tried again (`upscaled`): it has had its time.
        tokio::time::timeout(LONGEST, client.upscale(picture))
            .await
            .unwrap_or(Err(see_through::SeeThroughError::Timeout))
    };
    let site = rig_jobs::Storage::site();
    enlarged_once(&site, &portrait.bytes, kept, upscale).await
}

/// The finer picture of the bust a site's job is made from, as work to go on
/// beside the job (`beside`), and its address on the job's record once it is
/// there. None when there is none to make.
pub(super) fn for_job(
    id: &str,
    db: &DatabaseConnection,
    user_id: i32,
    client: &see_through::SeeThroughClient,
    portrait: &image_generation::ImageReference,
) -> Option<Making> {
    if finer_for(&portrait.bytes) != Finer::Enlarged {
        return None;
    }
    let kept = Kept::of(db.clone(), user_id, &portrait.bytes);
    let (id, client, portrait) = (id.to_owned(), client.clone(), portrait.clone());
    Some(Box::pin(async move {
        let making = async { made(&kept, &client, &portrait).await.ok_or(()) };
        if let Ok(asset) = timed(&id, "finer-picture", making).await {
            update(&id, |job| job.finer_picture = Some(asset.url));
        }
    }))
}

/// `work`, with `finer` going on beside it. The work is never waited for
/// longer: done first, it leaves the finer picture to be finished on its own,
/// for the import that follows. Dropped (a cancelled job), both stop.
pub(super) async fn beside<T>(finer: Option<Making>, work: impl Future<Output = T>) -> T {
    let Some(finer) = finer else {
        return work.await;
    };
    // A panic in it is not the job's.
    let mut finer = std::panic::AssertUnwindSafe(finer).catch_unwind();
    let mut work = std::pin::pin!(work);
    tokio::select! {
        out = &mut work => {
            tokio::spawn(finer);
            out
        }
        _ = &mut finer => work.await,
    }
}

/// The roles whose layers the import tool draws from the finer picture
/// (its `FINE_ROLES`).
const FINE_ROLES: [&str; 11] = [
    "face",
    "eyewhite",
    "irides",
    "eyelash",
    "eyebrow",
    "mouth-close",
    "nose",
    "ears",
    "headwear",
    "earwear",
    "front-hair",
];

/// Whether the figure worn now has a layer of the head painted over by hand
/// on a package made without the finer picture. Built again with it, that
/// layer has other pixels and another size, and the edit record's `replace`
/// would no longer apply: what the owner painted would be gone.
fn painted_as_drawn(playback: &Value, atlas_width: u32, record: &EditRecord) -> bool {
    let Some(layers) = playback["layers"].as_array() else {
        return false;
    };
    let named = |name: &str| layers.iter().find(|layer| layer["name"] == name);
    let of_head = |name: &str| {
        named(name)
            .and_then(|layer| layer["role"].as_str())
            .is_some_and(|role| FINE_ROLES.contains(&role))
    };
    let density = |layer: &Value| {
        let texels = layer["atlas"]["w"].as_f64()? * f64::from(atlas_width);
        let width = layer["w"].as_f64().filter(|width| *width > 0.0)?;
        Some(texels / width)
    };
    // The widest layer is never drawn fine (the tool's `fineLayers`).
    let width = |layer: &Value| layer["w"].as_f64().unwrap_or(0.0);
    let plain = layers
        .iter()
        .max_by(|a, b| width(a).total_cmp(&width(b)))
        .and_then(density);
    // A piece whose pixels were taken out of a layer is as fine as that layer.
    let taken_from = |name: &str| {
        record.steps.iter().find_map(|step| match step {
            Step::Assign { target, from, .. }
                if name == target || name.starts_with(&format!("{target}.brush")) =>
            {
                Some(from.as_str())
            }
            _ => None,
        })
    };
    record.steps.iter().any(|step| {
        let Step::Replace { target, .. } = step else {
            return false;
        };
        if !of_head(target) && !taken_from(target).is_some_and(of_head) {
            return false;
        }
        match (named(target).and_then(density), plain) {
            (Some(density), Some(plain)) => density < plain * 1.5,
            _ => true,
        }
    })
}

/// `painted_as_drawn` of the package the worn bust has now, made from the
/// portrait `master`.
async fn keeps_painting(db: &DatabaseConnection, master: &str) -> ApiResult<bool> {
    let persona = merope::get_persona(db).await.map_err(internal_error)?;
    let profile = persona.as_ref().and_then(|row| row.visual_profile.as_ref());
    let Some(worn) = myriad_merope::active_outfit_rig_asset_id(profile) else {
        return Ok(false);
    };
    // One that cannot be read has no record put on the new package either (`edits::bind_imported`).
    let Ok(worn) = load_stored_manifest(&worn).await else {
        return Ok(false);
    };
    let Some((_, record)) = edits::carried(&worn)? else {
        return Ok(false);
    };
    let (Some(playback), Some(atlas)) = (&worn.anime25d_playback, worn.textures.first()) else {
        return Ok(false);
    };
    Ok(record.basis.source_master_asset_id == master
        && painted_as_drawn(playback, atlas.width, &record))
}

/// The portrait an import is made from, as the page has it.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Portrait {
    source_master_asset_id: String,
    source_generation_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskFiner {
    source_master_asset_id: String,
    source_generation_fingerprint: Option<String>,
    /// Whether to have it enlarged when it is not kept: the owner has the
    /// portrait decomposed on the Space (`see_through`), so it goes there
    /// anyway. Without, only what is there already is told of.
    make: bool,
}

/// The owner, and the worn bust's portrait, which must still be the one named.
async fn portrait_of(
    db: &DatabaseConnection,
    claims: &Claims,
    asked: &Portrait,
) -> ApiResult<(i32, image_generation::ImageReference)> {
    require_merope_enabled().await?;
    let user_id = require_owner(claims, db).await?;
    let fingerprint = asked.source_generation_fingerprint.as_deref();
    let master = &asked.source_master_asset_id;
    let master = require_master_match(db, MasterSlot::WornBust, master, fingerprint).await?;
    let picture = PictureRef::SiteMedia {
        url: master.asset_id,
    };
    let portrait = load_picture(&rig_jobs::Owner::Site { user_id }, &picture).await?;
    Ok((user_id, portrait))
}

/// What the worn bust's portrait has for a finer picture, for the page about
/// to import a figure of it: `original` (the portrait itself), `ready` (to be
/// fetched: `get_finer_picture`), `making` (ask again), or `none`.
pub async fn ask_finer_picture(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Json(asked): Json<AskFiner>,
) -> ApiResult<Json<Value>> {
    let make = asked.make;
    let asked = Portrait {
        source_master_asset_id: asked.source_master_asset_id,
        source_generation_fingerprint: asked.source_generation_fingerprint,
    };
    let (user_id, portrait) = portrait_of(&db, &claims, &asked).await?;
    let state = |state: &str| Ok(Json(json!({ "state": state })));
    let finer = finer_for(&portrait.bytes);
    if finer == Finer::None || keeps_painting(&db, &asked.source_master_asset_id).await? {
        return state("none");
    }
    if finer == Finer::Portrait {
        return state("original");
    }
    let kept = Kept::of(db, user_id, &portrait.bytes);
    if kept.asset().await?.is_some() {
        return state("ready");
    }
    match enlarging(&rig_jobs::Storage::site(), &portrait.bytes) {
        Enlarging::UnderWay => return state("making"),
        Enlarging::FailedJustNow => return state("none"),
        Enlarging::Idle => {}
    }
    if !make {
        return state("none");
    }
    let Ok((client, _)) = space_client().await else {
        return state("none");
    };
    tokio::spawn(async move { made(&kept, &client, &portrait).await });
    state("making")
}

/// The worn bust's enlarged portrait; 404 while there is none.
pub async fn get_finer_picture(
    State(db): State<DatabaseConnection>,
    Extension(claims): Extension<Claims>,
    Query(asked): Query<Portrait>,
) -> ApiResult<Response> {
    let (user_id, portrait) = portrait_of(&db, &claims, &asked).await?;
    let kept = Kept::of(db, user_id, &portrait.bytes);
    let asset = kept.asset().await?.ok_or_else(missing)?;
    let (picture, mime) = kept.read(&asset).await?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-store, private"),
        )
        .body(Body::from(picture))
        .map_err(internal_error)
}

fn missing() -> ApiError {
    not_found("The portrait has no finer picture")
}

#[cfg(test)]
#[path = "finer_tests.rs"]
mod tests;
