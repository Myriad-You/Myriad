//! 形象 API 租户不在了之后它留下的东西：管理员删掉一个租户时（`remove_tenant`），在同一个事务里先锁住它的
//! 任务行（和任务结束时同一个加锁顺序：先任务行、再租户行），再删租户行（密钥、计数跟着删；从此它的任务不再能进来或被领走），
//! 最后删它的任务记录（步骤和幂等键跟着删；这一句重新读，期间新插进来的任务也删掉），提交之后叫停这个进程里还在跑的它的任务，
//! 真删了租户行才删它的存储 `rig-tenants/<id>/`（交来的图、缓存、存档；只经 `Storage::remove_within`）。租户随它的站点账号一起被删时没人调这个：
//! 定期清理（`sweep_gone`）把已经没有租户行的任务记录和存储删掉。

use std::path::Path;

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement, TransactionTrait};

use super::*;
use crate::services::rig_jobs::{Owner, Storage, TenantId};

/// What removing a tenant removed: its job records, and the bytes its
/// storage held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Removed {
    pub jobs: usize,
    pub bytes: u64,
}

/// Tenant `id` removed with everything of its own: its job records and its
/// row in one transaction (`remove_rows`), then its jobs running here told
/// to stop, then its storage. None, with nothing touched, when there is no
/// such tenant. Broken off as one side of a deadlock, it is made once more,
/// as a claim is (`rig_jobs::deadlocked`): its transaction left nothing.
pub(crate) async fn remove_tenant(
    db: &DatabaseConnection,
    id: &TenantId,
) -> Result<Option<Removed>, DbErr> {
    let owner = Owner::Tenant {
        tenant_id: id.clone(),
    };
    let jobs = match remove_rows(db, id).await {
        Err(error) if crate::services::rig_jobs::deadlocked(&error) => {
            tracing::warn!(tenant = %id, "[rig-api] tenant removal broke off as a deadlock; made again");
            remove_rows(db, id).await
        }
        removed => removed,
    }?;
    let Some(jobs) = jobs else {
        return Ok(None);
    };
    for job in &jobs {
        live::tell_cancel(job);
    }
    let storage = owner.storage();
    let bytes = bytes_under(storage.root()).await;
    remove_storage(&storage).await;
    Ok(Some(Removed {
        jobs: jobs.len(),
        bytes,
    }))
}

/// The tenant's rows removed in one transaction, in the order a job's end
/// takes them (`rig_jobs::finish`, `fail_interrupted`: its job's row, then
/// the tenant's in `give_back`), so that the two never wait on each other:
/// its job rows locked first, then its row deleted (from then on no job of
/// it is let in or claimed), then its job records deleted. That last
/// statement reads anew (read committed), so a job a claim inserted
/// meanwhile goes too. Its jobs are found by their caller (indexed), which
/// for a tenant is its scope. The removed jobs' ids; None, rolled back, when
/// there is no such tenant.
pub(crate) async fn remove_rows(
    db: &DatabaseConnection,
    id: &TenantId,
) -> Result<Option<Vec<String>>, DbErr> {
    let caller = Owner::tenant_caller(id);
    let txn = db.begin().await?;
    txn.query_all_raw(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id FROM rig_jobs WHERE caller = $1 FOR UPDATE",
        [caller.as_str().into()],
    ))
    .await?;
    let deleted = txn
        .query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_api_tenants WHERE id = $1 RETURNING id",
            [id.clone().into()],
        ))
        .await?
        .is_some();
    if !deleted {
        txn.rollback().await?;
        return Ok(None);
    }
    let jobs = forget_jobs(&txn, &caller).await?;
    txn.commit().await?;
    Ok(Some(jobs))
}

/// What the files under `root` hold, symlinks counted as themselves and
/// never followed.
async fn bytes_under(root: &Path) -> u64 {
    fn walk(path: &Path) -> u64 {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return 0;
        };
        if !meta.is_dir() {
            return meta.len();
        }
        std::fs::read_dir(path)
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| walk(&entry.path()))
                    .sum()
            })
            .unwrap_or(0)
    }
    let root = root.to_path_buf();
    tokio::task::spawn_blocking(move || walk(&root))
        .await
        .unwrap_or(0)
}

/// The job records of `caller`, removed: their ids.
async fn forget_jobs(db: &impl ConnectionTrait, caller: &str) -> Result<Vec<String>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_jobs WHERE caller = $1 RETURNING id",
            [caller.into()],
        ))
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String>("", "id"))
        .collect()
}

/// A tenant's storage removed: its own directory right under the tenants
/// root, through `Storage::remove_within` (never a symlink, never anywhere
/// else).
async fn remove_storage(storage: &Storage) {
    if storage.tenant_id().is_none() {
        return;
    }
    // What it knew of the Space goes with it, and is not written again.
    crate::services::see_through::forget_list_kept_in(storage.root());
    match storage.remove_within(&[]).await {
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%error, root = %storage.root().display(), "a gone tenant's storage could not be removed")
        }
    }
}

/// What tenants that are gone (a site account deleted, and its tenants with
/// it) left: their job records, and their storage. From the periodic prune
/// of supplied pictures (`supplied::sweep`).
pub(crate) async fn sweep_gone(db: &DatabaseConnection) {
    sweep_gone_among(db, super::supplied::tenants_storing().await).await;
}

/// `sweep_gone`, the storage of `owners` only looked at (a test's own: the
/// data directory of a test build is every test's).
pub(super) async fn sweep_gone_among(db: &DatabaseConnection, owners: Vec<Owner>) {
    let swept = async {
        let rows = db
            .query_all_raw(Statement::from_string(
                DbBackend::Postgres,
                "DELETE FROM rig_jobs j WHERE j.owner_scope LIKE 'tenant:%' \
                 AND NOT EXISTS (SELECT 1 FROM rig_api_tenants t \
                                 WHERE 'tenant:' || t.id = j.owner_scope) \
                 RETURNING j.id",
            ))
            .await?;
        for row in &rows {
            live::tell_cancel(&row.try_get::<String>("", "id")?);
        }
        let mut gone = Vec::new();
        for owner in owners {
            let Owner::Tenant { tenant_id } = &owner else {
                continue;
            };
            let there = db
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT 1 AS there FROM rig_api_tenants WHERE id = $1",
                    [tenant_id.as_str().into()],
                ))
                .await?
                .is_some();
            if !there {
                remove_storage(&owner.storage()).await;
                gone.push(tenant_id.clone());
            }
        }
        if !rows.is_empty() || !gone.is_empty() {
            tracing::info!(jobs = rows.len(), storages = ?gone, "[rig-api] what gone tenants left was removed");
        }
        Ok::<_, DbErr>(())
    }
    .await;
    if let Err(error) = swept {
        tracing::warn!(%error, "what gone tenants left could not be swept");
    }
}
