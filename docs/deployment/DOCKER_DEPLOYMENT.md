# Myriad Docker Deployment

This is the current production Docker topology. Direct backend/frontend host
ports, named-volume pgdata migration, and `:latest` image workflows have been
removed.

## Topology

```text
host HTTP_PORT
  |
  v
proxy ──┬── frontend:1102                 [myriad-net]
        ├── backend:1103 ── postgres:5432
        ├── federation-worker:1103
        ├── persona-worker:1103
        │
        └── backend ── updater-gateway:1104 ──► updater:1101   [myriad-admin-net]
                                                    │
                                                    └── docker-guard:2375 ── sock
                                                          [myriad-docker-guard-net]
        (rescue only) ──► updater:1101  when PROXY_ALLOW_DIRECT_UPDATER=true
```

Workers use the same backend image/tag as `backend`, with
`MYRIAD_PROCESS_ROLE=web` / `federation-worker` / `persona-worker`. They can
restart independently but are not separate release artifacts. See
[RUNTIME_ISOLATION.md](./RUNTIME_ISOLATION.md) and
[WORKER_DATABASE.md](./WORKER_DATABASE.md).

Networks (bundled PostgreSQL):

| Network | Members | Notes |
| --- | --- | --- |
| `myriad-net` | proxy, frontend, backend, federation-worker, persona-worker, postgres; optional `myriad-mneme` ([MNEME.md](MNEME.md), separate Compose project, no published port) | Business L2. **Not** updater. |
| `myriad-admin-net` | backend, updater, updater-gateway, proxy | Token hop + rescue DNS. Workers stay off this net. |
| `myriad-docker-guard-net` (internal) | updater, docker-guard | Only updater may join (guard policy). |

The [external DB example](./examples/docker-compose.external-db.example.yml) removes
`postgres` and attaches backend and both workers to the existing
`MYRIAD_BACKEND_EXTRA_NETWORK` network (default `myriad-backend-ext`) shared with the
DB container, retaining their original networks. Updater/Guard allow this network only
for those three services. Older updater/Guard builds only recognize the fixed default
name and must be upgraded first; see [external DB setup](./EXTERNAL_POSTGRES.md).

- Only `proxy` publishes a host port.
- **Proxy routing**: SPA/static via frontend; persona prefixes via
  `persona-worker`; ActivityPub / federation HTTP+WS / Note media via
  `federation-worker`; remaining `/api/*`, `/health`, `/ready`, and crawler SEO
  shells via backend. See [PORTS.md](./PORTS.md). An outer TLS reverse proxy
  must pass the whole site (or the same AP + media allowlist) — `/api`-only
  breaks federation discovery **and** Note attachment media display.
- **Timeouts**: Merope rig and persona onboarding requests can run up to 15
  minutes; `proxy` waits 18 minutes for them. The outer reverse proxy must wait
  longer (`proxy_read_timeout 3600s` in the templates); 600 s ends them early
  with an empty 504. Layer by layer in [PORTS.md](./PORTS.md#proxy--persona-worker).
- **Frontend/postgres cannot reach updater** (no shared L2 with updater).
- The updater is not an A/B dual-live system. It uses one running business slot,
  maintenance mode, `pgdata` snapshots, and immutable image tags.
- Only `docker-guard` mounts the raw Docker socket. The updater reaches it over an
  internal-only network; the guard restricts methods, Compose project labels, image
  repositories, container-create privileges, and host bind mounts.
- **`UPDATE_TOKEN` lives in updater + updater-gateway only**, not in the backend,
  workers, or docker-guard. Gateway injects `X-Update-Token` on the admin-net hop;
  Guard trust comes from the host-owned digest policy instead.
- **`UPDATER_GATEWAY_SECRET` lives in backend + updater-gateway only.** Backend sends
  `X-Updater-Gateway-Secret` on every proxied call. Admin-net peers without the secret
  cannot drive the gateway. Leaking this secret is still sensitive (can trigger updates
  via gateway) but better than placing `UPDATE_TOKEN` in the fat backend.
- **Backend runs as non-root** (image `USER myriad`, uid 1000). Deploy scripts repair
  owner-only access on named volumes `backend_cache` / `backend_data`, then perform
  a real write/remove probe as uid 1000. Backend startup repeats the storage probe and
  refuses to become healthy when `/app/cache`, `/app/data`, or an existing Tapp owner
  directory is not writable. Healthcheck stays on `localhost:1103/health`.
- Browser update requests go through backend admin routes:
  `/api/admin/updater/*`. The browser never receives `UPDATE_TOKEN`.
- **External PostgreSQL** (no in-stack `postgres`, `MYRIAD_DB_MODE=external`,
  separate web/persona/federation database URLs): see
  [EXTERNAL_POSTGRES.md](./EXTERNAL_POSTGRES.md) and
  [examples/docker-compose.external-db.example.yml](./examples/docker-compose.external-db.example.yml).

## Files

| File | Role |
| --- | --- |
| `docker-compose.yml` | Production stack: postgres, backend-volume-init, backend, federation-worker, persona-worker, frontend, proxy, updater, updater-gateway, docker-guard |
| `docs/deployment/RUNTIME_ISOLATION.md` | Web / federation / persona process boundaries and update/rollback |
| `docs/deployment/WORKER_DATABASE.md` | Separate worker DB logins and budgets |
| `.env.production.example` | Template for host `.env` |
| `scripts/extra/deploy.sh` | Bootstrap and stack management (WSL / Git Bash on Windows) |
| `docs/deployment/PORTS.md` | Development and production port map |
| `docs/deployment/EXTERNAL_POSTGRES.md` | External / 1Panel Postgres: `MYRIAD_DB_MODE=external`, no local pgdata |
| `docs/deployment/examples/docker-compose.external-db.example.yml` | Compose without `postgres`; three DB URLs and a shared external DB network |
| `docs/deployment/UPDATER_SECURITY_BASELINE.md` | Done-state security baseline + operator red lines |
| `docs/deployment/SETUP_BOOTSTRAP.md` | 安装暗号：编排预置库时，安装写操作必须对上 |
| `docs/deployment/UPDATER_QUICKSTART.md` | Operator guide for update, rollback, rescue |
| `docs/updater-spec.md` | Updater protocol and failure-mode design |

## First Start

```bash
cp .env.production.example .env
# Edit at minimum:
# POSTGRES_PASSWORD, JWT_SECRET, CORS_ORIGINS
# MYRIAD_TAG / PROXY_TAG / UPDATER_TAG = independently selected release tags
# deploy.sh fills UPDATE_TOKEN / UPDATER_GATEWAY_SECRET / MYRIAD_SETUP_SECRET /
# PERSONA_DB_PASSWORD / FEDERATION_DB_PASSWORD and GUARD_SELF_UPDATE_TOKEN if
# empty, then writes ./guard-policy/docker-guard.env.

bash scripts/extra/deploy.sh up
```

Run on the Docker daemon host. Backend volumes must be provisioned before a direct
`docker compose up -d`; see [data layout and migration](./DATA_LAYOUT.md), including
the Docker Desktop / WSL path limitation.

Guard writes `./guard-policy/docker-guard.env` on first start.

Open `http://localhost` or the port configured by `HTTP_PORT`.

Create the owner in the wizard; if orchestration wrote `MYRIAD_SETUP_SECRET`,
paste that passphrase (or open the generator `#setup_secret=` link). The
durable `.bootstrap-claimed` marker prevents reopening setup during a
database outage.

## Local (Docker Desktop)

Running the stack on your own computer, with no domain and no TLS, uses the
same compose file and `deploy.sh`. macOS Docker Desktop has been rehearsed
(see [DATA_LAYOUT.md](./DATA_LAYOUT.md)); Windows (WSL 2 + Docker Desktop) is
uncertain. Images are published for `linux/amd64` and `linux/arm64`, so Apple
Silicon runs them natively.

Requirements: Docker Desktop (Compose v2), `bash`, `jq`, and a checkout of
this repository (the scripts and compose file live in it). On Windows, run the
commands from a WSL 2 shell with the checkout inside the WSL filesystem.

1. Create `.env`:

   ```bash
   cp .env.production.example .env
   ```

2. Edit `.env`. Every key below already exists in the template:

   | Key | Local value |
   | --- | --- |
   | `POSTGRES_PASSWORD` | `openssl rand -base64 32` |
   | `JWT_SECRET` | `openssl rand -base64 32` (at least 32 bytes) |
   | `HTTP_PORT` | `80`, or e.g. `8080` if port 80 is taken |
   | `CORS_ORIGINS` | `http://localhost` (with `:8080` if `HTTP_PORT` is not 80); add the LAN address, see below |
   | `BASE_URL` / `FRONTEND_URL` | `http://localhost` (same port rule), or leave empty. Do **not** keep the template's `https://yourdomain.com` |
   | `TAPP_STORE_STATS_ENABLED` | `false` (optional; a local instance does not need to be counted) |

   Leave `MYRIAD_TAG` / `PROXY_TAG` / `UPDATER_TAG` at the template's
   release unless you want another one.

3. Start it:

   ```bash
   bash scripts/extra/deploy.sh up
   ```

4. Open `http://localhost` (or `http://localhost:8080`) and create the owner
   in the wizard. The setup passphrase is the `MYRIAD_SETUP_SECRET` that
   `deploy.sh` wrote into `.env`.

Stop with `bash scripts/extra/deploy.sh down`. Data stays in `./data`,
`./pgdata` and the other directories listed under [Data Layout](#data-layout);
`down` never removes them.

### Opening it from other devices on the LAN

Use the computer's LAN address, e.g. `http://192.168.1.20` (find it in the
system's network settings):

- Add that origin to `CORS_ORIGINS`, comma separated:
  `CORS_ORIGINS=http://localhost,http://192.168.1.20`. Real-time features
  (WebSocket) refuse cookie sessions from origins not listed there. Run
  `bash scripts/extra/deploy.sh up` again after editing `.env`.
- Sign-in works over plain HTTP. Cookies carry `Secure` only when the site
  address (`BASE_URL`, or the address saved in settings) is `https://`, and
  even then the site leaves `Secure` off when the browser reached it over
  HTTP at another host, such as a LAN IP. On the public `https://` host the
  cookies always keep `Secure`.
- If the address changes (DHCP), update `CORS_ORIGINS`. Giving the computer a
  fixed address in the router avoids this; that is outside the site's control.
- Browsers treat plain-HTTP pages other than `localhost` as insecure: the
  microphone (listen/talk), location (weather) and `crypto.randomUUID` are
  unavailable there. Client-side IDs go through
  `frontend/src/utils/uuid.ts`, which falls back to `crypto.getRandomValues`
  when `randomUUID` is missing, so the app still loads. This is browser
  behaviour the site does not control. On the computer itself,
  `http://localhost` does not have this limit.

### What a local instance cannot do

- Federation needs a public `https://` `BASE_URL` that other instances can
  reach; leave it off.
- Third-party sign-in (OAuth) returns to the site address registered with the
  provider. Sign in from that address; starting it from a LAN IP lands on
  another host without the sign-in cookie and fails closed.
- The site corrects only its own clock; if the computer's clock is wrong, fix
  it in the system settings (see [Clock](#clock)).

## Environment

| Variable | Required | Purpose |
| --- | --- | --- |
| `POSTGRES_PASSWORD` | yes\* | PostgreSQL password for **in-stack** `postgres`; set yourself before first start. \*Not used when `MYRIAD_DB_MODE=external` (see [EXTERNAL_POSTGRES.md](./EXTERNAL_POSTGRES.md)). |
| `DATABASE_URL` | yes\*\* | Backend connection string. Default compose builds it from `POSTGRES_PASSWORD` + `postgres` service. \*\*Required explicitly for external DB. |
| `MYRIAD_DB_MODE` | no | Omit or default = local stack postgres + updater `pgdata` snapshots. Set `external` to skip pgdata snapshot/restore (operator owns DB backups). |
| `JWT_SECRET` | yes | JWT signing secret; set this yourself before first start |
| `ANALYTICS_SALT` | recommended | Salt for first-party visitor hashes on Data & stats. Generate with `openssl rand -hex 32`. If unset/empty, production derives from `JWT_SECRET` (visitor IDs change if JWT rotates). |
| `TZ` | optional | Process timezone for container local time (and thus Data-page “today” / daily buckets). Analytics does **not** hard-code an offset; it uses whatever the backend process sees as local time. Compose examples may set `Asia/Shanghai` for convenience — change to match your host. Keep the host/container clock correct. |
| `CORS_ORIGINS` | yes (prod) | Comma-separated public frontend origin(s). Required when `ENVIRONMENT=production` (startup panics if empty). Never `*`. |
| `BASE_URL` | no | Public HTTPS origin used for federation Actor URLs and OAuth fallback; required for federation |
| `FRONTEND_URL` | no | Public frontend origin for redirects/profile links; usually the same as `BASE_URL` |
| `MYRIAD_TAG` | yes | Backend/frontend image tag, maintained by updater. Selects the image; compose does **not** overlay it as container `MYRIAD_VERSION`. |
| `PROXY_TAG` | yes | Proxy image tag (image selector only). |
| `UPDATER_IMAGE_REF` | recorded automatically | Observed updater `repo@sha256` for verification/recovery. Never overrides the deployment TAG. |
| `UPDATER_GATEWAY_IMAGE_REF` | recorded when different | Observed gateway digest for a mixed deployment; not a normal Compose image selector. |
| `UPDATER_TAG` | yes | Deployment target for updater, Guard and gateway. Changing it and recreating services selects the new image even when old digest records exist. Running identity still comes from the image. |
| `COMPOSE_PROJECT_NAME` | yes | Compose project name, default `myriad` |
| `UPDATE_TOKEN` | yes | Updater token for updater/gateway; deploy script fills it if empty; **not** injected into backend, workers, or docker-guard |
| `GUARD_SELF_UPDATE_TOKEN` | yes | Dedicated self-update capability; lives in `.env` and is copied to `./guard-policy/docker-guard.env` on first start; deploy generates it if empty; Guard + updater only |
| `DOCKER_GUARD_IMAGE` | recorded automatically | Observed Guard `repo@sha256`, also stored in `./guard-policy/docker-guard.env`. Bootstrap resolves the selected TAG; stale records do not select the image. |
| `MYRIAD_GUARD_ENV_FILE` | no | Fixed Compose-relative path `guard-policy/docker-guard.env` |
| `UPDATER_GATEWAY_SECRET` | yes | Shared secret for backend→gateway (`X-Updater-Gateway-Secret`); deploy fills if empty; backend + gateway only |
| `MYRIAD_SETUP_SECRET` | yes\* | Passphrase for setup writes **when the stack already has a real DATABASE_URL**. Official compose refuses to start if unset. `deploy.sh` fills it if empty. Wizard-only native DB setup does not require it. \*Required until an owner exists on orchestrated installs. Never expose it in the UI. See [SETUP_BOOTSTRAP.md](./SETUP_BOOTSTRAP.md). |
| `PERSONA_DB_PASSWORD` | yes (bundled) | URL-safe secret for the reserved `myriad_persona` login. `deploy.sh` fills it if empty. Never copy `POSTGRES_PASSWORD`. See [WORKER_DATABASE.md](./WORKER_DATABASE.md). |
| `FEDERATION_DB_PASSWORD` | yes (bundled) | URL-safe secret for the reserved `myriad_federation` login. Same rules as persona. |
| `PERSONA_DATABASE_URL` | yes (external) | Full URL for the bounded persona worker login. Same database/schema as `DATABASE_URL`. |
| `FEDERATION_DATABASE_URL` | yes (external) | Full URL for the bounded federation worker login. |
| `HTTP_PORT` | no | Published proxy port, default `80` |
| `CHANNEL` | no | Release channel, default `stable` |
| `MYRIAD_GITHUB_REPO` | no | Release source repo, default `Myriad-You/Myriad` |
| `MYRIAD_DOCKER_NETWORK` | no | Business network override, default `myriad-net` |
| `MYRIAD_ADMIN_NETWORK` | no | Admin plane network override, default `myriad-admin-net` |
| `MYRIAD_DOCKER_GUARD_NETWORK` | no | Internal updater/guard network override, default `myriad-docker-guard-net` |
| `PROXY_TRUSTED_UPSTREAMS` | no | Comma-separated IP/CIDR allowlist for outer proxies; empty = trust no forwarded headers. Docker host reverse-proxies must be listed explicitly. Never `0.0.0.0/0` |
| `TRUST_PROXY_HEADERS` | no | Backend: honor `X-Forwarded-For` / `X-Real-IP` from trusted reverse-proxy peers (compose default `true` behind bundled proxy). Required for weather / client-geo to use the visitor IP instead of the server egress. |
| `TRUST_PROXY_PEERS` | no | Backend: CIDR/IP allowlist of reverse-proxy TCP peers. **Unset/empty = narrow built-in default** (loopback + docker0: `127.0.0.0/8,::1,172.17.0.0/16`) — **not** entire RFC1918. Non-empty = only listed peers. Compose stock defaults to loopback + docker0 + fixed `myriad-net` (`172.28.0.0/16`). Prefer an explicit reverse-proxy network only (from `docker network inspect`). Backend warns at startup when peers look overly broad. Rate-limit client IP uses the same extraction path. |
| `PROXY_ALLOW_DIRECT_UPDATER` | no | Enables `/_updater/*` rescue path, default `false` |
| `COSIGN_VERIFY` | no | Release signature policy: `strict` (default), `soft`, or `off` |
| `UPDATER_ALLOW_INSECURE_COSIGN` | no | Required dual key when `COSIGN_VERIFY=off` (`true` / alias `COSIGN_INSECURE_OK`) |
| `TAPP_STORE_STATS_ENABLED` | no | Official Tapp install counts (no secrets; 1/instance/app/day). Unset: on in `ENVIRONMENT=production` with a non-localhost `BASE_URL`. Compose stock sets `true`. Set `false` to opt out. |
| `TAPP_STORE_STATS_URL` | no | Stats endpoint, default `https://stats.store.myriad.you` |
| `CLOCK_CHECK_ENABLED` | no | Measure the host's clock and keep real time (see [Clock](#clock)), default `true`. The `CLOCK_CHECK_*` settings reach the backend only; the workers run the same check with the built-in defaults |
| `CLOCK_CHECK_NTP_SERVERS` / `CLOCK_CHECK_HTTPS_URLS` | no | SNTP servers and `https://` addresses for the check, comma separated; empty for none |
| `CLOCK_CHECK_THRESHOLD_SECS` | no | How far off the host's clock is worth a warning in the log, default `60` |

Do not set `BACKEND_PORT` or `FRONTEND_PORT` for production. Those are internal
container ports.

Compose does **not** inject YouTube / OpenXBL / PSN keys, outbound HTTP proxy
(`PROXY_ENABLED` / `PROXY_URL` / `PROXY_BYPASS`), or Gemini / GitHub API
mirrors — those are site settings under `/config` → Advanced. Leftover lines
in host `.env` are ignored. Admin save still dual-writes only `BASE_URL` (and
`FRONTEND_URL` / `CORS_ORIGINS` when the public origin changes).
`PUBLIC_API_URL` is a frontend **build** stamp (empty = same-origin
`/api`); the stock image does not read it at runtime. Compose sets
`BRANDING_METADATA_URL` so the frontend process can stamp site title/icon into
the SPA document from `GET /api/config/metadata` (same public fields backend SEO
shells already use). The proxy does not rewrite HTML. Container `MYRIAD_VERSION`
comes from the image, not from `MYRIAD_TAG` / `UPDATER_TAG`.

For the full port map, see [PORTS.md](./PORTS.md).

## Clock

The site keeps real time by itself; nothing needs setting up. Every container
keeps its host's clock (Docker has no clock per container), so the backend and
both workers each measure how far the host's clock is off: at start, again
within a minute when that fails, and every 15 minutes after. SNTP (UDP 123) to
`CLOCK_CHECK_NTP_SERVERS` first; where UDP 123 is blocked, the `Date` of
`CLOCK_CHECK_HTTPS_URLS`, through the outbound proxy when one is set. With a
trusted measurement (an HTTPS `Date`, or two SNTP servers that agree; at most
45 minutes old and 3 hours off) the site's one clock is the host's moved by
it: everything the site stamps, compares and schedules, devices' clocks
included, uses real time. The clock never goes back: when the correction
shrinks or ends, it runs slower until it is where it should be.

The log says what it found (`[clock]`): how far the host's clock is off, and,
when it could not measure, what each time source answered. When it cannot
correct (no trusted measurement, or more than 3 hours off), the site keeps the
host's clock, says so in the log, and the owner's devices page says which it
is. Then, or when the host's clock is far off to begin with, turn NTP on on the
host (`timedatectl set-ntp true`, or the provider's console; on Docker Desktop,
the computer's own clock setting). The database's column defaults
(`DEFAULT now()`) still take PostgreSQL's clock, which is the host's.

## Security baseline

Updater security for **single-tenant self-hosted** Myriad is treated as **done
enough** on current topology. Operator red lines, deliberate accepts, and
out-of-scope items live in:

**[UPDATER_SECURITY_BASELINE.md](./UPDATER_SECURITY_BASELINE.md)**

### Security defaults (short)

- Keep **`COSIGN_VERIFY=strict`**, **`PROXY_ALLOW_DIRECT_UPDATER=false`**, and do **not**
  publish updater `1101`, updater-gateway `1104`, or docker-guard `2375` on the host.
- Choose an immutable release/dev `UPDATER_TAG`. Guard writes
  `./guard-policy/docker-guard.env` on first start (mode 0600). The deploy
  script seeds the digest from that target image when missing and passes it as a second
  env-file; updater mounts the directory read-only and cannot rewrite it.
- `COSIGN_VERIFY=off` alone is refused: set `UPDATER_ALLOW_INSECURE_COSIGN=true`
  (or `COSIGN_INSECURE_OK=true`) only when you intentionally accept that risk.
- Topology check (read-only; no auto-migrate):

```bash
bash scripts/extra/deploy.sh doctor
```

- Optional host scan for unexpected privileged containers / `docker.sock` binds
  (not run on every upgrade): `bash scripts/extra/deploy.sh doctor --host`.
  To watch new containers: `bash scripts/extra/deploy.sh doctor --events`.

### Hygiene (low-friction)

- **Secrets**: `UPDATE_TOKEN` / `UPDATER_GATEWAY_SECRET` / `JWT_SECRET` / `POSTGRES_PASSWORD` /
  `PERSONA_DB_PASSWORD` / `FEDERATION_DB_PASSWORD` / `MYRIAD_SETUP_SECRET` / `GITHUB_TOKEN`
  are redacted from updater/backend error bodies and log paths that might echo them.
- **Admin mutative updater** routes (`POST …/update|rollback|rescue/*`) use a
  stricter per-IP rate limit; status/jobs polling stays on the normal limit.
- **Audit actor**: backend proxies pass `X-Update-Actor: admin:<id>:<user>` after admin
  JWT; gateway injects `UPDATE_TOKEN` (included in updater `audit.log` when present).
- **High-risk updates**: when `allow_risk` / `allow_downgrade` / related flags are set,
  request body must also include `confirm_risk: true` (or header `X-Myriad-Confirm-Risk: true`).
  Normal upgrades without risk flags need no extra confirm field.
- **TCB upgrades**: the admin UI keeps one-click self-update. The lower-trust updater
  authenticates with the dedicated host-policy capability and sends only an
  immutable-shaped target tag. Guard fixes the official updater repository,
  pulls through the host daemon, converts the result to an exact digest, checks the running
  TCB and downgrade fences, and starts a fixed helper from that digest. The helper validates
  the rendered Compose model, updates only Guard/updater/gateway, persists
  `UPDATER_IMAGE_REF`, and restores the previous digest/config on failure. The current
  private-repository distribution uses the explicit `dockerhub_tag` trust path from #265.
  The resolved registry digest is not byte-bound to a signed release manifest;
  this path is therefore not reported as Cosign/release-manifest verification.
- **Root**: backend warns once at boot if running as uid 0 (compose should stay non-root).
- **Deploy soft-check**: `deploy.sh|ps1 up|upgrade` runs topology doctor in warn-only mode.
- **Doctor host checks**: `doctor --host` runs a non-fatal privileged / unexpected
  `docker.sock` scan; `doctor --events` streams container create/start.
- **Updater `/healthz`**: public and minimal (`{"ok":true}` only — no versions/token status).
  Gateway `/healthz` likewise needs no secret (compose healthcheck).

## Operations

```bash
bash scripts/extra/deploy.sh status
bash scripts/extra/deploy.sh doctor
bash scripts/extra/deploy.sh logs
bash scripts/extra/deploy.sh restart
bash scripts/extra/deploy.sh down
```

Manual tag upgrade path:

```bash
# Edit MYRIAD_TAG / PROXY_TAG / UPDATER_TAG independently in .env first.
# Stored digest records do not override TAG; no manual pin cleanup is needed.
bash scripts/extra/deploy.sh upgrade
```

This requires the current Compose file: older `image:` expressions that prefer
pins remain pin-first until the host composition is updated. Guard refreshes
records after inspecting the healthy deployment. Automated self-updates and
rollbacks select the verified exact digests for that transaction through
process-only `MYRIAD_TCB_*_IMAGE` variables: they are never written to `.env`
nor passed as a Compose `-f` override, so a later host-side rebuild (1Panel)
falls back to `UPDATER_TAG` and cannot be pinned by a leftover selector.

Day-to-day updates should be started from the admin UI:

```text
/config -> About/关于 -> Update Management/更新管理
```

The updater then handles maintenance mode, container stop/start, `pgdata`
snapshotting (local DB mode only), tag switching, health probes, rollback, and
rescue state.
Health probes use direct HTTP on the Compose network; they do not use Docker exec
or create temporary probe containers.

### Setup wizard after the database is down

A claimed installation does not reopen the wizard. Fix PostgreSQL and bring the
backend back to FULL MODE. Full runbook: [SETUP_BOOTSTRAP.md](./SETUP_BOOTSTRAP.md).

### External database

When PostgreSQL is **outside** this compose project (cloud RDS, 1Panel Postgres,
host install, separate DB stack):

1. Set `MYRIAD_DB_MODE=external`, `DATABASE_URL`, `PERSONA_DATABASE_URL`, and
   `FEDERATION_DATABASE_URL` in `.env`. Use separate bounded worker logins for the same database/schema.
2. Do **not** run a `postgres` service or mount `./pgdata` for Myriad.
3. For a separate DB container, attach it, backend, and both workers to the existing
   `MYRIAD_BACKEND_EXTRA_NETWORK` network (default `myriad-backend-ext`). Verify all three services.
4. Upgrade updater and Guard to builds that read `MYRIAD_BACKEND_EXTRA_NETWORK` before
   online updates/rollback. Other services and networks not named by that key remain denied.
5. **You** own DB backups (`pg_dump` / cloud / panel).

Full runbook and example compose:
[EXTERNAL_POSTGRES.md](./EXTERNAL_POSTGRES.md).

## Data Layout

| Path | Git status | Purpose |
| --- | --- | --- |
| `./pgdata` | ignored | PostgreSQL bind mount used for updater snapshots (**local DB only**; omit when external) |
| `./state` | ignored | Proxy maintenance state and updater lock/history |
| `./backups` | ignored | Operator-managed backups and diagnostics |
| `./cache` | ignored | New deployments: direct `./cache` bind mount (regenerable) |
| `./data` | ignored | New deployments: direct `./data` bind mount (persistent app data) |

The host deploy script prepares these directories; Compose mounts them directly.
Guard permits only the fixed storage paths and retains its read-only volume API.
The host scripts require local Docker, Compose v2+ and `jq`. Updater template
replacement preserves the installed storage layout; existing named volumes require
an explicit migration. This behavior requires updater/Guard v0.5.8 or newer. Follow
[DATA_LAYOUT.md](./DATA_LAYOUT.md) for migration, rollback and moving a stopped
deployment directory to another host. The directory contains the whole site only
after volume migration and only when PostgreSQL is local.

`pgdata` must be a bind mount, not a named Docker volume, because updater
rollback needs file-level snapshots.
The updater mounts the deployment root once at `/host/compose`; `pgdata`, state,
snapshots, and `.env` are accessed below that root without additional host binds.
With `MYRIAD_DB_MODE=external`, do not leave an empty unused `./pgdata` directory
as if it were live data.

By default the updater sees the deployment root at `/host/compose`. Docker
Compose records the `-f` path it is given in the container label
`com.docker.compose.project.config_files`, and `--project-directory` in
`com.docker.compose.project.working_dir`. A container-only path such as
`/host/compose/docker-compose.yml` is meaningless on the host, so host-side
compose managers (1Panel, Portainer) that resolve those labels cannot find the
file. Set `MYRIAD_COMPOSE_HOST_ROOT` to the **absolute** path of the deployment
root (e.g. `/opt/1panel/docker/compose/myriad`) to mount it at the same path
inside the updater. The updater then passes host-valid `-f` /
`--project-directory` values and the recorded labels resolve on the host. Leave
it unset to keep the legacy `/host/compose` layout; it must be an absolute path
when set (it is used as a bind target).

## Development

Use `docker-compose.dev.yml` only for local PostgreSQL:

```bash
docker compose -f docker-compose.dev.yml up -d postgres
(cd backend && cargo run --bin myriad-backend)
(cd frontend && pnpm install && pnpm dev)
```

Development directly uses `localhost:1102` and `localhost:1103`; production does
not.
