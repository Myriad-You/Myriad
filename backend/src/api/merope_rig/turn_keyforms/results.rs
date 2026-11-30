//! 不进存档的结果：站点的 plain 拆层（本来就不存档），以及该存档却没存成的结果。做完时写进
//! 主人存储的 `turn-results/<任务 id>-<第几次>/`（烘焙后的 PSD 和关键形；每一次跑写自己的那份，
//! 连写到一半的临时目录也是它自己的），任务记录上记 `turn-result:<任务 id>-<第几次>`，所以别的
//! 进程、重启后的进程也能按记录交出结果。结束没写成这一次跑的（任务已经被别的跑接走、已经结束）
//! 那份，由写它的那次跑删掉，别人的不动。它们不是存档：存档列表不列、不能下载或重做拟合；写下
//! `KEPT` 之后删掉（每写成一份时清一遍它主人的，另外跟着每十分钟的清理清一遍站点和每个租户的），
//! 之后按 id 再问就和结果不在了一样。

use std::{path::PathBuf, time::Duration};

use super::archive::{BAKED, KEYFORMS, valid_id};
use crate::services::rig_jobs::Storage;

/// How long a result kept here is kept after its job ended: past the day a
/// page that left mid-job comes back within, short of what a saved package is.
pub(super) const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// The directory under an owner's root these results are in.
const DIR: &str = "turn-results";

const RESULT_REF: &str = "turn-result:";

/// The name run `epoch` of job `job_id` keeps its result here under: its own,
/// no other run's.
pub(super) fn name_of(job_id: &str, epoch: i32) -> String {
    format!("{job_id}-{epoch}")
}

/// How a job's record names a result kept here as `name`.
pub(super) fn result_ref(name: &str) -> String {
    format!("{RESULT_REF}{name}")
}

/// The name of the result a record's `result_ref` names as kept here.
pub(super) fn of_result_ref(result_ref: &str) -> Option<&str> {
    result_ref.strip_prefix(RESULT_REF)
}

/// Where the result kept as `name` is in `storage`: its baked PSD and its keys.
pub(super) fn paths(storage: &Storage, name: &str) -> Option<(PathBuf, PathBuf)> {
    valid_id(name).then(|| {
        let dir = storage.root().join(DIR).join(name);
        (dir.join(BAKED), dir.join(KEYFORMS))
    })
}

/// A result written whole in `storage` as `name` (into a temporary
/// directory of that name's, then renamed), pruning nothing; the bytes
/// handed back. The write runs on a task of its own: a run dropped while it
/// writes does not cut it short, so nothing is left half written; a whole
/// result no record names goes with `prune`.
pub(super) async fn save(
    storage: &Storage,
    name: &str,
    baked: Vec<u8>,
    keyforms: Vec<u8>,
) -> (std::io::Result<()>, Vec<u8>, Vec<u8>) {
    let (storage, name) = (storage.clone(), name.to_owned());
    let writing = tokio::spawn(async move {
        let written = save_now(&storage, &name, &baked, &keyforms).await;
        (written, baked, keyforms)
    });
    match writing.await {
        Ok(done) => done,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

async fn save_now(
    storage: &Storage,
    name: &str,
    baked: &[u8],
    keyforms: &[u8],
) -> std::io::Result<()> {
    if !valid_id(name) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let root = storage.root().join(DIR);
    tokio::fs::create_dir_all(&root).await?;
    // Written only into a directory of the owner's own, never through a link.
    if tokio::fs::symlink_metadata(&root)
        .await?
        .file_type()
        .is_symlink()
    {
        return Err(std::io::Error::other(format!(
            "{} is a symlink",
            root.display()
        )));
    }
    let partial_name = format!(".{name}.partial");
    let partial = root.join(&partial_name);
    let _ = storage.remove_within(&[DIR, &partial_name]).await;
    tokio::fs::create_dir_all(&partial).await?;
    let filled = async {
        tokio::fs::write(partial.join(BAKED), baked).await?;
        tokio::fs::write(partial.join(KEYFORMS), keyforms).await?;
        tokio::fs::rename(&partial, root.join(name)).await
    };
    // One that fails leaves nothing half written.
    if let Err(error) = filled.await {
        let _ = storage.remove_within(&[DIR, &partial_name]).await;
        return Err(error);
    }
    Ok(())
}

/// The result kept as `name` removed, through the owner's guarded removal.
pub(super) async fn remove(storage: &Storage, name: &str) -> std::io::Result<bool> {
    if !valid_id(name) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    storage.remove_within(&[DIR, name]).await
}

/// The owner's results kept past `KEPT`, and pieces left unfinished as long,
/// removed through the owner's guarded removal (`Storage::remove_within`),
/// which refuses a symlink anywhere from the owner's root down: what a link
/// at `turn-results` points at is never removed.
pub(super) async fn prune(storage: &Storage) {
    let root = storage.root().join(DIR);
    let Ok(mut entries) = tokio::fs::read_dir(&root).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        // A half-written one (its writer died) goes sooner.
        let kept_for = if super::archive::is_partial(&name) {
            super::archive::PARTIAL_STALE
        } else {
            KEPT
        };
        if super::archive::older_than(&entry.path(), kept_for).await
            && let Err(error) = storage.remove_within(&[DIR, &name]).await
        {
            tracing::warn!(%error, result = %name, "a turn keys result past its keeping could not be removed");
        }
    }
}
