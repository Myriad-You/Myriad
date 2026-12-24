//! When each memory would come to mind (`agent_memory_cues`): a few
//! situations it was kept for ("有人问周末去哪玩时"), written with it. Recall
//! reads a memory with its cues, by words and by meaning, so a question that
//! shares no word with what was said still finds it; what comes back is the
//! memory as it was said.

use std::collections::HashMap;

use sea_orm::{DatabaseBackend, Statement};

use super::*;

/// Most cues kept for one memory, how long each may be, and how they are
/// kept and read with what a memory says: in the core
/// (`myriad_merope::cues`), so the app reads them the same.
pub use myriad_merope::cues::clean as clean_cues;

/// Keep `cues` for the memory `memory_id`, unless it has some already.
/// Whether any were kept.
pub async fn keep_cues<C: ConnectionTrait>(
    db: &C,
    memory_id: &str,
    cues: &[String],
) -> Result<bool, DbErr> {
    let cues = clean_cues(cues);
    if cues.is_empty() {
        return Ok(false);
    }
    let result = db
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_memory_cues (memory_id, cues, created_at) VALUES ($1, $2, $3::timestamptz) \
             ON CONFLICT (memory_id) DO NOTHING",
            [memory_id.into(), cues.join("\n").into(), crate::clock::now().into()],
        ))
        .await?;
    Ok(result.rows_affected() > 0)
}

/// Put `cues`, another end's for the memory `memory_id`, together with those
/// kept here (`myriad_merope::cues::merge`): neither stands over the other.
/// What is kept after. A memory read differently for it lets its vector go,
/// so it is given one again (`memory::meaning_fill`). In the caller's
/// transaction, and none are kept in between ([`keep_cues`]): a memory
/// without any is given these first, and waits for whoever is giving it some.
pub async fn merge_cues(
    txn: &sea_orm::DatabaseTransaction,
    memory_id: &str,
    cues: &[String],
) -> Result<Vec<String>, DbErr> {
    let both = if keep_cues(txn, memory_id, cues).await? {
        clean_cues(cues)
    } else {
        let row = txn
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "SELECT cues FROM agent_memory_cues WHERE memory_id = $1 FOR UPDATE",
                [memory_id.into()],
            ))
            .await?;
        let here: Vec<String> = row
            .map(|row| row.try_get::<String>("", "cues"))
            .transpose()?
            .map(|cues| clean_cues(&cues.lines().map(str::to_string).collect::<Vec<_>>()))
            .unwrap_or_default();
        let both = myriad_merope::cues::merge(&here, cues);
        if both == here {
            return Ok(here);
        }
        txn.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE agent_memory_cues SET cues = $2 WHERE memory_id = $1",
            [memory_id.into(), both.join("\n").into()],
        ))
        .await?;
        both
    };
    drop_vector(txn, memory_id).await?;
    Ok(both)
}

/// Keep exactly `cues` for the memory `memory_id`, in place of what is kept
/// (none: none are), and let its vector go: it reads differently. The caller
/// holds the memory, so nobody gives it some meanwhile ([`keep_cues`]).
pub async fn put_cues(
    txn: &sea_orm::DatabaseTransaction,
    memory_id: &str,
    cues: &[String],
) -> Result<(), DbErr> {
    let cues = clean_cues(cues);
    if cues.is_empty() {
        txn.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "DELETE FROM agent_memory_cues WHERE memory_id = $1",
            [memory_id.into()],
        ))
        .await?;
    } else {
        txn.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO agent_memory_cues (memory_id, cues, created_at) \
             VALUES ($1, $2, $3::timestamptz) \
             ON CONFLICT (memory_id) DO UPDATE SET cues = EXCLUDED.cues",
            [
                memory_id.into(),
                cues.join("\n").into(),
                crate::clock::now().into(),
            ],
        ))
        .await?;
    }
    drop_vector(txn, memory_id).await
}

/// The vector of a memory that reads differently now goes, so it is given one
/// again (`memory::meaning_fill`).
pub async fn drop_vector(txn: &sea_orm::DatabaseTransaction, memory_id: &str) -> Result<(), DbErr> {
    txn.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "DELETE FROM agent_memory_embeddings WHERE memory_id = $1",
        [memory_id.into()],
    ))
    .await?;
    Ok(())
}

/// The cues kept for `ids`, one per line, by memory id.
pub async fn cues_of<C: ConnectionTrait>(db: &C, ids: &[String]) -> HashMap<String, String> {
    if ids.is_empty() {
        return HashMap::new();
    }
    db.query_all_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "SELECT memory_id, cues FROM agent_memory_cues WHERE memory_id = ANY($1)",
        [ids.to_vec().into()],
    ))
    .await
    .unwrap_or_default()
    .iter()
    .filter_map(|row| {
        Some((
            row.try_get::<String>("", "memory_id").ok()?,
            row.try_get::<String>("", "cues").ok()?,
        ))
    })
    .collect()
}

/// `rows` as recall reads them, each with its cues after what it says, and
/// what each of those said, to give back (see [`as_said`]).
pub(crate) async fn with_cues<C: ConnectionTrait>(
    db: &C,
    rows: Vec<agent_memories::Model>,
) -> (Vec<agent_memories::Model>, HashMap<String, String>) {
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let cues = cues_of(db, &ids).await;
    let mut said = HashMap::new();
    let rows = rows
        .into_iter()
        .map(|mut row| {
            if let Some(cues) = cues.get(&row.id) {
                let cues: Vec<String> = cues.lines().map(str::to_string).collect();
                let read = myriad_merope::cues::as_read(&row.content, &cues);
                said.insert(row.id.clone(), std::mem::replace(&mut row.content, read));
            }
            row
        })
        .collect();
    (rows, said)
}

/// A row read with its cues, as it was said.
pub(super) fn as_said(
    mut row: agent_memories::Model,
    said: &HashMap<String, String>,
) -> agent_memories::Model {
    if let Some(content) = said.get(&row.id) {
        row.content = content.clone();
    }
    row
}

/// Up to `limit` of `user_id`'s active memories from `sources` that have no
/// cues yet, newest first.
pub async fn without_cues<C: ConnectionTrait>(
    db: &C,
    user_id: i32,
    sources: &[&str],
    limit: u64,
) -> Vec<agent_memories::Model> {
    let sources: Vec<String> = sources.iter().map(|source| source.to_string()).collect();
    agent_memories::Entity::find()
        .from_raw_sql(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.* FROM agent_memories m \
         WHERE m.user_id = $1 AND m.source = ANY($2) AND m.invalid_at IS NULL \
           AND NOT EXISTS (SELECT 1 FROM agent_memory_cues c WHERE c.memory_id = m.id) \
         ORDER BY m.created_at DESC LIMIT $3",
            [user_id.into(), sources.into(), (limit as i64).into()],
        ))
        .all(db)
        .await
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cues_are_kept_short_on_one_line_each_once() {
        let cues = clean_cues(&[
            " 有人问周末\n去哪玩时 ".into(),
            "有人问周末 去哪玩时".into(),
            String::new(),
            "长".repeat(80),
            "聊到学外语时".into(),
            "第四条".into(),
        ]);
        assert_eq!(cues.len(), myriad_merope::cues::KEPT);
        assert_eq!(cues[0], "有人问周末 去哪玩时");
        assert_eq!(cues[1].chars().count(), myriad_merope::cues::CHARS);
        assert_eq!(cues[2], "聊到学外语时");
    }
}
