//! A tenant's quotas: jobs running at once, jobs started per period, and
//! requests per minute.
//!
//! Every count is a row in the database, every check that moves one is made
//! where the database serializes it, and every time it is counted against is
//! the database's clock, so the limits hold however many backend processes
//! serve the API and whatever their clocks say:
//!
//! - A request is counted by one statement that adds it to the tenant's row
//!   for the minute only while the row is under the limit
//!   ([`count_request`]). The minutes are fixed windows: a tenant may make
//!   its limit's worth at the end of one minute and again at the start of
//!   the next.
//! - A job is let start by [`admit_job_in`](super::admission::admit_job_in),
//!   in the transaction that inserts the job, holding the tenant's row lock.
//!
//! A tenant's running jobs are its `rig_jobs` rows queued or running with a
//! live lease, found by their caller ([`tenant_caller`]). Jobs started are counted per UTC day
//! and a period is the sum of its days.
//!
//! Limits a tenant has none of its own for are the site's defaults
//! ([`site_defaults`]), read from the database.

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use sea_orm::{ConnectionTrait, DbErr, QueryResult};
use serde::Serialize;

use super::tenants::{Overrides, Tenant};
use super::{Period, statement};
use crate::config::DynamicConfig;
use crate::services::config_service::ConfigService;

/// The settings the site's defaults are kept in.
const DEFAULT_KEYS: [&str; 7] = [
    "rig_api_refunds_per_period",
    "rig_api_concurrent_jobs",
    "rig_api_jobs_per_period",
    "rig_api_job_period",
    "rig_api_requests_per_minute",
    "rig_api_pictures_kept",
    "rig_api_picture_megabytes_kept",
];

/// Days of job counts kept: a year and a month.
const USAGE_DAYS_KEPT: i32 = 400;

/// What "now" is for the quotas: the database's clock, the one every
/// process shares. A test gives a time of its own instead, which the same
/// statements take in place of `now()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clock {
    Database,
    #[cfg(test)]
    At(DateTime<Utc>),
}

impl Clock {
    /// The statement parameter that `COALESCE($n::timestamptz, now())` reads.
    pub(super) fn param(self) -> sea_orm::Value {
        match self {
            Self::Database => Option::<DateTime<Utc>>::None.into(),
            #[cfg(test)]
            Self::At(at) => Some(at).into(),
        }
    }
}

/// The caller a tenant's jobs are recorded under in `rig_jobs`: its job
/// owner's (`rig_jobs::Owner::Tenant`).
pub fn tenant_caller(tenant_id: &str) -> String {
    crate::services::rig_jobs::Owner::tenant_caller(tenant_id)
}

/// The limits a tenant is held to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub concurrent_jobs: i32,
    pub jobs_per_period: i32,
    pub job_period: Period,
    pub requests_per_minute: i32,
    /// Supplied pictures kept at once, and how many MiB they may take.
    pub pictures_kept: i32,
    pub picture_megabytes_kept: i32,
    /// Jobs failed for the platform's own reasons given back to the count in
    /// one period, at most.
    pub refunds_per_period: i32,
}

impl Limits {
    /// The site's defaults as `config` has them. A negative number is none
    /// allowed; a period it does not know is a month.
    pub fn from_config(config: &DynamicConfig) -> Self {
        Self {
            concurrent_jobs: config.rig_api_concurrent_jobs.max(0),
            jobs_per_period: config.rig_api_jobs_per_period.max(0),
            job_period: Period::parse(&config.rig_api_job_period).unwrap_or(Period::Month),
            requests_per_minute: config.rig_api_requests_per_minute.max(0),
            pictures_kept: config.rig_api_pictures_kept.max(0),
            picture_megabytes_kept: config.rig_api_picture_megabytes_kept.max(0),
            refunds_per_period: config.rig_api_refunds_per_period.max(0),
        }
    }

    /// A tenant's own limits, and `defaults` for the ones it has none of.
    pub fn with(overrides: Overrides, defaults: Limits) -> Self {
        Self {
            concurrent_jobs: overrides
                .concurrent_jobs
                .unwrap_or(defaults.concurrent_jobs),
            jobs_per_period: overrides
                .jobs_per_period
                .unwrap_or(defaults.jobs_per_period),
            job_period: overrides.job_period.unwrap_or(defaults.job_period),
            requests_per_minute: overrides
                .requests_per_minute
                .unwrap_or(defaults.requests_per_minute),
            pictures_kept: overrides.pictures_kept.unwrap_or(defaults.pictures_kept),
            picture_megabytes_kept: overrides
                .picture_megabytes_kept
                .unwrap_or(defaults.picture_megabytes_kept),
            refunds_per_period: overrides
                .refunds_per_period
                .unwrap_or(defaults.refunds_per_period),
        }
    }
}

fn config_error(error: anyhow::Error) -> DbErr {
    DbErr::Custom(format!("rig API defaults: {error:#}"))
}

/// The jobs all tenants together may have holding a place at once, as the
/// database has it now (`rig_api_jobs_at_once`, none below zero). The
/// site's own jobs are not of this pool.
pub async fn tenants_at_once<C: ConnectionTrait>(db: &C) -> Result<i32, DbErr> {
    let stored = ConfigService::load_values_on(db, &["rig_api_jobs_at_once"])
        .await
        .map_err(config_error)?;
    Ok(ConfigService::parse_config(stored)
        .rig_api_jobs_at_once
        .max(0))
}

/// How many tenants' jobs may wait for a place in their pool at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuedMax {
    /// As the site set it (`rig_api_jobs_queued_max`); None while it is not
    /// set (kept as a number below zero): the default applies.
    pub set: Option<i32>,
    /// What applies now: `set`, or by default four times the pool
    /// (`tenants_at_once`), so none while the pool is none.
    pub in_effect: i32,
}

/// The setting `rig_api_jobs_queued_max` is kept as while it is not set.
pub const QUEUED_MAX_UNSET: i32 = -1;

/// How many tenants' jobs may wait for a place, as the database has it now
/// (`QueuedMax`).
pub async fn tenants_queued<C: ConnectionTrait>(db: &C) -> Result<QueuedMax, DbErr> {
    let stored =
        ConfigService::load_values_on(db, &["rig_api_jobs_at_once", "rig_api_jobs_queued_max"])
            .await
            .map_err(config_error)?;
    let config = ConfigService::parse_config(stored);
    let set = (config.rig_api_jobs_queued_max >= 0).then_some(config.rig_api_jobs_queued_max);
    Ok(QueuedMax {
        set,
        in_effect: set.unwrap_or_else(|| config.rig_api_jobs_at_once.max(0).saturating_mul(4)),
    })
}

/// How many tenants' jobs may wait for a place now (`QueuedMax::in_effect`).
/// Beyond it a start is refused.
pub async fn tenants_queued_max<C: ConnectionTrait>(db: &C) -> Result<i32, DbErr> {
    Ok(tenants_queued(db).await?.in_effect)
}

/// A tenant's limit of jobs at once, read under its row lock
/// (`FOR NO KEY UPDATE`, held until `db`'s transaction ends): None for a
/// tenant that is gone or disabled.
pub async fn concurrent_jobs_locked<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
) -> Result<Option<i32>, DbErr> {
    let Some(row) = db
        .query_one_raw(statement(
            &format!(
                "SELECT {} FROM rig_api_tenants WHERE id = $1 FOR NO KEY UPDATE",
                super::tenants::COLUMNS
            ),
            vec![tenant_id.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let tenant = Tenant::from_row(&row, "")?;
    if tenant.disabled() {
        return Ok(None);
    }
    Ok(Some(
        limits_for(db, tenant.overrides).await?.concurrent_jobs,
    ))
}

/// The site's default limits, as the database has them now.
pub async fn site_defaults<C: ConnectionTrait>(db: &C) -> Result<Limits, DbErr> {
    let stored = ConfigService::load_values_on(db, &DEFAULT_KEYS)
        .await
        .map_err(config_error)?;
    Ok(Limits::from_config(&ConfigService::parse_config(stored)))
}

/// The limits `overrides` comes to: the site's defaults are read only when
/// some limit is not the tenant's own.
pub async fn limits_for<C: ConnectionTrait>(db: &C, overrides: Overrides) -> Result<Limits, DbErr> {
    if let (
        Some(concurrent_jobs),
        Some(jobs_per_period),
        Some(job_period),
        Some(requests),
        Some(pictures_kept),
        Some(picture_megabytes_kept),
        Some(refunds_per_period),
    ) = (
        overrides.concurrent_jobs,
        overrides.jobs_per_period,
        overrides.job_period,
        overrides.requests_per_minute,
        overrides.pictures_kept,
        overrides.picture_megabytes_kept,
        overrides.refunds_per_period,
    ) {
        return Ok(Limits {
            concurrent_jobs,
            jobs_per_period,
            job_period,
            requests_per_minute: requests,
            pictures_kept,
            picture_megabytes_kept,
            refunds_per_period,
        });
    }
    Ok(Limits::with(overrides, site_defaults(db).await?))
}

/// Whole seconds from `now` until `at`, at least one.
pub fn seconds_until(now: DateTime<Utc>, at: DateTime<Utc>) -> u64 {
    let millis = (at - now).num_milliseconds().max(0);
    u64::try_from((millis + 999) / 1000).unwrap_or(0).max(1)
}

/// How a request was counted against the per-minute limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateCount {
    /// Counted: the requests of this minute, this one included.
    Counted {
        used: i32,
        limit: i32,
        resets_at: DateTime<Utc>,
        retry_after_secs: u64,
    },
    /// Over the limit, and not counted. A limit of none never frees, so it
    /// has no time to come back at.
    Limited {
        limit: i32,
        resets_at: Option<DateTime<Utc>>,
        retry_after_secs: Option<u64>,
    },
}

/// Counts a request of `tenant_id`'s, if this minute's requests are under
/// `limit`. One statement adds it or leaves the row as it is, so requests
/// made at once in any number of processes never go past the limit; the
/// minute is the database's.
pub async fn count_request<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    limit: i32,
    clock: Clock,
) -> Result<RateCount, DbErr> {
    if limit <= 0 {
        return Ok(RateCount::Limited {
            limit,
            resets_at: None,
            retry_after_secs: None,
        });
    }
    let row = db
        .query_one_raw(statement(
            "WITH t AS (SELECT COALESCE($3::timestamptz, now()) AS at), \
             up AS ( \
                 INSERT INTO rig_api_request_windows (tenant_id, window_start, requests) \
                 SELECT $1, date_trunc('minute', t.at), 1 FROM t \
                 ON CONFLICT (tenant_id, window_start) DO UPDATE \
                 SET requests = rig_api_request_windows.requests + 1 \
                 WHERE rig_api_request_windows.requests < $2 \
                 RETURNING requests) \
             SELECT t.at, date_trunc('minute', t.at) + INTERVAL '1 minute' AS resets_at, \
                    (SELECT requests FROM up) AS requests \
             FROM t",
            vec![tenant_id.into(), limit.into(), clock.param()],
        ))
        .await?
        .ok_or(DbErr::RecordNotFound("the database's time".into()))?;
    let at: DateTime<Utc> = row.try_get("", "at")?;
    let resets_at: DateTime<Utc> = row.try_get("", "resets_at")?;
    let retry_after_secs = seconds_until(at, resets_at);
    let Some(used) = row.try_get::<Option<i32>>("", "requests")? else {
        return Ok(RateCount::Limited {
            limit,
            resets_at: Some(resets_at),
            retry_after_secs: Some(retry_after_secs),
        });
    };
    if used == 1 {
        // The first request of a new minute: the minutes before it are done with.
        db.execute_raw(statement(
            "DELETE FROM rig_api_request_windows \
             WHERE tenant_id = $1 AND window_start < $2::timestamptz - INTERVAL '1 minute'",
            vec![tenant_id.into(), resets_at.into()],
        ))
        .await?;
    }
    Ok(RateCount::Counted {
        used,
        limit,
        resets_at,
        retry_after_secs,
    })
}

/// A tenant's jobs counted against its limit of jobs at once when it starts
/// another (`except` aside): waiting for a place (never started, or put
/// back to be run again: `rig_jobs::pick_up`), or running (`jobs_running`).
/// Read only: no job is interrupted or locked.
pub(crate) async fn running_jobs<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    except: Option<&str>,
) -> Result<i64, DbErr> {
    jobs_at_once(db, tenant_id, except, true).await
}

/// A tenant's jobs running now (`except` aside): with a live lease, or run
/// by this process (whose jobs `rig_jobs::interrupt_lapsed` never
/// interrupts). What a waiting job of its is taken up against
/// (`rig_jobs::room`): its other waiting jobs run nothing yet, so a limit
/// lowered under them never keeps them all from starting. Read only.
pub(crate) async fn jobs_running<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    except: Option<&str>,
) -> Result<i64, DbErr> {
    jobs_at_once(db, tenant_id, except, false).await
}

/// A tenant's jobs running now, with those waiting for a place when
/// `waiting`, `except` aside.
async fn jobs_at_once<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    except: Option<&str>,
    waiting: bool,
) -> Result<i64, DbErr> {
    Ok(db
        .query_one_raw(statement(
            "SELECT COUNT(*)::BIGINT AS n FROM rig_jobs \
             WHERE caller = $1 AND id IS DISTINCT FROM $4 \
               AND ((state = 'queued' AND $5) OR (state = 'running' \
                 AND (heartbeat_at >= NOW() - $2::interval OR runner = $3)))",
            vec![
                tenant_caller(tenant_id).into(),
                format!("{} seconds", crate::services::rig_jobs::LEASE.as_secs()).into(),
                crate::services::rig_jobs::this_process().into(),
                except.map(str::to_owned).into(),
                waiting.into(),
            ],
        ))
        .await?
        .map(|row| row.try_get::<i64>("", "n"))
        .transpose()?
        .unwrap_or(0))
}

/// How many of a tenant's refunds a period (`refunds_per_period`) it has
/// had since `since` (its period's start): its jobs given back from then on
/// of which something ran (`rig_jobs::CAPPED_REFUND`), by when each was
/// given back, whenever it was started. What the cap is held to
/// (`rig_jobs::give_back`) and what its usage shows.
pub(crate) async fn refunds_used<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    since: DateTime<Utc>,
) -> Result<i64, DbErr> {
    Ok(db
        .query_one_raw(statement(
            &format!(
                "SELECT COUNT(*)::BIGINT AS n FROM rig_jobs \
                 WHERE caller = $1 AND {} AND refunded_at >= $2",
                crate::services::rig_jobs::CAPPED_REFUND
            ),
            vec![tenant_caller(tenant_id).into(), since.into()],
        ))
        .await?
        .map(|row| row.try_get::<i64>("", "n"))
        .transpose()?
        .unwrap_or(0))
}

/// The period `clock`'s now falls in, and what a tenant started in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PeriodUse {
    /// The database's now the period was read at.
    pub at: DateTime<Utc>,
    pub start: DateTime<Utc>,
    pub resets_at: DateTime<Utc>,
    /// Today's UTC date, the row a new job is counted in.
    pub today: NaiveDate,
    pub used: i64,
}

fn midnight(day: NaiveDate) -> DateTime<Utc> {
    Utc.from_utc_datetime(&day.and_hms_opt(0, 0, 0).expect("midnight exists"))
}

pub(crate) async fn period_use<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    period: Period,
    clock: Clock,
) -> Result<PeriodUse, DbErr> {
    let row: QueryResult = db
        .query_one_raw(statement(
            "WITH t AS (SELECT COALESCE($3::timestamptz, now()) AT TIME ZONE 'UTC' AS at), \
             p AS (SELECT date_trunc($2, t.at)::date AS start, \
                          (date_trunc($2, t.at) + ('1 ' || $2)::interval)::date AS next, \
                          t.at::date AS today FROM t) \
             SELECT COALESCE($3::timestamptz, now()) AS now, p.start, p.next, p.today, \
                    COALESCE((SELECT SUM(u.jobs) FROM rig_api_job_usage u \
                              WHERE u.tenant_id = $1 AND u.day >= p.start AND u.day < p.next), \
                             0)::BIGINT AS used \
             FROM p",
            vec![tenant_id.into(), period.as_str().into(), clock.param()],
        ))
        .await?
        .ok_or(DbErr::RecordNotFound("the database's time".into()))?;
    Ok(PeriodUse {
        at: row.try_get("", "now")?,
        start: midnight(row.try_get("", "start")?),
        resets_at: midnight(row.try_get("", "next")?),
        today: row.try_get("", "today")?,
        used: row.try_get("", "used")?,
    })
}

/// Counts a job started today for `tenant_id`; the first count of a day
/// removes the days no period reaches back to.
pub(crate) async fn count_job<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    today: NaiveDate,
) -> Result<(), DbErr> {
    let jobs: i32 = db
        .query_one_raw(statement(
            "INSERT INTO rig_api_job_usage (tenant_id, day, jobs) VALUES ($1, $2, 1) \
             ON CONFLICT (tenant_id, day) DO UPDATE SET jobs = rig_api_job_usage.jobs + 1 \
             RETURNING jobs",
            vec![tenant_id.into(), today.into()],
        ))
        .await?
        .ok_or(DbErr::RecordNotInserted)?
        .try_get("", "jobs")?;
    if jobs == 1 {
        db.execute_raw(statement(
            "DELETE FROM rig_api_job_usage WHERE tenant_id = $1 AND day < $2::date - $3::INTEGER",
            vec![tenant_id.into(), today.into(), USAGE_DAYS_KEPT.into()],
        ))
        .await?;
    }
    Ok(())
}

/// What a tenant has used of its limits now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub concurrent_jobs: i64,
    pub jobs_this_period: i64,
    pub period_start: DateTime<Utc>,
    pub period_resets_at: DateTime<Utc>,
    pub requests_this_minute: i32,
    pub minute_resets_at: DateTime<Utc>,
    /// How many of its refunds a period (`refunds_per_period`) it has had
    /// this period (`refunds_used`): jobs given back in it that ran and
    /// failed for the platform's own reasons. One that never started is
    /// given back apart from them, and is not among these.
    pub jobs_refunded_this_period: i64,
    /// What the tenant's jobs spent with the providers this period, as the
    /// cost ledger has it (`ai_cost_ledger.tenant_id`).
    pub spend_this_period: Spend,
}

/// A tenant's paid calls in a period, as the cost ledger has them: what the
/// providers reported apart from what is estimated, and from calls whose
/// answer never came.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spend {
    pub calls: i64,
    pub failed_calls: i64,
    /// Calls sent whose answer never came (their process went away): their
    /// tokens are estimates, and they have no cost.
    pub unsettled_calls: i64,
    /// The cost the providers reported, in micro-dollars, of the calls that
    /// reported one; None when no call did (no price is guessed: not 0).
    pub cost_micro_usd: Option<i64>,
    /// Calls whose provider reported no cost: not in `cost_micro_usd`.
    pub calls_without_cost: i64,
    /// Calls whose tokens are estimates (the answer said no usage, or none came).
    pub calls_with_estimated_tokens: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// What `tenant_id`'s jobs spent from `since` on (`Spend`).
pub async fn spend_since<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    since: DateTime<Utc>,
) -> Result<Spend, DbErr> {
    let row = db
        .query_one_raw(statement(
            "SELECT COUNT(*)::BIGINT AS calls, \
                    COUNT(*) FILTER (WHERE status = 'failed')::BIGINT AS failed_calls, \
                    COUNT(*) FILTER (WHERE status = 'unsettled')::BIGINT AS unsettled_calls, \
                    SUM(cost_micro_usd)::BIGINT AS cost_micro_usd, \
                    COUNT(*) FILTER (WHERE cost_micro_usd IS NULL)::BIGINT AS calls_without_cost, \
                    COUNT(*) FILTER (WHERE tokens_estimated)::BIGINT AS estimated, \
                    COALESCE(SUM(input_tokens), 0)::BIGINT AS input_tokens, \
                    COALESCE(SUM(output_tokens), 0)::BIGINT AS output_tokens \
             FROM ai_cost_ledger WHERE tenant_id = $1 AND occurred_at >= $2",
            vec![tenant_id.into(), since.into()],
        ))
        .await?
        .ok_or(DbErr::RecordNotFound("a tenant's spend".into()))?;
    Ok(Spend {
        calls: row.try_get("", "calls")?,
        failed_calls: row.try_get("", "failed_calls")?,
        unsettled_calls: row.try_get("", "unsettled_calls")?,
        cost_micro_usd: row.try_get("", "cost_micro_usd")?,
        calls_without_cost: row.try_get("", "calls_without_cost")?,
        calls_with_estimated_tokens: row.try_get("", "estimated")?,
        input_tokens: row.try_get("", "input_tokens")?,
        output_tokens: row.try_get("", "output_tokens")?,
    })
}

pub async fn usage<C: ConnectionTrait>(
    db: &C,
    tenant: &Tenant,
    limits: &Limits,
    clock: Clock,
) -> Result<Usage, DbErr> {
    let period = period_use(db, &tenant.id, limits.job_period, clock).await?;
    let minute = db
        .query_one_raw(statement(
            "WITH t AS (SELECT date_trunc('minute', COALESCE($2::timestamptz, now())) AS w) \
             SELECT t.w + INTERVAL '1 minute' AS resets_at, \
                    COALESCE((SELECT requests FROM rig_api_request_windows \
                              WHERE tenant_id = $1 AND window_start = t.w), 0) AS requests \
             FROM t",
            vec![tenant.id.clone().into(), clock.param()],
        ))
        .await?
        .ok_or(DbErr::RecordNotFound("the database's time".into()))?;
    Ok(Usage {
        concurrent_jobs: running_jobs(db, &tenant.id, None).await?,
        jobs_this_period: period.used,
        period_start: period.start,
        period_resets_at: period.resets_at,
        requests_this_minute: minute.try_get("", "requests")?,
        minute_resets_at: minute.try_get("", "resets_at")?,
        jobs_refunded_this_period: refunds_used(db, &tenant.id, period.start).await?,
        spend_this_period: spend_since(db, &tenant.id, period.start).await?,
    })
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use chrono::TimeDelta;

    #[test]
    fn a_tenants_own_limits_win_and_the_rest_are_the_sites() {
        let defaults = Limits::from_config(&DynamicConfig::default());
        let own = Limits::with(
            Overrides {
                concurrent_jobs: Some(9),
                job_period: Some(Period::Day),
                ..Overrides::default()
            },
            defaults,
        );
        assert_eq!(own.concurrent_jobs, 9);
        assert_eq!(own.job_period, Period::Day);
        assert_eq!(own.jobs_per_period, defaults.jobs_per_period);
        assert_eq!(own.requests_per_minute, defaults.requests_per_minute);
    }

    #[test]
    fn site_defaults_never_go_below_none_and_an_unknown_period_is_a_month() {
        let config = DynamicConfig {
            rig_api_concurrent_jobs: -3,
            rig_api_job_period: "week".into(),
            ..DynamicConfig::default()
        };
        let limits = Limits::from_config(&config);
        assert_eq!(limits.concurrent_jobs, 0);
        assert_eq!(limits.job_period, Period::Month);
    }

    #[test]
    fn retry_after_is_whole_seconds_and_at_least_one() {
        let at =
            Utc.with_ymd_and_hms(2026, 11, 28, 10, 0, 59).unwrap() + TimeDelta::milliseconds(400);
        let next = Utc.with_ymd_and_hms(2026, 11, 28, 10, 1, 0).unwrap();
        assert_eq!(seconds_until(at, next), 1);
        let start = Utc.with_ymd_and_hms(2026, 11, 28, 10, 0, 0).unwrap();
        assert_eq!(seconds_until(start, next), 60);
        assert_eq!(seconds_until(next, start), 1);
    }
}
