//! What a memory means, as a vector, so recall finds it by meaning as well as
//! by its words. Asked "can you recommend some cultural events", a person
//! thinks of the one who wanted language exchanges although no word is
//! shared; words alone found it among a few dozen memories and lost it among
//! a thousand (LongMemEval, needed memories found: 54 of 58 alone, 43 among
//! three hundred, 39 among a thousand). By meaning as well: 54 and 52, as
//! alone; in Chinese, answer lines among the first five 17 of 22 against 9
//! by words (`perplexity/pplx-embed-v1-0.6b`, the cheapest that held up).
//!
//! Vectors live in `agent_memory_embeddings`, one per memory, under the model
//! that made them and a digest of the text: an edited memory, or another
//! model, is embedded again. Recall embeds what it is asked; the memories it
//! went through still without a vector are embedded behind the reply, a batch
//! at a time, so they gain vectors as they come up and a reply never waits on
//! them. When no model is set, or it does not answer in time, recall goes by
//! words alone.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, Statement};
use sha2::{Digest, Sha256};

use crate::models::entities::agent_memories;
use crate::services::analyzer::AiAnalyzer;
use crate::services::retained_cache::RetainedCache;

/// Past this, recall goes by words: a reply does not wait on meaning.
const ASK_WITHIN: Duration = Duration::from_secs(2);
/// How long what is asked may take to embed: [`ASK_WITHIN`], but in a
/// bench longer when a model served on this machine embeds (one process
/// for every question under way) or meaning alone picks (a slow answer is
/// waited for, not passed by for words). See [`bench`].
fn ask_within() -> Duration {
    #[cfg(test)]
    if bench::served_here().is_some() || bench::meaning_only() {
        return Duration::from_secs(30);
    }
    ASK_WITHIN
}
/// Memories without a vector embedded in one batch.
const FILL_PER_ASK: usize = 63;
/// A model served by kind of text works on this machine, a text at a time:
/// memories go to it in requests of this many, each well within
/// [`FILL_BEHIND_WITHIN`] even while chat lines are being embedded too.
const FILL_PIECE_BY_KIND: usize = 32;

/// Whether `model` is served by kind of text: asked as `<model>#q` for what
/// is asked and `<model>#d` for what is kept, so the server gives each the
/// prefix it was trained with; its vectors are kept under `model`. The
/// resonance model served on this machine is (`echo-…`); a model elsewhere
/// is asked under its own name, as ever. A changed prefix or weights take a
/// new name: vectors are known by the text, not by how it was read.
pub(crate) fn by_kind(model: &str) -> bool {
    model.starts_with("echo-")
}

/// The names `model` is asked under: for what is kept, and, when served by
/// kind of text, for what is asked (else what is asked goes as what is kept).
fn asked_as(model: &str) -> (String, Option<String>) {
    if by_kind(model) {
        (format!("{model}#d"), Some(format!("{model}#q")))
    } else {
        (model.to_string(), None)
    }
}

/// How many memories go to the model in one request, of `missing`.
fn piece_for(model: &str, missing: usize) -> usize {
    if by_kind(model) {
        FILL_PIECE_BY_KIND
    } else {
        missing.max(1)
    }
}
/// Fewer memories with vectors than this give no sense of the rest.
use myriad_agent_rules::memory::rank::AT_LEAST;

/// The embedding model in use, when one is set.
pub struct Meaning {
    analyzer: AiAnalyzer,
    /// A model served by kind of text ([`by_kind`]), or on this machine for
    /// a bench, reads what is asked with a prefix of its own, so what is
    /// asked goes to it through this.
    asking: Option<AiAnalyzer>,
    model: String,
}

impl Meaning {
    pub async fn current() -> Option<Self> {
        #[cfg(test)]
        if let Some(here) = Self::served_here().await {
            return Some(here);
        }
        // In a bench, a store filled at once ([`fill`]) and meaning alone
        // picking are given the time a whole batch of memories takes, not
        // a reply's.
        #[cfg(test)]
        let within = current_fill_timeout();
        #[cfg(not(test))]
        let within = ASK_WITHIN;
        Self::on_site(within).await
    }

    /// The site's embedding model, each request given `within`.
    async fn on_site(within: Duration) -> Option<Self> {
        let model = crate::GLOBAL_DYNAMIC_CONFIG
            .read()
            .await
            .aux_embedding_model
            .trim()
            .to_string();
        let (keeping, asking) = asked_as(&model);
        let Some(asking) = asking else {
            // Asked under its own name: the request is as it always was.
            let analyzer =
                crate::services::ai::create_lite_embedding_analyzer_with_timeout(Some(within))
                    .await?;
            return Some(Self {
                analyzer,
                asking: None,
                model,
            });
        };
        let reach = |name: String| {
            crate::services::ai::create_lite_embedding_analyzer_as(Some(within), name)
        };
        Some(Self {
            analyzer: reach(keeping).await?,
            asking: Some(reach(asking).await?),
            model,
        })
    }

    /// The model in use to keep vectors with no reply waiting on them, each
    /// request given `within` (not a reply's [`ASK_WITHIN`]); in a bench, a
    /// model served on this machine as ever.
    async fn keeping(within: Duration) -> Option<Self> {
        #[cfg(test)]
        if let Some(here) = Self::served_here().await {
            return Some(here);
        }
        Self::on_site(within).await
    }

    /// Who embeds what is asked; what is kept goes to `analyzer`.
    fn asker(&self) -> &AiAnalyzer {
        if let Some(asking) = &self.asking {
            return asking;
        }
        &self.analyzer
    }

    /// The model served on this machine for a bench ([`bench::served_here`]):
    /// asked as `<name>#d` for a memory and `<name>#q` for what is asked, so
    /// the server can give each its own prefix; vectors are kept under the
    /// bare name, apart from the site's. It costs nothing, and the spend
    /// ledger is told so: a capped run is not stopped by its answers having
    /// no price. Reached as every model is, through the site's proxy
    /// configuration.
    #[cfg(test)]
    async fn served_here() -> Option<Self> {
        let (url, model) = bench::served_here()?;
        for suffix in ["#d", "#q"] {
            crate::services::ai_cost_ledger::spent::costs_nothing(&format!("{model}{suffix}"));
        }
        let reach = |suffix: &'static str| {
            AiAnalyzer::new_with_timeout(
                crate::services::analyzer::AiProvider::OpenAI,
                String::new(),
                format!("{model}{suffix}"),
                Some(url.clone()),
                Duration::from_secs(120),
            )
        };
        Some(Self {
            analyzer: reach("#d").await,
            asking: Some(reach("#q").await),
            model,
        })
    }
}

/// What a memory bench changes here (test builds only; production reads none
/// of it), read in this one place: the bench labels its report with each
/// (`merope::memory_bench::ablation`), so a run is never read, or taken up,
/// as another. A test sets them with [`bench::with`] instead of the
/// environment.
#[cfg(test)]
#[path = "meaning_bench.rs"]
pub(crate) mod bench;
#[cfg(test)]
#[path = "meaning_fill_tests.rs"]
mod fill_tests;
#[cfg(test)]
pub use bench::fill;
#[cfg(test)]
pub(crate) use bench::{FILLING_FOR_TEST, closeness_alone, current_fill_timeout};

type Vector = Arc<Vec<f32>>;

/// A memory as its meaning is kept: which, and the text embedded.
pub trait Text: Clone {
    fn id(&self) -> &str;
    fn content(&self) -> &str;
}

impl Text for agent_memories::Model {
    fn id(&self) -> &str {
        &self.id
    }
    fn content(&self) -> &str {
        &self.content
    }
}

/// A memory's id and the text embedded for it (with its cues, as recall
/// reads it), as her group mind hands it over.
#[derive(Debug, Clone)]
pub struct Memo {
    pub id: String,
    pub content: String,
}

impl Text for Memo {
    fn id(&self) -> &str {
        &self.id
    }
    fn content(&self) -> &str {
        &self.content
    }
}

/// What was asked lately, by model and text: a message and its cues are
/// embedded once, then recalled with many times.
static ASKED: LazyLock<Mutex<RetainedCache<(String, String), Vector>>> =
    LazyLock::new(|| Mutex::new(RetainedCache::new(512, Duration::from_secs(600))));
/// Memory texts embedded lately, by model and digest: the same words need
/// one request, whoever they are about.
static KNOWN: LazyLock<Mutex<RetainedCache<(String, String), Vector>>> =
    LazyLock::new(|| Mutex::new(RetainedCache::new(4096, Duration::from_secs(3600))));

/// Release expired vectors even when no recall request reaches the process.
pub(crate) fn cleanup_embedding_caches() {
    for cache in [&*ASKED, &*KNOWN] {
        if let Ok(mut cache) = cache.lock() {
            cache.purge_expired();
        }
    }
}

fn cached(
    cache: &Mutex<RetainedCache<(String, String), Vector>>,
    model: &str,
    key: &str,
) -> Option<Vector> {
    cache
        .lock()
        .ok()?
        .get(&(model.to_string(), key.to_string()))
        .cloned()
}

fn keep(cache: &Mutex<RetainedCache<(String, String), Vector>>, model: &str, key: &str, v: Vector) {
    if let Ok(mut cache) = cache.lock() {
        cache.insert((model.to_string(), key.to_string()), v);
    }
}

/// Of the text as embedded.
pub fn digest(text: &str) -> String {
    let hash = Sha256::digest(text.trim().as_bytes());
    hash.iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn to_bytes(vector: &[f32]) -> Vec<u8> {
    vector
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

fn from_bytes(bytes: &[u8]) -> Option<Vec<f32>> {
    (bytes.len() % 4 == 0 && !bytes.is_empty()).then(|| {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect()
    })
}

pub use myriad_agent_rules::memory::rank::cosine;

/// Embed `texts` not yet asked, together: the message and its cues before
/// recall goes through them one by one.
pub async fn warm(texts: &[String]) {
    let Some(meaning) = Meaning::current().await else {
        return;
    };
    let wanted: Vec<String> = texts
        .iter()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty() && cached(&ASKED, &meaning.model, text).is_none())
        .collect();
    if wanted.is_empty() {
        return;
    }
    // Not answered: counted, no line of its own; the turn asks again.
    match tokio::time::timeout(ask_within(), meaning.asker().embed(&wanted)).await {
        Ok(Ok(vectors)) if !vectors.is_empty() => {
            for (text, vector) in wanted.iter().zip(vectors) {
                keep(&ASKED, &meaning.model, text, Arc::new(vector));
            }
        }
        answered => {
            unanswered(&WARMING, &answered);
        }
    }
}

/// Vectors already kept for `rows` under `model`, where the text is still
/// the one embedded.
async fn stored<C: ConnectionTrait, T: Text>(
    db: &C,
    model: &str,
    rows: &[T],
) -> Result<HashMap<String, Vector>, DbErr> {
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id().to_string()).collect();
    let found = db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT memory_id, digest, vector FROM agent_memory_embeddings \
             WHERE model = $1 AND memory_id = ANY($2)",
            [model.into(), ids.into()],
        ))
        .await?;
    let digests: HashMap<&str, String> = rows
        .iter()
        .map(|row| (row.id(), digest(&row.content())))
        .collect();
    Ok(found
        .iter()
        .filter_map(|row| {
            let id: String = row.try_get("", "memory_id").ok()?;
            let kept: String = row.try_get("", "digest").ok()?;
            (digests.get(id.as_str()) == Some(&kept)).then_some(())?;
            let bytes: Vec<u8> = row.try_get("", "vector").ok()?;
            Some((id, Arc::new(from_bytes(&bytes)?)))
        })
        .collect())
}

async fn store<C: ConnectionTrait, T: Text>(
    db: &C,
    model: &str,
    row: &T,
    vector: &[f32],
) -> Result<(), DbErr> {
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "INSERT INTO agent_memory_embeddings (memory_id, model, digest, vector, created_at) \
         VALUES ($1, $2, $3, $4, $5::timestamptz) \
         ON CONFLICT (memory_id) DO UPDATE SET model = EXCLUDED.model, \
         digest = EXCLUDED.digest, vector = EXCLUDED.vector, created_at = EXCLUDED.created_at",
        [
            row.id().to_string().into(),
            model.into(),
            digest(&row.content()).into(),
            to_bytes(vector).into(),
            crate::clock::now().into(),
        ],
    ))
    .await
    .map(|_| ())
}

/// How asking for vectors went wrong since the site started, for its status:
/// ahead of recall, as their message and its cues come (`warming`); in recall
/// (`recalling`: it went by words); for what was asked elsewhere (`asking`:
/// lines by meaning, a group's doing); and filling rows still without one
/// (`keeping`). With how many of all those did not answer in time. Counts
/// only, never what was asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Failures {
    pub(crate) warming: u64,
    pub(crate) recalling: u64,
    pub(crate) asking: u64,
    pub(crate) keeping: u64,
    pub(crate) timed_out: u64,
}

static WARMING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static RECALLING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static ASKING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static KEEPING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static TIMED_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`Failures`] so far.
pub(crate) fn failures() -> Failures {
    use std::sync::atomic::Ordering::Relaxed;
    Failures {
        warming: WARMING.load(Relaxed),
        recalling: RECALLING.load(Relaxed),
        asking: ASKING.load(Relaxed),
        keeping: KEEPING.load(Relaxed),
        timed_out: TIMED_OUT.load(Relaxed),
    }
}

/// Requests that went unanswered, but for warming ahead.
#[cfg(test)]
pub fn failed() -> u64 {
    let failures = failures();
    failures.recalling + failures.asking + failures.keeping
}

type Answered<T> = Result<anyhow::Result<Vec<T>>, tokio::time::error::Elapsed>;

/// A request gone unanswered, counted under `counter`: how (`timed_out`,
/// `error`, `empty`).
fn unanswered<T>(counter: &std::sync::atomic::AtomicU64, answered: &Answered<T>) -> &'static str {
    use std::sync::atomic::Ordering::Relaxed;
    let how = match answered {
        Err(_) => "timed_out",
        Ok(Err(error))
            if error.chain().any(|cause| {
                cause
                    .downcast_ref::<reqwest::Error>()
                    .is_some_and(reqwest::Error::is_timeout)
            }) || format!("{error:#}").contains("timed out") =>
        {
            "timed_out"
        }
        Ok(Err(_)) => "error",
        Ok(Ok(_)) => "empty",
    };
    counter.fetch_add(1, Relaxed);
    if how == "timed_out" {
        TIMED_OUT.fetch_add(1, Relaxed);
    }
    how
}

/// Asking for the vector of what was asked went unanswered: counted, and one
/// line saying where (`recall`, `asked`), how and after how long. Never what
/// was asked, nor the error's words.
fn asked_unanswered<T>(at: &'static str, answered: &Answered<T>, took: std::time::Duration) {
    let counter = if at == "recall" { &RECALLING } else { &ASKING };
    let how = unanswered(counter, answered);
    tracing::warn!(
        at,
        how,
        took_ms = took.as_millis() as u64,
        "embedding what was asked failed or timed out; recalling by words"
    );
}

/// Most pieces one run of [`fill_every`] goes through: a run ends, the next
/// upkeep goes on.
const FILL_EVERY_PIECES: usize = 400;

/// Every memory in use given a vector under the model in use, newest first,
/// a piece at a time: what a change of model leaves to be done all at once
/// rather than a batch behind each reply. The text is what recall embeds,
/// the memory with its cues, so the vector is found again by its digest.
/// Stops at a piece not all given one (the model did not answer, or a
/// memory cannot be embedded): the next upkeep tries again. How many were
/// given one.
pub(crate) async fn fill_every(db: &sea_orm::DatabaseConnection) -> usize {
    use sea_orm::FromQueryResult;
    let Some(meaning) = Meaning::keeping(FILL_BEHIND_WITHIN).await else {
        return 0;
    };
    let piece = piece_for(&meaning.model, FILL_PER_ASK);
    let mut given = 0;
    let mut last: Vec<String> = Vec::new();
    for _ in 0..FILL_EVERY_PIECES {
        let rows = agent_memories::Model::find_by_statement(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT m.* FROM agent_memories m \
             WHERE m.invalid_at IS NULL AND btrim(m.content) <> '' \
             AND NOT EXISTS (SELECT 1 FROM agent_memory_embeddings e \
                             WHERE e.memory_id = m.id AND e.model = $1) \
             ORDER BY m.created_at DESC, m.id LIMIT $2",
            [meaning.model.clone().into(), (piece as i64).into()],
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
        let (rows, _) = super::unified::with_cues(db, rows).await;
        let kept = embed_and_keep(db, &meaning, &rows, FILL_BEHIND_WITHIN).await;
        given += kept.len();
        if kept.len() < ids.len() {
            break;
        }
        last = ids;
    }
    if given > 0 {
        tracing::info!(given, model = %meaning.model, "memories given vectors");
    }
    given
}

/// How close each of `rows` is to `query` in meaning, by memory id; empty
/// when there is no model, it did not answer in time, or too few memories
/// have vectors to tell. Embeds up to `fill` memories still without one in
/// the same request.
pub async fn closeness<C: ConnectionTrait>(
    db: &C,
    rows: &[agent_memories::Model],
    query: &str,
    fill: usize,
) -> HashMap<String, f64> {
    closeness_within(db, rows, query, fill, ask_within()).await
}

/// Whether memories are being given vectors behind a reply now: one batch at
/// a time.
static FILLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// How long a batch behind a reply may take.
const FILL_BEHIND_WITHIN: Duration = Duration::from_secs(30);

/// Embed `missing` together and keep each vector; the vectors, by memory id.
async fn embed_and_keep<C: ConnectionTrait, T: Text>(
    db: &C,
    meaning: &Meaning,
    missing: &[T],
    within: Duration,
) -> HashMap<String, Vector> {
    let model = meaning.model.as_str();
    let texts: Vec<String> = missing
        .iter()
        .map(|row| row.content().trim().to_string())
        .collect();
    let mut vectors = HashMap::new();
    let piece = piece_for(model, texts.len());
    for (rows, texts) in missing.chunks(piece).zip(texts.chunks(piece)) {
        match tokio::time::timeout(within, meaning.analyzer.embed(texts)).await {
            Ok(Ok(embedded)) => {
                for (row, vector) in rows.iter().zip(embedded) {
                    let vector = Arc::new(vector);
                    keep(&KNOWN, model, &digest(&row.content()), vector.clone());
                    if let Err(error) = store(db, model, row, &vector).await {
                        tracing::warn!(%error, "a memory's meaning could not be kept; it is worked out again next time");
                    }
                    vectors.insert(row.id().to_string(), vector);
                }
            }
            answered => {
                unanswered(&KEEPING, &answered);
                tracing::debug!("memories not embedded this time; they are next time");
                break;
            }
        }
    }
    vectors
}

/// Give `missing` vectors behind the reply, unless a batch is already on
/// its way.
fn fill_behind<T: Text + Send + Sync + 'static>(missing: Vec<T>) {
    use std::sync::atomic::Ordering;
    if missing.is_empty() || FILLING.swap(true, Ordering::AcqRel) {
        return;
    }
    // Paid by whatever recall found them missing.
    let paid_by = crate::services::ai_cost_ledger::current_ai_attribution();
    tokio::spawn(async move {
        let fill = async {
            if let (Ok(db), Some(meaning)) = (
                crate::services::process_db::database(),
                Meaning::keeping(FILL_BEHIND_WITHIN).await,
            ) {
                embed_and_keep(&db, &meaning, &missing, FILL_BEHIND_WITHIN).await;
            }
        };
        match paid_by {
            Some(paid_by) => {
                crate::services::ai_cost_ledger::with_ai_ledger_attribution(paid_by, fill).await
            }
            None => fill.await,
        }
        FILLING.store(false, Ordering::Release);
    });
}

async fn closeness_within<C: ConnectionTrait>(
    db: &C,
    rows: &[agent_memories::Model],
    query: &str,
    fill: usize,
    within: Duration,
) -> HashMap<String, f64> {
    let query = query.trim();
    if query.is_empty() || rows.is_empty() {
        return HashMap::new();
    }
    // A recording: the vectors are the scene's (what the end would have).
    #[cfg(test)]
    if crate::services::channel_group::g0::on() {
        let Some(asked) = crate::services::channel_group::g0::vector(query) else {
            return HashMap::new();
        };
        let vectors: Vec<(String, Vec<f32>)> = rows
            .iter()
            .filter_map(|row| {
                let vector = crate::services::channel_group::g0::vector(row.content.trim())?;
                Some((row.id.clone(), vector))
            })
            .collect();
        if vectors.len() < AT_LEAST {
            return HashMap::new();
        }
        let _ = (fill, within);
        return vectors
            .into_iter()
            .map(|(id, vector)| (id, cosine(&asked, &vector)))
            .collect();
    }
    let Some(meaning) = Meaning::current().await else {
        return HashMap::new();
    };
    let model = meaning.model.as_str();
    // What is on hand first; the store only for the rest.
    let mut vectors: HashMap<String, Vector> = HashMap::new();
    let mut unknown: Vec<agent_memories::Model> = Vec::new();
    for row in rows {
        match cached(&KNOWN, model, &digest(&row.content)) {
            Some(vector) => {
                vectors.insert(row.id.clone(), vector);
            }
            None => unknown.push(row.clone()),
        }
    }
    let Ok(kept) = stored(db, model, &unknown).await else {
        return HashMap::new();
    };
    for row in &unknown {
        if let Some(vector) = kept.get(&row.id) {
            keep(&KNOWN, model, &digest(&row.content), vector.clone());
            vectors.insert(row.id.clone(), vector.clone());
        }
    }
    // Rows come newest first: the newest without a vector are embedded first.
    let missing: Vec<agent_memories::Model> = unknown
        .into_iter()
        .filter(|row| !vectors.contains_key(&row.id))
        .take(fill)
        .collect();
    // The memories still without a vector go behind the reply so it keeps
    // going with what is already on hand.
    fill_behind(missing);
    let mut asked = cached(&ASKED, model, query);
    if asked.is_none() {
        let started = std::time::Instant::now();
        let answered =
            tokio::time::timeout(within, meaning.asker().embed(&[query.to_string()])).await;
        let took = started.elapsed();
        match answered {
            Ok(Ok(mut embedded)) if !embedded.is_empty() => {
                let vector = Arc::new(embedded.swap_remove(0));
                keep(&ASKED, model, query, vector.clone());
                asked = Some(vector);
            }
            unanswered => asked_unanswered("recall", &unanswered, took),
        }
    }
    let Some(asked) = asked else {
        return HashMap::new();
    };
    if vectors.len() < AT_LEAST {
        return HashMap::new();
    }
    vectors
        .into_iter()
        .map(|(id, vector)| (id, cosine(&asked, &vector)))
        .collect()
}

/// The model vectors are kept under now; none when no model is set.
pub(crate) async fn model_in_use() -> Option<String> {
    #[cfg(test)]
    if crate::services::channel_group::g0::on() {
        return Some("g0".to_string());
    }
    Meaning::current().await.map(|meaning| meaning.model)
}

/// `texts` embedded to be kept, under the model in use, with no reply
/// waiting on them: none when there is no model, it did not answer within
/// `within`, or it did not answer for each.
pub(crate) async fn embed_to_keep(
    texts: &[String],
    within: Duration,
) -> Option<(String, Vec<Vec<f32>>)> {
    #[cfg(test)]
    if crate::services::channel_group::g0::on() {
        let vectors: Option<Vec<Vec<f32>>> = texts
            .iter()
            .map(|text| crate::services::channel_group::g0::vector(text.trim()))
            .collect();
        return vectors.map(|vectors| ("g0".to_string(), vectors));
    }
    // Served on this machine for a bench: kept under its name, by it.
    #[cfg(test)]
    if let Some(here) = Meaning::served_here().await {
        return match tokio::time::timeout(within, here.analyzer.embed(texts)).await {
            Ok(Ok(vectors)) if vectors.len() == texts.len() => Some((here.model, vectors)),
            answered => {
                unanswered(&KEEPING, &answered);
                None
            }
        };
    }
    // A model served by kind of text is asked for these as what is kept
    // (`<model>#d`).
    let Meaning {
        analyzer, model, ..
    } = Meaning::keeping(within).await?;
    match tokio::time::timeout(within, analyzer.embed(texts)).await {
        Ok(Ok(vectors)) if vectors.len() == texts.len() => Some((model, vectors)),
        answered => {
            unanswered(&KEEPING, &answered);
            None
        }
    }
}

/// A vector as it is kept in a `BYTEA` column, and back.
pub(crate) fn kept_bytes(vector: &[f32]) -> Vec<u8> {
    to_bytes(vector)
}

pub(crate) fn from_kept(bytes: &[u8]) -> Option<Vec<f32>> {
    from_bytes(bytes)
}

/// How much each memory stands out by meaning from the rest (see
/// `myriad_agent_rules::memory::rank::standing_out`).
pub use myriad_agent_rules::memory::rank::standing_out;

/// `FILL_PER_ASK` for callers outside.
pub const FILL: usize = FILL_PER_ASK;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_served_by_kind_is_asked_with_a_suffix_and_others_as_ever() {
        // Elsewhere: under its own name, for what is asked too.
        assert_eq!(
            asked_as("perplexity/pplx-embed-v1-0.6b"),
            ("perplexity/pplx-embed-v1-0.6b".to_string(), None)
        );
        // The resonance model on this machine: kept as #d, asked as #q.
        assert_eq!(
            asked_as("echo-v25-s1-t09"),
            (
                "echo-v25-s1-t09#d".to_string(),
                Some("echo-v25-s1-t09#q".to_string())
            )
        );
        assert!(!by_kind("served-here") && !by_kind("g0") && by_kind("echo-v2-trial"));
        // Memories: all at once elsewhere, in pieces on this machine.
        assert_eq!(piece_for("perplexity/pplx-embed-v1-0.6b", 63), 63);
        assert_eq!(piece_for("echo-v25-s1-t09", 63), FILL_PIECE_BY_KIND);
        assert_eq!(63_usize.div_ceil(FILL_PIECE_BY_KIND), 2);
    }

    #[tokio::test]
    async fn what_is_asked_goes_as_asked_and_what_is_kept_as_kept() {
        let reach = |name: &str| {
            AiAnalyzer::new_with_timeout(
                crate::services::analyzer::AiProvider::OpenAI,
                String::new(),
                name.to_string(),
                Some("http://127.0.0.1:9/v1".to_string()),
                ASK_WITHIN,
            )
        };
        let served = Meaning {
            analyzer: reach("echo-x#d").await,
            asking: Some(reach("echo-x#q").await),
            model: "echo-x".into(),
        };
        assert_eq!(served.asker().model_name(), "echo-x#q");
        assert_eq!(served.analyzer.model_name(), "echo-x#d");
        let elsewhere = Meaning {
            analyzer: reach("pplx").await,
            asking: None,
            model: "pplx".into(),
        };
        assert_eq!(elsewhere.asker().model_name(), "pplx");
    }

    #[tokio::test]
    async fn a_bench_asks_a_model_served_here_once_suffixed_each_way() {
        let switches = bench::Switches {
            served_here: Some(("http://127.0.0.1:9/v1".into(), "echo-x".into())),
            ..Default::default()
        };
        bench::with(switches, async {
            let here = Meaning::served_here().await.unwrap();
            assert_eq!(here.analyzer.model_name(), "echo-x#d");
            assert_eq!(here.asker().model_name(), "echo-x#q");
            assert_eq!(here.model, "echo-x");
            // Keeping with no reply waiting on it goes to the same, as kept.
            let keeping = Meaning::keeping(FILL_BEHIND_WITHIN).await.unwrap();
            assert_eq!(keeping.analyzer.model_name(), "echo-x#d");
        })
        .await;
    }

    #[test]
    fn idle_cleanup_releases_expired_question_and_memory_vectors() {
        let expired: Vec<_> = [&*ASKED, &*KNOWN]
            .into_iter()
            .map(|cache| {
                let vector = Arc::new(vec![1.0f32, 2.0]);
                let released = Arc::downgrade(&vector);
                cache.lock().unwrap().insert_with_ttl(
                    ("idle-cleanup-test".into(), uuid::Uuid::new_v4().to_string()),
                    vector,
                    Duration::ZERO,
                );
                released
            })
            .collect();
        cleanup_embedding_caches();
        assert!(expired.iter().all(|vector| vector.upgrade().is_none()));
    }

    #[test]
    fn a_vector_round_trips_and_closeness_is_the_angle() {
        let vector = vec![0.5f32, -1.25, 3.0];
        assert_eq!(from_bytes(&to_bytes(&vector)).unwrap(), vector);
        assert!(from_bytes(&[1, 2, 3]).is_none());
        assert!((cosine(&[1.0, 0.0], &[2.0, 0.0]) - 1.0).abs() < 1e-9);
        assert!(cosine(&[1.0, 0.0], &[0.0, 3.0]).abs() < 1e-9);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
        assert_eq!(digest(" 猫 "), digest("猫"));
        assert_ne!(digest("猫"), digest("狗"));
    }

    #[test]
    fn only_what_stands_out_from_the_rest_counts() {
        let mut closeness: HashMap<String, f64> = (0..20)
            .map(|index| (format!("m{index}"), 0.30 + f64::from(index % 3) * 0.01))
            .collect();
        closeness.insert("close".into(), 0.80);
        let out = standing_out(&closeness);
        assert_eq!(out.keys().collect::<Vec<_>>(), vec!["close"]);
        // Too few to know what the rest are like.
        let few: HashMap<String, f64> = [("a".to_string(), 0.9), ("b".to_string(), 0.1)].into();
        assert!(standing_out(&few).is_empty());
    }

    #[test]
    fn a_topic_brings_back_only_what_is_close_in_its_own_right() {
        use myriad_agent_rules::memory::rank::brought_back;
        // The best of unrelated things still stands out from the rest.
        let mut closeness: HashMap<String, f64> = (0..20)
            .map(|index| (format!("m{index}"), 0.08 + f64::from(index % 3) * 0.01))
            .collect();
        closeness.insert("unrelated".into(), 0.30);
        assert!(standing_out(&closeness).contains_key("unrelated"));
        assert!(brought_back(&closeness).is_empty());
        closeness.insert("related".into(), 0.55);
        assert_eq!(
            brought_back(&closeness).keys().collect::<Vec<_>>(),
            vec!["related"]
        );
    }
}

/// The vectors kept for `rows` under the model in use, by memory id; up to
/// `fill` of those still without one are given one behind the reply. None
/// when there is no model or the vectors could not be read.
pub async fn vectors_of<C: ConnectionTrait>(
    db: &C,
    rows: &[Memo],
    fill: usize,
) -> Option<HashMap<String, Vec<f32>>> {
    #[cfg(test)]
    if crate::services::channel_group::g0::on() {
        let _ = (db, fill);
        return Some(
            rows.iter()
                .filter_map(|row| {
                    let vector = crate::services::channel_group::g0::vector(row.content.trim())?;
                    Some((row.id.clone(), vector))
                })
                .collect(),
        );
    }
    let meaning = Meaning::current().await?;
    let model = meaning.model.as_str();
    let mut vectors: HashMap<String, Vector> = HashMap::new();
    let mut unknown: Vec<Memo> = Vec::new();
    for row in rows {
        match cached(&KNOWN, model, &digest(&row.content)) {
            Some(vector) => {
                vectors.insert(row.id.clone(), vector);
            }
            None => unknown.push(row.clone()),
        }
    }
    let kept = stored(db, model, &unknown).await.ok()?;
    for row in &unknown {
        if let Some(vector) = kept.get(&row.id) {
            keep(&KNOWN, model, &digest(&row.content), vector.clone());
            vectors.insert(row.id.clone(), vector.clone());
        }
    }
    // Rows come newest first: the newest without a vector are embedded first.
    let missing: Vec<Memo> = unknown
        .into_iter()
        .filter(|row| !vectors.contains_key(&row.id))
        .take(fill)
        .collect();
    fill_behind(missing);
    Some(
        vectors
            .into_iter()
            .map(|(id, vector)| (id, vector.as_ref().clone()))
            .collect(),
    )
}

/// The vector of what was asked, under the model in use; none when there is
/// none or it did not answer in time.
pub async fn embed_asked(query: &str) -> Option<Vec<f32>> {
    let query = query.trim();
    #[cfg(test)]
    if crate::services::channel_group::g0::on() {
        return crate::services::channel_group::g0::vector(query);
    }
    let meaning = Meaning::current().await?;
    let model = meaning.model.as_str();
    if let Some(vector) = cached(&ASKED, model, query) {
        return Some(vector.as_ref().clone());
    }
    let started = std::time::Instant::now();
    match tokio::time::timeout(ask_within(), meaning.asker().embed(&[query.to_string()])).await {
        Ok(Ok(mut embedded)) if !embedded.is_empty() => {
            let vector = Arc::new(embedded.swap_remove(0));
            keep(&ASKED, model, query, vector.clone());
            Some(vector.as_ref().clone())
        }
        unanswered => {
            asked_unanswered("asked", &unanswered, started.elapsed());
            None
        }
    }
}
