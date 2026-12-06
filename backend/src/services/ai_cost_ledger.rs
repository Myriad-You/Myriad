//! Append-only per-call AI cost ledger (write path).
//!
//! `ai_quota_usage` answers "how much budget is left today"; this ledger
//! answers "which caller spent what, when, on which provider/model". Entries are
//! written for governed AI tasks (Tapp / scheduler) via [`record_ai_cost`], and
//! for every other site-wide path from `AiAnalyzer` / image / speech hooks.
//! When a task-local [`AiLedgerAttribution`] is active, that source/user is
//! used; otherwise the hook still writes an `internal` row so usage cannot
//! vanish. Governed tasks wrap their provider call in
//! [`with_ai_ledger_suppressed`] to avoid double-count. **Admin subjects are
//! included** — this is full-site usage, not visitor-stats style staff
//! exclusion. A call's tokens and cost are what its answers reported
//! ([`reporting`], priced by [`crate::services::ai_pricing`]): real token
//! counts (`tokens_estimated` false) and `cost_micro_usd` when every answer
//! had a cost. Without a report they are the same length/4 estimates the
//! quota system uses (images/speech use the helpers below), marked
//! estimated, and the cost stays NULL.
//!
//! HTTP list endpoint stays in the API layer; only the best-effort append lives
//! here so AI task execution does not import `crate::api`.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement, Value as SeaValue};

/// Task-local attribution for non-governed paths that call `AiAnalyzer` / image /
/// speech directly (Agent, report generation, prompt tools, …). Governed tasks
/// already call [`record_ai_cost`] explicitly and should wrap the provider call
/// in [`with_ai_ledger_suppressed`] (avoids double-count).
#[derive(Debug, Clone)]
pub struct AiLedgerAttribution {
    pub subject_id: i32,
    pub owner_id: i32,
    pub source: String,
    pub operation: String,
    /// The Tapp installation that made the call; site callers (Agent,
    /// reports, the persona, …) have none and are told apart by `source`.
    pub tapp_id: Option<String>,
    /// The rig API tenant the call was made for (`rig_api_tenants.id`); its
    /// subject is then the site account that keeps the tenant.
    pub tenant_id: Option<String>,
    pub task_id: String,
    /// The rig job's paid call this is (`rig_job_calls.id`), recorded before
    /// it was sent: its ledger row is the one of that id, an estimate written
    /// meanwhile replaced by the answer.
    pub call_id: Option<String>,
}

impl AiLedgerAttribution {
    /// Site-wide caller that is not a Tapp install: no `tapp_id`.
    pub fn site(subject_id: i32, source: impl Into<String>, operation: impl Into<String>) -> Self {
        let source = source.into();
        let operation = operation.into();
        Self {
            subject_id,
            owner_id: subject_id,
            tapp_id: None,
            tenant_id: None,
            task_id: operation.clone(),
            source,
            operation,
            call_id: None,
        }
    }
}

/// Running token total for one logical unit of work.
///
/// A caller that reserves AI quota up front needs to know what the work
/// actually cost in order to settle the reservation, but the spend is spread
/// across nested `AiAnalyzer` calls it never sees — an agent turn covers
/// planning, per-step handlers, dynamic-step analysis and response generation.
/// The meter is task-local and is not snapshotted onto spawned work (memory extraction).
/// Rather than thread counters through every call site, the
/// meter rides the same task-local scope the ledger already uses and is
/// incremented from the one place every call passes through.
///
/// Counts match ledger usage: provider-reported tokens when available, otherwise
/// length/4 estimates. Durable Work reservations may conservatively charge more.
#[derive(Debug, Clone, Default)]
pub struct AiUsageMeter {
    total_tokens: Arc<AtomicU64>,
}

impl AiUsageMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Tokens charged inside the scope so far.
    pub fn total_tokens(&self) -> u64 {
        self.total_tokens.load(Ordering::Relaxed)
    }

    fn add(&self, tokens: u64) {
        self.total_tokens.fetch_add(tokens, Ordering::Relaxed);
    }
}

/// What the answers inside one call reported: their usage added up, and
/// their cost while every one of them had one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reported {
    pub usage: crate::services::ai_pricing::Usage,
    /// At least one answer reported usage.
    pub answers: u64,
    pub cost_usd: f64,
    /// An answer reported usage but no cost (no price for its model).
    pub unpriced: bool,
    /// Why each answer that said so stopped (`end_turn`, `max_tokens`,
    /// `refusal`, `stop`, `length`…), in the order they were read.
    pub stops: Vec<String>,
}

impl Reported {
    /// One answer of `model` that reported `usage`, priced.
    pub fn of(model: &str, usage: crate::services::ai_pricing::Usage) -> Self {
        let cost = crate::services::ai_pricing::cost_usd(model, &usage);
        Self {
            usage,
            answers: 1,
            cost_usd: cost.unwrap_or(0.0),
            unpriced: cost.is_none(),
            stops: Vec::new(),
        }
    }

    fn add(&mut self, other: &Reported) {
        self.usage.add(other.usage);
        self.answers += other.answers;
        self.cost_usd += other.cost_usd;
        self.unpriced |= other.unpriced;
        self.stops.extend(other.stops.iter().cloned());
    }

    /// Prompt and output tokens, as the ledger keeps them.
    pub fn tokens(&self) -> (i32, i32) {
        let clamp = |tokens: u64| i32::try_from(tokens).unwrap_or(i32::MAX);
        (clamp(self.usage.prompt()), clamp(self.usage.output))
    }

    /// Micro-dollars, when every answer had a cost.
    pub fn cost_micro_usd(&self) -> Option<i64> {
        (!self.unpriced).then(|| micro_usd(self.cost_usd))
    }
}

tokio::task_local! {
    static REPORTED: Arc<std::sync::Mutex<Reported>>;
}

/// `fut`, and what the answers read inside it reported (`None`: none
/// reported usage). What it gathers is added to an enclosing call's too, so
/// a governed task sees what the analyzer calls inside it reported.
pub async fn reporting<F: Future>(fut: F) -> (F::Output, Option<Reported>) {
    let here = Arc::new(std::sync::Mutex::new(Reported::default()));
    let out = REPORTED.scope(here.clone(), fut).await;
    let reported = here
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let _ = REPORTED.try_with(|outer| {
        outer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .add(&reported);
    });
    (out, (reported.answers > 0).then_some(reported))
}

/// One answer read, as its source sent it (a whole JSON body, or a stream's
/// usage gathered by the reader): kept in the current call's report.
/// `asked` is the model the call named, for an answer that does not say.
pub(crate) fn note_answer(answer: &serde_json::Value, asked: Option<&str>) {
    let answered = crate::services::ai_pricing::answered(answer, asked);
    if let Some(usage) = answered.usage {
        keep(Reported {
            usage,
            answers: 1,
            cost_usd: answered.cost_usd.unwrap_or(0.0),
            unpriced: answered.cost_usd.is_none(),
            stops: stop_of(answer).into_iter().collect(),
        });
    }
}

/// Why an answer stopped, as its source says it: Anthropic's
/// `stop_reason`, an OpenAI-shaped `finish_reason`, Gemini's
/// `finishReason`.
fn stop_of(answer: &serde_json::Value) -> Option<String> {
    answer["stop_reason"]
        .as_str()
        .or_else(|| answer["choices"][0]["finish_reason"].as_str())
        .or_else(|| answer["candidates"][0]["finishReason"].as_str())
        .map(str::to_string)
}

/// A streamed answer's usage, gathered by its reader: kept in the current
/// call's report, priced as `model`.
pub(crate) fn note_usage(model: &str, usage: crate::services::ai_pricing::Usage) {
    keep(Reported::of(model, usage));
}

fn keep(reported: Reported) {
    let _ = REPORTED.try_with(|here| {
        here.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .add(&reported);
    });
}

tokio::task_local! {
    static AI_LEDGER_ATTRIBUTION: AiLedgerAttribution;
    static AI_USAGE_METER: AiUsageMeter;
    static WORK_USAGE_METER: AiUsageMeter;
    static AI_LEDGER_SUPPRESSED: bool;
}

/// Run `fut` with ledger attribution for any nested `AiAnalyzer` calls.
pub async fn with_ai_ledger_attribution<F, T>(attr: AiLedgerAttribution, fut: F) -> T
where
    F: Future<Output = T>,
{
    AI_LEDGER_ATTRIBUTION.scope(attr, fut).await
}

/// Run `fut` with `meter` accumulating every nested `AiAnalyzer` call.
///
/// Kept independent of the attribution scope so an inner
/// [`with_ai_ledger_attribution`] — the executor re-scopes per recipe — narrows
/// attribution without detaching the meter from the outer unit of work.
pub async fn with_ai_usage_meter<F, T>(meter: AiUsageMeter, fut: F) -> T
where
    F: Future<Output = T>,
{
    AI_USAGE_METER.scope(meter, fut).await
}

/// Work accounting coexists with the outer daily-quota meter.
pub(crate) async fn with_work_usage_meter<F: Future>(meter: AiUsageMeter, fut: F) -> F::Output {
    WORK_USAGE_METER.scope(meter, fut).await
}

pub(crate) fn work_tokens() -> u64 {
    WORK_USAGE_METER
        .try_with(AiUsageMeter::total_tokens)
        .unwrap_or(0)
}

/// Skip hook writes inside `fut` because the caller records the task itself.
pub async fn with_ai_ledger_suppressed<F, T>(fut: F) -> T
where
    F: Future<Output = T>,
{
    AI_LEDGER_SUPPRESSED.scope(true, fut).await
}

/// Attribute nested analyzer / image / speech calls to a site-wide source.
pub async fn with_site_ai_ledger<F, T>(subject_id: i32, source: &str, operation: &str, fut: F) -> T
where
    F: Future<Output = T>,
{
    with_ai_ledger_attribution(
        AiLedgerAttribution::site(subject_id, source, operation),
        fut,
    )
    .await
}

/// Map a site-owner lookup onto a billing subject. Errors stay errors and
/// must not become another real user id.
pub fn site_owner_id_from_lookup(lookup: Result<Option<i32>, String>) -> Result<i32, String> {
    match lookup {
        Ok(Some(id)) => Ok(id),
        Ok(None) => Err("AI billing owner is not configured".to_string()),
        Err(error) => Err(error),
    }
}

/// Durable site owner. Lookup/decode failure is not user `1`.
pub async fn resolve_site_owner_id() -> Result<i32, String> {
    let lookup = match crate::services::process_db::database() {
        Ok(db) => crate::services::principal::site_owner_id(&db)
            .await
            .map_err(|_| "AI billing owner is unavailable".to_string()),
        Err(_) => Err("AI billing owner is unavailable".to_string()),
    };
    site_owner_id_from_lookup(lookup)
}

fn ledger_write_enabled() -> bool {
    !AI_LEDGER_SUPPRESSED
        .try_with(|suppressed| *suppressed)
        .unwrap_or(false)
}

fn fallback_attribution() -> AiLedgerAttribution {
    AiLedgerAttribution::site(0, "internal", "unattributed")
}

fn current_attribution() -> Option<AiLedgerAttribution> {
    AI_LEDGER_ATTRIBUTION.try_with(|c| c.clone()).ok()
}

/// Attribution active on this task, for work that is about to be spawned.
///
/// A detached task starts with empty task-locals, so background work would
/// otherwise vanish from the cost ledger. Callers re-install the snapshot with
/// [`with_ai_ledger_attribution`] inside the spawned future. The usage meter is
/// deliberately not part of the snapshot: spawned work outlives the turn that
/// would settle it.
pub fn current_ai_attribution() -> Option<AiLedgerAttribution> {
    current_attribution()
}

/// Length/4 estimate used by the text analyzer hook.
pub fn estimate_text_tokens(chars: usize) -> i32 {
    i32::try_from(chars / 4).unwrap_or(i32::MAX)
}

/// Prompt length/4 plus a size-based placeholder for one generated image.
pub fn estimate_image_tokens(prompt: &str, width: u32, height: u32) -> (i32, i32) {
    let input = estimate_text_tokens(prompt.len());
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    let output = i32::try_from((pixels / 256).clamp(256, 16_384)).unwrap_or(16_384);
    (input, output)
}

/// File TTS: charge the spoken text on both sides until audio pricing exists.
pub fn estimate_tts_tokens(text: &str) -> (i32, i32) {
    let tokens = estimate_text_tokens(text.len()).max(1);
    (tokens, tokens)
}

/// File STT: audio bytes/100 in, transcript length/4 out.
pub fn estimate_stt_tokens(audio_bytes: usize, transcript: &str) -> (i32, i32) {
    let input = i32::try_from(audio_bytes / 100).unwrap_or(i32::MAX).max(1);
    let output = estimate_text_tokens(transcript.len());
    (input, output)
}

/// Ledger write from analyzer calls: what the call's answers reported, else
/// the length/4 estimate of its text.
pub async fn record_ai_call_reported(
    provider: &str,
    model: &str,
    input_chars: usize,
    output_chars: usize,
    reported: Option<&Reported>,
    status: &str,
    error_code: Option<&str>,
) {
    let Some(reported) = reported else {
        return record_ai_call_from_attribution(
            provider,
            model,
            input_chars,
            output_chars,
            status,
            error_code,
        )
        .await;
    };
    let (input_tokens, output_tokens) = reported.tokens();
    #[cfg(test)]
    spent::cached(reported.usage);
    record_tokens(
        provider,
        model,
        Tokens {
            input: input_tokens,
            output: output_tokens,
            estimated: false,
            cost_micro_usd: reported.cost_micro_usd(),
        },
        status,
        error_code,
    )
    .await;
}

/// Best-effort ledger write from analyzer text hooks (`estimate_text_tokens`).
///
/// Writes even without a task-local attribution (`source=internal`) so a
/// forgotten wrapper cannot hide spend. Governed Tapp tasks suppress this.
pub async fn record_ai_call_from_attribution(
    provider: &str,
    model: &str,
    input_chars: usize,
    output_chars: usize,
    status: &str,
    error_code: Option<&str>,
) {
    record_ai_tokens_from_attribution(
        provider,
        model,
        estimate_text_tokens(input_chars),
        estimate_text_tokens(output_chars),
        status,
        error_code,
    )
    .await;
}

/// Same hook with caller-supplied token estimates (images, speech).
/// `fut`, its calls counted under `step` by the tests' spend counter;
/// outside tests just `fut`.
pub(crate) async fn as_step<F: std::future::Future>(step: &str, fut: F) -> F::Output {
    #[cfg(test)]
    return spent::during(step, fut).await;
    #[cfg(not(test))]
    {
        let _ = step;
        fut.await
    }
}

pub async fn record_ai_tokens_from_attribution(
    provider: &str,
    model: &str,
    input_tokens: i32,
    output_tokens: i32,
    status: &str,
    error_code: Option<&str>,
) {
    record_tokens(
        provider,
        model,
        Tokens {
            input: input_tokens,
            output: output_tokens,
            estimated: true,
            cost_micro_usd: None,
        },
        status,
        error_code,
    )
    .await;
}

/// Dollars as the ledger keeps them: micro-dollars, never below zero.
fn micro_usd(cost_usd: f64) -> i64 {
    (cost_usd.max(0.0) * 1_000_000.0).round() as i64
}

/// `record_ai_tokens_from_attribution` of an answer that reported a cost
/// but no usage: its tokens the estimate it was sent with, its cost the one
/// it reported (`ai_pricing::answered`), none when it reported none.
pub async fn record_ai_estimate_from_attribution(
    provider: &str,
    model: &str,
    (input_tokens, output_tokens): (i32, i32),
    cost_usd: Option<f64>,
    status: &str,
    error_code: Option<&str>,
) {
    record_tokens(
        provider,
        model,
        Tokens {
            input: input_tokens,
            output: output_tokens,
            estimated: true,
            cost_micro_usd: cost_usd.map(micro_usd),
        },
        status,
        error_code,
    )
    .await;
}

/// Token counts for one row, and whether they are estimates.
pub struct Tokens {
    pub input: i32,
    pub output: i32,
    pub estimated: bool,
    pub cost_micro_usd: Option<i64>,
}

async fn record_tokens(
    provider: &str,
    model: &str,
    tokens: Tokens,
    status: &str,
    error_code: Option<&str>,
) {
    let input_tokens = tokens.input.max(0);
    let output_tokens = tokens.output.max(0);

    #[cfg(test)]
    spent::add(
        model,
        input_tokens,
        output_tokens,
        status,
        tokens.estimated,
        tokens.cost_micro_usd,
    );

    // Metered even without attribution: planner / nested work must still settle.
    let _ = AI_USAGE_METER.try_with(|meter| {
        meter.add(u64::from(input_tokens as u32) + u64::from(output_tokens as u32));
    });

    let _ = WORK_USAGE_METER.try_with(|meter| {
        meter.add(u64::from(input_tokens as u32) + u64::from(output_tokens as u32))
    });

    if !ledger_write_enabled() {
        return;
    }
    let attr = current_attribution().unwrap_or_else(fallback_attribution);
    let Ok(db) = crate::services::process_db::database() else {
        return;
    };
    record_ai_cost_of_call(
        &db,
        attr.tenant_id.as_deref(),
        attr.call_id.as_deref(),
        AiCostLedgerEntry {
            subject_id: attr.subject_id,
            owner_id: attr.owner_id,
            tapp_id: attr.tapp_id.as_deref(),
            task_id: &attr.task_id,
            source: &attr.source,
            operation: &attr.operation,
            provider,
            model,
            input_tokens,
            output_tokens,
            tokens_estimated: tokens.estimated,
            cost_micro_usd: tokens.cost_micro_usd,
            status,
            error_code,
        },
    )
    .await;
}

pub struct AiCostLedgerEntry<'a> {
    pub subject_id: i32,
    pub owner_id: i32,
    /// The Tapp installation, when a Tapp made the call.
    pub tapp_id: Option<&'a str>,
    pub task_id: &'a str,
    /// "runtime" · "scheduler" · "agent" · "reports" · "internal:<caller>" …
    pub source: &'a str,
    pub operation: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub input_tokens: i32,
    pub output_tokens: i32,
    /// Length/4 estimates, not what the source reported.
    pub tokens_estimated: bool,
    /// What the source reported it cost, in micro-dollars, when known.
    pub cost_micro_usd: Option<i64>,
    pub status: &'a str,
    pub error_code: Option<&'a str>,
}

/// Best-effort insert: the ledger must never fail the AI task itself.
pub async fn record_ai_cost(db: &DatabaseConnection, entry: AiCostLedgerEntry<'_>) {
    record_ai_cost_for(db, None, entry).await;
}

/// `record_ai_cost`, the call made for the rig API tenant `tenant_id`.
pub async fn record_ai_cost_for(
    db: &DatabaseConnection,
    tenant_id: Option<&str>,
    entry: AiCostLedgerEntry<'_>,
) {
    record_ai_cost_of_call(db, tenant_id, None, entry).await;
}

/// `record_ai_cost_for`, the row of the rig job's paid call `call_id` when it
/// is one: written over that call's estimate (`unsettled`, written when its
/// job's process went away before the answer), never over an answer.
async fn record_ai_cost_of_call(
    db: &DatabaseConnection,
    tenant_id: Option<&str>,
    call_id: Option<&str>,
    entry: AiCostLedgerEntry<'_>,
) {
    let result = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            r#"
                INSERT INTO ai_cost_ledger
                    (subject_id, owner_id, tapp_id, task_id, source, operation,
                     provider, model, input_tokens, output_tokens,
                     tokens_estimated, cost_micro_usd, status, error_code, tenant_id, call_id)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
                ON CONFLICT (call_id) WHERE call_id IS NOT NULL DO UPDATE SET
                    input_tokens = EXCLUDED.input_tokens,
                    output_tokens = EXCLUDED.output_tokens,
                    tokens_estimated = EXCLUDED.tokens_estimated,
                    cost_micro_usd = EXCLUDED.cost_micro_usd,
                    status = EXCLUDED.status,
                    error_code = EXCLUDED.error_code
                WHERE ai_cost_ledger.status = 'unsettled'
            "#,
            vec![
                SeaValue::Int(Some(entry.subject_id)),
                SeaValue::Int(Some(entry.owner_id)),
                SeaValue::String(entry.tapp_id.map(str::to_string)),
                SeaValue::String(Some(entry.task_id.to_string())),
                SeaValue::String(Some(entry.source.to_string())),
                SeaValue::String(Some(entry.operation.to_string())),
                SeaValue::String(Some(entry.provider.to_string())),
                SeaValue::String(Some(entry.model.to_string())),
                SeaValue::Int(Some(entry.input_tokens.max(0))),
                SeaValue::Int(Some(entry.output_tokens.max(0))),
                SeaValue::Bool(Some(entry.tokens_estimated)),
                SeaValue::BigInt(entry.cost_micro_usd),
                SeaValue::String(Some(entry.status.to_string())),
                SeaValue::String(entry.error_code.map(|code| code.to_string())),
                SeaValue::String(tenant_id.map(str::to_string)),
                SeaValue::String(call_id.map(str::to_string)),
            ],
        ))
        .await;
    if let Err(error) = result {
        tracing::error!(
            %error,
            tapp_id = ?entry.tapp_id,
            task_id = entry.task_id,
            "[AI ledger] Failed to append AI cost ledger entry"
        );
    }
}

/// `call` once; in a memory bench (a test build), again as long as
/// `spent::again_after` says to wait for what the network dropped
/// (`failed` reads a result's status and error, `None` when it is not a
/// failure). Outside tests the choice is made when it is compiled: one call,
/// nothing else.
pub(crate) async fn once_or_again<R, F: std::future::Future<Output = R>>(
    model: &str,
    mut call: impl FnMut() -> F,
    failed: impl Fn(&R) -> Option<(Option<u16>, &anyhow::Error)>,
) -> R {
    #[cfg(not(test))]
    {
        let _ = (model, failed);
        call().await
    }
    #[cfg(test)]
    {
        let mut attempt = 0;
        loop {
            let result = call().await;
            let Some(wait) = failed(&result)
                .and_then(|(status, error)| spent::again_after(model, status, error, attempt))
            else {
                return result;
            };
            tokio::time::sleep(wait).await;
            attempt += 1;
        }
    }
}

/// What every model call in this test process spent, by model, with the
/// same estimates the ledger keeps: the memory benches report it, so what a
/// run costs is known from the last run instead of guessed.
#[cfg(test)]
pub(crate) mod spent {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    /// Calls, input tokens, output tokens, calls that failed.
    type Spent = BTreeMap<String, (u64, u64, u64, u64)>;
    static SPENT: Mutex<Spent> = Mutex::new(BTreeMap::new());
    /// The same, by what each call was for.
    static BY_STEP: Mutex<Spent> = Mutex::new(BTreeMap::new());
    /// Failed calls by model and why, where the caller said why.
    static BECAUSE: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
    /// Calls whose tokens are length/4 estimates: no answer said its usage.
    static ESTIMATED: Mutex<u64> = Mutex::new(0);
    /// What the ledger rows say they cost (`cost_micro_usd`), added up.
    static ROW_COST: Mutex<i64> = Mutex::new(0);
    /// What the calls cost in dollars (the source's `usage.cost`, else
    /// the usage the answer reported at the list price,
    /// [`crate::services::ai_pricing`]), and how many answers had a cost
    /// and how many did not.
    static CHARGED: Mutex<(f64, u64, u64)> = Mutex::new((0.0, 0, 0));
    /// Prompt tokens read from a provider's cache and written to one, by
    /// what each call was for (inside `BY_STEP`'s input tokens).
    static CACHED: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());
    /// The same dollars over the whole process: never taken.
    static CHARGED_ALL: Mutex<f64> = Mutex::new(0.0);
    /// The models of answers that had no cost (no price, or no usage):
    /// a capped run starts nothing more once there is one, since what it
    /// spends is no longer known. Never taken.
    static UNPRICED: Mutex<std::collections::BTreeSet<String>> =
        Mutex::new(std::collections::BTreeSet::new());
    /// Models asked for that cost nothing: a model served on this machine
    /// for a bench (`memory::meaning::bench`). Their answers are counted
    /// at no cost, never as unpriced.
    static FREE: Mutex<std::collections::BTreeSet<String>> =
        Mutex::new(std::collections::BTreeSet::new());

    /// `model`, asked by that name, costs nothing.
    pub(crate) fn costs_nothing(model: &str) {
        FREE.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(model.to_string());
    }

    /// Whether an answer from `model` was counted as having no cost.
    pub(crate) fn unpriced(model: &str) -> bool {
        UNPRICED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(model)
    }

    /// A successful answer's body: what it cost, kept. `asked` is the
    /// model the call named, for an answer that does not say.
    pub(crate) fn charged(body: &[u8], asked: Option<&str>) {
        let answered = serde_json::from_slice::<serde_json::Value>(body)
            .map(|body| crate::services::ai_pricing::answered(&body, asked))
            .unwrap_or_default();
        let free = asked.is_some_and(|asked| {
            FREE.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(asked)
        });
        let cost = if free { Some(0.0) } else { answered.cost_usd };
        // `MEROPE_BENCH_SHOW_USAGE=1`: each answer's own usage, to check the
        // totals against.
        if std::env::var_os("MEROPE_BENCH_SHOW_USAGE").is_some() {
            eprintln!(
                "answer usage: {} {:?} cost {:?}",
                answered.model, answered.usage, cost
            );
        }
        if cost.is_none() {
            let model = if answered.model.is_empty() {
                "a model the answer did not name".to_string()
            } else {
                answered.model
            };
            UNPRICED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(model);
        }
        let mut charged = CHARGED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match cost {
            Some(cost) => {
                charged.0 += cost;
                charged.1 += 1;
                *CHARGED_ALL
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) += cost;
            }
            None => charged.2 += 1,
        }
    }

    /// What the source has said the calls cost so far in this process, in
    /// dollars.
    pub(crate) fn charged_so_far() -> f64 {
        *CHARGED_ALL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The account said it is out of credit (402) in this process.
    static OUT_OF_CREDIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Whether a run is to start nothing more: the account is out of
    /// credit, or what the source said the calls cost has passed
    /// `MEROPE_BENCH_SPEND_LIMIT` (dollars). What is under way finishes.
    pub(crate) fn stop_starting() -> Option<String> {
        if OUT_OF_CREDIT.load(std::sync::atomic::Ordering::Relaxed) {
            return Some("out of credit (402)".to_string());
        }
        let limit: f64 = std::env::var("MEROPE_BENCH_SPEND_LIMIT")
            .ok()
            .and_then(|limit| limit.parse().ok())?;
        let unpriced = UNPRICED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        if !unpriced.is_empty() {
            return Some(format!(
                "an answer had no cost (no price or no usage): {}",
                unpriced.join(", ")
            ));
        }
        let spent = charged_so_far();
        (spent > limit).then(|| format!("charged ${spent:.4} past the limit ${limit}"))
    }

    tokio::task_local! {
        static STEP: String;
        /// The failures said inside one `failures_in`.
        static HERE: std::sync::Arc<Mutex<Vec<String>>>;
    }

    /// `fut`, and every failure said while it ran, as `model: why`: one
    /// question's run knows whether the network, not her, cost it.
    pub(crate) async fn failures_in<F: std::future::Future>(fut: F) -> (F::Output, Vec<String>) {
        let here = std::sync::Arc::new(Mutex::new(Vec::new()));
        let out = HERE.scope(here.clone(), fut).await;
        let failed =
            std::mem::take(&mut *here.lock().unwrap_or_else(|poisoned| poisoned.into_inner()));
        (out, failed)
    }

    /// `attempt` made as production makes a memory job again: up to `most`
    /// tries while `again` says the one made is to be made again, waiting
    /// `wait(n)` after the `n`th. The failures of a try that a later one
    /// makes up for are counted as retried, not said for the run: one
    /// dropped connection, ridden out as production rides it out, does not
    /// cost a whole question. When none comes through, all of them are said.
    pub(crate) async fn tried_as_production_tries<T, F: std::future::Future<Output = T>>(
        most: u8,
        wait: impl Fn(u8) -> std::time::Duration,
        mut attempt: impl FnMut() -> F,
        again: impl Fn(&T) -> bool,
    ) -> T {
        let mut before = Vec::new();
        let mut tried = 1;
        loop {
            let (out, failed) = failures_in(attempt()).await;
            if !again(&out) {
                made_up_for(before);
                said(failed);
                return out;
            }
            before.extend(failed);
            if tried >= most {
                said(before);
                return out;
            }
            tokio::time::sleep(wait(tried)).await;
            tried += 1;
        }
    }

    /// Whether a `failures_in` is counting the failures said here: a
    /// question of the memory bench is being run.
    pub(crate) fn counting() -> bool {
        HERE.try_with(|_| ()).is_ok()
    }

    /// Failures of tries a later try made up for: counted as retried, not
    /// said for the run.
    pub(crate) fn made_up_for(failed: Vec<String>) {
        for failure in failed {
            eprintln!("model call retried: {failure}");
            *BECAUSE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(format!("retried: {failure}"))
                .or_default() += 1;
        }
    }

    /// Failures said again for the `failures_in` around this one.
    pub(crate) fn said(failed: Vec<String>) {
        let _ = HERE.try_with(|here| {
            here.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .extend(failed)
        });
    }

    /// `fut`, its calls counted as `step` unless an outer step is set.
    pub(super) async fn during<F: std::future::Future>(step: &str, fut: F) -> F::Output {
        if STEP.try_with(|_| ()).is_ok() {
            fut.await
        } else {
            STEP.scope(step.to_string(), fut).await
        }
    }

    fn count(
        into: &Mutex<Spent>,
        key: String,
        input_tokens: i32,
        output_tokens: i32,
        failed: bool,
    ) {
        let mut spent = into.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = spent.entry(key).or_default();
        entry.0 += 1;
        entry.1 += input_tokens as u64;
        entry.2 += output_tokens as u64;
        entry.3 += u64::from(failed);
    }

    /// A call that failed is counted and said: an embedding that fails sends
    /// recall back to words alone without a word in the log, and a run
    /// watched only for its own failures would not know.
    pub(super) fn add(
        model: &str,
        input_tokens: i32,
        output_tokens: i32,
        status: &str,
        estimated: bool,
        cost_micro_usd: Option<i64>,
    ) {
        if let Some(cost) = cost_micro_usd {
            *ROW_COST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) += cost;
        }
        if estimated {
            *ESTIMATED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) += 1;
        }
        let failed = status == "failed";
        if failed {
            eprintln!("model call failed: {model}");
        }
        count(
            &SPENT,
            model.to_string(),
            input_tokens,
            output_tokens,
            failed,
        );
        count(&BY_STEP, step_now(), input_tokens, output_tokens, failed);
    }

    /// What a call's answers read from a provider's cache and wrote to it,
    /// kept by the step its tokens are.
    pub(super) fn cached(usage: crate::services::ai_pricing::Usage) {
        if usage.cache_read + usage.cache_write == 0 {
            return;
        }
        let mut cached = CACHED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = cached.entry(step_now()).or_default();
        entry.0 += usage.cache_read;
        entry.1 += usage.cache_write;
    }

    /// What the call being made is for: its bench step, else its ledger
    /// operation.
    fn step_now() -> String {
        STEP.try_with(|step| step.clone())
            .ok()
            .or_else(|| super::current_ai_attribution().map(|attribution| attribution.operation))
            .unwrap_or_else(|| "unlabeled".to_string())
    }

    /// Why a call to `model` failed, said and counted: a timeout, which
    /// recall waiting on meaning meets now and then, or the status the
    /// source answered with (402 is out of credit), or the error's start.
    pub(crate) fn because(model: &str, error: &anyhow::Error) {
        let why = reason(error);
        if why == "HTTP 402" {
            OUT_OF_CREDIT.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        eprintln!("model call failed because: {model}: {why}");
        let _ = HERE.try_with(|here| {
            here.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(format!("{model}: {why}"));
        });
        *BECAUSE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(format!("{model}: {why}"))
            .or_default() += 1;
    }

    /// How long to wait before making a call again that failed on its
    /// `attempt`th try (from 0), when the run asks for it
    /// (`MEROPE_BENCH_RETRY_CALLS=<n>`, at most n more tries) and the
    /// network failed it: a timeout, no connection or name lookup, or the
    /// source busy (5xx, 429). What the account refuses (402 out of credit,
    /// the rest of 4xx) and whatever came back are never asked again. A try
    /// made again is counted as retried, not as a failure of the run: one
    /// dropped call does not cost a whole question.
    pub(crate) fn again_after(
        model: &str,
        status: Option<u16>,
        error: &anyhow::Error,
        attempt: usize,
    ) -> Option<std::time::Duration> {
        let most: usize = std::env::var("MEROPE_BENCH_RETRY_CALLS")
            .ok()
            .and_then(|most| most.parse().ok())
            .unwrap_or(0);
        if attempt >= most || OUT_OF_CREDIT.load(std::sync::atomic::Ordering::Relaxed) {
            return None;
        }
        let why = reason(error);
        let code = status.or_else(|| why.strip_prefix("HTTP ").and_then(|code| code.parse().ok()));
        let network = match code {
            Some(code) => code == 429 || (500..600).contains(&code),
            None => {
                let text = format!("{error:#}").to_lowercase();
                why == "timeout"
                    || [
                        "send request",
                        "send embeddings request",
                        "dns",
                        "lookup",
                        "connect",
                        "connection",
                        "broken pipe",
                        "decoding response body",
                        "unexpected eof",
                    ]
                    .iter()
                    .any(|word| text.contains(word))
            }
        };
        if !network {
            return None;
        }
        eprintln!("model call retried: {model}: {why}");
        *BECAUSE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(format!("retried: {model}: {why}"))
            .or_default() += 1;
        Some(std::time::Duration::from_secs([3, 10, 30][attempt.min(2)]))
    }

    pub(super) fn reason(error: &anyhow::Error) -> String {
        let text = format!("{error:#}");
        let timed_out = error.chain().any(|cause| {
            cause
                .downcast_ref::<reqwest::Error>()
                .is_some_and(reqwest::Error::is_timeout)
        });
        if timed_out || text.contains("timed out") {
            return "timeout".to_string();
        }
        // "OpenAI-compatible API error 402 Payment Required (endpoint: …"
        let status = text
            .split("API error ")
            .nth(1)
            .and_then(|rest| rest.get(..3))
            .filter(|code| code.bytes().all(|byte| byte.is_ascii_digit()));
        match status {
            Some(code) => format!("HTTP {code}"),
            None => text.chars().take(80).collect(),
        }
    }

    /// What was spent since the last call, by model, by step, and in all.
    pub(crate) fn take() -> serde_json::Value {
        let taken = |from: &Mutex<Spent>| {
            std::mem::take(&mut *from.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
        };
        let (spent, by_step) = (taken(&SPENT), taken(&BY_STEP));
        let because = std::mem::take(
            &mut *BECAUSE
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let charged = std::mem::take(
            &mut *CHARGED
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let total = spent.values().fold((0, 0, 0, 0), |sum, one| {
            (sum.0 + one.0, sum.1 + one.1, sum.2 + one.2, sum.3 + one.3)
        });
        let line = |(calls, input, output, failed): (u64, u64, u64, u64)| {
            serde_json::json!({"calls": calls, "input_tokens": input, "output_tokens": output,
                "failed": failed})
        };
        let lines = |spent: Spent| {
            spent
                .into_iter()
                .map(|(key, one)| (key, line(one)))
                .collect::<serde_json::Map<_, _>>()
        };
        serde_json::json!({
            "estimated": "tokens are what each answer reported; a call with no usage \
                is counted at length/4 (estimatedCalls)",
            "rowsCostMicroUsd": std::mem::take(
                &mut *ROW_COST
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ),
            "estimatedCalls": std::mem::take(
                &mut *ESTIMATED
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ),
            "by_model": lines(spent),
            "by_step": lines(by_step),
            "cachedByStep": std::mem::take(
                &mut *CACHED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()),
            )
            .into_iter()
            .map(|(step, (read, written))| {
                (step, serde_json::json!({"read": read, "written": written}))
            })
            .collect::<serde_json::Map<_, _>>(),
            "total": line(total),
            "failedBecause": because,
            "charged": {"usd": charged.0, "answersWithCost": charged.1,
                "answersWithoutCost": charged.2},
        })
    }
}

#[cfg(test)]
mod tests {
    /// A model served on this machine costs nothing and is known to: its
    /// answers, with no price and no cost, never stop a capped run.
    #[test]
    fn a_model_that_costs_nothing_is_never_unpriced() {
        let answer = br#"{"data": [{"index": 0, "embedding": [1.0]}]}"#;
        super::spent::charged(answer, Some("priced-nowhere-test#d"));
        assert!(super::spent::unpriced("priced-nowhere-test#d"));
        super::spent::costs_nothing("served-free-test#d");
        super::spent::charged(answer, Some("served-free-test#d"));
        assert!(!super::spent::unpriced("served-free-test#d"));
    }

    #[tokio::test]
    async fn a_call_keeps_what_its_answers_reported_and_so_does_the_call_around_it() {
        use serde_json::json;
        let (((), inner), outer) = super::reporting(async {
            let inner = super::reporting(async {
                super::note_answer(
                    &json!({"model": "claude-haiku-5-5", "stop_reason": "refusal",
                        "usage": {"input_tokens": 2000, "output_tokens": 100}}),
                    None,
                );
            })
            .await;
            super::note_answer(&json!({"choices": []}), None);
            inner
        })
        .await;
        let inner = inner.unwrap();
        assert_eq!(inner.tokens(), (2000, 100));
        assert_eq!(inner.cost_micro_usd(), Some(250));
        assert_eq!(outer.as_ref().unwrap().tokens(), (2000, 100));
        // Why each answer stopped goes with it, to the call around it too.
        assert_eq!(inner.stops, ["refusal"]);
        assert_eq!(outer.as_ref().unwrap().stops, ["refusal"]);
        // An answer of a model with no price: real tokens, no cost.
        let ((), unpriced) = super::reporting(async {
            super::note_answer(
                &json!({"usage": {"prompt_tokens": 10, "completion_tokens": 2}}),
                Some("someone/else"),
            );
        })
        .await;
        let unpriced = unpriced.unwrap();
        assert_eq!(
            (unpriced.tokens(), unpriced.cost_micro_usd()),
            ((10, 2), None)
        );
        // Nothing reported: the ledger estimates.
        assert_eq!(super::reporting(async {}).await.1, None);
    }

    use super::{
        AiCostLedgerEntry, AiLedgerAttribution, AiUsageMeter, estimate_image_tokens,
        estimate_stt_tokens, estimate_text_tokens, estimate_tts_tokens, ledger_write_enabled,
        record_ai_call_from_attribution, with_ai_ledger_attribution, with_ai_ledger_suppressed,
        with_ai_usage_meter, with_site_ai_ledger,
    };
    use super::{record_ai_tokens_from_attribution, with_work_usage_meter};

    #[tokio::test]
    async fn a_run_knows_the_failures_said_while_it_ran_and_no_others() {
        super::spent::because("outside", &anyhow::anyhow!("before"));
        let ((), failed) = super::spent::failures_in(async {
            super::spent::because("m", &anyhow::anyhow!("API error 503 Service Unavailable"));
            tokio::task::yield_now().await;
            super::spent::because("e", &anyhow::anyhow!("operation timed out"));
        })
        .await;
        assert_eq!(failed, ["m: HTTP 503", "e: timeout"]);
    }

    #[tokio::test]
    async fn a_try_made_again_that_comes_through_does_not_fail_the_run() {
        use super::spent::{because, failures_in, tried_as_production_tries};
        let quick = |_| std::time::Duration::ZERO;
        // Dropped once, then through: the dropped try is not the run's.
        let tries = std::cell::Cell::new(0);
        let (out, failed) = failures_in(tried_as_production_tries(
            3,
            quick,
            || {
                tries.set(tries.get() + 1);
                let now = tries.get();
                async move {
                    if now == 1 {
                        because("m", &anyhow::anyhow!("connection error: timed out"));
                    }
                    now
                }
            },
            |now| *now == 1,
        ))
        .await;
        assert_eq!((out, failed.len()), (2, 0));
        // Never through: every try's failure is the run's, and no more
        // tries than asked.
        let tries = std::cell::Cell::new(0);
        let ((), failed) = failures_in(tried_as_production_tries(
            3,
            quick,
            || {
                tries.set(tries.get() + 1);
                async { because("m", &anyhow::anyhow!("operation timed out")) }
            },
            |_| true,
        ))
        .await;
        assert_eq!(
            (tries.get(), failed),
            (3, vec!["m: timeout".to_string(); 3])
        );
    }

    #[tokio::test]
    async fn a_failed_call_says_whether_it_timed_out_or_what_the_source_answered() {
        let refused = anyhow::anyhow!(
            "OpenAI-compatible API error 402 Payment Required (endpoint: https://x/v1, model: m)"
        )
        .context("embeddings");
        assert_eq!(super::spent::reason(&refused), "HTTP 402");

        // A source that takes the request and never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let held = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let sent = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(100))
            .build()
            .unwrap()
            .get(format!("http://{address}/"))
            .send()
            .await
            .unwrap_err();
        let waited = anyhow::Error::new(sent).context("Failed to send embeddings request");
        assert_eq!(super::spent::reason(&waited), "timeout");
        held.abort();

        let other = anyhow::anyhow!("embeddings response is missing an input");
        assert_eq!(
            super::spent::reason(&other),
            "embeddings response is missing an input"
        );
    }

    #[tokio::test]
    async fn meter_accumulates_across_nested_calls() {
        let meter = AiUsageMeter::new();
        with_ai_usage_meter(meter.clone(), async {
            // 4000 chars in, 400 out -> length/4 estimates of 1000 + 100.
            record_ai_call_from_attribution("openai", "m", 4_000, 400, "completed", None).await;
            record_ai_call_from_attribution("openai", "m", 800, 0, "failed", Some("E")).await;
        })
        .await;
        assert_eq!(meter.total_tokens(), 1_000 + 100 + 200);
    }

    #[tokio::test]
    async fn meter_counts_calls_made_outside_any_attribution_scope() {
        // Metering is independent of attribution scope.
        let meter = AiUsageMeter::new();
        with_ai_usage_meter(meter.clone(), async {
            record_ai_call_from_attribution("gemini", "m", 4_000, 0, "completed", None).await;
        })
        .await;
        assert_eq!(meter.total_tokens(), 1_000);
    }

    #[tokio::test]
    async fn inner_attribution_scope_does_not_detach_the_meter() {
        // The executor re-scopes attribution per recipe inside a turn; the turn's
        // meter must keep counting through it.
        let meter = AiUsageMeter::new();
        with_ai_usage_meter(meter.clone(), async {
            record_ai_call_from_attribution("openai", "m", 4_000, 0, "completed", None).await;
            with_ai_ledger_attribution(
                AiLedgerAttribution {
                    subject_id: 1,
                    owner_id: 1,
                    source: "agent".into(),
                    operation: "inner".into(),
                    tapp_id: None,
                    tenant_id: None,
                    task_id: "recipe_1".into(),
                    call_id: None,
                },
                async {
                    record_ai_call_from_attribution("openai", "m", 8_000, 0, "completed", None)
                        .await;
                },
            )
            .await;
        })
        .await;
        assert_eq!(meter.total_tokens(), 1_000 + 2_000);
    }

    #[tokio::test]
    async fn work_meter_keeps_outer_quota_accounting() {
        let outer = AiUsageMeter::new();
        let inner = AiUsageMeter::new();
        with_ai_usage_meter(
            outer.clone(),
            with_work_usage_meter(inner.clone(), async {
                record_ai_tokens_from_attribution("openai", "fixture", 123, 45, "completed", None)
                    .await;
            }),
        )
        .await;
        assert_eq!(outer.total_tokens(), 168);
        assert_eq!(inner.total_tokens(), 168);
    }

    #[tokio::test]
    async fn calls_outside_a_meter_scope_are_harmless() {
        record_ai_call_from_attribution("openai", "m", 100, 100, "completed", None).await;
    }

    #[tokio::test]
    async fn a_row_keeps_real_tokens_and_cost_or_says_it_estimated() {
        use sea_orm::{ConnectionTrait, Statement};
        let Some(fixture) = crate::federation::test_db::SchemaDb::new_or_media().await else {
            return;
        };
        // A row's subject must be a user (`guard_subject_user`).
        fixture
            .db
            .execute_unprepared("INSERT INTO users (id, username) VALUES (1, 'alice')")
            .await
            .unwrap();
        let entry = |task_id, estimated, cost| AiCostLedgerEntry {
            subject_id: 1,
            owner_id: 1,
            tapp_id: None,
            task_id,
            source: "internal",
            operation: "chat",
            provider: "anthropic",
            model: "claude-haiku-5-5",
            input_tokens: 2000,
            output_tokens: 100,
            tokens_estimated: estimated,
            cost_micro_usd: cost,
            status: "completed",
            error_code: None,
        };
        super::record_ai_cost(&fixture.db, entry("reported", false, Some(250))).await;
        super::record_ai_cost(&fixture.db, entry("guessed", true, None)).await;
        let rows = fixture
            .db
            .query_all_raw(Statement::from_string(
                fixture.db.get_database_backend(),
                "SELECT task_id, tokens_estimated, cost_micro_usd FROM ai_cost_ledger \
                 ORDER BY task_id",
            ))
            .await
            .unwrap()
            .into_iter()
            .map(|row| {
                (
                    row.try_get::<String>("", "task_id").unwrap(),
                    row.try_get::<bool>("", "tokens_estimated").unwrap(),
                    row.try_get::<Option<i64>>("", "cost_micro_usd").unwrap(),
                )
            })
            .collect::<Vec<_>>();
        fixture.close().await;
        assert_eq!(
            rows,
            vec![
                ("guessed".to_string(), true, None),
                ("reported".to_string(), false, Some(250)),
            ]
        );
    }

    #[test]
    fn entry_fields_are_borrowed_for_zero_copy_call_sites() {
        let entry = AiCostLedgerEntry {
            subject_id: 1,
            owner_id: 1,
            tapp_id: Some("com.example.app"),
            task_id: "ait_1",
            source: "scheduler",
            operation: "generate",
            provider: "openai",
            model: "gpt-test",
            input_tokens: 10,
            output_tokens: 20,
            tokens_estimated: true,
            cost_micro_usd: None,
            status: "completed",
            error_code: None,
        };
        assert_eq!(entry.tapp_id, Some("com.example.app"));
        assert_eq!(entry.input_tokens, 10);
        assert!(entry.error_code.is_none());
    }

    #[tokio::test]
    async fn task_local_attribution_is_visible_inside_scope() {
        let attr = AiLedgerAttribution {
            subject_id: 42,
            owner_id: 1,
            source: "agent".into(),
            operation: "chat".into(),
            tapp_id: None,
            tenant_id: None,
            task_id: "t1".into(),
            call_id: None,
        };
        let seen = with_ai_ledger_attribution(attr, async {
            super::current_attribution().map(|a| a.subject_id)
        })
        .await;
        assert_eq!(seen, Some(42));
        assert!(super::current_attribution().is_none());
    }

    #[test]
    fn site_attribution_uses_source_bucket() {
        let attr = AiLedgerAttribution::site(7, "merope", "onboarding");
        assert_eq!(attr.subject_id, 7);
        assert_eq!(attr.owner_id, 7);
        assert_eq!(attr.source, "merope");
        assert_eq!(attr.operation, "onboarding");
        assert_eq!(attr.tapp_id, None, "the persona is not a Tapp");
        assert_eq!(attr.task_id, "onboarding");
    }

    #[test]
    fn image_and_speech_estimates_are_nonzero() {
        assert_eq!(estimate_text_tokens(400), 100);
        let (input, output) = estimate_image_tokens("abcd", 1024, 1024);
        assert_eq!(input, 1);
        assert_eq!(output, 4096);
        let (tts_in, tts_out) = estimate_tts_tokens("hello");
        assert!(tts_in >= 1);
        assert_eq!(tts_in, tts_out);
        let (stt_in, stt_out) = estimate_stt_tokens(2_000, "abcd");
        assert_eq!(stt_in, 20);
        assert_eq!(stt_out, 1);
    }

    #[tokio::test]
    async fn suppress_disables_ledger_writes_but_meter_still_counts() {
        assert!(ledger_write_enabled());
        let meter = AiUsageMeter::new();
        with_ai_usage_meter(meter.clone(), async {
            with_ai_ledger_suppressed(async {
                assert!(!ledger_write_enabled());
                record_ai_call_from_attribution("openai", "m", 4_000, 0, "completed", None).await;
            })
            .await;
            assert!(ledger_write_enabled());
        })
        .await;
        assert_eq!(meter.total_tokens(), 1_000);
    }

    #[tokio::test]
    async fn site_helper_installs_attribution() {
        let seen = with_site_ai_ledger(3, "playground", "generate", async {
            super::current_attribution().map(|a| (a.subject_id, a.source, a.tapp_id))
        })
        .await;
        assert_eq!(seen, Some((3, "playground".into(), None)));
    }

    #[test]
    fn owner_lookup_failure_is_not_user_one() {
        assert_eq!(
            super::site_owner_id_from_lookup(Err("db down".into())).unwrap_err(),
            "db down"
        );
        assert!(
            super::site_owner_id_from_lookup(Ok(None))
                .unwrap_err()
                .contains("not configured")
        );
        assert_ne!(
            super::site_owner_id_from_lookup(Err("db down".into())).ok(),
            Some(1)
        );
        assert_ne!(super::site_owner_id_from_lookup(Ok(None)).ok(), Some(1));
        assert_eq!(super::site_owner_id_from_lookup(Ok(Some(42))).unwrap(), 42);
    }
}
