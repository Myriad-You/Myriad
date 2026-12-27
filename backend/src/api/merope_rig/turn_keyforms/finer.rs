//! 半身立绘的细图：导入时头部（脸、五官、耳朵、前发、头饰）按 2 倍像素做，像素从这里来。
//!
//! 立绘本身够细（每个画布像素至少 1.8 个它的像素）就直接用立绘；不够的由 Space 的超分放大一次
//! （CPU 上跑，免费，约一分钟），存成站点的私有媒体，按立绘的字节认，每张立绘只做一次；只留最近
//! `figure_picture::KEEP` 张（当前立绘的那张总留着），文件丢了的当没有、重做，一时读不到的只当这次没有。站点的半身任务一开跑就在旁边做（`for_job`、
//! `beside`）：任务不等它，它做不成也不影响任务。没赶上的，页面导入前问一声（`ask_finer_picture`）；
//! 任务记录里有这张立绘送去拆过的（`sent_before`），没有就现做，别的只用已有的：站长没要求用
//! Space，立绘就不离开服务器。哪一步不成，页面都照 1 倍做包。
//!
//! 全身不做：全身的头够不够细由分块拆层管（`figure`）。

use std::{io::ErrorKind, pin::Pin};

use futures::FutureExt;
use myriad_figure_edit::{EditRecord, Step};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

use super::{
    figure::{Enlarging, KeptEnlarged, enlarged_once, enlarging, upscaled},
    *,
};
use crate::{
    api::merope_rig::{edits, master::current_master, package::load_stored_manifest},
    services::{
        agent::merope,
        data_paths,
        media::{
            MediaActor, MediaAsset, MediaContext, MediaExposure, MediaService, MediaSource,
            NewMediaBytes, ServeOutcome, resolve_asset_id, resolve_private_asset,
        },
    },
};

/// The least pixels of the picture to one of the decomposition's canvas for
/// the head to be drawn from it (the import tool's own `FINER_LEAST`).
const FINE_ENOUGH: f64 = 1.8;
/// The longest an enlargement is waited for, all its tries together: it takes
/// about a minute, and the owner's other pictures wait behind it.
const LONGEST: Duration = Duration::from_secs(10 * 60);
/// As much as the Space's client takes of a picture (`see_through`).
const MAX_BYTES: usize = 32 * 1024 * 1024;

/// What the producer key of every finer picture begins with: only what has it
/// is this module's to delete.
const PRODUCED: &str = "merope-finer-picture:";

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

/// The producer key of the finer picture of the portrait of this digest.
fn produced(portrait: &str) -> String {
    format!("{PRODUCED}{portrait}")
}

/// Whether the directory a missing file would be in is there: where it is
/// not, the media may be away, not the one file.
async fn beside_others(path: &std::path::Path) -> bool {
    let Some(directory) = path.parent() else {
        return false;
    };
    tokio::fs::metadata(directory)
        .await
        .is_ok_and(|directory| directory.is_dir())
}

/// A portrait's finer picture among the site's private media, found again by
/// the portrait's own bytes.
struct Kept {
    db: DatabaseConnection,
    media: MediaService,
    user_id: i32,
    /// The portrait's address, and its bytes' digest.
    url: String,
    portrait: String,
}

impl Kept {
    fn of(db: DatabaseConnection, user_id: i32, (url, portrait): (&str, &[u8])) -> Self {
        Self {
            db,
            media: MediaService::from_data_paths(data_paths::paths()),
            user_id,
            url: url.to_owned(),
            portrait: input::sha256_hex(portrait),
        }
    }

    fn actor(&self) -> ApiResult<MediaActor> {
        MediaActor::admin(self.user_id).map_err(internal_error)
    }

    fn context(&self) -> ApiResult<MediaContext> {
        Ok(MediaContext::site(self.actor()?, MediaSource::Generated)
            .with_producer_key(produced(&self.portrait)))
    }

    /// The picture kept, its file there. One whose file is gone, or is not
    /// whole, is as good as none: its record is let go, so that it is made
    /// again. One whose file cannot be looked at now (no permission, a disk
    /// that fails, the media's directory away) is an error: it may be back.
    async fn asset(&self) -> ApiResult<Option<MediaAsset>> {
        let found = self
            .media
            .ready_by_producer(&self.db, &self.context()?)
            .await
            .map_err(internal_error)?;
        let Some(asset) = found else {
            return Ok(None);
        };
        let Some((path, _)) = self.file(&asset).await? else {
            return Err(internal_error("a finer picture's file is not served"));
        };
        let whole = match tokio::fs::metadata(&path).await {
            Ok(file) => file.is_file() && i64::try_from(file.len()) == Ok(asset.size),
            Err(error) => {
                if error.kind() != ErrorKind::NotFound || !beside_others(&path).await {
                    return Err(internal_error(error));
                }
                false
            }
        };
        if whole {
            return Ok(Some(asset));
        }
        self.let_go(&asset).await;
        Ok(None)
    }

    async fn let_go(&self, asset: &MediaAsset) {
        tracing::warn!(
            asset = asset.id,
            "a finer picture's file is gone or not whole; it is let go"
        );
        if let Err(error) = self.media.delete(&self.db, asset.id).await {
            tracing::warn!(%error, asset = asset.id, "a finer picture could not be let go");
        }
    }

    /// The producer key of the finer picture of the portrait worn now; None
    /// when there is no portrait.
    async fn worn(&self) -> ApiResult<Option<String>> {
        let worn = current_master(&self.db, MasterSlot::WornBust).await?;
        let Some(worn) = worn else {
            return Ok(None);
        };
        let owner = rig_jobs::Owner::Site {
            user_id: self.user_id,
        };
        let picture = PictureRef::SiteMedia { url: worn.asset_id };
        let portrait = load_picture(&owner, &picture).await?;
        Ok(Some(produced(&input::sha256_hex(&portrait.bytes))))
    }

    /// Only `figure_picture::KEEP` finer pictures stay: `newest`, the one of
    /// the portrait worn now however old it is, and the newest of the others.
    /// Nothing but what this module made is looked at, and what something
    /// refers to stays (`MediaService::delete`). Which portrait is worn not
    /// being told, nothing is deleted.
    async fn drop_older(&self, newest: &MediaAsset) -> ApiResult<()> {
        let worn = self.worn().await?.unwrap_or_default();
        let older = self
            .db
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT id FROM media_assets \
                 WHERE scope = 'site' AND source = 'generated' AND state = 'ready' \
                 AND starts_with(producer_key, $1) \
                 ORDER BY (id = $2 OR producer_key = $3) DESC, created_at DESC, id DESC OFFSET $4",
                [
                    PRODUCED.into(),
                    newest.id.into(),
                    worn.into(),
                    (figure_picture::KEEP as i64).into(),
                ],
            ))
            .await
            .map_err(internal_error)?;
        for row in older {
            let id: i32 = row.try_get("", "id").map_err(internal_error)?;
            if let Err(error) = self.media.delete(&self.db, id).await {
                tracing::warn!(%error, asset = id, "an older finer picture could not be deleted");
            }
        }
        Ok(())
    }

    async fn store(&self, picture: Vec<u8>) -> ApiResult<MediaAsset> {
        // The portrait it is of; none known (an older address) is no reason not to keep it.
        let portrait = resolve_asset_id(&self.db, &self.url).await.ok().flatten();
        let input = NewMediaBytes {
            max_bytes: MAX_BYTES,
            claimed_mime: "image/png".to_owned(),
            filename: "finer-picture".to_owned(),
            derived_from_id: portrait,
            exposure: MediaExposure::Private,
            bytes: picture.into(),
        };
        let (asset, _) = self
            .media
            .persist_ready_bytes(&self.db, self.context()?, input)
            .await
            .map_err(internal_error)?;
        if self.drop_older(&asset).await.is_err() {
            tracing::warn!("older finer pictures could not be looked up");
        }
        Ok(asset)
    }

    /// Where the asset's file is, and its type.
    async fn file(&self, asset: &MediaAsset) -> ApiResult<Option<(std::path::PathBuf, String)>> {
        let file = asset.url.rsplit('/').next().unwrap_or_default();
        let store = self.media.store();
        let found = resolve_private_asset(&self.db, store, asset.public_id, file, &self.actor()?)
            .await
            .map_err(internal_error)?;
        Ok(match found {
            ServeOutcome::File(file) => Some((file.path, file.mime)),
            _ => None,
        })
    }

    async fn read(&self) -> ApiResult<Option<(Vec<u8>, String)>> {
        let Some(asset) = self.asset().await? else {
            return Ok(None);
        };
        let Some((path, mime)) = self.file(&asset).await? else {
            return Ok(None);
        };
        // Gone since `asset` looked: there is none.
        Ok(tokio::fs::read(&path).await.ok().map(|bytes| (bytes, mime)))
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
    // One kept that cannot be looked at now is not made again over it.
    kept.asset().await.ok()?;
    let upscale = || client.upscale((portrait.bytes.to_vec(), portrait.media_type.clone()));
    let site = rig_jobs::Storage::site();
    enlarged_once(&site, &portrait.bytes, kept, in_time(upscaled(upscale))).await
}

/// What `making` comes to within `LONGEST`, its tries and the waits between
/// them included.
async fn in_time(making: impl Future<Output = Option<Vec<u8>>>) -> Option<Vec<u8>> {
    let made = tokio::time::timeout(LONGEST, making).await;
    made.unwrap_or_else(|_| {
        tracing::warn!("a portrait was not enlarged in time; there is no finer picture");
        None
    })
}

/// The finer picture of the bust a site's job is made from (its address and
/// picture), as work to go on beside the job (`beside`). None when there is
/// none to make.
pub(super) fn for_job(
    id: &str,
    db: &DatabaseConnection,
    user_id: i32,
    client: &see_through::SeeThroughClient,
    (url, portrait): (&str, &image_generation::ImageReference),
) -> Option<Making> {
    if finer_for(&portrait.bytes) != Finer::Enlarged {
        return None;
    }
    let kept = Kept::of(db.clone(), user_id, (url, &portrait.bytes));
    let (id, client, portrait) = (id.to_owned(), client.clone(), portrait.clone());
    Some(Box::pin(async move {
        let making = async { made(&kept, &client, &portrait).await.ok_or(()) };
        let _ = timed(&id, "finer-picture", making).await;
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

/// What the figure worn now has of a head painted over by hand, by the
/// package it was painted on. Built again at the other density, a painted
/// layer has other pixels and another size, and the edit record's `replace`
/// no longer applies: what the owner painted would be gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Painted {
    /// Nothing of the head.
    No,
    /// On a package made without the finer picture.
    AsDrawn,
    /// On one made with it.
    Fine,
}

fn painted_head(playback: &Value, atlas_width: u32, record: &EditRecord) -> Painted {
    let Some(layers) = playback["layers"].as_array() else {
        return Painted::No;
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
    let mut painted = Painted::No;
    for step in &record.steps {
        let Step::Replace { target, .. } = step else {
            continue;
        };
        if !of_head(target) && !taken_from(target).is_some_and(of_head) {
            continue;
        }
        match (named(target).and_then(density), plain) {
            (Some(density), Some(plain)) if density >= plain * 1.5 => painted = Painted::Fine,
            _ => return Painted::AsDrawn,
        }
    }
    painted
}

/// `painted_head` of the package the worn bust has now, made from the
/// portrait `master`.
async fn painted_on_worn(db: &DatabaseConnection, master: &str) -> ApiResult<Painted> {
    let persona = merope::get_persona(db).await.map_err(internal_error)?;
    let profile = persona.as_ref().and_then(|row| row.visual_profile.as_ref());
    let Some(worn) = myriad_merope::active_outfit_rig_asset_id(profile) else {
        return Ok(Painted::No);
    };
    // One that cannot be read has no record put on the new package either (`edits::bind_imported`).
    let Ok(worn) = load_stored_manifest(&worn).await else {
        return Ok(Painted::No);
    };
    let Some((_, record)) = edits::carried(&worn)? else {
        return Ok(Painted::No);
    };
    let (Some(playback), Some(atlas)) = (&worn.anime25d_playback, worn.textures.first()) else {
        return Ok(Painted::No);
    };
    Ok(if record.basis.source_master_asset_id == master {
        painted_head(playback, atlas.width, &record)
    } else {
        Painted::No
    })
}

/// Whether the worn bust's portrait at `master` went to the Space before to
/// be decomposed or fitted, as the site's own job records tell. Only then may
/// it go there again for a page that asked for no such job: a saved
/// enhancement may have been uploaded. A record is kept for
/// `rig_jobs::RETENTION`; past it, there is no telling.
async fn sent_before(db: &DatabaseConnection, master: &str) -> ApiResult<bool> {
    let sent = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT 1 AS sent FROM rig_jobs job JOIN rig_job_steps step ON step.job_id = job.id \
         WHERE job.owner_scope = 'site' AND job.input->>'outfitId' IS NULL \
         AND job.input->>'sourceMasterAssetId' = $1 \
         AND step.state = 'succeeded' AND starts_with(step.backend, 'hf_space') LIMIT 1",
        [master.into()],
    );
    let sent = db.query_one_raw(sent).await.map_err(internal_error)?;
    Ok(sent.is_some())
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
    /// Whether to have it enlarged when it is not kept, if the portrait went
    /// to the Space before (`sent_before`). Without, only what is there
    /// already is told of.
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
/// fetched: `get_finer_picture`), `making` (ask again), or `none`; with
/// `paintedFine` when the figure worn now has its head painted over on a fine
/// package, which one made without the finer picture would lose.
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
    let painted = painted_on_worn(&db, &asked.source_master_asset_id).await?;
    let state = |state: &str| {
        let mut stands = json!({ "state": state });
        if painted == Painted::Fine {
            stands["paintedFine"] = json!(true);
        }
        Ok(Json(stands))
    };
    let finer = finer_for(&portrait.bytes);
    if finer == Finer::None || painted == Painted::AsDrawn {
        return state("none");
    }
    if finer == Finer::Portrait {
        return state("original");
    }
    let master = &asked.source_master_asset_id;
    let kept = Kept::of(db, user_id, (master.as_str(), &portrait.bytes));
    match kept.asset().await {
        Ok(Some(_)) => return state("ready"),
        Ok(None) => {}
        // There, and not to be looked at now: none this time.
        Err(_) => return state("none"),
    }
    match enlarging(&rig_jobs::Storage::site(), &portrait.bytes) {
        Enlarging::UnderWay => return state("making"),
        Enlarging::FailedJustNow => return state("none"),
        Enlarging::Idle => {}
    }
    if !make || !sent_before(&kept.db, master).await? {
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
    let url = asked.source_master_asset_id.as_str();
    let kept = Kept::of(db, user_id, (url, &portrait.bytes));
    let found = kept.read().await.ok().flatten();
    let (picture, mime) = found.ok_or_else(missing)?;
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
