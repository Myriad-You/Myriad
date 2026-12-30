# Architecture Overview

Myriad is a self-hosted personal digital-life portal: Vite/React UI, Rust/Axum API, PostgreSQL, plus a production edge of **proxy + updater**.

## Runtime topologies

**Development**

```text
browser → Vite dev (:1102)
            └─ /api/*, /health, /ready, federation public paths → backend (:1103) → postgres
```

**Production**（详见 [DOCKER_DEPLOYMENT.md](../deployment/DOCKER_DEPLOYMENT.md)）

```text
host HTTP_PORT
  → proxy
       ├─► frontend (:1102)                 [myriad-net]
       ├─► backend (:1103) → postgres         MYRIAD_PROCESS_ROLE=web
       ├─► federation-worker (:1103)
       ├─► persona-worker (:1103)
       │
       └─► backend ─► updater-gateway → updater   [myriad-admin-net]
                                          └─► docker-guard → Docker sock
                                                [myriad-docker-guard-net]
       (rescue) updater when PROXY_ALLOW_DIRECT_UPDATER=true
```

- Only **proxy** publishes a host port. It routes SPA to frontend, persona
  prefixes to `persona-worker`, ActivityPub / federation HTTP+WS / Note media
  to `federation-worker`, and remaining `/api` + SEO shells to web. It does
  not rewrite HTML. Path table: [PORTS.md](../deployment/PORTS.md).
- Site identity in HTML: crawler / share shells are written by backend
  `load_site_branding`; the human SPA document is stamped by the frontend
  process from the same public `GET /api/config/metadata` fields.
- Updater is not dual-live A/B: one business slot, maintenance mode, immutable image tags, `pgdata` snapshots.
- Browser never sees `UPDATE_TOKEN`; admin UI uses `/api/admin/updater/*` via gateway.

## Major components

| Component | Path | Role |
| --- | --- | --- |
| Frontend | `frontend/` | Vite 8 + React 19 SPA; widgets, Library, Phantasi, reports, config, Tapp runtime |
| Backend | `backend/` | 同一镜像三个进程：web（迁移 + 剩余 API）、`federation-worker`、`persona-worker` |
| Proxy | `proxy/` | Host-facing reverse proxy + maintenance page (own Cargo tree) |
| Updater | `updater/` | Self-update, snapshots, docker-guard / gateway binaries (own Cargo tree) |
| Crates | `crates/` | Shared libs (error, outbound, image-proxy, tapp-*, …) |
| Shared core | `core/` (git submodule) | Her rules as pure crates, in their own repository [AnivataAI/myriad-core](https://github.com/AnivataAI/myriad-core); the backend links them, the frontend reads its contracts ([SHARED_CORE.md](SHARED_CORE.md)) |
| Figure | `figure/` (git submodule) | Her 2.5D figure: the rig runtime and a default direction, in their own repository [AnivataAI/charamove-performance](https://github.com/AnivataAI/charamove-performance); deploys swap in the closed figure, which has Myriad's direction. The site plays, edits and switches figures already made; it makes none from a portrait. The frontend imports it as `@myriad/figure` ([BUILD.md](BUILD.md)) |
| Tapp | `tapp/` (git submodule) | The Tapp contract, its pure rules, the CLI, the app author docs and the TypeScript runtime every host shares, in their own repository [AnivataAI/myriad-tapp](https://github.com/AnivataAI/myriad-tapp); the backend links the two crates and compiles in the author docs, the frontend imports the runtime as `@myriad/tapp-runtime` ([BUILD.md](BUILD.md)) |
| Shared | `shared/` | Cross-component static assets (e.g. image proxy host list) |

## Frontend startup

`frontend/src/main.tsx` initializes the document runtime and mounts React inside
an application error boundary. `DocumentReady` reveals the document when the
initial route commits, including its own data-loading UI, or when a recovery UI
commits. This is not a guarantee that every widget or network request has finished.
Missing route modules and unavailable locale catalogs must expose recovery rather
than leave the document hidden behind its loading screen.

Background TAPP startup, automatic Agent session startup, and speculative route
warming begin after this document signal. Explicitly opening the Agent session
wakes it immediately, and closing its panel does not unmount the session. Pending
timers and idle callbacks are cancelled on unmount; route
warming shares imports and contains speculative failures. These scheduling rules
do not alter the TAPP authorization or instance destruction rules.
`ApplicationStartup` owns TAPP startup and route-warming state locally; these
timers do not update the `App` component or recreate its provider tree.

`AuthProvider` owns the initial session probe. Pages consume its result rather
than queue another probe while it is pending. Profile changes and authenticated
actions may explicitly refresh it. Identity transitions invalidate old probes
and asynchronous completion events; logout and provider unmount also abort the
outstanding request.

## Backend surfaces (high level)

- **Platforms / profiles**：GitHub、Bilibili、Steam、网易云、YouTube、Bangumi、Discord、X、MAL、Xbox、PSN 等同步与资料库
- **Phantasi**：RSS / Notion / RSSHub / 笔记 / 评论；已发布笔记由 Hugo 生成静态博客，挂在 `/blog`；笔记 RSS 默认关闭
- **Agent**（项目名 Arael）：Chat / Work / 记忆 / MCP；人设 / 频道 / 心跳在 `/agent/settings`，MCP 服务器列表仍在 `/config` 高级配置
  - `backend/src/persona/` owns initialization and supervised background drivers. Autonomy and speech ticks are serial within independent drivers; heartbeat runs one reserved batch with two active executions. `persona-worker` hosts this runtime together with Agent/speech/rig APIs, run hubs, cancellation, notification SSE, TAPP interaction callbacks, four channel bot connections and their recovery loop. Web excludes this domain; seven fixed first-party capabilities call authenticated private web RPC to reach web-owned schedulers/processors.
  - MCP runtime lives in `crates/myriad-mcp` (no DB or backend dependency); backend injects host transport policy and status notifications. Production blocks local stdio; operator-configured Streamable HTTP gateway connections support bounded JSON/SSE, session headers and non-retryable ambiguous calls. The optional fixed-container gateway deployment adds bubblewrap namespaces, cgroup limits and bounded guest destruction without a Docker socket.
  - MCP lifecycle: one cancellable actor per server; status/tool snapshots never wait on tool I/O. Each server admits at most 16 queued calls and **4 MiB** of encoded arguments across queued/in-flight calls. Request deadlines include pipe writes and queue wait. Changed/disabled definitions revoke their old actors; unchanged servers retain their sessions. New definitions require explicit activation.
  - MCP transport: max stdio line **4 MiB**, at most **64 lines / 16 MiB** per response including startup noise, max **32** concurrent direct children, env allowlist. Cancelled or malformed exchanges cannot reuse partial streams; Unix process groups and stderr tasks are reclaimed on destruction. **Development-only residual:** local stdio process groups do not isolate filesystem/network access. Production uses remote HTTP; the bundled tool deployment supplies OS/resource isolation, while arbitrary remote endpoints require their own enforcement.
- **Tapp**：安装校验、商店、Playground、沙箱 Bridge（见 [Tapp](TAPP_DEVELOPMENT.md)）
- **Federation**：ActivityPub + MFP（见 [FEDERATION.md](FEDERATION.md)）；file-transfer concurrent budgets (MYR-008) documented there
  - Federation HTTP, WebSockets and outbound delivery run in `federation-worker` in official Compose; proxy routes this domain directly and web owns migrations. Geographic disablement exits that worker; web and persona keep running. Workers require the existing installation key/schema and have fixed storage subpath mounts and resource budgets. An unset process role is rejected; updater preflight requires the migrated topology and proxy. See [Runtime isolation](../deployment/RUNTIME_ISOLATION.md) for the boundaries and update/rollback behavior. Persona execution and MCP stdio run in the separate trusted `persona-worker`; all three roles still use one image/version. Development stdio retains persona filesystem/network access; production blocks it. The optional fixed-container gateway supplies per-tool OS/resource limits and bounded cleanup; see the [gateway deployment](../deployment/MCP_GATEWAY.md) and optional [network/persistence controls](../deployment/MCP_CAPABILITIES.md). Worker DB roles and server-side budgets are documented in [Worker database budgets](../deployment/WORKER_DATABASE.md).
- **Auth**：本地用户 + GitHub / OIDC（见 [OAUTH.md](OAUTH.md)）
- **Updater admin**：`/api/admin/updater/*` → gateway

Schema 权威在 `backend/migrations/`（SeaORM），不是独立 `database/` SQL 树。

## Frontend surfaces (high level)

- 首页可编排 widgets（欢迎、音乐、天气、访客、游戏 Presence、Report Card、社交网络、Tapp 等）
- Library / 创作台（`/studio`，仅站长）/ Reports / Config / Agent 设置（`/agent/settings`）/ Tapp Store
- 博客的评论与友联申请是同源嵌入页（`/embed/*`），由 `/blog` 静态页框住
- i18n：`zh-CN` / `zh-TW` / `en-US` / `ja-JP` / `ko-KR` / `fr-FR` / `de-DE`

## Frontend conventions

These rules keep one mechanism per concern. New code follows them; existing code
converges when it is touched rather than in dedicated migrations.

- **HTTP.** Same-origin API calls go through `apiService` (`src/services/api.ts`),
  which owns CSRF, session-loss notification, timeouts, transient read retry and
  `ApiError`. Domain modules wrap it (`src/services/*Api.ts`); components do not
  call `fetch` for API data. TAPP host calls use `tappRequest` / `apiRequest`
  (`src/tapp/services/TappHttpClient.ts`), which add the runtime grant on top of
  `apiService`. Raw `fetch` is reserved for: the pre-session bootstrap (CSRF,
  session probe, logout, setup), the updater's separate trust domain, streaming
  bodies (SSE, audio, binary exports) and third-party URLs.
- **Shared state.** Module-level state that React reads is a `createStore`
  (`src/utils/store.ts`) consumed with `useStore`; a store publishes only real
  changes, so subscribers re-render only then. Hand-rolled listener sets are not
  added.
- **Window events.** Every host-level `CustomEvent` is declared with its payload
  in `AppEventMap` (`src/utils/appEvents.ts`) and dispatched with `emitAppEvent`.
  An event with no listener is deleted, not kept for symmetry. Parent/child
  communication stays in props; events are for decoupled surfaces only.
- **Startup budget.** The initial bundle holds only what the first paint of any
  route needs. Panels, dialogs and capability engines (notification list, Agent
  global actions, liquid-glass lenses) load on demand or at idle, and are gated
  by the condition that makes them useful — a viewport, an open intent — rather
  than by a timer alone. `pnpm test:home-budget` (run in CI after the production
  build) guards the home page: first-paint gzip bytes and file count against
  `scripts/home-budget.baseline.json`, and the on-demand chunks listed in
  `LAZY_ONLY_CHUNKS` must never enter the first-paint graph. Moving a module out
  of first paint adds it there; improving the budget rewrites the baseline with
  `node scripts/home-budget.mjs --write`.
  Dashboard cards enter one by one once their own module has loaded and their
  content has committed (`WidgetType.preload`), so no card waits for the slowest
  one; a widget whose content arrives later should expose that through `preload`
  or Suspense rather than rendering an empty frame.
- **Motion.** Components use `motionShim` / `AnimatePresenceShim`
  (`src/lib/motionShim.tsx`), which render static markup until `motion` loads.
  The shim changes element type when `motion` arrives, which remounts its
  subtree; surfaces that must not remount either wait for `ensureMotionReady()`
  before mounting animated children (dashboards, TAPP store) or keep static
  markup for the committed view (the route frame in `App.tsx`).
- **Layout.** New domain code lives in `src/features/<domain>/` (see
  `features/merope`). Global styles live in `src/styles/`; component styles are
  imported by the component, so they ship with its chunk.

## Her link and her devices

Her link is the one connection between the site and the owner's other ends
(today a Mac app). Its definition is `core/shared/her_link_contract.json`, with an
example of every frame in `core/shared/her_link_fixtures.json`; the backend side is
`backend/src/services/agent/link/`. The site speaks **protocol 1**: the Mac is
a child that dials the site.

**Protocol 2** (the contract's `next` block) is decided (2026-10-23) and not
yet spoken by any host; the server's side comes with SYNC S6. It is how one
her lives across several devices: her one mind is on one host core at a time
(a PC or the server) and moves with the owner.

```text
phone ──wss──┐                      ┌──wss── PC (her mind may be here)
             ├── server (relays) ───┤
XR ────wss───┘                      └──wss── other PC
         same 现场: phone ══wss (LAN, mDNS)══ PC her mind is on
```

- **One connection per device**, to the server, as protocol 1 (device token,
  JSON envelopes with ids and acks, reliable frames, 15 s heartbeat, backoff,
  close codes). New frame families: `fact.*` (filtered facts up to her
  mind), `hand.*` / `say.*` (her mind asks the front device to speak; words
  down), `lease.*` (where her mind is: ask, yield, grant, epoch, self-stop,
  takeover), `log.*` (version vectors and batched log rows between host
  cores), `peer.*` (device keys and LAN proofs). A new host core's first full
  sync is an HTTPS download; increments go over the link.
- **Same 现场, direct**: the same frames over WebSocket on the LAN, found by
  mDNS / DNS-SD (`_myriad-link._tcp`, TXT says only the version). Devices
  prove themselves with keys the owner confirmed once at pairing, through the
  server; the listener's self-signed TLS certificate is bound by signing its
  hash. Device tokens never go over the LAN.
- **End to end**: 现场 facts and PC-only rows that the server relays are
  sealed per device with HPKE (RFC 9180, X25519 / HKDF-SHA256 /
  ChaCha20-Poly1305); the server relays ciphertext it cannot read.
- **Waking a phone**: platform push carries only "connect now", no content.
- **Encoding**: canonical JSON text; every envelope carries `v` so a binary
  encoding can come later. QUIC may carry the same frames later.
- **Not used**: gRPC, MQTT, a custom UDP protocol (reasons in the contract).

The pure rules both runtimes share — frame checks (`myriad-her-link`), her
log, the fold, the lease and the clock (`myriad-persona-log`) — are in the
shared core, its own repository
[AnivataAI/myriad-core](https://github.com/AnivataAI/myriad-core), here as
the `core/` submodule; a change to them is made there first
([SHARED_CORE.md](SHARED_CORE.md)).

### Her log on the server (SYNC S6)

`backend/src/services/her_log/`, tables in `backend/migrations/persona_log.sql`.
**Off by default** (`HER_LOG_ENABLED`), and also off until the owner's
account for it is started: no client speaks it yet, and the compliance
questions of the sync plan (Japan APPI, Singapore PDPA: purpose, deletion,
breach reports, cross-border transfer, group members as third parties) are
to be settled before it serves anyone. While off, nothing reads or writes
its tables and the site behaves as before.

- **Logs per audience** (`store`): shared rows only, unique by
  `(audience, origin, dseq)`: each side counts its rows per audience, so a
  side that keeps only some audiences holds them without gaps, and a
  handover's `through` is `{audience: dseq}`; the envelope is the row as
  `myriad-persona-log` writes it. A batch goes through `admit` and `merge`
  of that crate with the part of the log it touches; nothing in the backend
  decides a row's shape or how logs meet. `answer` sends every forget first.
- **Sealed at rest** (`keys`): one key per audience sealed by the
  installation's data key (`myriad-data-key`, outside the database), one per
  object sealed by its audience's key, each payload AES-256-GCM under its
  object's key with the row id as associated data. The server holds the keys
  (problem 5). Forgetting deletes the object's key and payload; the stub and
  the ledger stay. `scripts/extra/backup.sh` keeps the key rows and the data
  key out of the data part, in a keys part of which only the newest copy is
  kept (`docs/deployment/BACKUP.md`), so forgetting reaches those backups once
  the keys part is next rewritten. Database copies made any other way (the
  updater's `pgdata` snapshots, a hand-made `pg_dump`) still carry the key
  rows, and the data key never changes, so with it they still open what was
  forgotten, until they expire or are deleted.
- **Relay** (`relay`): protocol-2 `log.vector`, `log.rows`, `lease.ask`,
  `lease.yield`, `lease.stopped` in; `log.rows`, `log.vector`, `log.full`,
  `lease.grant`, `lease.epoch`, `lease.takeover`, `error` out, every frame
  checked by `myriad-her-link` both ways. A clock too far ahead refuses the
  batch whole with `error` `clock_ahead` and `serverTime` (the site's one
  clock, `crate::clock`, as the HTTPS `clock_ahead`). A group's rows go
  only to the core her mind is on, and only it may add to them.
- **First full sync** (`full`): `log.full` gives a single-use link,
  `GET /api/agent/sync/log/full/{link}` behind the device gate, 10 minutes,
  only for the device it was given to; 404 while off.
- **Lease** (`lease`): every grant kept (`agent_lease_grants`, a trigger
  refuses anything but a higher epoch); moves only through
  `myriad_persona_log::lease::decide`, with the stop time from
  `HER_LEASE_STOP_AFTER_SECS` (default 180) given to holders as `stopAfter`.
  A takeover check runs every 15 s while on. The old host lease
  (`persona_sync::lease`) is untouched.
- **Retention** (`retention`): download links go when used or expired; when
  the owner turns syncing off, the whole log on the server goes after
  `HER_LOG_RETENTION_DAYS` (default 30). The account (`agent_log_accounts`)
  has a `region` column from the first day, empty until problem 13 is
  decided.

Not done yet: the WebSocket speaking protocol 2 (the link still speaks 1;
the relay returns frames with where they go, the connection does not send
them), delivering to other connected devices and relaying sealed rows,
asking a holder to yield when another core asks, the 10-second "target
never confirmed" fallback, owner places and host-core kinds reported by
devices (the lease reads them from `agent_lease_ends`, nothing fills it
from a frame), group membership checks on admit, an owner-facing switch and
consent for turning it on, and writing the site's own changes as log rows.

## Data & AI

- **PostgreSQL**：Compose 默认 `postgres:18-alpine`；release 兼容地板见 `release.json` 的 `min_pg_version`
- **AI**：可配置多 provider（Gemini、OpenAI 兼容端等），用于报告、Playground、Agent —— 非单一厂商绑定

## Related docs

- [QUICKSTART.md](../QUICKSTART.md) — 部署与本地开发
- [DOCKER_DEPLOYMENT.md](../deployment/DOCKER_DEPLOYMENT.md) — 生产拓扑与 env
- [PORTS.md](../deployment/PORTS.md) — 端口与代理路径（含 web / federation / persona 分流）
- [RUNTIME_ISOLATION.md](../deployment/RUNTIME_ISOLATION.md) — 进程边界与升级
- [WORKER_DATABASE.md](../deployment/WORKER_DATABASE.md) — worker 独立数据库登录
- [BUILD.md](BUILD.md) — 从源码构建
- [API.md](../API.md) — HTTP API 入口说明
- [AGENT_CHANNELS.md](AGENT_CHANNELS.md) — 私聊通道
- [SHARED_CORE.md](SHARED_CORE.md) — 共用核心（单独的仓库 AnivataAI/myriad-core，这里是子模块 `core/`）：本仓库怎么用、改核心怎么落到这里
- [FEDERATION.md](FEDERATION.md) — 联邦行为与闸门
