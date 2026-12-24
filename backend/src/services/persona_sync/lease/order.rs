//! The order of the locks her moves and her parts are changed under. A
//! transaction that takes more than one of them is to take them in this
//! order; taken the other way round, two can wait on each other for good,
//! and Postgres fails one of them:
//!
//! 1. the imports ([`one_at_a_time`](crate::services::persona_sync::import)),
//!    then their rows (`agent_host_import`);
//! 2. what her log has of her records (`her_log::state::one_at_a_time`):
//!    comparing her records and her memories with it, taking either in from
//!    it, and a merge or an import that lands;
//! 3. queued memory work (`merope::store::memory_jobs::lock`, which every
//!    write of her persona takes through `lock_persona_on`);
//! 4. her lease (`her_log::lease::lock`);
//! 5. her nodes, an audience's (`memory_nodes::write::lock`), by account and
//!    name when more than one;
//! 6. her log, an audience's (`her_log::store::lock`), by name when more than
//!    one;
//! 7. the server's clock (`agent_log_clock`);
//! 8. the other rows: her copy, her moves, her persona, her memories, what
//!    was last said of her records.
//!
//! Her lease is last of the first four: it is held often and for a moment
//! (her deputies, the relay, where she is), queued memory work for as long
//! as it writes. Her records come before memory work, not after: taking in a
//! memory forgotten elsewhere holds the first as it finds the memory
//! forgotten, and only then lets it go as one forgotten here does
//! (`memory::origins`), which begins with the second.
//!
//! Of the last four, what is known to take more than one takes them so:
//! comparing (`her_log::state::sync`: `own:` and `personal:` first,
//! `her_log::store::lock_hers`), a forgetting (`memory::manage::finish`:
//! node locks first, `forget_locks::lock_for`, then every audience of her
//! log it writes a forget in, `her_log::memories::before_forgetting`), what
//! forgets on her nodes alone (`memory_nodes::forget::lock_ahead`, and
//! `lock_for_taken_back` before a confirmed taking back locks its memory),
//! what forgets her records of what she said again (`her_log::talk`), and a
//! row of her nodes that goes into her log (the log's lock before the
//! clock). A merge and an import that land write nothing to her log in
//! their transaction (an import's log pages are taken after it, in their
//! own). Not every path is held to this by a test: [`check`] watches the
//! first three only, and what takes the last four has tests of its own
//! where they were found taken the other way round.
//!
//! A test build panics when one of the first three is asked for too late
//! ([`check`]). The rows are not checked: what takes one and then her lease
//! has its own test.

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
