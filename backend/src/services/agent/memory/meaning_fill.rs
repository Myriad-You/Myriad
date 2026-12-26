//! Every memory in use given a vector under the model in use, by the hourly
//! upkeep: what a change of model leaves to be done all at once rather than
//! a batch behind each reply.

use super::*;
use crate::services::agent::memory::unified::HOLDS_BACK;

// Most pieces one run goes through, and failures one at a time after which
// the model is taken as not answering: the same on every end
// (`myriad_agent_rules::memory::meaning`).
use myriad_agent_rules::memory::meaning::{FAILED_ALONE_IN_A_ROW, FILL_EVERY_PIECES};

/// Every memory in use given a vector under the model in use, newest first,
/// a piece at a time: what a change of model leaves to be done all at once
/// rather than a batch behind each reply. The text is what recall embeds,
/// the memory with its cues, so the vector is found again by its digest.
/// What they asked her not to keep, and to be left alone, is never recalled
/// by meaning, and is not sent to the model.
/// A piece the model will not take is tried a memory at a time and those it
/// will not take are passed this run; when it takes none, or stops part way,
/// the run stops and the next upkeep tries again. One run at a time, paid by
/// the site. How many were given one.
pub(crate) async fn fill_every(db: &sea_orm::DatabaseConnection) -> usize {
    // One run at a time: a run longer than the hour is not joined by the
    // next, both after the same memories.
    let Some(_filling) = Filling::begin() else {
        return 0;
    };
    crate::services::ai_cost_ledger::with_site_ai_ledger(0, "memory", "memory.vectors", async {
        match Meaning::keeping(FILL_BEHIND_WITHIN).await {
            Some(meaning) => fill_all(db, &meaning, FILL_EVERY_PIECES).await.0,
            None => 0,
        }
    })
    .await
}

/// Whether [`fill_every`] is under way.
static FILLING_EVERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A run of [`fill_every`] under way, over when this is let go: also when
/// the run panicked or was dropped part way, or no other would ever start.
struct Filling;

impl Filling {
    /// None while another is under way.
    fn begin() -> Option<Self> {
        let under_way = FILLING_EVERY.swap(true, std::sync::atomic::Ordering::AcqRel);
        // Not made unless begun: one let go says none is under way.
        if under_way { None } else { Some(Self) }
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        FILLING_EVERY.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Every memory in use still without a vector under `meaning`'s model given
/// one, newest first, at most `pieces` pieces; how many were, and how many
/// pieces it went through.
async fn fill_all(
    db: &sea_orm::DatabaseConnection,
    meaning: &Meaning,
    pieces: usize,
) -> (usize, usize) {
    use sea_orm::FromQueryResult;
    let piece = piece_for(&meaning.model, FILL_PER_ASK);
    let mut given = 0;
    let mut gone_through = 0;
    let mut last: Vec<String> = Vec::new();
    // Memories the model would not embed alone this run.
    let mut passed: Vec<String> = Vec::new();
    while gone_through < pieces {
        gone_through += 1;
        let rows = agent_memories::Model::find_by_statement(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.* FROM agent_memories m \
             WHERE m.invalid_at IS NULL AND btrim(m.content) <> '' \
             AND NOT EXISTS (SELECT 1 FROM agent_memory_embeddings e \
                             WHERE e.memory_id = m.id AND e.model = $1) \
             AND NOT (m.id = ANY($3)) AND NOT (m.source = ANY($4)) \
             ORDER BY m.created_at DESC, m.id LIMIT $2",
            [
                meaning.model.clone().into(),
                (piece as i64).into(),
                passed.clone().into(),
                HOLDS_BACK.map(str::to_string).to_vec().into(),
            ],
        ))
        .all(db)
        .await;
        let rows = match rows {
            Ok(rows) if !rows.is_empty() => rows,
            Ok(_) => break,
            Err(error) => {
                tracing::warn!(%error, "memories still without a vector could not be read");
                break;
            }
        };
        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        // The same again: they were given one that was not kept.
        if ids == last {
            break;
        }
        let (rows, _) = crate::services::agent::memory::unified::with_cues(db, rows).await;
        let kept = embed_and_keep(db, meaning, &rows, FILL_BEHIND_WITHIN).await;
        given += kept.len();
        if kept.len() == ids.len() {
            last = ids;
            continue;
        }
        if !kept.is_empty() {
            // Part of a piece: it stopped answering part way.
            break;
        }
        // None of the piece: a memory at a time, passing those it will not
        // take, unless it takes none.
        let mut any = false;
        let mut failed_in_a_row = 0;
        for row in &rows {
            if embed_and_keep(db, meaning, std::slice::from_ref(row), FILL_BEHIND_WITHIN)
                .await
                .is_empty()
            {
                passed.push(row.id.clone());
                failed_in_a_row += 1;
                if !any && failed_in_a_row >= FAILED_ALONE_IN_A_ROW {
                    break;
                }
            } else {
                any = true;
                failed_in_a_row = 0;
                given += 1;
            }
        }
        if !any {
            break;
        }
        last = ids;
    }
    if !passed.is_empty() {
        tracing::warn!(
            passed = passed.len(),
            model = %meaning.model,
            "memories the model would not embed were passed this time"
        );
    }
    if given > 0 {
        tracing::info!(given, model = %meaning.model, "memories given vectors");
    }
    (given, gone_through)
}

#[cfg(test)]
#[path = "meaning_fill_tests.rs"]
mod fill_tests;
