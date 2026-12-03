//! Every finished turn keys job kept whole: the master, the four turned
//! drawings, the five decompositions, the keys and the baked front PSD, with
//! what they were made with. A kept job can be downloaded, or fitted again
//! with the Space's current fit without drawing or decomposing anything. A
//! standing figure's job keyed its head as a bust: the master and the rest are
//! the head's, and the figure's own picture and decomposition are kept beside
//! them to put the head back into.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::services::rig_jobs::{Storage, remove_within};

/// A tenant's jobs kept for one picture; older ones are removed
/// (`prune_tenant`).
const TENANT_KEPT_PER_MASTER: usize = 2;
/// The site's kept jobs of one master (one portrait in one slot) past which
/// the owner is asked which to delete. None of the site's is ever removed
/// but by the owner: each is a package they may have kept on purpose, and
/// nothing on record tells one kept so from one a job left.
pub(super) const ADVISED_PER_MASTER: usize = 4;
const META: &str = "archive.json";
/// The files of a job, in the order the fit takes them.
pub(super) const TURNED: [&str; 4] = [
    "turned-0.png",
    "turned-1.png",
    "turned-2.png",
    "turned-3.png",
];
pub(super) const DECOMPOSITIONS: [&str; 5] = [
    "decomposition-0.psd",
    "decomposition-1.psd",
    "decomposition-2.psd",
    "decomposition-3.psd",
    "decomposition-4.psd",
];
pub(super) const KEYFORMS: &str = "keyforms.json";
pub(super) const BAKED: &str = "baked.psd";
pub(super) const FIGURE_DECOMPOSITION: &str = "figure.psd";

/// A standing figure whose head was keyed as a bust.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FigureMeta {
    /// The figure's picture in the archive.
    pub master: String,
    pub master_media_type: String,
    /// The head's box in the figure picture's pixels (x0, y0, x1, y1).
    pub crop_box: [i32; 4],
}

/// What a kept job was made from and with.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ArchiveMeta {
    pub id: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// None: the worn bust; Some: a full-body set.
    pub outfit_id: Option<String>,
    pub source_master_asset_id: String,
    pub source_generation_fingerprint: Option<String>,
    /// The kept job this one was fitted again from, if any.
    pub parent: Option<String>,
    /// The master's file in the archive (its type decides the extension).
    pub master: String,
    pub master_media_type: String,
    pub generation_provider: String,
    pub generation_model: String,
    pub prompts: Vec<String>,
    pub space: String,
    /// Sides drawn again after the Space's check ("plus", "minus", "up", "down").
    pub redrawn: Vec<String>,
    /// Bytes on disk, all files together.
    #[serde(default)]
    pub bytes: u64,
    /// A standing figure keyed by its head: the figure it goes back into.
    #[serde(default)]
    pub figure: Option<FigureMeta>,
    /// A figure's: the body motions keyed beside its head ("turn", "weight").
    /// None for a bust, and for figures kept before it was recorded.
    #[serde(default)]
    pub body_motions: Option<Vec<String>>,
    /// The picture the job was made from, width and height: what `canvas`
    /// places it in. None for a job that did not record it.
    #[serde(default)]
    pub picture_size: Option<[u32; 2]>,
    /// The baked PSD's canvas, width and height (the keys' too), as saved.
    #[serde(default)]
    pub canvas: Option<[u32; 2]>,
}

/// One job's files, in memory.
pub(super) struct ArchiveFiles {
    pub master: Vec<u8>,
    pub turned: [Vec<u8>; 4],
    pub decompositions: [Vec<u8>; 5],
    pub keyforms: Vec<u8>,
    pub baked: Vec<u8>,
    /// A standing figure keyed by its head: its picture and decomposition.
    pub figure: Option<FigureFiles>,
}

pub(super) struct FigureFiles {
    pub master: Vec<u8>,
    pub decomposition: Vec<u8>,
}

/// Where an owner's kept jobs are.
pub(super) fn archive_root(storage: &Storage) -> PathBuf {
    storage.root().join(ARCHIVE_DIR)
}

/// The directory under an owner's root its kept jobs are in.
const ARCHIVE_DIR: &str = "turn-archive";

/// Where the site's kept jobs are: the ones its pages list, download,
/// upload, delete and use again.
pub(super) fn site_root() -> PathBuf {
    archive_root(&Storage::site())
}

/// An id this module made: a timestamp and random hex, nothing that walks paths.
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_lowercase() || byte == b'-')
}

pub(super) fn new_id() -> String {
    let random = uuid::Uuid::new_v4().simple().to_string();
    format!(
        "{}-{}",
        crate::clock::now().format("%Y%m%d-%H%M%S"),
        &random[..8]
    )
}

fn master_file(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "master.jpg",
        "image/webp" => "master.webp",
        _ => "master.png",
    }
}

fn figure_file(media_type: &str) -> &'static str {
    match media_type {
        "image/jpeg" => "figure.jpg",
        "image/webp" => "figure.webp",
        _ => "figure.png",
    }
}

/// Writes a job whole in its owner's storage, kept from the start (an
/// archive handed in, no job's run), then prunes the owner's older ones
/// (`pruned_after`).
pub(super) async fn save(
    storage: &Storage,
    mut meta: ArchiveMeta,
    files: &ArchiveFiles,
) -> std::io::Result<String> {
    let id = save_in(&archive_root(storage), &mut meta, files, true).await?;
    pruned_after(storage, &meta).await;
    Ok(id)
}

/// A file in an archive a run wrote whose end has not named it yet: such an
/// archive is neither listed, nor counted or chosen by pruning, until it is
/// `recorded`; one left so past `UNRECORDED_GRACE` is settled by what job
/// records name (`settle_unrecorded`).
const UNRECORDED: &str = ".unrecorded";

/// How long an archive a run wrote may wait for its end to name it: far
/// past any run still ending.
const UNRECORDED_GRACE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Writes a job's run's archive whole in its owner's storage, as archive
/// `meta.id` (into a temporary directory of that id's, then renamed), not
/// yet recorded (`UNRECORDED`) and pruning nothing; `files` handed back. The
/// write runs on a task of its own: a run dropped while it writes (aborted
/// as lost) does not cut it short, so nothing is left half written; the
/// whole archive it leaves is unrecorded and settled by the job records
/// (`settle_unrecorded`).
pub(super) async fn write(
    storage: &Storage,
    mut meta: ArchiveMeta,
    files: ArchiveFiles,
) -> (std::io::Result<String>, ArchiveFiles) {
    let root = archive_root(storage);
    let writing = tokio::spawn(async move {
        let written = save_in(&root, &mut meta, &files, false).await;
        (written, files)
    });
    match writing.await {
        Ok(done) => done,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// How long a temporary directory a write was filling may be left before
/// the periodic sweep removes it (`prune_partials`): one only a process that
/// died while writing leaves, far past any write.
///
/// Its age is its modification time against this process's clock: this
/// assumes the data directory is a disk every process writing to it and
/// sweeping it shares one clock with (one machine, as today), which sets a
/// directory's time as entries are made in it. On storage that does not (a
/// network mount between hosts whose clocks drift, an object store that
/// keeps no such time), a write still under way could be read as stale.
pub(super) const PARTIAL_STALE: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// Whether `name` is a temporary directory a write fills (`.<name>.partial`).
pub(super) fn is_partial(name: &str) -> bool {
    name.starts_with('.') && name.ends_with(".partial")
}

/// The owner's archive directories left half written past `PARTIAL_STALE`
/// (their writer died), removed through the owner's guarded removal.
pub(super) async fn prune_partials(storage: &Storage) {
    let root = archive_root(storage);
    let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if is_partial(&name)
            && older_than(&entry.path(), PARTIAL_STALE).await
            && let Err(error) = storage.remove_within(&[ARCHIVE_DIR, &name]).await
        {
            tracing::warn!(%error, partial = %name, "a half-written turn keys archive could not be removed");
        }
    }
}

/// Whether `path` was last changed longer than `age` ago.
pub(super) async fn older_than(path: &Path, age: std::time::Duration) -> bool {
    tokio::fs::metadata(path)
        .await
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|elapsed| elapsed > age)
}

/// Archive `id`, named by its job's record now, kept as any other.
pub(super) async fn recorded(storage: &Storage, id: &str) -> std::io::Result<()> {
    if !valid_id(id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    match tokio::fs::remove_file(archive_root(storage).join(id).join(UNRECORDED)).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The owner's archives runs wrote whose end has not named them yet
/// (`UNRECORDED`), settled by the owner's job records: one a record of the
/// owner's names is kept at once (`recorded`: its run stopped between its
/// end and marking it); one none names is removed once it has waited
/// `UNRECORDED_GRACE` (a run may still be writing its end until then). One
/// whose records cannot be read is left for next time.
pub(super) async fn settle_unrecorded(db: &sea_orm::DatabaseConnection, storage: &Storage) {
    use sea_orm::ConnectionTrait;
    let root = archive_root(storage);
    let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
        return;
    };
    let scope = storage.owner_scope();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let id = entry.file_name().to_string_lossy().into_owned();
        let Some(waited) = tokio::fs::metadata(entry.path().join(UNRECORDED))
            .await
            .ok()
            .map(|meta| meta.modified().ok().and_then(|at| at.elapsed().ok()))
        else {
            continue;
        };
        if !valid_id(&id) {
            continue;
        }
        let named = db
            .query_one_raw(sea_orm::Statement::from_sql_and_values(
                sea_orm::DbBackend::Postgres,
                "SELECT EXISTS (SELECT 1 FROM rig_jobs WHERE result_ref = $1 AND owner_scope = $2) \
                 AS named",
                [result_ref(&id).into(), scope.clone().into()],
            ))
            .await
            .and_then(|row| row.map(|row| row.try_get::<bool>("", "named")).transpose());
        let settled = match named {
            Ok(Some(true)) => recorded(storage, &id).await,
            Ok(_) if waited.is_some_and(|waited| waited >= UNRECORDED_GRACE) => {
                remove(storage, &id).await.map(|_| ())
            }
            Ok(_) => continue,
            Err(error) => {
                tracing::warn!(%error, archive = %id, "whether a turn keys archive is recorded could not be read");
                continue;
            }
        };
        if let Err(error) = settled {
            tracing::warn!(%error, archive = %id, "an unrecorded turn keys archive could not be settled");
        }
    }
}

/// The owner's older jobs pruned now that `kept` is kept: a tenant's
/// (`prune_master`, `prune_tenant`); the site's are all kept, however many
/// (`ADVISED_PER_MASTER`).
pub(super) async fn pruned_after(storage: &Storage, kept: &ArchiveMeta) {
    if storage.tenant_id().is_some() {
        prune_master(storage, kept).await;
        prune_tenant(storage).await;
    }
}

/// Archive `id` removed from its owner's storage, through the owner's
/// guarded removal (`Storage::remove_within`).
pub(super) async fn remove(storage: &Storage, id: &str) -> std::io::Result<bool> {
    if !valid_id(id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    storage.remove_within(&[ARCHIVE_DIR, id]).await
}

/// The kept jobs of a tenant's at most: its newest, whatever their pictures.
pub(super) const TENANT_ARCHIVES_KEPT: usize = 20;

/// A tenant's kept jobs within `TENANT_ARCHIVES_KEPT`, and none kept past its
/// jobs' retention (`rig_jobs::RETENTION`); the site's are kept as they are.
/// A result the tenant fetches after its archive went answers as gone.
pub(super) async fn prune_tenant(storage: &Storage) {
    if storage.tenant_id().is_none() {
        return;
    }
    let root = archive_root(storage);
    let retained =
        chrono::Duration::from_std(crate::services::rig_jobs::RETENTION).unwrap_or_default();
    let oldest = crate::clock::now() - retained;
    for (index, meta) in list_in(&root).await.into_iter().enumerate() {
        if index >= TENANT_ARCHIVES_KEPT || meta.created_at < oldest {
            if let Err(error) = storage.remove_within(&[ARCHIVE_DIR, &meta.id]).await {
                tracing::warn!(%error, archive = %meta.id, "a tenant's old turn keys archive could not be removed");
            }
        }
    }
}

async fn save_in(
    root: &Path,
    meta: &mut ArchiveMeta,
    files: &ArchiveFiles,
    recorded: bool,
) -> std::io::Result<String> {
    meta.master = master_file(&meta.master_media_type).to_string();
    let mut entries: Vec<(String, &[u8])> = vec![(meta.master.clone(), &files.master)];
    entries.extend(
        TURNED
            .iter()
            .map(|name| (*name).to_owned())
            .zip(files.turned.iter().map(Vec::as_slice)),
    );
    entries.extend(
        DECOMPOSITIONS
            .iter()
            .map(|name| (*name).to_owned())
            .zip(files.decompositions.iter().map(Vec::as_slice)),
    );
    entries.push((KEYFORMS.to_owned(), &files.keyforms));
    entries.push((BAKED.to_owned(), &files.baked));
    if let (Some(figure), Some(kept)) = (meta.figure.as_mut(), files.figure.as_ref()) {
        figure.master = figure_file(&figure.master_media_type).to_string();
        entries.push((figure.master.clone(), &kept.master));
        entries.push((FIGURE_DECOMPOSITION.to_owned(), &kept.decomposition));
    }
    meta.bytes = entries.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    meta.canvas = psd_canvas(&files.baked);

    tokio::fs::create_dir_all(root).await?;
    let partial_name = format!(".{}.partial", meta.id);
    let partial = root.join(&partial_name);
    let _ = remove_within(root, &[&partial_name]).await;
    tokio::fs::create_dir_all(&partial).await?;
    let filled = async {
        if !recorded {
            tokio::fs::write(partial.join(UNRECORDED), b"").await?;
        }
        for (name, bytes) in &entries {
            tokio::fs::write(partial.join(name), bytes).await?;
        }
        #[cfg(test)]
        tests::held_writing(&meta.id).await;
        let json = serde_json::to_vec_pretty(meta).map_err(std::io::Error::other)?;
        tokio::fs::write(partial.join(META), json).await?;
        tokio::fs::rename(&partial, root.join(&meta.id)).await
    };
    // One that fails leaves nothing half written: its directory goes, once
    // nothing writes into it any more.
    if let Err(error) = filled.await {
        let _ = remove_within(root, &[&partial_name]).await;
        return Err(error);
    }
    Ok(meta.id.clone())
}

/// A PSD's canvas, width and height, from its header: `8BPS`, its version,
/// six reserved bytes and its channels, then its height and width.
pub(super) fn psd_canvas(psd: &[u8]) -> Option<[u32; 2]> {
    if !psd.starts_with(b"8BPS") {
        return None;
    }
    let at = |offset: usize| {
        psd.get(offset..offset + 4)
            .map(|bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")))
    };
    Some([at(18)?, at(14)?])
}

/// A tenant's jobs of `kept`'s picture past `TENANT_KEPT_PER_MASTER`, the
/// oldest, removed.
async fn prune_master(storage: &Storage, kept: &ArchiveMeta) {
    let mut same: Vec<ArchiveMeta> = list_in(&archive_root(storage))
        .await
        .into_iter()
        .filter(|meta| {
            meta.outfit_id == kept.outfit_id
                && meta.source_master_asset_id == kept.source_master_asset_id
        })
        .collect();
    same.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    for old in same.into_iter().skip(TENANT_KEPT_PER_MASTER) {
        if let Err(error) = storage.remove_within(&[ARCHIVE_DIR, &old.id]).await {
            tracing::warn!(%error, archive = %old.id, "old turn keys archive could not be removed");
        }
    }
}

/// Every kept job, newest first.
pub(super) async fn list() -> Vec<ArchiveMeta> {
    list_in(&site_root()).await
}

async fn list_in(root: &Path) -> Vec<ArchiveMeta> {
    let mut found = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(root).await else {
        return found;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !valid_id(&name)
            || tokio::fs::try_exists(entry.path().join(UNRECORDED))
                .await
                .unwrap_or(true)
        {
            continue;
        }
        if let Some(meta) = read_meta_in(root, &name).await {
            found.push(meta);
        }
    }
    found.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    found
}

/// How a job's record names the archive its result is kept in.
pub(super) fn result_ref(id: &str) -> String {
    format!("{RESULT_REF}{id}")
}

/// The archive a job's record names as where its result is kept.
pub(super) fn of_result_ref(result_ref: &str) -> Option<&str> {
    result_ref.strip_prefix(RESULT_REF)
}

const RESULT_REF: &str = "turn-archive:";

pub(super) async fn read_meta(storage: &Storage, id: &str) -> Option<ArchiveMeta> {
    read_meta_in(&archive_root(storage), id).await
}

async fn read_meta_in(root: &Path, id: &str) -> Option<ArchiveMeta> {
    if !valid_id(id) {
        return None;
    }
    let bytes = tokio::fs::read(root.join(id).join(META)).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// A kept job's inputs and outputs.
pub(super) async fn read_files(
    storage: &Storage,
    meta: &ArchiveMeta,
) -> std::io::Result<ArchiveFiles> {
    read_files_in(&archive_root(storage), meta).await
}

async fn read_files_in(root: &Path, meta: &ArchiveMeta) -> std::io::Result<ArchiveFiles> {
    let dir = root.join(&meta.id);
    let read = |name: &str| tokio::fs::read(dir.join(name));
    let mut turned: [Vec<u8>; 4] = Default::default();
    for (slot, name) in turned.iter_mut().zip(TURNED) {
        *slot = read(name).await?;
    }
    let mut decompositions: [Vec<u8>; 5] = Default::default();
    for (slot, name) in decompositions.iter_mut().zip(DECOMPOSITIONS) {
        *slot = read(name).await?;
    }
    let figure = match &meta.figure {
        Some(figure) => Some(FigureFiles {
            master: read(&figure.master).await?,
            decomposition: read(FIGURE_DECOMPOSITION).await?,
        }),
        None => None,
    };
    Ok(ArchiveFiles {
        master: read(&meta.master).await?,
        turned,
        decompositions,
        keyforms: read(KEYFORMS).await?,
        baked: read(BAKED).await?,
        figure,
    })
}

/// Where kept job `id`'s result is in `storage`: its baked PSD and its keys.
/// None for an id that is not one an archive is kept by.
pub(super) fn result_paths(storage: &Storage, id: &str) -> Option<(PathBuf, PathBuf)> {
    valid_id(id).then(|| {
        let dir = archive_root(storage).join(id);
        (dir.join(BAKED), dir.join(KEYFORMS))
    })
}

pub(super) async fn delete(id: &str) -> std::io::Result<bool> {
    if !valid_id(id) {
        return Ok(false);
    }
    remove_within(&site_root(), &[id]).await
}

/// A kept job as one zip (stored: PNG and PSD do not compress further).
pub(super) fn zip_blocking(id: &str) -> std::io::Result<Vec<u8>> {
    zip_in(&site_root(), id)
}

fn zip_in(root: &Path, id: &str) -> std::io::Result<Vec<u8>> {
    if !valid_id(id) {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    let dir = root.join(id);
    let mut names: Vec<String> = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name != UNRECORDED)
        .collect();
    names.sort();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .large_file(true);
    for name in names {
        zip.start_file(format!("{id}/{name}"), options)
            .map_err(std::io::Error::other)?;
        let mut file = std::fs::File::open(dir.join(&name))?;
        std::io::copy(&mut file, &mut zip)?;
    }
    Ok(zip.finish().map_err(std::io::Error::other)?.into_inner())
}

/// A kept job as one uploaded zip (`zip_in`'s, or the same files zipped
/// again), arriving in pieces: kept beside the archives, under a name the
/// listing passes over, until it is read back.
pub(super) fn upload_path(upload: &str) -> Option<PathBuf> {
    valid_id(upload).then(|| site_root().join(upload_name(upload)))
}

fn upload_name(upload: &str) -> String {
    format!(".upload-{upload}.zip")
}

/// Upload `upload` (`upload_path`) removed, through `remove_within`.
pub(super) async fn remove_upload(upload: &str) {
    if valid_id(upload) {
        let _ = remove_within(&site_root(), &[&upload_name(upload)]).await;
    }
}

/// Largest upload taken (and all its files read out), and largest file in it.
pub(super) const UPLOAD_MAX: u64 = 1024 * 1024 * 1024;
const UPLOAD_FILE_MAX: u64 = 512 * 1024 * 1024;
/// An upload not finished within this long is dropped.
const UPLOAD_STALE: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);

/// Drops uploads left unfinished.
pub(super) async fn prune_uploads() {
    let Ok(mut entries) = tokio::fs::read_dir(site_root()).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = entry
            .metadata()
            .await
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > UPLOAD_STALE);
        if name.starts_with(".upload-") && stale {
            let _ = remove_within(&site_root(), &[&name]).await;
        }
    }
}

/// An uploaded kept job read back: its files under one folder (or none),
/// checked to be what a job keeps. Other entries (a desktop's own, as
/// `__MACOSX/`) are passed over. The error says what is wrong with it.
pub(super) fn unpack_blocking(path: &Path) -> Result<(ArchiveMeta, ArchiveFiles), String> {
    use std::io::Read;

    let file = std::fs::File::open(path).map_err(|_| "The upload could not be read".to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "The upload is not a zip".to_string())?;
    let mut found: std::collections::HashMap<String, Vec<usize>> = Default::default();
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|_| "The zip could not be read".to_string())?;
        let name = entry
            .name()
            .map_err(|_| "The zip could not be read".to_string())?;
        if entry.is_dir() || name.starts_with("__MACOSX/") {
            continue;
        }
        let base = name.rsplit('/').next().unwrap_or(&name).to_string();
        found.entry(base).or_default().push(index);
    }
    let mut total = 0u64;
    let mut read = |name: &str| -> Result<Vec<u8>, String> {
        let index = match found.get(name).map(Vec::as_slice) {
            Some([index]) => *index,
            Some(_) => return Err(format!("The zip holds more than one {name}")),
            None => return Err(format!("The zip is missing {name}")),
        };
        let entry = zip
            .by_index(index)
            .map_err(|_| format!("{name} could not be read"))?;
        let mut bytes = Vec::new();
        entry
            .take(UPLOAD_FILE_MAX + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| format!("{name} could not be read"))?;
        total += bytes.len() as u64;
        if bytes.len() as u64 > UPLOAD_FILE_MAX || total > UPLOAD_MAX {
            return Err(format!("{name} is too large"));
        }
        Ok(bytes)
    };
    let psd = |name: &str, bytes: Vec<u8>| {
        if bytes.starts_with(b"8BPS") {
            Ok(bytes)
        } else {
            Err(format!("{name} is not a PSD"))
        }
    };
    let png = |name: &str, bytes: Vec<u8>| {
        if bytes.starts_with(b"\x89PNG") {
            Ok(bytes)
        } else {
            Err(format!("{name} is not a PNG"))
        }
    };
    let known = |media_type: &str| matches!(media_type, "image/png" | "image/jpeg" | "image/webp");

    let meta: ArchiveMeta =
        serde_json::from_slice(&read(META)?).map_err(|_| format!("{META} is not a kept job's"))?;
    if !known(&meta.master_media_type) {
        return Err(format!("{META} names an unsupported picture"));
    }
    let master = read(master_file(&meta.master_media_type))?;
    let mut turned: [Vec<u8>; 4] = Default::default();
    for (slot, name) in turned.iter_mut().zip(TURNED) {
        *slot = png(name, read(name)?)?;
    }
    let mut decompositions: [Vec<u8>; 5] = Default::default();
    for (slot, name) in decompositions.iter_mut().zip(DECOMPOSITIONS) {
        *slot = psd(name, read(name)?)?;
    }
    let keyforms = read(KEYFORMS)?;
    if !serde_json::from_slice::<serde_json::Value>(&keyforms).is_ok_and(|keys| keys.is_object()) {
        return Err(format!("{KEYFORMS} holds no keys"));
    }
    let baked = psd(BAKED, read(BAKED)?)?;
    let figure = match &meta.figure {
        Some(figure) if !known(&figure.master_media_type) => {
            return Err(format!("{META} names an unsupported picture"));
        }
        Some(figure) => Some(FigureFiles {
            master: read(figure_file(&figure.master_media_type))?,
            decomposition: psd(FIGURE_DECOMPOSITION, read(FIGURE_DECOMPOSITION)?)?,
        }),
        None => None,
    };
    Ok((
        meta,
        ArchiveFiles {
            master,
            turned,
            decompositions,
            keyforms,
            baked,
            figure,
        },
    ))
}

/// Whether two pictures are the same drawing: alike when both are brought
/// to one small size over white, so a copy saved again or enlarged still is,
/// another portrait is not.
pub(super) fn same_picture(a: &[u8], b: &[u8]) -> bool {
    const SIDE: u32 = 64;
    let small = |bytes: &[u8]| {
        let picture = image::load_from_memory(bytes).ok()?.to_rgba8();
        let aspect = picture.width() as f64 / picture.height().max(1) as f64;
        let small =
            image::imageops::resize(&picture, SIDE, SIDE, image::imageops::FilterType::Triangle);
        Some((aspect, small))
    };
    let (Some((aspect_a, a)), Some((aspect_b, b))) = (small(a), small(b)) else {
        return false;
    };
    if (aspect_a / aspect_b - 1.0).abs() > 0.02 {
        return false;
    }
    let over_white = |pixel: &image::Rgba<u8>, channel: usize| {
        let alpha = pixel[3] as f64 / 255.0;
        pixel[channel] as f64 * alpha + 255.0 * (1.0 - alpha)
    };
    let difference: f64 = a
        .pixels()
        .zip(b.pixels())
        .map(|(a, b)| {
            (0..3)
                .map(|channel| (over_white(a, channel) - over_white(b, channel)).abs())
                .sum::<f64>()
        })
        .sum();
    difference / (SIDE * SIDE * 3) as f64 <= 3.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(tag: u8) -> ArchiveFiles {
        ArchiveFiles {
            master: vec![tag; 3],
            turned: std::array::from_fn(|i| vec![tag, i as u8]),
            decompositions: std::array::from_fn(|i| vec![tag, 10 + i as u8]),
            keyforms: b"{\"canvas\":[1,1],\"keyforms\":{}}".to_vec(),
            baked: vec![tag; 5],
            figure: None,
        }
    }

    fn meta(master: &str, seconds: i64) -> ArchiveMeta {
        ArchiveMeta {
            id: format!("20261008-0000{seconds:02}-abcdef{seconds:02}"),
            created_at: chrono::DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap(),
            outfit_id: None,
            source_master_asset_id: master.into(),
            source_generation_fingerprint: None,
            parent: None,
            master: String::new(),
            master_media_type: "image/png".into(),
            generation_provider: "openai".into(),
            generation_model: "gpt-image".into(),
            prompts: vec!["p".into()],
            space: "owner/space".into(),
            redrawn: vec![],
            bytes: 0,
            figure: None,
            body_motions: None,
            picture_size: None,
            canvas: None,
        }
    }

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "turn-archive-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn a_tenant_keeps_its_newest_archives_only_and_none_past_retention() {
        let tenant = Storage::tenant(
            &crate::services::rig_jobs::TenantId::parse(&format!(
                "ten_{}",
                uuid::Uuid::new_v4().simple()
            ))
            .unwrap(),
        );
        let root = archive_root(&tenant);
        let now = crate::clock::now().timestamp();
        // Of distinct pictures each, so that keeping two per picture keeps them all.
        for n in 0..(TENANT_ARCHIVES_KEPT as i64 + 3) {
            let mut kept = meta(&format!("supplied:{n}"), n);
            kept.id = format!("20261008-0000{n:02}-abcdef{n:02}");
            kept.created_at = chrono::DateTime::from_timestamp(now - 1000 + n, 0).unwrap();
            save_in(&root, &mut kept, &files(n as u8), true)
                .await
                .unwrap();
        }
        let mut old = meta("supplied:old", 99);
        old.created_at = chrono::DateTime::from_timestamp(now - 100 * 24 * 3600, 0).unwrap();
        save_in(&root, &mut old, &files(9), true).await.unwrap();
        prune_tenant(&tenant).await;
        let left = list_in(&root).await;
        assert_eq!(left.len(), TENANT_ARCHIVES_KEPT);
        assert!(left.iter().all(|meta| meta.id != old.id), "past retention");
        assert!(
            left.iter().any(|meta| meta.source_master_asset_id
                == format!("supplied:{}", TENANT_ARCHIVES_KEPT + 2)),
            "the newest stay"
        );
        // The site's archives are kept as they are.
        let site = Storage::site();
        prune_tenant(&site).await;
        std::fs::remove_dir_all(tenant.root()).unwrap();
    }

    #[tokio::test]
    async fn a_job_is_kept_whole_and_read_back_as_written() {
        let root = scratch();
        let mut kept = meta("/media/assets/a/master.png", 1);
        let id = save_in(&root, &mut kept, &files(7), true).await.unwrap();
        let read = read_meta_in(&root, &id).await.unwrap();
        assert_eq!(read.master, "master.png");
        assert_eq!(read.bytes, 3 + 4 * 2 + 5 * 2 + 30 + 5);
        let back = read_files_in(&root, &read).await.unwrap();
        assert_eq!(back.turned[2], vec![7, 2]);
        assert_eq!(back.decompositions[4], vec![7, 14]);
        let zip = zip_in(&root, &id).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        assert_eq!(
            archive.len(),
            13,
            "master, 4 drawings, 5 decompositions, keys, baked, meta"
        );
        assert!(archive.by_name(&format!("{id}/baked.psd")).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn a_figure_keyed_by_its_head_keeps_the_figure_beside_it() {
        let root = scratch();
        let mut kept = meta("/media/assets/a/figure.png", 1);
        kept.figure = Some(FigureMeta {
            master: String::new(),
            master_media_type: "image/webp".into(),
            crop_box: [-4, 2, 371, 502],
        });
        let mut made = files(7);
        made.figure = Some(FigureFiles {
            master: vec![9; 4],
            decomposition: vec![9; 6],
        });
        let id = save_in(&root, &mut kept, &made, true).await.unwrap();
        let read = read_meta_in(&root, &id).await.unwrap();
        let figure = read.figure.clone().unwrap();
        assert_eq!(figure.master, "figure.webp");
        assert_eq!(figure.crop_box, [-4, 2, 371, 502]);
        assert_eq!(read.bytes, 3 + 4 * 2 + 5 * 2 + 30 + 5 + 4 + 6);
        let back = read_files_in(&root, &read).await.unwrap().figure.unwrap();
        assert_eq!((back.master, back.decomposition), (vec![9; 4], vec![9; 6]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn the_sites_jobs_are_all_kept_and_a_tenants_only_its_two_newest_of_a_picture() {
        let site = Storage::site();
        let master = format!("/m/{}.png", uuid::Uuid::new_v4().simple());
        let mut saved = Vec::new();
        for seconds in 1..=(ADVISED_PER_MASTER as i64 + 2) {
            let made = ArchiveMeta {
                id: new_id(),
                ..meta(&master, seconds)
            };
            saved.push(save(&site, made, &files(1)).await.unwrap());
        }
        let kept: Vec<_> = list_in(&site_root())
            .await
            .into_iter()
            .filter(|meta| meta.source_master_asset_id == master)
            .map(|meta| meta.id)
            .collect();
        assert_eq!(
            kept.len(),
            saved.len(),
            "past the advised count, none of the site's goes"
        );
        for id in &saved {
            remove_within(&site_root(), &[id]).await.unwrap();
        }
        let tenant = Storage::tenant(
            &crate::services::rig_jobs::TenantId::parse(&format!(
                "ten_{}",
                uuid::Uuid::new_v4().simple()
            ))
            .unwrap(),
        );
        let now = crate::clock::now().timestamp();
        for n in 1..=3 {
            let mut made = meta("supplied:one", n);
            made.created_at = chrono::DateTime::from_timestamp(now - 100 + n, 0).unwrap();
            save(&tenant, made, &files(1)).await.unwrap();
        }
        let left = list_in(&archive_root(&tenant)).await;
        assert_eq!(left.len(), TENANT_KEPT_PER_MASTER);
        assert!(
            !left.iter().any(|meta| meta.id.ends_with("abcdef01")),
            "the tenant's oldest of it went"
        );
        std::fs::remove_dir_all(tenant.root()).unwrap();
    }

    #[tokio::test]
    async fn an_archive_no_record_names_is_never_listed_nor_kept_over_one_and_is_settled_by_its_owners_records()
     {
        use sea_orm::ConnectionTrait;
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        let schema = crate::db::IsolatedSchema::migrated(&url, "rig_archive_unrecorded").await;
        let tenant = Storage::tenant(
            &crate::services::rig_jobs::TenantId::parse(&format!(
                "ten_{}",
                uuid::Uuid::new_v4().simple()
            ))
            .unwrap(),
        );
        let root = archive_root(&tenant);
        // Two archives the jobs' records name, the older first.
        let mut recorded_ids = Vec::new();
        for n in 1..=2 {
            let made = ArchiveMeta {
                id: new_id(),
                ..meta("supplied:one", n)
            };
            recorded_ids.push(write(&tenant, made, files(1)).await.0.unwrap());
            recorded(&tenant, recorded_ids.last().unwrap())
                .await
                .unwrap();
        }
        // Two that runs wrote and no end named, newer than both.
        let mut orphans = Vec::new();
        for n in 3..=4 {
            let made = ArchiveMeta {
                id: new_id(),
                ..meta("supplied:one", n)
            };
            orphans.push(write(&tenant, made, files(1)).await.0.unwrap());
        }
        pruned_after(&tenant, &meta("supplied:one", 2)).await;
        // Neither is listed, nor counted, nor chosen over the recorded ones.
        let listed: Vec<_> = list_in(&root)
            .await
            .into_iter()
            .map(|meta| meta.id)
            .collect();
        assert_eq!(listed.len(), 2);
        assert!(
            recorded_ids.iter().all(|id| listed.contains(id)),
            "{listed:?}"
        );
        assert!(orphans.iter().all(|id| root.join(id).is_dir()));
        // A package of one carries nothing of its marking.
        let zipped = zip_in(&root, &orphans[0]).unwrap();
        assert!(!String::from_utf8_lossy(&zipped).contains(UNRECORDED));
        let listed = || async {
            list_in(&root)
                .await
                .into_iter()
                .map(|meta| meta.id)
                .collect::<Vec<_>>()
        };
        let named_by = |scope: String| {
            let (db, id) = (schema.db.clone(), orphans[0].clone());
            async move {
                db.execute_unprepared(&format!(
                    "INSERT INTO rig_jobs (id, kind, caller, owner_scope, input, ledger_task_id, \
                     state, result_ref) VALUES ('{}', 'plain', 'x', '{scope}', '{{}}', 'rig-job:x', \
                     'succeeded', '{}')",
                    uuid::Uuid::new_v4().simple(),
                    result_ref(&id)
                ))
                .await
                .unwrap();
            }
        };
        // None names them: within their grace they wait.
        settle_unrecorded(&schema.db, &tenant).await;
        assert!(orphans.iter().all(|id| root.join(id).is_dir()));
        // Another owner's record naming one does not make it this owner's.
        named_by("tenant:ten_someone_else".into()).await;
        settle_unrecorded(&schema.db, &tenant).await;
        assert!(!listed().await.contains(&orphans[0]));
        // Its own owner's record naming it: kept and listed at once, grace or not.
        named_by(tenant.owner_scope()).await;
        settle_unrecorded(&schema.db, &tenant).await;
        assert!(listed().await.contains(&orphans[0]));
        // The one none names is removed once its grace is over.
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(root.join(&orphans[1]).join(UNRECORDED))
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        settle_unrecorded(&schema.db, &tenant).await;
        assert!(!root.join(&orphans[1]).exists());
        assert!(recorded_ids.iter().all(|id| root.join(id).is_dir()));
        std::fs::remove_dir_all(tenant.root()).unwrap();
        schema.drop().await;
    }

    /// Writes held after their files and before their record and rename,
    /// by archive id, then let go (`held_writing`).
    static HELD_WRITES: std::sync::LazyLock<
        std::sync::Mutex<
            std::collections::HashMap<
                String,
                (
                    std::sync::Arc<tokio::sync::Notify>,
                    std::sync::Arc<tokio::sync::Notify>,
                ),
            >,
        >,
    > = std::sync::LazyLock::new(Default::default);

    /// A write of archive `id` held once when a test asked so.
    pub(super) async fn held_writing(id: &str) {
        let held = HELD_WRITES.lock().unwrap().remove(id);
        if let Some((held, go)) = held {
            held.notify_one();
            go.notified().await;
        }
    }

    fn tenant_storage() -> Storage {
        Storage::tenant(
            &crate::services::rig_jobs::TenantId::parse(&format!(
                "ten_{}",
                uuid::Uuid::new_v4().simple()
            ))
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_write_whose_run_is_dropped_part_way_is_written_whole_and_left_unrecorded() {
        let tenant = tenant_storage();
        let root = archive_root(&tenant);
        let made = ArchiveMeta {
            id: new_id(),
            ..meta("supplied:one", 1)
        };
        let id = made.id.clone();
        let (held, go) = (
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(tokio::sync::Notify::new()),
        );
        HELD_WRITES
            .lock()
            .unwrap()
            .insert(id.clone(), (held.clone(), go.clone()));
        let run = tokio::spawn({
            let tenant = tenant.clone();
            async move { write(&tenant, made, files(1)).await.0 }
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), held.notified())
            .await
            .expect("its files written, its rename not yet");
        // Its run is dropped there, as one aborted as lost is.
        run.abort();
        let _ = run.await;
        go.notify_one();
        let mut whole = false;
        for _ in 0..200 {
            if root.join(&id).join(META).is_file() {
                whole = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(whole, "written to its end");
        assert!(!root.join(format!(".{id}.partial")).exists());
        // Left for the job records to settle: neither listed nor counted.
        assert!(root.join(&id).join(UNRECORDED).is_file());
        assert!(list_in(&root).await.is_empty());
        std::fs::remove_dir_all(tenant.root()).unwrap();
    }

    #[tokio::test]
    async fn a_half_written_archive_or_result_left_past_its_time_is_swept() {
        let tenant = tenant_storage();
        let archives = archive_root(&tenant);
        let results = tenant.root().join("turn-results");
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let mut made = Vec::new();
        for dir in [&archives, &results] {
            for (name, aged) in [(".stale.partial", true), (".fresh.partial", false)] {
                let path = dir.join(name);
                std::fs::create_dir_all(&path).unwrap();
                if aged {
                    std::fs::File::open(&path)
                        .unwrap()
                        .set_modified(old)
                        .unwrap();
                }
                made.push((path, aged));
            }
        }
        prune_partials(&tenant).await;
        super::super::results::prune(&tenant).await;
        for (path, aged) in made {
            assert_eq!(path.exists(), !aged, "{}", path.display());
        }
        std::fs::remove_dir_all(tenant.root()).unwrap();
    }

    fn kept_files() -> ArchiveFiles {
        let psd = |tag: u8| [b"8BPS".as_slice(), &[tag]].concat();
        let png = |tag: u8| [b"\x89PNG".as_slice(), &[tag]].concat();
        ArchiveFiles {
            master: vec![1; 3],
            turned: std::array::from_fn(|i| png(i as u8)),
            decompositions: std::array::from_fn(|i| psd(i as u8)),
            keyforms: b"{\"canvas\":[1,1],\"keyforms\":{}}".to_vec(),
            baked: psd(9),
            figure: None,
        }
    }

    fn zip_of(entries: &[(String, Vec<u8>)]) -> PathBuf {
        let path = scratch().join("upload.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[tokio::test]
    async fn a_downloaded_job_uploaded_again_reads_back_whole() {
        let root = scratch();
        let id = save_in(&root, &mut meta("/m/one.png", 1), &kept_files(), true)
            .await
            .unwrap();
        let path = root.join("upload.zip");
        std::fs::write(&path, zip_in(&root, &id).unwrap()).unwrap();
        let (read, files) = unpack_blocking(&path).unwrap();
        assert_eq!(read.id, id);
        assert_eq!(files.master, vec![1; 3]);
        assert_eq!(files.decompositions[3], b"8BPS\x03");
        assert!(files.figure.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_job_zipped_again_on_a_desktop_still_reads() {
        let made = kept_files();
        let json = serde_json::to_vec(&meta("/m/one.png", 1)).unwrap();
        let mut entries = vec![
            ("kept/archive.json".to_string(), json),
            ("kept/master.png".to_string(), made.master),
            ("kept/keyforms.json".to_string(), made.keyforms),
            ("kept/baked.psd".to_string(), made.baked),
            ("__MACOSX/kept/._baked.psd".to_string(), vec![0; 4]),
        ];
        for (name, bytes) in TURNED.iter().zip(made.turned) {
            entries.push((format!("kept/{name}"), bytes));
        }
        for (name, bytes) in DECOMPOSITIONS.iter().zip(made.decompositions) {
            entries.push((format!("kept/{name}"), bytes));
        }
        let (_, files) = unpack_blocking(&zip_of(&entries)).unwrap();
        assert_eq!(files.baked, b"8BPS\x09");

        entries.retain(|(name, _)| !name.ends_with("decomposition-2.psd"));
        let missing = unpack_blocking(&zip_of(&entries)).err().unwrap();
        assert!(missing.contains("decomposition-2.psd"), "{missing}");
        entries.push(("kept/decomposition-2.psd".into(), b"GIF89a".to_vec()));
        let wrong = unpack_blocking(&zip_of(&entries)).err().unwrap();
        assert!(wrong.contains("not a PSD"), "{wrong}");
    }

    #[test]
    fn anything_but_a_zip_is_refused() {
        let path = scratch().join("upload.zip");
        std::fs::write(&path, b"not a zip").unwrap();
        assert_eq!(
            unpack_blocking(&path).err().unwrap(),
            "The upload is not a zip"
        );
    }

    fn picture(
        width: u32,
        height: u32,
        paint: impl Fn(u32, u32) -> [u8; 4],
        format: image::ImageFormat,
    ) -> Vec<u8> {
        let picture = image::RgbaImage::from_fn(width, height, |x, y| image::Rgba(paint(x, y)));
        let mut bytes = Vec::new();
        let picture = if format == image::ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(picture).to_rgb8())
        } else {
            image::DynamicImage::ImageRgba8(picture)
        };
        picture
            .write_to(&mut std::io::Cursor::new(&mut bytes), format)
            .unwrap();
        bytes
    }

    #[test]
    fn the_same_drawing_saved_again_or_enlarged_is_the_same_picture() {
        let girl = |scale: u32| {
            move |x: u32, y: u32| {
                let (x, y) = (x / scale, y / scale);
                if (x as i32 - 40).pow(2) + (y as i32 - 50).pow(2) < 900 {
                    [230, 180, 170, 255]
                } else if y > 70 {
                    [40, 60, 120, 255]
                } else {
                    [255, 255, 255, 0]
                }
            }
        };
        let master = picture(80, 120, girl(1), image::ImageFormat::Png);
        assert!(same_picture(&master, &master));
        assert!(same_picture(
            &master,
            &picture(80, 120, girl(1), image::ImageFormat::Jpeg)
        ));
        assert!(same_picture(
            &master,
            &picture(160, 240, girl(2), image::ImageFormat::Png)
        ));
        let other = picture(
            80,
            120,
            |x, _| {
                if x < 40 {
                    [20, 20, 20, 255]
                } else {
                    [255, 255, 255, 0]
                }
            },
            image::ImageFormat::Png,
        );
        assert!(!same_picture(&master, &other));
        assert!(
            !same_picture(
                &master,
                &picture(120, 120, girl(1), image::ImageFormat::Png)
            ),
            "another shape"
        );
        assert!(!same_picture(&master, b"not a picture"));
    }

    #[test]
    fn ids_that_could_walk_paths_are_refused() {
        assert!(valid_id("20261008-101010-abcd1234"));
        assert!(!valid_id("../etc"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(""));
        assert!(valid_id(&new_id()));
    }
}
