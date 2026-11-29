//! 形象 API 租户不在了之后它留下的东西：管理员删掉一个租户时（`remove_tenant`），在同一个事务里删它的
//! 任务记录（步骤和幂等键跟着删）和租户行（密钥、计数跟着删），提交之后叫停这个进程里还在跑的它的任务，
//! 再删它的存储 `rig-tenants/<id>/`（交来的图、缓存、存档）。租户随它的站点账号一起被删时没人调这个：
//! 定期清理（`sweep_gone`）把已经没有租户行的任务记录和存储删掉。

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, DbErr, Statement, TransactionTrait};

use super::*;
use crate::services::rig_jobs::{Owner, Storage};

/// Tenant `id` removed with everything of its own: its job records and its
/// row in one transaction, then its jobs running here told to stop, then its
/// storage. False when there is no such tenant.
pub(crate) async fn remove_tenant(db: &DatabaseConnection, id: &str) -> Result<bool, DbErr> {
    let owner = Owner::Tenant {
        tenant_id: id.to_owned(),
    };
    let txn = db.begin().await?;
    let jobs = forget_jobs(&txn, &owner.scope()).await?;
    let removed = txn
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_api_tenants WHERE id = $1",
            [id.into()],
        ))
        .await?
        .rows_affected()
        > 0;
    txn.commit().await?;
    for job in &jobs {
        live::tell_cancel(job);
    }
    remove_storage(&owner.storage()).await;
    if removed {
        tracing::info!(tenant = %id, jobs = jobs.len(), "[rig-api] tenant removed with its jobs and storage");
    }
    Ok(removed)
}

/// The job records of `scope`, removed: their ids.
async fn forget_jobs(db: &impl ConnectionTrait, scope: &str) -> Result<Vec<String>, DbErr> {
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM rig_jobs WHERE owner_scope = $1 RETURNING id",
            [scope.into()],
        ))
        .await?;
    rows.iter()
        .map(|row| row.try_get::<String>("", "id"))
        .collect()
}

async fn remove_storage(storage: &Storage) {
    match tokio::fs::remove_dir_all(storage.root()).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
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
                    [tenant_id.clone().into()],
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
