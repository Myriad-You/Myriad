//! Letting a tenant's job start ([`admit_job_in`]): in the transaction that
//! inserts the job's `rig_jobs` row, under the tenant's row lock, so that
//! the count of its running jobs and of the jobs it started this period
//! cannot change between the check and the insert. Tenants do not wait on
//! one another here; the job route's claim lock, taken before this, is
//! where all claims wait. Nothing is held for a
//! job before its row is there and nothing needs giving back: a transaction
//! that does not commit leaves no count behind. A job counted that is not
//! to be held against the tenant is given back with [`refund_job_in`].
//!
//! A tenant's job claim (`rig_jobs::claim`) calls it.

use chrono::{DateTime, NaiveDate, Utc};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbErr};

use super::quota::{
    Clock, count_job, limits_for, period_use, running_jobs, seconds_until, tenant_caller,
};
use super::statement;
use super::tenants::Tenant;

/// A job let start. The job's insert consumes it: the `rig_jobs` row is
/// inserted under [`caller`](Self::caller) in the admitting transaction,
/// and [`counted_on`](Self::counted_on) is what a refund of it takes.
#[must_use = "insert the job under its caller in the admitting transaction"]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Admission {
    caller: String,
    period_start: DateTime<Utc>,
    counted_on: NaiveDate,
}

impl Admission {
    /// `rig_jobs.caller` for the job ([`tenant_caller`]): what the tenant's
    /// running jobs are counted by.
    pub fn caller(&self) -> &str {
        &self.caller
    }

    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "nothing refunds a tenant's job yet")
    )]
    pub fn period_start(&self) -> DateTime<Utc> {
        self.period_start
    }

    /// The UTC day the job was counted on: the date of the admitting
    /// transaction's `now()`, which is the job's `created_at` when it is
    /// inserted there. What [`refund_job_in`] takes.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "nothing refunds a tenant's job yet")
    )]
    pub fn counted_on(&self) -> NaiveDate {
        self.counted_on
    }
}

/// Why a job was not let start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `limit` jobs are queued or running already.
    Concurrency {
        limit: i32,
        running: i64,
    },
    /// `limit` jobs were started this period already. A limit of none has
    /// no period end to wait for.
    Period {
        limit: i32,
        used: i64,
        resets_at: Option<DateTime<Utc>>,
        retry_after_secs: Option<u64>,
    },
    TenantDisabled,
    TenantMissing,
}

#[derive(Debug)]
pub enum AdmitError {
    Refused(Refusal),
    Db(DbErr),
}

impl From<DbErr> for AdmitError {
    fn from(error: DbErr) -> Self {
        Self::Db(error)
    }
}

/// Lets a job of `tenant_id`'s start, in `txn`, if the tenant's limits
/// allow it, and counts it in this period.
///
/// What the job route does with it:
/// - Begin `txn` at READ COMMITTED (the default); any other isolation is
///   refused, since the counts read here must see what other admissions
///   committed while this one waited for the tenant's lock.
/// - Take the locks in this order: the claim lock of `rig_jobs` first, then
///   this (the tenant's row, `FOR NO KEY UPDATE`). Nothing here takes the
///   claim lock or locks a job row.
/// - Insert the job into `rig_jobs` in `txn`, under
///   [`Admission::caller`]: waiting for a place (queued, no runner), or
///   running with `heartbeat_at` set (a running job without a live lease is
///   not counted).
/// - Commit. A transaction that does not commit leaves no count behind.
/// - To refund a job later ([`refund_job_in`]), mark the refund on the job's
///   row in the same transaction, so that it cannot be refunded twice.
///
/// Admissions of one tenant wait on one another for its row lock until
/// their transactions end, from any process; admissions of different
/// tenants take different rows. A job counts against its tenant's limit of
/// jobs at once while it waits for a place (never started, or put back to
/// be run again), runs with a live lease (renewed within
/// `rig_jobs::LEASE`), or is run by this process: the rule
/// `rig_jobs::interrupt_lapsed` applies, read without interrupting anything
/// or locking a job, so a job whose process went away and that is not to be
/// run again stops counting whether or not a sweep has failed it yet. The
/// places of the pool all tenants share are held by running jobs only
/// (`rig_jobs::room`).
pub async fn admit_job_in(
    txn: &DatabaseTransaction,
    tenant_id: &str,
    clock: Clock,
) -> Result<Admission, AdmitError> {
    let isolation: String = txn
        .query_one_raw(statement("SHOW transaction_isolation", vec![]))
        .await?
        .ok_or(DbErr::RecordNotFound("transaction_isolation".into()))?
        .try_get("", "transaction_isolation")?;
    if isolation != "read committed" {
        return Err(AdmitError::Db(DbErr::Custom(format!(
            "rig API admission needs READ COMMITTED, not {isolation}"
        ))));
    }
    let row = txn
        .query_one_raw(statement(
            &format!(
                "SELECT {} FROM rig_api_tenants WHERE id = $1 FOR NO KEY UPDATE",
                super::tenants::COLUMNS
            ),
            vec![tenant_id.into()],
        ))
        .await?
        .ok_or(AdmitError::Refused(Refusal::TenantMissing))?;
    let tenant = Tenant::from_row(&row, "")?;
    if tenant.disabled() {
        return Err(AdmitError::Refused(Refusal::TenantDisabled));
    }
    let limits = limits_for(txn, tenant.overrides).await?;
    let running = running_jobs(txn, tenant_id, None).await?;
    if running >= i64::from(limits.concurrent_jobs) {
        return Err(AdmitError::Refused(Refusal::Concurrency {
            limit: limits.concurrent_jobs,
            running,
        }));
    }
    let period = period_use(txn, tenant_id, limits.job_period, clock).await?;
    if period.used >= i64::from(limits.jobs_per_period) {
        let frees = limits.jobs_per_period > 0;
        return Err(AdmitError::Refused(Refusal::Period {
            limit: limits.jobs_per_period,
            used: period.used,
            resets_at: frees.then_some(period.resets_at),
            retry_after_secs: frees.then(|| seconds_until(period.at, period.resets_at)),
        }));
    }
    count_job(txn, tenant_id, period.today).await?;
    Ok(Admission {
        caller: tenant_caller(tenant_id),
        period_start: period.start,
        counted_on: period.today,
    })
}

/// Gives back the count of a job of `tenant_id`'s counted on `day`, for a
/// job that is not to be held against the tenant (one that failed for the
/// platform's own reasons). False when that day has nothing to give back.
/// Giving back the same job once is the caller's to see to: the count does
/// not know which jobs it holds.
pub async fn refund_job_in<C: ConnectionTrait>(
    db: &C,
    tenant_id: &str,
    day: NaiveDate,
) -> Result<bool, DbErr> {
    Ok(db
        .execute_raw(statement(
            "UPDATE rig_api_job_usage SET jobs = jobs - 1 \
             WHERE tenant_id = $1 AND day = $2 AND jobs > 0",
            vec![tenant_id.into(), day.into()],
        ))
        .await?
        .rows_affected()
        > 0)
}
