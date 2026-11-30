# Worker database budgets

Web owns migrations. Persona and federation use different PostgreSQL login roles,
with server-side connection limits of 8 and 4 respectively. Workers do not receive
the migration login's password in official Compose. This protects web's connection
capacity from extra pools or reconnect loops in a worker; it does not make one
PostgreSQL server into independent databases.

A [rig worker](RUNTIME_ISOLATION.md#rig-worker-boundary-and-lifecycle), which the
official Compose files do not run, has a third login role of its own with a
connection limit of 8; see [Rig worker login](#rig-worker-login).

## Bundled PostgreSQL

Run the host deployment script when migrating the Compose topology. It generates
independent `PERSONA_DB_PASSWORD` and `FEDERATION_DB_PASSWORD` values in the protected
`.env`. Manual deployments must set both to distinct 32..128-character URL-safe
ASCII secrets (letters, digits, `-`, `_`). Never copy the administrator password.

The web process provisions the reserved `myriad_persona` and `myriad_federation`
roles after schema migrations and before readiness. It grants runtime DML and
sequence access, including default privileges for later migrations. It removes
PUBLIC schema CREATE and database TEMP privileges: temporary tables bypass
`temp_file_limit`, and workers have no schema-management responsibility. Use a
dedicated Myriad database; these changes affect PUBLIC privileges in that database.

| Control | Persona | Federation | Rig |
| --- | --- | --- | --- |
| Database connections | 8 | 4 | 8 |
| Statement timeout | 30 s | 10 s | 30 s |
| Total transaction timeout | 35 s | 15 s | 35 s |
| Lock wait timeout | 3 s | 3 s | 3 s |
| Idle in transaction timeout | 10 s | 10 s | 10 s |
| work_mem | 4 MiB per operation | 4 MiB per operation | 4 MiB per operation |
| Temporary query files | 64 MiB per PostgreSQL process | 64 MiB per PostgreSQL process | 64 MiB per PostgreSQL process |
| Parallel query workers | 0 | 0 | 0 |
| Superuser / role creation / replication / schema CREATE / TEMP | Denied | Denied | Denied |

Worker startup verifies the login's privilege and budget policy in production.
An administrator login, unbounded connection/temp budget or missing transaction
limit fails closed. PostgreSQL 17+ is required for transaction_timeout; stock
Compose uses PostgreSQL 18. Web has a one-second lock wait limit so a contested
operation does not occupy a web connection indefinitely. Migrations also fail
promptly on a conflicting lock; stop old writers before upgrading.

## Rig worker login

The rig worker's reserved role is `myriad_rig`. Web provisions it, in the same
step and with the same statements as the other two, only when `RIG_DB_PASSWORD`
is set in web's environment: a 32..128-character URL-safe ASCII secret, distinct
from every other password. The variable stands alone. Unset, `myriad_rig` is not
created or altered and the other two roles are provisioned exactly as without
it; set, it is validated and provisioned whether or not the other two are. An
invalid value stops web's startup like an invalid persona or federation
password, and so does a provisioning statement the migration login may not run.
The deployment script does not generate it and the official Compose
files do not pass it: an operator who runs a rig worker by hand sets it on web,
restarts web so the role exists, and gives the worker
`postgres://myriad_rig:<that secret>@<host>/<database>` as its `DATABASE_URL`.
Changing the secret takes effect when web next starts: stop the rig worker
first and start it with the new URL after, or its connections fail to
authenticate and its running jobs are put back when their leases lapse. Removing
the variable leaves the role as it is, able to log in with its grants.

In production the rig worker verifies its login at startup as the other workers
do, before it looks at the schema, and refuses to start on a login that fails
the policy above. Web's migration login is refused, so a rig worker cannot be
run on web's `DATABASE_URL`. Outside production the check is skipped.

The role's connection limit of 8 is one rig worker's pool. Two rig workers on
`myriad_rig` would compete for those eight connections, so each further rig
worker needs a login of its own with the same budgets; the check is of the
login's attributes, not its name. Do not give a rig worker persona's or
federation's login for the same reason: either passes the check, and the two
workers would then starve each other of connections.

The role has the same shape as the other two: bounded connections and
deadlines, no DDL, TEMP or administrative attribute, and runtime DML on every
table with sequence access, including default privileges for tables that later
migrations create. It is not narrowed to the tables rig jobs use. What the job
path's statements touch is at least: written, `rig_jobs`, `rig_job_steps`,
`rig_job_calls`, `rig_job_keys`, `rig_api_job_usage` and `ai_cost_ledger`; read
or row-locked, `rig_api_tenants`, `configurations`, `agent_persona` (a site
job's end checks the persona's master picture) and the `users` rows those
tables reference. The list is from reading the statements and is not proven
complete. Narrowing the grant to such a list needs two things first: the
one-minute process cleanup, which every role runs and which maintains media
tables, must stop running the parts a rig worker has no grant for, and a
database test must run a whole job under the narrowed role, since the test
suite otherwise connects as the schema owner and a missing grant would show
only in production.

## External or high-availability PostgreSQL

Use the [external DB Compose](examples/docker-compose.external-db.example.yml).
Set `DATABASE_URL` for the migration/web login, and separate `PERSONA_DATABASE_URL`
and `FEDERATION_DATABASE_URL` values for the bounded worker logins. All three must
point to the same Myriad database/schema. Route them through the provider's stable
writer/failover endpoint; database read replicas cannot serve worker writes or
arbitrary TAPP storage requests.

For a separate DB container, backend and **both** workers must share
`MYRIAD_BACKEND_EXTRA_NETWORK` (default `myriad-backend-ext`) with it, while
retaining `myriad-net`. The external example
declares this as an existing external network. Workers do not inherit backend
network attachments or host mappings. Apply any required `extra_hosts` to all
three services for host PostgreSQL; ensure routed/cloud addresses are reachable
from all three. Verify each worker, not only web. See [network setup and checks](EXTERNAL_POSTGRES.md).

Updater/Guard allow this fixed network only for backend and both workers. Upgrade
both before online updates; older builds reject it. Arbitrary extra networks and
worker access to admin/Guard networks remain denied. `MYRIAD_DB_MODE=external`
changes pgdata handling, not general network authorization.

If the migration login has role-administration rights, the two worker password
variables can provision the reserved roles as in the bundled deployment. Otherwise
ask the database administrator to provision distinct worker accounts with the
budgets and runtime grants above, and omit both password variables from web. Custom
role names are supported through the worker URLs. The database owner must retain
migration/DDL rights and grant access to tables and sequences created later.

A rig worker run against an external database needs a third such account. With
role-administration rights on the migration login, `RIG_DB_PASSWORD` on web
provisions `myriad_rig` as above, independently of the other two variables.
Those rights must include setting `temp_file_limit` on a role, which PostgreSQL
reserves to a superuser or a login granted SET on that parameter; without it
provisioning fails and web does not start.
Otherwise the database administrator creates it: a login with a connection
limit of 8 (fewer leaves the worker's pool waiting for connections), the Rig column's budgets set on the role (`temp_file_limit`
and `transaction_timeout` are checked at the worker's startup), no
administrative attribute or membership, no TEMP on the database and no CREATE
on the schema, and the same runtime grants as the other two accounts. The
external Compose example does not define a rig worker service; the worker's
`DATABASE_URL` is that account's, on the same database and schema.

Server-enforced connection/TEMP/privilege restrictions supplement client-pool
limits. Statement and memory settings protect against first-party workload bugs;
they are not a claim that a malicious database administrator can be contained.
`work_mem` is per operation and temp_file_limit is per database process, not a
cluster-wide disk quota.

A shared server crash, disk failure, or a lock on data directly required by a web
request remains a common failure. Provider-managed failover/replication and tested
backups are necessary for that layer. Authentication/TAPP writes must fail safely
while the writer is unavailable; serving stale authorization or silently replaying
an ambiguous write is not a valid availability workaround. External mode keeps
physical database backup/restore and failover with its operator; updater performs
image/tag rollback rather than replacing external pgdata.

PostgreSQL documents [role limits](https://www.postgresql.org/docs/18/role-attributes.html),
[resource settings](https://www.postgresql.org/docs/18/runtime-config-resource.html)
and [transaction/lock timeouts](https://www.postgresql.org/docs/18/runtime-config-client.html).

## Verification

Run `python3 scripts/extra/test-worker-database.py` against Docker. It creates and
removes its own PostgreSQL 18 container and executes the provisioning/inspection
SQL from the Rust source with random test credentials, for all three roles.
Acceptance on 2026-09-12, before the rig worker's role existed,
confirmed both connection ceilings, denied DDL/TEMP/privilege escalation, the
10-second statement and 15-second transaction deadlines, the 64 MiB temporary
file ceiling, and a one-second web lock deadline while an unrelated read succeeds.
This tests database controls, not a production failover or HTTP load benchmark.
