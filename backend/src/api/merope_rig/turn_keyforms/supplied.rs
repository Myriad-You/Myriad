//! 调用方交来的图放在哪、留多久、最多留多少：每个属主（租户）的图按内容存在它自己的根下
//! （`input::store_supplied`），总张数和总字节数有上限（`PictureLimits`，租户的配额），没有任务
//! 点名、最近一次交来已过 `UNNAMED_KEPT` 的图删掉，写到一半留下的 `.partial` 也删掉。
//!
//! 只有排队或在跑的任务（和刚结束不久的）留住它们的图；结束了的任务用过的图和没任务用的图一样，最近
//! 一次交来过一小时就删，要腾地方时先删它们（交得最早的先删）。
//!
//! 哪些图被点名、删哪些，都在这个属主的图锁（`rig_jobs::pictures_held`）下决定和删除：领任务时在领任务
//! 的锁之后、同一把图锁下先确认它要用的图还在（`Claim::requires`），所以一次清理要么在领任务之前（图删了，
//! 领任务被拒，`ClaimError::InputGone`），要么在它之后（图已被点名，不删）——不会删掉一个任务正要用或正在
//! 用的图。图锁只按属主分，交图和清理不和别的属主、也不和站点的领任务排队。

use std::time::{Duration, SystemTime};

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement};

use super::input::{
    PARTIAL, SUPPLIED_DIR, SuppliedPicture, store_supplied, supplied_path, supplied_picture,
    supplied_root,
};
use super::*;
use crate::services::rig_jobs::{Owner, Storage};

/// How long a supplied picture no job names is kept after it was last
/// supplied: long enough for the start that supplied it to claim its job.
pub(super) const UNNAMED_KEPT: Duration = Duration::from_secs(60 * 60);

/// How long a picture's half-written file may be another supply's still
/// being written; past it, it is one a crash left.
/// Read from its modification time, as `archive::PARTIAL_STALE` is, on the
/// same assumption: a disk whose writers and sweeper share one clock.
const PARTIAL_KEPT: Duration = Duration::from_secs(10 * 60);

/// What an owner may keep of supplied pictures at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PictureLimits {
    pub(super) count: u64,
    pub(super) bytes: u64,
}

/// What an owner keeps of supplied pictures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Kept {
    pub(super) count: u64,
    pub(super) bytes: u64,
}

/// Why a picture was not kept.
#[derive(Debug)]
pub(super) enum SupplyError {
    /// Not a picture a job takes: why.
    Invalid(String),
    /// Keeping it would take the owner past its limits: what it keeps now.
    Full(Kept),
    Internal(String),
}

/// A picture `owner` supplies: checked (`supplied_picture`, outside any
/// lock), then, under the claim lock, kept again if it is kept already (its
/// age then from now), or else the owner's unnamed old pictures pruned
/// (`prune_in`) and the picture kept if it fits within `limits`.
pub(super) async fn supply_within(
    db: &DatabaseConnection,
    owner: &Owner,
    bytes: axum::body::Bytes,
    limits: PictureLimits,
) -> Result<SuppliedPicture, SupplyError> {
    let reference = supplied_picture(bytes).await.map_err(|(status, body)| {
        let message = body.0["error"].as_str().unwrap_or_default().to_owned();
        if status == StatusCode::BAD_REQUEST {
            SupplyError::Invalid(message)
        } else {
            SupplyError::Internal(message)
        }
    })?;
    let internal = |error: &dyn std::fmt::Display| SupplyError::Internal(error.to_string());
    let storage = owner.storage();
    let txn = rig_jobs::pictures_held(db, owner)
        .await
        .map_err(|e| internal(&e))?;
    let already = supplied_path(
        &storage,
        &super::input::sha256_hex(&reference.bytes),
        &reference.media_type,
    )
    .is_some_and(|path| path.exists());
    // One kept already is kept again, its age from now: it takes no more room.
    if !already {
        let need = (reference.bytes.len() as u64, limits);
        let (kept, fits) = prune_in(&txn, owner, Some(need))
            .await
            .map_err(|e| internal(&e))?;
        if !fits {
            return Err(SupplyError::Full(kept));
        }
    }
    let (picture, _) = store_supplied(&storage, &reference)
        .await
        .map_err(|e| internal(&e))?;
    txn.commit().await.map_err(|e| internal(&e))?;
    Ok(picture)
}

/// What the owner's jobs make of its supplied pictures.
#[derive(Default)]
struct Named {
    /// Named by a job queued or running: kept whatever their age.
    running: Vec<String>,
    /// Named only by jobs that ended within `ENDED_GRACE`: not pruned for their
    /// age, but taken when room is wanted.
    recent: Vec<String>,
    /// Named only by jobs that ended before: done with, they go as unnamed
    /// ones do, and first when room is wanted.
    done: Vec<String>,
}

/// The owner's supplied pictures its jobs name (`Named`), read by the
/// owner's caller (`idx_rig_jobs_caller_created`).
async fn named(db: &impl ConnectionTrait, owner: &Owner) -> Result<Named, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT pipeline_input->'picture'->>'sha256' AS sha256, \
                    bool_or(state IN ('queued', 'running')) AS running, \
                    bool_or(ended_at > NOW() - $2::interval) AS recent \
             FROM rig_jobs \
             WHERE caller = $1 AND pipeline_input->'picture'->>'kind' = 'supplied' \
             GROUP BY 1",
            [
                owner.caller().into(),
                format!("{} seconds", ENDED_GRACE.as_secs()).into(),
            ],
        ))
        .await?;
    let mut named = Named::default();
    for row in rows {
        let Some(sha256) = row.try_get::<Option<String>>("", "sha256")? else {
            continue;
        };
        let flag = |name: &str| {
            row.try_get::<Option<bool>>("", name)
                .map(|on| on.unwrap_or(false))
        };
        if flag("running")? {
            named.running.push(sha256);
        } else if flag("recent")? {
            named.recent.push(sha256);
        } else {
            named.done.push(sha256);
        }
    }
    Ok(named)
}

/// How long after its job ended a picture still counts as in use when it is
/// pruned for its age (a job of it asked again just after): room wanted for
/// a new one takes it at once.
const ENDED_GRACE: Duration = Duration::from_secs(2 * 60);

/// The owner's supplied pictures pruned, with the owner's pictures lock held
/// in `db` (`rig_jobs::pictures_held`): half-written files older than
/// `PARTIAL_KEPT`, and pictures no queued or running job names that were last
/// supplied more than `UNNAMED_KEPT` ago. With `need` (a new picture's size
/// and the owner's limits), pictures only ended jobs name go too, the ones
/// supplied longest ago first, until it fits. What the owner keeps then, and
/// whether the new one fits.
pub(super) async fn prune_in(
    db: &impl ConnectionTrait,
    owner: &Owner,
    need: Option<(u64, PictureLimits)>,
) -> Result<(Kept, bool), DbErr> {
    let named = named(db, owner).await?;
    let has = |names: &[String], sha256: &str| names.iter().any(|name| name == sha256);
    let mut kept = Kept::default();
    // Pictures only ended jobs name, that may go for room: when supplied, size, file.
    let mut spare: Vec<(SystemTime, u64, String)> = Vec::new();
    let storage = owner.storage();
    // Each one removed only as a file named right in the owner's pictures
    // directory (`Storage::remove_within`).
    let remove = |name: &str| {
        let name = name.to_owned();
        let storage = &storage;
        async move {
            storage
                .remove_within(&[SUPPLIED_DIR, &name])
                .await
                .is_ok_and(|removed| removed)
        }
    };
    if let Ok(mut entries) = tokio::fs::read_dir(supplied_root(&storage)).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            // A file's own time: when it was last supplied, or begun.
            #[allow(clippy::disallowed_methods)]
            let (modified, age) = {
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                let age = SystemTime::now()
                    .duration_since(modified)
                    .unwrap_or_default();
                (modified, age)
            };
            if name.ends_with(PARTIAL) {
                if age > PARTIAL_KEPT {
                    remove(&name).await;
                }
                continue;
            }
            let sha256 = name
                .split_once('.')
                .map_or(name.as_str(), |(sha256, _)| sha256);
            let running = has(&named.running, sha256);
            let recent = has(&named.recent, sha256);
            if !running && !recent && age > UNNAMED_KEPT {
                remove(&name).await;
                continue;
            }
            if recent || has(&named.done, sha256) {
                spare.push((modified, meta.len(), name.clone()));
            }
            kept.count += 1;
            kept.bytes += meta.len();
        }
    }
    let Some((size, limits)) = need else {
        return Ok((kept, true));
    };
    let fits = |kept: &Kept| kept.count < limits.count && kept.bytes + size <= limits.bytes;
    spare.sort_by_key(|(modified, ..)| *modified);
    for (_, bytes, name) in spare {
        if fits(&kept) {
            break;
        }
        if remove(&name).await {
            kept.count -= 1;
            kept.bytes -= bytes;
        }
    }
    Ok((kept, fits(&kept)))
}

/// `prune_in` for `owner`, under its pictures lock.
pub(super) async fn prune_supplied(db: &DatabaseConnection, owner: &Owner) {
    let pruned = async {
        let txn = rig_jobs::pictures_held(db, owner).await?;
        prune_in(&txn, owner, None).await?;
        txn.commit().await
    }
    .await;
    if let Err(error) = pruned {
        tracing::warn!(%error, owner = %owner.scope(), "supplied pictures could not be pruned");
    }
}

/// How often every tenant's pictures are pruned, whether or not it supplies.
const SWEEP_EVERY: Duration = Duration::from_secs(10 * 60);

/// Every tenant's supplied pictures pruned (`prune_supplied`), every owner's
/// results kept for serving past their time (`results::prune`), and every
/// owner's archives no end named settled by the job records
/// (`archive::settle_unrecorded`) and its half-written ones past their time
/// removed (`archive::prune_partials`), at most once every `SWEEP_EVERY`: from
/// the process's periodic cleanup.
pub(crate) async fn sweep(db: &DatabaseConnection) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.is_some_and(|at| at.elapsed() < SWEEP_EVERY) {
            return;
        }
        *last = Some(std::time::Instant::now());
    }
    // The site's first: it never waits behind every tenant's.
    super::results::prune(&Storage::site()).await;
    super::archive::prune_partials(&Storage::site()).await;
    super::archive::settle_unrecorded(db, &Storage::site()).await;
    for owner in tenants_storing().await {
        prune_supplied(db, &owner).await;
        super::archive::prune_partials(&owner.storage()).await;
        super::archive::settle_unrecorded(db, &owner.storage()).await;
        super::archive::prune_tenant(&owner.storage()).await;
        super::results::prune(&owner.storage()).await;
    }
    super::tenant_gone::sweep_gone(db).await;
}

/// The tenants that have storage of their own.
pub(super) async fn tenants_storing() -> Vec<Owner> {
    let mut owners = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(Storage::tenants_root()).await else {
        return owners;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let id = entry.file_name().to_string_lossy().into_owned();
        if let Some(owner) = Owner::of_record(&format!("tenant:{id}"), None) {
            owners.push(owner);
        }
    }
    owners
}
