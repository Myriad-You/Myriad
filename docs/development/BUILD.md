# Build Instructions

This document provides detailed build and compilation instructions for the Myriad project.

## Prerequisites

### Required Tools
- **Rust**: 1.99 or later, edition 2024 ([install](https://rustup.rs/))
- **Node.js**: 24.x LTS ([install](https://nodejs.org/))
- **PostgreSQL**: 18 recommended (Compose default); see release `min_pg_version` for the compatibility floor ([install](https://www.postgresql.org/download/))
- **Git**: Latest version

### Optional Tools
- **Docker**: For containerized development
- **sea-orm-cli**: For database migrations
  ```bash
  cargo install sea-orm-cli
  ```

## Backend Build

For backend resource measurements, see [Backend profiling](BACKEND_PROFILING.md).

Myriad uses a **Cargo workspace** at the repo root for packages that share path
dependencies (see [Cargo Workspaces](https://doc.rust-lang.org/book/ch14-03-cargo-workspaces.html)):

| Member | Crate name |
|--------|------------|
| `backend/` | `myriad-backend` |
| `backend/migrations/` | `migration` |
| `crates/myriad-error/` | `myriad-error` (shared `AppError` + redact) |
| `crates/myriad-data-key/` | `myriad-data-key` (config/federation AES-GCM key) |
| `crates/myriad-mcp/` | `myriad-mcp` (bounded MCP client lifecycle and transports) |
| `crates/myriad-phantasi/` | `myriad-phantasi` (Phantasi domain rules and Brew→Phantasi rename catalog) |
| `crates/myriad-phantasi-notes/` | `myriad-phantasi-notes` (note Markdown render, sanitize, derived fields) |
| `crates/myriad-outbound/` | `myriad-outbound` (SSRF-safe HTTP egress) |
| `crates/myriad-image-proxy/` | `myriad-image-proxy` (hotlink image proxy helpers) |
| `crates/myriad-json-schema/` | `myriad-json-schema` (JSON schema helpers) |
| `crates/myriad-platform-utils/` | `myriad-platform-utils` (platform sync helpers) |
| `crates/myriad-module-visibility/` | `myriad-module-visibility` (page visibility prefs) |
| `crates/myriad-process-info/` | `myriad-process-info` (memory/uptime/version) |
| `crates/myriad-prompt-security/` | `myriad-prompt-security` (prompt injection heuristics) |
| `crates/myriad-psn-auth/` | `myriad-psn-auth` (PSN NPSSO→token) |
| `crates/myriad-runtime-registry/` | `myriad-runtime-registry` (runtime registry/mailbox) |

Shared artifacts: root `Cargo.lock` and root `target/`.  
`proxy/` and `updater/` are listed in `workspace.exclude` — independent
packages with their own lock + `target`.

`tapp/` is excluded the same way. It is the git submodule
[myriad-tapp](https://github.com/Myriad-You/myriad-tapp): its own workspace
(`tapp/Cargo.toml`, own lock and `target`) holding `myriad-tapp-contract`
(`crates/tapp-contract/`), `myriad-tapp-rules` (`crates/myriad-tapp-rules/`:
HMAC, transform, package plan, feed) and `myriad-tapp-contract-export`
(`tools/tapp-contract-export/`, prints `export_tapp_contract()`), plus the CLI,
the app author docs and the TypeScript runtime. The backend uses the two crates
as path dependencies, as it does core's, and compiles in author docs and
fixtures from `tapp/docs/`. The runtime (`tapp/runtime/`) is a member of
`frontend/`'s pnpm workspace, imported as `@myriad/tapp-runtime` and
`@myriad/tapp-runtime/testing`; `pnpm install`, `pnpm test:unit`,
`pnpm typecheck` and `pnpm lint` in `frontend/` cover it. Their tests run from
`tapp/` (`cargo test --workspace`) and in myriad-tapp's own CI. A change to
`tapp/` is made in myriad-tapp and merged to its `main` first, then the
submodule is moved here; the commit it points to must already be there.

The shared core (`myriad-merope`, `myriad-agent-rules`, `myriad-persona-sync`,
`myriad-persona-log`, `myriad-her-link` and the contracts in `core/shared/`)
is the `core/` git submodule, [myriad-core](https://github.com/Myriad-You/myriad-core).
The backend uses its crates as path dependencies; `core` is in
`workspace.exclude`, so `cargo test --workspace` here does not run the core's
own tests (they run in myriad-core's CI). Check it out before building, and
again after a pull that moves it:

```bash
git submodule update --init
```

See [SHARED_CORE.md](SHARED_CORE.md) for how a core change lands here.

The 2.5D figure's mechanism (the rig runtime under `anime25drig/`, motion,
speech and singing, and a plain default direction) is the `figure/` git
submodule, [myriad-figure](https://github.com/Myriad-You/myriad-figure)
(Apache-2.0). The rig runtime's rendering layer is not in the submodule: it is
the package
[`@myriad-you/figure-player`](https://github.com/Myriad-You/myriad-figure-player)
(MIT), an npm dependency of figure pinned to an exact version in figure's
`package.json` (the site reaches it only through figure).
figure is a member of `frontend/`'s pnpm workspace, imported only through the
entries its `package.json` exports, split by use: `@myriad/figure` (the channel,
errors and trace), the live entries (`@myriad/figure/anime25drig`, `motion`,
`events` and so on), `@myriad/figure/workbench` for the rig workbench and
`@myriad/figure/testing` for tests. A name the site needs that no entry lists
is added to the right entry in figure first.

The submodule carries no rig tools (the asset postprocess of a PSD, rig
diagnosis, the Node postprocess behind `@myriad/figure/rig/node`) and no
direction of Myriad's own. `rig` and `rig/node` still export the tools' names
and call shapes, as stand-ins: each fails at once with the `FigureError`
`rigToolsAbsent` (its `tool` param names the call; one that returns a promise
rejects, the others throw), which the site words as `rigToolsAbsent` in
`frontend/src/i18n/merope.*.json`. The closed
figure's rig tools name the step the asset postprocess (`postprocessRigPsd`,
`PostprocessedRigPsd`, `RigPsdPostprocessOptions`; `postprocessAnime25DRigPsd`
in `./testing`) and keep the names the public mechanism has
(`prepareRigPsdImport`, `PreparedRigPsdImport`, `RigPsdImportOptions`,
`prepareAnime25DRigPsd`) as `@deprecated` aliases of them. The public mechanism
has only those older names, its stand-ins among them, so the site and
`frontend/packages/figure-interface` use the older ones: with the new names a
build from the public figure would not type-check. They move to the new names
once the public mechanism exports them. A build from the
submodule as it is plays existing rigs with the default direction, and the rig
workbench's import says the tools are absent. The deployed site uses the full
figure: the deploy job replaces `figure/` with the closed figure bundle (the
same public tree, the same `package.json` dependency fields, plus Myriad's
direction and rig tools) before `pnpm install --frozen-lockfile`, so the
lockfile is the same either way; `scripts/figure-closed.sh` does the swap, in
the deploy job and on a developer machine with access to the bundle.

The closed bundle is built from the private
[merope-figure-kit](https://github.com/Myriad-You/merope-figure-kit) at the commit
`figure.closed` names, by its `scripts/closed-bundle.mjs`, taking the mechanism
from `figure/` itself; that commit must pin the same public commit `figure/` is
at, or the script stops. On a developer machine with a clone of merope-figure-kit:

```bash
FIGURE_CLOSED_DIR=~/GitHub/merope-figure-kit scripts/figure-closed.sh
# ... build or run the site with the full figure ...
git submodule update --force figure && git -C figure clean -fd   # back to the public figure (this order keeps figure/node_modules)
```

In CI, `.github/actions/figure-closed` checks merope-figure-kit out at
`figure.closed` with the read-only deploy key in the Actions secret
`FIGURE_CLOSED_DEPLOY_KEY` and runs the script, before the frontend install.
The jobs that build the frontend for release (`frontend-assets` in
`docker-publish.yml` and `release.yml`) require it: without the secret they
fail, so no release ships the stand-ins. The frontend checks in `ci.yml` use it
where the secret is (pushes, pull requests from this repository) and run
everything against the closed figure; a pull request from a fork gets no
secrets, so they keep the public `figure/`, say so in the job summary, and the
tests that need the closed figure skip. Those tests find out from the figure
itself (`frontend/src/features/merope/closedFigure.test-support.ts`: the public
rig tools fail with `rigToolsAbsent`), not from the environment, so they never
skip where the closed figure is installed:

- `frontend/src/features/merope/assets/compiler.test.ts`: eight tests that run
  the rig compiler, which diagnoses the postprocessed rig with the rig tools;
- `frontend/src/features/merope/motion/playbackDirection.test.ts` and
  `frontend/src/features/merope/presence/performancePipeline.test.ts`: one test
  each that plays Myriad's direction (the public figure plays its default one);
- `frontend/tests/browser/memoryGpu.spec.ts`: every test, since each measures a
  rig the rig tools postprocess from the figure's synthetic PSD.
- `frontend/tests/browser/speech.spec.ts` (`cancelled TTS cannot block the next
  real WebAudio playback or its body behavior`): only its body-behavior
  assertion, which needs Myriad's co-speech gestures; the rest of the test runs.

Moving the closed figure is a change to `figure.closed` (and to `figure/` when
the mechanism moves too).

`figure.closed` holds one full commit (40 hex characters); the action and the
script refuse anything else (a branch or tag would build from wherever it
moved to), check that the checkout is that commit, and the CI jobs then check
that `figure/` is the closed bundle built from it (its `CLOSED_BUNDLE` stamp,
its rig entry being the rig tools). The jobs that build images with the closed
figure keep no build cache (`no-cache: true` in `frontend-assets`): its
builder layers hold the closed figure's source, and a GitHub Actions cache of
a branch can be read by pull requests against it. Only the built `dist/`
leaves those jobs (no source maps: the Vite build writes none).

**Who can read the deploy key.** A pull request from a branch of this
repository runs this repository's workflows as the branch has them, with its
secrets, so anyone who can push a branch here can change a workflow on it and
read `FIGURE_CLOSED_DEPLOY_KEY` (and the closed figure's source with it). To
put a person between a branch and the key, keep the key as a secret of a
protected environment instead of a repository secret; the workflows are ready
for it, with no change to them: create an environment, say `figure-closed`,
under Settings → Environments, add required reviewers, store
`FIGURE_CLOSED_DEPLOY_KEY` there (and delete the repository secret), and set
the repository variable `FIGURE_CLOSED_ENVIRONMENT` (Settings → Secrets and
variables → Actions → Variables) to `figure-closed`. Each job that uses
`.github/actions/figure-closed` (`frontend-contracts`, `frontend-build`,
`frontend-browser` and `business-smoke` in `ci.yml`, `frontend-assets` in
`docker-publish.yml` and `release.yml`) takes its `environment:` from that
variable, so each run of them then waits for a reviewer to approve it before
the key is handed to it. With the variable unset they have no environment and
read the repository secret. Three things to know when switching it on:

- Create the key **only** in the environment and delete the repository secret:
  a repository-level copy is handed to every run without a reviewer, which
  defeats the environment.
- If the environment restricts its deployment branches, runs for pull requests
  from this repository (they run on `refs/pull/<n>/merge`) are refused it, and
  the six jobs fail; allow those refs or do not restrict branches.
- Pull requests that bots open from this repository (Dependabot security
  updates, say) get no Actions secrets, so the six jobs fail on them; such a
  pull request is checked by re-running it from a branch a person pushes.

Pull requests from forks never use the environment (the workflows pass an
empty one for them): they would only wait for a reviewer to get no secret. When the
submodule or the bundle moves the player version, re-lock
`frontend/pnpm-lock.yaml` in the same change that moves `figure/`, or
`pnpm install --frozen-lockfile` fails. `pnpm test:unit` and `pnpm typecheck`
in `frontend/` also run figure's tests and its own type check, not the
player's (those belong to the player's repository). The figure keeps no page-wide state: the site
owns the one live figure's channel and motion coordinator
(`frontend/src/features/merope/figureChannel.ts`,
`frontend/src/features/merope/motion/productionCoordinator.ts`), dispatches
replies, speech and her state on that channel, passes it the API origin when
importing, and turns the figure's error codes into its own words.
`git submodule update --init` above checks out both.

From any directory under the workspace, Cargo still finds the root. Preferred
commands from the repo root:

```bash
cargo build -p myriad-backend
MYRIAD_PROCESS_ROLE=all cargo run -p myriad-backend
cargo test -p myriad-backend
cargo check -p myriad-backend --all-targets
```

`cd backend && MYRIAD_PROCESS_ROLE=all cargo run` continues to work (package in cwd is selected).

### Development Build

```powershell
# From repo root (preferred)
cargo fetch
cargo build -p myriad-backend
MYRIAD_PROCESS_ROLE=all cargo run -p myriad-backend

# Or from backend/ (same workspace)
cd backend
MYRIAD_PROCESS_ROLE=all cargo run

# Binary path is always the workspace target/
#   Unix:    ./target/debug/myriad-backend
#   Windows: .\target\debug\myriad-backend.exe
```

### Release Build

```powershell
# From repo root
cargo build -p myriad-backend --release

# Binary: target/release/myriad-backend[.exe]
```

### Build Options

**Debug Build:**
- Fast compilation
- Includes debug symbols
- No optimizations
- Larger binary size
- Good for development

**Release Build:**
- Slower compilation
- Optimized for speed
- Smaller binary (with strip)
- Link-time optimization (LTO)
- Best for production

### Common Build Issues

**Issue: OpenSSL not found**
```powershell
# Windows: Install OpenSSL via vcpkg or use rustls feature
cargo build --no-default-features --features rustls
```

**Issue: Out of memory during compilation**
```powershell
# Reduce parallel compilation
cargo build -j 2
```

**Issue: Linker errors**
```powershell
# Ensure Visual Studio C++ Build Tools are installed
# Or install via: https://visualstudio.microsoft.com/downloads/
```

## Frontend Build

### Development Build

```powershell
cd frontend

# Install dependencies
pnpm install

# Start development server (with hot reload)
pnpm run dev

# The server will be available at http://localhost:1102
```

### Production Build

```powershell
cd frontend

# Build static site
pnpm run build

# Preview the build
pnpm run preview

# Output will be in: frontend/dist/
```

### Frontend performance checks

Run from `frontend/` after building:

```bash
pnpm test:home-budget
pnpm test:production-budget
```

`test:home-budget` walks the built document's static JS/CSS imports, including
Home, and compares their gzip sizes with `scripts/home-budget.baseline.json`.
It also rejects eager Agora or Config loading. This is a build graph budget;
it does not count every module loaded by startup effects.

`test:production-budget` runs the built SPA in Chromium with fixture API replies.
Its `production-performance.json` attachment records JS gzip bytes actually
requested during startup and route cycling, heap use after garbage collection,
and browser timing samples. The empty-home case also waits for background TAPP
startup and route warming, then rejects unnecessary sandbox or Agent API loads.
These local fixture results do not establish production field Web Vitals.

Use `MYRIAD_BROWSER_CHANNEL=chrome` to run against installed Chrome when needed.
Run production checks serially and keep `dist/` unchanged until they finish;
they share a server port and output directory.

### Build Configuration

Edit `vite.config.mjs` to customize:

```javascript
export default defineConfig({
  appType: 'spa',
  server: { port: 1102, host: true },
  build: {
    outDir: 'dist',
    assetsDir: 'assets',
  },
  // ... more options
});
```

### Common Build Issues

**Issue: Node Sass errors**
```powershell
# Clear node_modules and reinstall
rm -r node_modules
pnpm install
```

**Issue: TypeScript errors**
```powershell
# Check types without building
pnpm run typecheck
```

**Issue: Memory issues during build**
```powershell
# Increase Node.js memory limit
$env:NODE_OPTIONS="--max-old-space-size=4096"
pnpm run build
```

## Full Stack Build

Build the frontend and backend separately:

```bash
(cd frontend && pnpm install --frozen-lockfile && pnpm run build)
(cd backend && cargo build --release)
```

This creates:

1. `frontend/dist/` for the frontend static build.
2. `target/release/myriad-backend` for the backend binary (workspace root `target/`).

The default production deployment does not run these artifacts directly. It uses
versioned Docker images through `docker-compose.yml` and `scripts/extra/deploy.sh`.

## Database Setup

Schema is owned by SeaORM migrations under `backend/migrations/` (no standalone `database/schema.sql`).

```bash
# Dev DB via Compose
docker compose -f docker-compose.dev.yml up -d postgres

# Migrations run on backend startup. Manual:
cargo run -p migration
# or: cd backend && sea-orm-cli migrate up
```

## Docker Build

### Build Images

Local verification of a Dockerfile. The frontend image is built from whatever
is in `figure/`, and refuses the public figure unless told otherwise: put the
closed figure in first, or pass `--build-arg FIGURE=public` to build the public
one on purpose (its rig tools are stand-ins and it plays the default
direction). `scripts/build-and-pack.ps1` builds the same Dockerfile and needs
the same.

```bash
FIGURE_CLOSED_DIR=~/GitHub/merope-figure-kit scripts/figure-closed.sh   # the closed figure in figure/
docker build -f docker/Dockerfile.backend -t myriad-backend .
docker build -f docker/Dockerfile.frontend -t myriad-frontend .
# or the public figure, on purpose: docker build -f docker/Dockerfile.frontend --build-arg FIGURE=public -t myriad-frontend .
docker build -f proxy/Dockerfile -t myriad-proxy ./proxy
docker build -f updater/Dockerfile -t myriad-updater ./updater
```

Production releases should normally be built by GitHub Actions `release.yml`
after pushing a `v*` tag. That workflow builds backend/frontend/proxy/updater
images, generates `release.json`, signs it, and publishes a GitHub Release.

Dev images (`docker-publish.yml`, commit title contains `-p`) and releases use
**native multi-arch** builders — `ubuntu-latest` for `linux/amd64` and
`ubuntu-24.04-arm` for `linux/arm64` — then merge digests into a manifest list.
QEMU is not used. Frontend static assets are built once on amd64 and reused by
both runtime images. Rust image builds pass `CARGO_PROFILE=ci-release` (thin
LTO); local `cargo build --release` / default Docker builds keep full LTO.

`proxy` / `updater` ship on an **independent cadence**: only built when their
trees changed, or when forced via commit title `-full` / dispatch `force_infra`.
Unchanged infra is omitted from a release (not retagged to the app version).

Dev packaging commit-title flags: `-p` (package) · `-full` (package + force infra).

### Multi-stage Build Details

**Backend Dockerfile:**
- Stage 1: Build Rust binary (BuildKit cargo registry/git/target cache mounts)
- Stage 2: Minimal runtime image with Debian slim

**Frontend Dockerfile:**
- Stage 1: Build static site with Node.js (`builder` / `assets` / `export`)
- Stage 2: Serve with lightweight Node.js (`runtime`; CI may inject prebuilt `assets`)

### Docker Build Options

```bash
# Build without cache
docker build --no-cache -f docker/Dockerfile.backend -t myriad-backend .

# Push a locally tagged image
docker push your-registry/myriad-backend:tag
```

## CI/CD Considerations

| Workflow | Trigger | What it builds |
|----------|---------|----------------|
| `ci.yml` | PR / push | Tests & lint (amd64 only, no images) |
| `docker-publish.yml` | push with `-p` in title, or `workflow_dispatch` | Dev multi-arch images |
| `release.yml` | `v*` tag | Release multi-arch images + `release.json` |

Image packaging matrix: **component × platform**, each on a native runner, then
`docker buildx imagetools create` publishes the shared tags / version tag.

```bash
# Faster image profile (used by CI Docker builds)
docker build -f docker/Dockerfile.backend \
  --build-arg CARGO_PROFILE=ci-release \
  -t myriad-backend .

# Default full-LTO release profile
docker build -f docker/Dockerfile.backend -t myriad-backend .
```

## Troubleshooting

```bash
cargo clean
(cd frontend && rm -rf node_modules dist node_modules/.vite)
```

部署见 [DOCKER_DEPLOYMENT.md](../deployment/DOCKER_DEPLOYMENT.md)。

### SPA document and fonts

`frontend/index.html` is the sole human document. `scripts/vite/documentPlugin.ts`
injects locale, brand, theme, release metadata and critical CSS before React
mounts from `src/main.tsx`. `PUBLIC_API_URL`, `PUBLIC_MYRIAD_VERSION` and
`PUBLIC_MYRIAD_COMMIT_SHA` retain their deployment meanings.

`src/siteFonts.mjs` owns the 11 self-hosted families, their hashed woff2 paths,
weights and CSS variables. Assets and licenses live in `public/fonts/site/`.
Builds require no font service; Docker runs the asset build without networking.
Only Inter and Qwitcher Grypen 700 are preloaded.

Use `pnpm dev` for the SPA plus backend dev proxy. `pnpm preview` previews
assets and branding only; `pnpm start` runs the production SPA server. Production
API and crawler routing remains the outer proxy's responsibility.
