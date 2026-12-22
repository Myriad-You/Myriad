//! The order of the locks her moves and her parts are changed under. A
//! transaction that takes more than one of them takes them in this order;
//! taken the other way round, two can wait on each other for good, and
//! Postgres fails one of them:
//!
//! 1. the imports ([`one_at_a_time`](crate::services::persona_sync::import)),
//!    then their rows (`agent_host_import`);
//! 2. what her log has of her records (`her_log::state::one_at_a_time`):
//!    comparing her memories with it, taking them in from it, and a merge or
//!    an import that lands;
//! 3. queued memory work (`merope::store::memory_jobs::lock`, which every
//!    write of her persona takes through `lock_persona_on`);
//! 4. her lease (`her_log::lease::lock`);
//! 5. the other rows: her copy, her moves, her persona, her memories.
//!
//! Her lease is last of the four: it is held often and for a moment (her
//! deputies, the relay, where she is), queued memory work for as long as it
//! writes. Her records come before memory work, not after: taking in a memory
//! forgotten elsewhere holds the first as it finds the memory forgotten, and
//! only then lets it go as one forgotten here does (`memory::origins`), which
//! begins with the second.
//!
//! Her log's own locks come after these, and after a node's
//! (`memory_nodes`): each audience of an account's log
//! (`her_log::store::lock`), then the server's clock (`agent_log_clock`),
//! which is taken after every audience it is taken with, never before one.
//! What writes in more than one audience takes them by name (`own:` before
//! `personal:`), and before a row the log may wait for: comparing her records
//! and her memories with her log (`her_log::state::sync`) writes her memories
//! and what was last said of them, and a forgetting
//! (`memory::manage::finish`) deletes them, so both take the two first
//! (`her_log::store::lock_hers`). Taking a memory in writes to her log only
//! as a forgetting, through `finish`; a merge and an import that land write
//! nothing to it in their transaction (an import's log pages are taken after
//! it, in their own). None of them holds a row and then waits for her log.
//!
//! A test build panics when one of them is asked for too late ([`check`]).
//! The rows are not checked: what takes one and then her lease has its own
//! test.

/// A lock whose place is checked as it is asked for.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lock {
    Imports,
    /// Whose they are (`users.id`).
    HerRecords(i32),
    MemoryWork,
}

/// What this connection holds of the four, and nobody else's. `pg_locks`
/// does not say whether a lock is a transaction's or its session's; each of
/// these is only ever taken for a transaction (the tests hold every place in
/// the source that names one to that).
#[cfg(test)]
pub(crate) async fn check<C: sea_orm::ConnectionTrait>(
    db: &C,
    asked: Lock,
) -> Result<(), sea_orm::DbErr> {
    // Her records are locked by whose they are; of anyone else's, those of
    // the ids tests give are looked for.
    let whose = match asked {
        Lock::HerRecords(user) => user,
        _ => 0,
    };
    let row = db
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "WITH mine AS ( \
               SELECT classid::bigint AS class, objid::bigint AS object, objsubid AS sub \
               FROM pg_locks WHERE locktype = 'advisory' AND granted AND pid = pg_backend_pid() \
               AND database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
             ), keys AS ( \
               SELECT hashtext('agent_host_import')::bigint AS imports, \
                      hashtextextended('myriad-her-lease', 0) AS lease \
             ), records AS ( \
               SELECT hashtextextended('myriad-her-records:' || id, 0) AS key \
               FROM (SELECT generate_series(1, 200) AS id UNION SELECT $1) ids \
             ) \
             SELECT EXISTS (SELECT 1 FROM mine, keys WHERE sub = 1 \
                      AND class = ((imports >> 32) & 4294967295) \
                      AND object = (imports & 4294967295)) AS imports, \
                    EXISTS (SELECT 1 FROM mine, records WHERE sub = 1 \
                      AND class = ((key >> 32) & 4294967295) \
                      AND object = (key & 4294967295)) AS records, \
                    EXISTS (SELECT 1 FROM mine WHERE sub = 2 \
                      AND class = 1296388170 AND object = 1) AS memory, \
                    EXISTS (SELECT 1 FROM mine, keys WHERE sub = 1 \
                      AND class = ((lease >> 32) & 4294967295) \
                      AND object = (lease & 4294967295)) AS lease",
            [whose.into()],
        ))
        .await?
        .ok_or(sea_orm::DbErr::RecordNotFound("pg_locks".into()))?;
    let held = |name: &str| row.try_get::<bool>("", name);
    let late = match asked {
        Lock::Imports => {
            !held("imports")? && (held("records")? || held("memory")? || held("lease")?)
        }
        Lock::HerRecords(_) => !held("records")? && (held("memory")? || held("lease")?),
        Lock::MemoryWork => !held("memory")? && held("lease")?,
    };
    assert!(
        !late,
        "{asked:?} is asked for after a lock it goes before (persona_sync::lease::order)"
    );
    Ok(())
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
