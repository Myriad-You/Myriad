//! First-party worker database budgets. These are deployment controls, not TAPP grants.
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerKind {
    Persona,
    Federation,
    Rig,
}

impl WorkerKind {
    /// How many connections its login may hold at once: one pool of the
    /// worker's.
    pub fn connection_limit(self) -> i32 {
        match self {
            Self::Persona => 8,
            Self::Federation => 4,
            Self::Rig => 8,
        }
    }
    fn role(self) -> &'static str {
        match self {
            Self::Persona => "myriad_persona",
            Self::Federation => "myriad_federation",
            Self::Rig => "myriad_rig",
        }
    }
    /// Its login's statement timeout, in milliseconds.
    pub fn statement_ms(self) -> i32 {
        match self {
            Self::Persona => 30_000,
            Self::Federation => 10_000,
            Self::Rig => 30_000,
        }
    }
    /// Its login's transaction timeout, in milliseconds: five seconds past a
    /// statement's.
    pub fn transaction_ms(self) -> i32 {
        self.statement_ms() + 5_000
    }
}

fn valid_password(value: &str) -> bool {
    (32..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// The roles a web start provisions, each with its password, from the three
/// password variables as the environment has them (empty: not set). Persona
/// and federation go together: with neither set, neither role is
/// provisioned; with either set, both must be valid. The rig worker's stands
/// alone: not set, `myriad_rig` is not provisioned, whatever the other two
/// are. An invalid password provisions nothing.
fn roles_to_provision<'a>(
    persona: &'a str,
    federation: &'a str,
    rig: &'a str,
) -> anyhow::Result<Vec<(WorkerKind, &'a str)>> {
    const INVALID: &str =
        "Worker database passwords must each be 32..128 URL-safe ASCII characters";
    let mut roles = Vec::new();
    if !(persona.is_empty() && federation.is_empty()) {
        anyhow::ensure!(
            valid_password(persona) && valid_password(federation),
            INVALID
        );
        roles.push((WorkerKind::Persona, persona));
        roles.push((WorkerKind::Federation, federation));
    }
    if !rig.is_empty() {
        anyhow::ensure!(valid_password(rig), INVALID);
        roles.push((WorkerKind::Rig, rig));
    }
    Ok(roles)
}

/// Web provisions the worker roles whose passwords its environment sets
/// (`roles_to_provision`), after migrations, before it is ready: the official
/// bundled deployment sets `PERSONA_DB_PASSWORD` and `FEDERATION_DB_PASSWORD`;
/// `RIG_DB_PASSWORD` is set by an operator who runs a rig worker.
/// An external managed DB may instead pre-provision roles and omit their passwords.
/// Application errors are redacted; DBA statement logging must protect role DDL.
pub async fn provision(db: &DatabaseConnection) -> anyhow::Result<()> {
    let persona = std::env::var("PERSONA_DB_PASSWORD").unwrap_or_default();
    let federation = std::env::var("FEDERATION_DB_PASSWORD").unwrap_or_default();
    let rig = std::env::var("RIG_DB_PASSWORD").unwrap_or_default();
    for (kind, password) in roles_to_provision(&persona, &federation, &rig)? {
        // Role identifiers are fixed, and password alphabet excludes SQL syntax.
        let role = kind.role();
        let sql = format!(
            r#"
DO $policy$ BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = '{role}') THEN
    CREATE ROLE {role};
  END IF;
END $policy$;
ALTER ROLE {role} LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS NOINHERIT
  CONNECTION LIMIT {connections} PASSWORD '{password}';
ALTER ROLE {role} SET statement_timeout = '{statement}ms';
ALTER ROLE {role} SET lock_timeout = '3s';
ALTER ROLE {role} SET idle_in_transaction_session_timeout = '10s';
ALTER ROLE {role} SET transaction_timeout = '{transaction}ms';
ALTER ROLE {role} SET work_mem = '4MB';
ALTER ROLE {role} SET temp_file_limit = '64MB';
ALTER ROLE {role} SET max_parallel_workers_per_gather = 0;
-- Temporary tables bypass temp_file_limit, and workers never perform DDL.
REVOKE CREATE ON SCHEMA public FROM PUBLIC;
DO $policy$ BEGIN
  EXECUTE format('REVOKE TEMP ON DATABASE %I FROM PUBLIC', current_database());
  EXECUTE format('GRANT CONNECT ON DATABASE %I TO {role}', current_database());
END $policy$;
GRANT USAGE ON SCHEMA public TO {role};
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO {role};
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO {role};
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO {role};
ALTER DEFAULT PRIVILEGES IN SCHEMA public GRANT USAGE, SELECT ON SEQUENCES TO {role};
"#,
            connections = kind.connection_limit(),
            statement = kind.statement_ms(),
            transaction = kind.transaction_ms()
        );
        db.execute_unprepared(&sql).await.map_err(|_| anyhow::anyhow!(
            "Could not provision worker database role; PostgreSQL 17+ and role administration are required"))?;
    }
    Ok(())
}

/// Refuse the legacy superuser login in production. Server-side limits continue
/// to apply even if extra pools/connections are opened outside our normal pool.
pub async fn verify(db: &DatabaseConnection, kind: WorkerKind) -> anyhow::Result<()> {
    if !crate::config::AppConfig::is_production_environment() {
        return Ok(());
    }
    inspect(db, kind).await
}

/// The login `db` is connected as, held to what `kind`'s worker may run as:
/// no privileged attribute or membership, no TEMP or schema CREATE, a
/// connection limit within the worker's, a temporary file limit of 64 MiB at
/// most and a transaction timeout within the worker's.
async fn inspect(db: &DatabaseConnection, kind: WorkerKind) -> anyhow::Result<()> {
    let row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Postgres,
            r#"
SELECT r.rolsuper OR r.rolcreatedb OR r.rolcreaterole OR r.rolreplication OR r.rolbypassrls
       OR EXISTS (SELECT 1 FROM pg_roles a WHERE (a.rolsuper OR a.rolcreaterole OR a.rolcreatedb OR a.rolreplication OR a.rolbypassrls
             OR a.rolname IN ('pg_execute_server_program', 'pg_read_server_files',
                             'pg_write_server_files', 'pg_signal_backend'))
          AND pg_has_role(current_user, a.oid, 'MEMBER')) AS privileged,
       r.rolconnlimit,
       pg_size_bytes(current_setting('temp_file_limit')) AS temp_limit,
       COALESCE((SELECT setting::bigint FROM pg_settings WHERE name='transaction_timeout'), 0) AS transaction_limit,
       has_database_privilege(current_database(), 'TEMP') AS can_temp,
       has_schema_privilege('public', 'CREATE') AS can_create
FROM pg_roles r WHERE r.rolname = current_user
"#,
        ))
        .await
        .map_err(|_| anyhow::anyhow!("Could not verify worker database policy"))?
        .ok_or_else(|| anyhow::anyhow!("Worker database role is missing"))?;
    let privileged: bool = row.try_get("", "privileged")?;
    let limit: i32 = row.try_get("", "rolconnlimit")?;
    let temp: i64 = row.try_get("", "temp_limit")?;
    let transaction: i64 = row.try_get("", "transaction_limit")?;
    let can_temp: bool = row.try_get("", "can_temp")?;
    let can_create: bool = row.try_get("", "can_create")?;
    anyhow::ensure!(
        !privileged
            && !can_temp
            && !can_create
            && limit > 0
            && limit <= kind.connection_limit()
            && (0..=64 * 1024 * 1024).contains(&temp)
            && transaction > 0
            && transaction <= i64::from(kind.transaction_ms()),
        "Worker requires an unprivileged connection-limited PostgreSQL 17+ role, no DDL/TEMP privileges, temp_file_limit<=64MB and bounded transaction_timeout; provision worker DB roles before startup"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passwords_cannot_escape_sql_or_url_context() {
        assert!(valid_password(&"aZ0-_".repeat(8)));
        for bad in [
            "x".repeat(31),
            "x".repeat(129),
            format!("{}'", "x".repeat(40)),
            format!("{}@", "x".repeat(40)),
            format!("{}\n", "x".repeat(40)),
        ] {
            assert!(!valid_password(&bad));
        }
    }

    #[test]
    fn the_rig_workers_role_is_provisioned_on_its_own_and_the_other_two_together() {
        use WorkerKind::{Federation, Persona, Rig};
        let (p, f, r) = ("p".repeat(40), "f".repeat(40), "r".repeat(40));
        let kinds = |persona: &str, federation: &str, rig: &str| {
            roles_to_provision(persona, federation, rig)
                .map(|roles| roles.into_iter().map(|(kind, _)| kind).collect::<Vec<_>>())
        };
        // None set: nothing is provisioned.
        assert_eq!(kinds("", "", "").unwrap(), []);
        // Persona and federation as they are without a rig password.
        assert_eq!(kinds(&p, &f, "").unwrap(), [Persona, Federation]);
        assert!(kinds(&p, "", "").is_err());
        assert!(kinds("", &f, "").is_err());
        assert!(kinds(&p, "short", "").is_err());
        assert!(kinds("short", &f, "").is_err());
        // The rig worker's alone, and beside the other two.
        assert_eq!(kinds("", "", &r).unwrap(), [Rig]);
        assert_eq!(kinds(&p, &f, &r).unwrap(), [Persona, Federation, Rig]);
        // A rig password does not stand in for either of the two, and an
        // invalid one provisions nothing, the other two valid or not set.
        assert!(kinds(&p, "", &r).is_err());
        assert!(kinds("", &f, &r).is_err());
        assert!(kinds("", "", "short").is_err());
        assert!(kinds(&p, &f, "short").is_err());
        assert!(kinds(&p, &f, &format!("{}'", "r".repeat(40))).is_err());
        // Each role with its own password.
        let roles = roles_to_provision(&p, &f, &r).unwrap();
        assert_eq!(
            roles,
            [
                (Persona, p.as_str()),
                (Federation, f.as_str()),
                (Rig, r.as_str())
            ]
        );
    }

    #[test]
    fn the_rig_workers_login_has_one_pool_and_the_persona_workers_deadlines() {
        let (rig, persona) = (WorkerKind::Rig, WorkerKind::Persona);
        assert_eq!(rig.role(), "myriad_rig");
        assert_eq!(rig.connection_limit(), 8);
        assert_eq!(
            (rig.statement_ms(), rig.transaction_ms()),
            (persona.statement_ms(), persona.transaction_ms())
        );
        assert_eq!((rig.statement_ms(), rig.transaction_ms()), (30_000, 35_000));
        // No two workers share a login.
        let roles = [rig.role(), persona.role(), WorkerKind::Federation.role()];
        assert!(roles[0] != roles[1] && roles[0] != roles[2] && roles[1] != roles[2]);
    }

    #[tokio::test]
    async fn a_login_that_is_privileged_or_unbounded_is_refused_for_every_worker() {
        let Some(url) = crate::db::test_url(&["MYRIAD_MEDIA_TEST_DATABASE_URL"]) else {
            return;
        };
        // The login the tests run as owns schemas: it creates tables and has
        // no connection limit, as an administrator's or web's own login.
        let db = sea_orm::Database::connect(url).await.unwrap();
        for kind in [WorkerKind::Persona, WorkerKind::Federation, WorkerKind::Rig] {
            let refused = inspect(&db, kind).await.unwrap_err().to_string();
            assert!(
                refused.starts_with("Worker requires an unprivileged connection-limited"),
                "{kind:?}: {refused}"
            );
        }
        db.close().await.unwrap();
    }
}
