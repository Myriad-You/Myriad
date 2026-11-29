//! 不进存档的结果：站点的 plain 拆层（本来就不存档），以及该存档却没存成的结果。做完时写进
//! 主人存储的 `turn-results/<任务 id>/`（烘焙后的 PSD 和关键形），任务记录上记
//! `turn-result:<任务 id>`，所以别的进程、重启后的进程也能按记录交出结果。它们不是存档：
//! 存档列表不列、不能下载或重做拟合；写下 `KEPT` 之后删掉（每写一份时清一遍它主人的，另外
//! 跟着每十分钟的清理清一遍站点和每个租户的），之后按 id 再问就和结果不在了一样。

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use super::archive::{BAKED, KEYFORMS, valid_id};
use crate::services::rig_jobs::Storage;

/// How long a result kept here is kept after its job ended: past the day a
/// page that left mid-job comes back within, short of what a saved package is.
pub(super) const KEPT: Duration = Duration::from_secs(24 * 60 * 60);

/// The directory under an owner's root these results are in.
const DIR: &str = "turn-results";

const RESULT_REF: &str = "turn-result:";

/// How a job's record names its result kept here.
pub(super) fn result_ref(job_id: &str) -> String {
    format!("{RESULT_REF}{job_id}")
}

/// The job whose result a record's `result_ref` names as kept here.
pub(super) fn of_result_ref(result_ref: &str) -> Option<&str> {
    result_ref.strip_prefix(RESULT_REF)
}

/// Where job `job_id`'s result is in `storage`: its baked PSD and its keys.
pub(super) fn paths(storage: &Storage, job_id: &str) -> Option<(PathBuf, PathBuf)> {
    valid_id(job_id).then(|| {
        let dir = storage.root().join(DIR).join(job_id);
        (dir.join(BAKED), dir.join(KEYFORMS))
    })
}

/// Job `job_id`'s result written whole in `storage` (into a temporary
/// directory, then renamed), with the owner's results past `KEPT` removed.
pub(super) async fn save(
    storage: &Storage,
    job_id: &str,
    baked: &[u8],
    keyforms: &[u8],
) -> std::io::Result<()> {
    if !valid_id(job_id) {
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
    let partial_name = format!(".{job_id}.partial");
    let partial = root.join(&partial_name);
    let _ = storage.remove_within(&[DIR, &partial_name]).await;
    tokio::fs::create_dir_all(&partial).await?;
    tokio::fs::write(partial.join(BAKED), baked).await?;
    tokio::fs::write(partial.join(KEYFORMS), keyforms).await?;
    tokio::fs::rename(&partial, root.join(job_id)).await?;
    prune(storage).await;
    Ok(())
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
        if older_than_kept(&entry.path()).await
            && let Err(error) = storage.remove_within(&[DIR, &name]).await
        {
            tracing::warn!(%error, result = %name, "a turn keys result past its keeping could not be removed");
        }
    }
}

async fn older_than_kept(path: &Path) -> bool {
    tokio::fs::metadata(path)
        .await
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > KEPT)
}
