//! Bench switches and test-only fill/meaning-only helpers for [`super`],
//! kept separate so production `meaning` stays small.

#![cfg(test)]

use super::*;

/// The switches read here, as one run has them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Switches {
    /// `MEROPE_MEMORY_BENCH_MEANING_ONLY=1`: the embedding model alone
    /// picks what comes to mind (`unified::recall`).
    pub(crate) meaning_only: bool,
    /// `MEROPE_MEMORY_BENCH_FILL_MEANING=1`: every memory recall goes
    /// through is given its vector before it goes on (`unified::recall`).
    pub(crate) fill_meaning: bool,
    /// `MEROPE_MEMORY_EMBEDDING_URL`: an embedding model served on this
    /// machine, an OpenAI-shaped `/embeddings` under that base, instead
    /// of the site's; named `MEROPE_MEMORY_EMBEDDING_NAME` (`served-here`
    /// unless given). Its URL and its name.
    pub(crate) served_here: Option<(String, String)>,
}

tokio::task_local! {
    static SET: Switches;
}

/// Whether the bench's switch `name` is on: set to `1`. Every switch of
/// the bench is read through this.
pub(crate) fn on(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| value.trim() == "1")
}

/// This run's: as a test set them, else as the environment says.
pub(crate) fn current() -> Switches {
    SET.try_with(Clone::clone).unwrap_or_else(|_| Switches {
        meaning_only: on("MEROPE_MEMORY_BENCH_MEANING_ONLY"),
        fill_meaning: on("MEROPE_MEMORY_BENCH_FILL_MEANING"),
        served_here: served_here_by_env(),
    })
}

/// `work` run with `set` as this run's, whatever the environment says.
pub(crate) async fn with<F: std::future::Future>(set: Switches, work: F) -> F::Output {
    SET.scope(set, work).await
}

pub(crate) fn meaning_only() -> bool {
    current().meaning_only
}

pub(crate) fn fill_meaning() -> bool {
    current().fill_meaning
}

pub(crate) fn served_here() -> Option<(String, String)> {
    current().served_here
}

/// Whether recall gives every memory its vector before it goes on: asked
/// for, or needed. Meaning alone picking needs them all, and so does a
/// model served here (a bench has no process database to give them
/// vectors behind its replies, so without filling it would only ever
/// embed what is asked).
pub(crate) fn fills() -> bool {
    let set = current();
    set.fill_meaning || set.meaning_only || set.served_here.is_some()
}

/// Meaning that fell short of what this run asked of it (a memory left
/// without a vector, what was asked embedded by nothing): counted as a
/// failed call of `model`, as every failed call is, so the question's
/// row says it among `failed` and is scored as the network's, never as
/// hers.
pub(crate) fn fell_short(model: &str, why: String) {
    crate::services::ai_cost_ledger::spent::because(model, &anyhow::anyhow!(why));
}

fn served_here_by_env() -> Option<(String, String)> {
    let url = std::env::var("MEROPE_MEMORY_EMBEDDING_URL").ok()?;
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    let name = std::env::var("MEROPE_MEMORY_EMBEDDING_NAME")
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "served-here".to_string());
    Some((url.to_string(), name))
}

/// How long a store filled at once ([`fill`]) waits on each batch, the
/// requests' own timeout too.
const FILL_WITHIN: Duration = Duration::from_secs(60);

tokio::task_local! {
    /// Set while a store is filled at once: the model is asked with
    /// [`FILL_WITHIN`], not a reply's two seconds.
    static FILLING_AT_ONCE: ();
}

pub(crate) fn current_fill_timeout() -> Duration {
    if meaning_only() || FILLING_AT_ONCE.try_with(|_| ()).is_ok() {
        FILL_WITHIN
    } else {
        ASK_WITHIN
    }
}

pub(crate) static FILLING_FOR_TEST: &tokio::task::LocalKey<()> = &FILLING_AT_ONCE;

/// Embed every one of `rows` still without a vector in `db`, `FILL_PER_ASK` at
/// a time and without the reply's hurry (for a store filled at once, as a
/// bench does). Vectors already in `KNOWN` for another round/schema are stored
/// into `db` directly without asking the model again. How many are still without
/// one after (all of them when no model is set).
pub async fn fill<C: ConnectionTrait>(db: &C, rows: &[agent_memories::Model]) -> usize {
    FILLING_AT_ONCE
        .scope((), async {
            let Some(meaning) = Meaning::current().await else {
                return rows.len();
            };
            let Ok(kept) = stored(db, &meaning.model, rows).await else {
                return rows.len();
            };
            let mut to_embed = Vec::new();
            for row in rows {
                if kept.contains_key(&row.id) {
                    continue;
                }
                if let Some(vector) = cached(&KNOWN, &meaning.model, &digest(&row.content)) {
                    if let Err(error) = store(db, &meaning.model, row, &vector).await {
                        tracing::warn!(%error, "a cached memory vector could not be kept");
                    }
                } else {
                    to_embed.push(row.clone());
                }
            }
            for chunk in to_embed.chunks(FILL_PER_ASK) {
                let embedded = embed_and_keep(db, &meaning, chunk, FILL_WITHIN).await;
                if embedded.is_empty() {
                    break;
                }
            }
            let have = stored(db, &meaning.model, rows)
                .await
                .map_or(0, |found| found.len());
            rows.len().saturating_sub(have)
        })
        .await
}

/// Meaning alone picking in a bench: how close each of `rows` with a vector
/// (in `KNOWN` or `db`) is to `query`, however few have one (no crowd to stand
/// out from is needed: the closest are what it picks). Only the meaning-only
/// recall asks this; every other caller goes through [`closeness`], held to
/// `AT_LEAST` as production is.
pub(crate) async fn closeness_alone<C: ConnectionTrait>(
    db: &C,
    rows: &[agent_memories::Model],
    query: &str,
) -> Result<HashMap<String, f64>, String> {
    let Some(model) = model_in_use().await else {
        return Err("no embedding model is set".to_string());
    };
    let Some(asked) = embed_asked(query).await else {
        return Err("meaning only: what was asked got no vector".to_string());
    };
    let mut vectors: HashMap<String, Vector> = HashMap::new();
    let mut unknown = Vec::new();
    for row in rows {
        match cached(&KNOWN, &model, &digest(&row.content)) {
            Some(vector) => {
                vectors.insert(row.id.clone(), vector);
            }
            None => unknown.push(row.clone()),
        }
    }
    if !unknown.is_empty()
        && let Ok(kept) = stored(db, &model, &unknown).await
    {
        for row in &unknown {
            if let Some(vector) = kept.get(&row.id) {
                keep(&KNOWN, &model, &digest(&row.content), vector.clone());
                vectors.insert(row.id.clone(), vector.clone());
            }
        }
    }
    Ok(vectors
        .into_iter()
        .map(|(id, vector)| (id, cosine(&asked, &vector)))
        .collect())
}
