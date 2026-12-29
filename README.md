<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./public/logo.svg">
    <source media="(prefers-color-scheme: light)" srcset="./public/logo-light.svg">
    <img src="./public/logo-light.svg" alt="free-llm-radar logo" width="36" height="36" align="absmiddle">
  </picture>
  &nbsp;free-llm-radar
</h1>

![free-llm-radar](./public/badge.svg)
![Kilo free models](./public/badge-kilo.svg)
![OpenRouter free models](./public/badge-openrouter.svg)

Rust-powered tracker, live probe runner, and catalog drift monitor for free LLM endpoints across **Kilo Gateway** and **OpenRouter**, packaged with production multi-stage Docker and Docker Compose support.

Built to keep downstream apps from drifting out of sync as free models rotate, get retired, fail capability checks, or flip paid while keeping `:free` / `-free` suffixes.

- **Status page (GitHub Pages):** `https://sunil-gumatimath.github.io/free-llm-radar/`
- **Aggregated feed:** `public/v1/all.json` (plus `public/v1/kilo.json`, `public/v1/openrouter.json`, and `public/v1/profiles/*.json`)
- **Changelog:** `public/feed.xml` (RSS 2.0)

## Features

- **Multi-provider discovery:** Common `ProviderAdapter` trait with **Kilo** (`isFree` authoritative, strict pricing fallback, `Bearer` → `x-api-key` 401 fallback) and **OpenRouter** (strict zero token pricing + zero extra fee check; filters out `google/lyria-*` per-request fees).
- **Edge-case classification:** Tags `kind` (`chat`, `router`, `moderation`, `audio`, `image`, `embedding`, `video`, `unknown`), `privacyTier` (`standard`, `router`, `stealth`, `logged-upstream`), `toolOnly` hints, and raw `mayTrainOnYourPrompts` disclosures, with manual overrides in `data/overrides.json`.
- **Persistent `revoked` tombstones:** Tracks `flipped_paid` and `removed_from_catalog` models — including proactive `:free` / `-free` suffix-trap detection — instead of silently deleting them. `flipped_paid` tombstones never expire; `removed_from_catalog` tombstones age out after `RADAR_TOMBSTONE_RETENTION_DAYS` (default `180`, `0` disables).
- **Double-gated live probes:** Refuses to probe unless live catalog confirms `$0` and the model is not tombstoned (no paid-probe override flag exists). Router models are never probed, each provider run is capped at 150 live HTTP requests (including auth retries), and a `401`/`402`/account-`429`/redirect aborts the rest of that provider's sweep without overwriting complete prior snapshots or penalizing 7-day health. All inference probes send `reasoning: { enabled: false }` where supported. Covers `chat`, `tools` (+ round-trip), `reasoning` (`enabled: false` + effort vocabulary), finance JSON extraction & arithmetic, and 16×16 PNG `vision`.
- **Health & flap-resistant profiles:** Tracks rolling 7-day uptime, nearest-rank p50/p95 latency, and 429 hits. Ranks `coding-agent`, `finance-json`, and `fast-chat` profiles, tolerating 1 transient failure before demoting on 2 consecutive failures (immediate drop on revoked, policy violation, or `404`).
- **Schema validation & static dashboard:** Built-in schema + cross-file validator (`src/validate.rs`), self-contained dark-mode status page (`public/index.html`) with filters and diff timeline, RSS 2.0 changelog, SVG/Shields.io endpoint badges, and a built-in static HTTP server (`serve`, default port `8080`).

## Safety & Reliability Guardrails

- **Double-locked cost gate** (`src/cost_gate.rs`): checks authoritative free flags, requires zero prompt/completion pricing whenever pricing is present (`isFree` does not override it), rejects any non-zero or unparseable extra/unknown pricing field (including `"-1"` dynamic sentinels and cache fees), and blocks `revoked` and reserved IDs before any probe request.
- **Fail-loud catalog guard** (`src/diff.rs`): aborts without overwriting `data/state.json` if an upstream `/models` call fails, returns empty, shrinks below `50%` of the previous catalog count, or collapses free models below floors.
- **Concurrent write protection** (`src/state.rs`): acquires an exclusive OS advisory file lock (`data/.radar.lock`) around mutating commands (`discover`, `probe`, `run`, `build`) and uses staged atomic commits with rollback so overlapping cron/manual runs cannot corrupt `data/state.json` or `public/`.
- **Bounded probing:** hard timeout (`20s`), low `max_tokens` (`64–256`), concurrency cap (`1–4`), short-circuit on `401`/`402`/`404`/`429`, HTTP redirect blocking, byte-capped responses, and `--skip-fresh-hours` on scheduled runs.
- **Secret hygiene:** redacts configured API keys, `Bearer` tokens, `x-api-key` headers, and `sk-*` patterns before logging or persisting error snippets.
- **Discovery-only fallback:** when `KILO_API_KEY` or `OPENROUTER_API_KEY` is unset, `probe` and `run` skip probing cleanly and still publish catalogs, feeds, badges, and the status page.

## Rust Installation & Local Development

Requires Rust **1.89+** (`rustup` recommended):

```bash
# Install Rust via https://rustup.rs
rustup update stable
rustup component add rustfmt clippy

# Clone and build
git clone https://github.com/sunil-gumatimath/free-llm-radar.git
cd free-llm-radar
cargo build --release
```

The release executable is built at `target/release/free-llm-radar` (or `target\release\free-llm-radar.exe` on Windows).

## CLI Usage

```bash
cargo run -- --help      # Show full CLI usage and flags
cargo run -- discover    # Fetch Kilo & OpenRouter catalogs, update state, public/ & README
cargo run -- probe       # Re-check live catalogs + run double-gated probes (needs API keys)
cargo run -- run         # Discovery + bounded probes (skips healthy models probed within 20h)
cargo run -- diff        # Print latest changelog, profiles & consumer drift (offline)
cargo run -- build       # Re-render public/ artifacts & README table from state (offline)
cargo run -- validate    # Validate published JSON schemas under public/v1/
cargo run -- serve       # Serve the generated dashboard from public/ on http://0.0.0.0:8080
```

Using the compiled release binary directly:

```bash
./target/release/free-llm-radar discover
./target/release/free-llm-radar validate
./target/release/free-llm-radar serve --port 8080
```

### Environment Variables & Flags

Copy `.env.example` to `.env` for local configuration (`.env` is gitignored and excluded from Docker images):

- `RADAR_PROVIDERS` — comma-separated list (default `kilo,openrouter`; CLI `--providers=...`).
- `KILO_BASE_URL` — defaults to `https://api.kilo.ai/api/gateway` (CLI `--base-url=...`).
- `KILO_API_KEY` — optional for `/models` discovery; required for live Kilo probes (`x-api-key` first on `/chat/completions`, falling back once to `Authorization: Bearer` on `401`).
- `OPENROUTER_BASE_URL` — defaults to `https://openrouter.ai/api/v1`.
- `OPENROUTER_API_KEY` — optional for `/models` discovery; required for live OpenRouter probes (`Authorization: Bearer`).
- `RADAR_FETCH_TIMEOUT_MS` — catalog fetch timeout in ms (default `20000`).
- `RADAR_PROBE_TIMEOUT_MS` — per-probe timeout in ms (default `20000`).
- `RADAR_PROBE_CONCURRENCY` — concurrent models probed (default `2`, clamped `1–4`; CLI `--concurrency=...`).
- `RADAR_PROBE_MAX_REQUESTS` — hard cap on live HTTP inference requests per provider sweep, counting retries (default `150`; CLI `--max-requests=...`).
- `RADAR_PROBE_MAX_DURATION_MS` — wall-clock deadline per provider sweep (default `300000`).
- `RADAR_PROBE_FRESH_HOURS` — skip healthy unchanged models probed within this window (`0` for `probe`, `20` for `run`; CLI `--skip-fresh-hours=...`).
- `RADAR_MAX_PROVIDER_AGE_HOURS` — max age of a provider snapshot before artifacts warn (default `48`; CLI `--max-provider-age-hours=...`).
- `RADAR_HISTORY_RETENTION_DAYS` — daily snapshot retention (default `30`).
- `RADAR_TOMBSTONE_RETENTION_DAYS` — days before `removed_from_catalog` tombstones expire (default `180`; CLI `--tombstone-retention-days=...`).
- `RADAR_MAX_EVENTS` — rolling changelog cap in `state.json` (default `200`).
- `RADAR_MIN_CATALOG_RATIO` — fail-loud guard threshold against truncated catalogs (default `0.5`; CLI `--min-catalog-ratio=...`).
- `RADAR_MIN_FREE_RATIO` / `RADAR_MIN_FREE_COUNT` / `RADAR_MIN_CUMULATIVE_FREE_RATIO` — additional fail-loud free-count floors (CLI `--min-free-ratio=...`, `--min-free-count=...`, `--min-cumulative-free-ratio=...`).
- `RADAR_ALLOW_STEALTH_CODING` — opt `stealth/*` models into `coding-agent` profile (default `false`; CLI `--allow-stealth`).
- `RADAR_ALLOW_TRAIN_CODING` — opt `mayTrainOnYourPrompts: true` models into `coding-agent` profile (default `false`; CLI `--allow-train-on-prompts`).
- `RADAR_DATA_DIR` / `RADAR_PUBLIC_DIR` / `RADAR_README_PATH` / `RADAR_FEED_SITE_URL` — path & site URL overrides (CLI `--data-dir=...`, `--public-dir=...`, `--readme-path=...`, `--feed-url=...`).
- `RADAR_SERVE_HOST` / `RADAR_SERVE_PORT` — dashboard server bind address and port (default `0.0.0.0:8080`; CLI `--host=...`, `--port=...`).
- `RADAR_DRY_RUN` / `--dry-run` — run discovery/probing/build without executing probes or writing files.
- `--models=id1,id2` — limit probing to specific free model IDs (still strictly cost-gated).
- `--as-of=ISO` — deterministic reference ISO-8601 timestamp (used by CI rebuild checks).

## Docker

The multi-stage `Dockerfile` compiles the release binary in `rust:1-bookworm` and copies it into a minimal `debian:bookworm-slim` runtime image with `ca-certificates` running as non-root user `radar` (`uid 10001`). Credentials are never baked into image layers.

### Docker Build & Direct CLI

```bash
docker build -t free-llm-radar .
docker run --rm free-llm-radar --help
```

### Docker Compose

`compose.yaml` provides two services sharing the same image and persistent host storage:
- `dashboard` — runs `free-llm-radar serve` on port `8080` (`http://localhost:8080`), serving `./public` read-only with a `/healthz` healthcheck.
- `radar` — one-shot CLI runner (under `profiles: ["cli"]`) mounting `./data`, `./public`, and `./README.md` with env vars loaded from `.env` or your shell.

```bash
# Build image and start the persistent dashboard on port 8080
docker compose up --build -d

# Run one-shot radar commands (state and dashboard files persist across restarts)
docker compose run --rm radar discover
docker compose run --rm radar probe
docker compose run --rm radar diff
docker compose run --rm radar build
docker compose run --rm radar validate
docker compose run --rm radar run

# Stop and remove containers (data/ and public/ remain persisted on disk)
docker compose down
```

### Windows PowerShell Examples

```powershell
# Prepare local environment file (optional, for live probes)
Copy-Item .env.example .env

# Build and start dashboard
docker build -t free-llm-radar .
docker run --rm free-llm-radar --help
docker compose up --build -d

# Run commands via Docker Compose
docker compose run --rm radar discover
docker compose run --rm radar diff
docker compose run --rm radar build
docker compose run --rm radar validate
docker compose run --rm radar run

# Pass API keys for a single run without editing .env
$env:KILO_API_KEY = "your-kilo-key"
$env:OPENROUTER_API_KEY = "your-openrouter-key"
docker compose run --rm radar probe
Remove-Item Env:KILO_API_KEY, Env:OPENROUTER_API_KEY

# Verify dashboard is responding
Invoke-WebRequest http://localhost:8080/healthz | Select-Object StatusCode, Content
Invoke-WebRequest http://localhost:8080/v1/all.json | Select-Object StatusCode

# Tear down containers
docker compose down
```

### Persistent Storage

`compose.yaml` bind-mounts three paths so all state and generated artifacts survive container restarts and rebuilds:
- `./data:/app/data` — `state.json`, `overrides.json`, `tracked-consumers.json`, `history/`, and `.radar.lock`.
- `./public:/app/public` — generated `index.html`, `v1/*.json`, `v1/profiles/*.json`, `feed.xml`, `badge*.svg`, `badge.json`, and static assets (`fonts/`, `logo*.svg`, `favicon.svg`).
- `./README.md:/app/README.md` — live catalog snapshot table updated between the `<!-- RADAR:TABLE:START -->
### Active Free Models (Kilo)

Last discovered: **2026-12-22T00:14:32.390Z** | Catalog total: **478** | Free active: **15** | Revoked tombstones: **5**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | logged-upstream | 262K | 236K | — | — | — | — | — | — | — | may train on prompts |
| `kilo-auto/free` | router | logged-upstream | 256K | 33K | — | — | — | — | — | — | — | may train on prompts; Auto-rotates free models; upstream warns prompts may be logged and used for training. |
| `liquid/lfm-3-1.7b:free` | chat | logged-upstream | 262K | 8K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | logged-upstream | 256K | 66K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | chat | logged-upstream | 1M | 66K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3.5-lightning:free` | chat | logged-upstream | 1M | 66K | — | — | — | — | — | — | — | may train on prompts; Observed inaccurate finance arithmetic in benchmarks despite valid chat responses. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | logged-upstream | 1M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `openrouter/free` | router | logged-upstream | 200K | — | — | — | — | — | — | — | — | may train on prompts; Routes to an unpredictable free OpenRouter model per request. |
| `prime-intellect/intellect-4:free` | chat | logged-upstream | 1.0M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `recursive/flint-v1.1:free` | chat | logged-upstream | 262K | 236K | — | — | — | — | — | — | — | may train on prompts; Known in benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `reflection/beam-contributor` | chat | logged-upstream | 1.0M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `scaledown/toolcall-fast:free` | chat | logged-upstream | 100K | 90K | — | — | — | — | — | — | — | tool-only; may train on prompts; Low-latency Constrained Decoding Model (CDM) capped at 100K input tokens — tool calls only. |
| `scaledown/toolcall:free` | chat | logged-upstream | 1M | 900K | — | — | — | — | — | — | — | tool-only; may train on prompts; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `stealth/glyph-cluster` | chat | stealth | 256K | 256K | — | — | — | — | — | — | — | may train on prompts; Anonymous early-access reasoning model; prompts and outputs are retained by the provider. |
| `upstage/solar-mini-4-5-free` | chat | logged-upstream | 524K | 131K | — | — | — | — | — | — | — | may train on prompts |

#### Revoked Tombstones (Kilo)

| Model ID | Reason | Detected | Free Suffix Trap | Note |
| --- | --- | --- | :---: | --- |
| `baidu/ernie-5.5-flash-preview:free` | flipped_paid | 2026-12-15 | yes | Left the free tier (paid counterpart: baidu/ernie-5.5-flash-preview). |
| `inclusionai/ling-3.0-flash-fin:free` | removed_from_catalog | 2026-12-15 | yes | Retired from the free catalog. |
| `inclusionai/ling-3.0-flash:free` | removed_from_catalog | 2026-12-15 | yes | Retired previous default model. |
| `inclusionai/ling-3.1-flash` | flipped_paid | 2026-12-15 | no | Left the free catalog (now paid). |
| `thinkingmachines/inkling-2-small:free` | flipped_paid | 2026-11-22 | yes | Billing per token (isFree=false) while keeping :free suffix. |

### Active Free Models (OpenRouter)

Last discovered: **2026-12-22T00:14:32.456Z** | Catalog total: **488** | Free active: **15** | Revoked tombstones: **0**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | router | 262K | 236K | — | — | — | — | — | — | — | — |
| `~z-ai/glm-latest:free` | router | router | 1.0M | 944K | — | — | — | — | — | — | — | — |
| `google/gemma-4-26b-a4b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `google/gemma-4-31b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `liquid/lfm-3-1.7b:free` | chat | standard | 262K | 8K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | standard | 256K | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3.5-lightning:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | Observed inaccurate finance arithmetic in benchmarks despite valid chat responses. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | standard | 1M | 131K | — | — | — | — | — | — | — | — |
| `openrouter/free` | router | router | 200K | — | — | — | — | — | — | — | — | Routes to an unpredictable free OpenRouter model per request. |
| `prime-intellect/intellect-4:free` | chat | standard | 1.0M | 131K | — | — | — | — | — | — | — | — |
| `recursive/flint-v1.1:free` | chat | standard | 262K | 236K | — | — | — | — | — | — | — | Known in benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `scaledown/toolcall-fast:free` | chat | standard | 100K | 90K | — | — | — | — | — | — | — | tool-only; Low-latency Constrained Decoding Model (CDM) capped at 100K input tokens — tool calls only. |
| `scaledown/toolcall:free` | chat | standard | 1M | 900K | — | — | — | — | — | — | — | tool-only; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `z-ai/glm-5.3:free` | chat | standard | 1.0M | 944K | — | — | — | — | — | — | — | Known to require reasoning enabled (400s on reasoning: { enabled: false }). |
<!-- RADAR:TABLE:END -->` markers.

### Dashboard Access

Once `docker compose up --build -d` (or `cargo run -- serve`) is running:
- **Dashboard UI:** `http://localhost:8080/`
- **Health endpoint:** `http://localhost:8080/healthz`
- **Aggregated JSON feed:** `http://localhost:8080/v1/all.json`
- **Provider feeds:** `http://localhost:8080/v1/kilo.json`, `http://localhost:8080/v1/openrouter.json`
- **RSS feed:** `http://localhost:8080/feed.xml`
- **SVG badge:** `http://localhost:8080/badge.svg`

Override the host port via `RADAR_HOST_PORT` in `.env` (default `8080`).

### Scheduled Execution

- **Linux/macOS cron** (every 6 hours):
  ```cron
  0 */6 * * * cd /path/to/free-llm-radar && docker compose run --rm radar run >> /var/log/free-llm-radar.log 2>&1
  ```
- **Windows Task Scheduler** (PowerShell action):
  ```powershell
  powershell.exe -NoProfile -Command "Set-Location 'C:\path\to\free-llm-radar'; docker compose run --rm radar run"
  ```
- **GitHub Actions:** `.github/workflows/radar.yml` runs every 6 hours, commits updated `data/`, `public/`, and `README.md`, and deploys `public/` to GitHub Pages.

Because `free-llm-radar` holds an exclusive advisory lock (`data/.radar.lock`) during mutating commands, overlapping scheduled and manual executions serialize safely without corrupting `data/state.json`.

## Testing

All tests run completely offline using deterministic fixtures and mocked HTTP transports (no API keys or paid calls required):

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## Consumer Integration

- **Coding-agent consumers:** consume `https://sunil-gumatimath.github.io/free-llm-radar/v1/kilo.json` (falling back to live `/models` if unreachable) and validate active IDs against `revoked` tombstones and capability fields.
- **Strict JSON / finance consumers:** consume `v1/profiles/finance-json.json` alongside `v1/kilo.json` to flag revoked, missing, non-standard-privacy, or failing models.

## GitHub Actions & Pages Setup

1. In GitHub repo settings: enable **Settings → Pages → Source: GitHub Actions**.
2. Optionally add `KILO_API_KEY` and/or `OPENROUTER_API_KEY` under **Settings → Secrets and variables → Actions** to enable live capability probes (without them, `.github/workflows/radar.yml` runs discovery-only every 6 hours and still deploys `public/`).
3. Trigger **Actions → Radar → Run workflow** once (`skip_fresh_hours=0` to force an immediate probe sweep).

## Output Artifacts & Data Layout

- `public/index.html` — self-contained dark-mode filterable status page + diff timeline + tombstones.
- `public/v1/all.json` — aggregated multi-provider feed (`schemaVersion: 1`).
- `public/v1/kilo.json` & `public/v1/openrouter.json` — per-provider feeds (`schemaVersion: 1`).
- `public/v1/profiles/{coding-agent,finance-json,fast-chat}.json` — filtered, ranked Kilo profile feeds.
- `public/badge.svg`, `public/badge-kilo.svg`, `public/badge-openrouter.svg`, `public/badge.json` — reusable SVG and Shields.io endpoint badges.
- `public/feed.xml` — RSS 2.0 changelog of added, reinstated, flipped-paid, removed, capability, and privacy events.
- `data/state.json` — persistent discovery state (`firstSeenAt`, `lastSeenAt`, `revoked`, probe/health history, rolling event log).
- `data/overrides.json` — manual `kind`, `privacyTier`, `toolOnly`, notes, and `seedRevoked` entries.
- `data/tracked-consumers.json` — dated snapshots of consumer allowlists for offline/CI drift reporting.
- `data/history/<provider>-YYYY-MM-DD.json` — per-provider daily catalog snapshots (default 30-day retention).

## Repository Layout

```text
free-llm-radar/
├── Cargo.toml
├── Cargo.lock
├── Dockerfile                  # Multi-stage Rust builder + minimal non-root runtime
├── .dockerignore
├── compose.yaml                # Persistent dashboard (:8080) + one-shot CLI runner
├── .env.example
├── src/
│   ├── main.rs                 # CLI entrypoint & secret-redacted error exit codes
│   ├── lib.rs                  # Library module root
│   ├── runner.rs               # Command orchestrator (discover|probe|diff|build|validate|run|serve)
│   ├── serve.rs                # Built-in static dashboard HTTP server (:8080 + /healthz)
│   ├── adapters/               # ProviderAdapter trait, shared helpers, Kilo & OpenRouter
│   ├── probes/                 # client, chat, tools, reasoning, json_math, vision, runner
│   ├── render/                 # json, rss, readme, badge, site
│   ├── classify.rs             # kind, privacyTier, toolOnly & tags
│   ├── config.rs               # Clap CLI + fail-closed env/CLI parser & secret redaction
│   ├── cost_gate.rs            # Double-locked $0 probe guard (CostGateError)
│   ├── diff.rs                 # Catalog guard, reconcile, reclassify & consumer drift
│   ├── health.rs               # Rolling 7d uptime, nearest-rank p50/p95 & 429 rate
│   ├── http.rs                 # Byte-capped response reader, redirect & Retry-After helpers
│   ├── profiles.rs             # Flap-resistant coding-agent / finance-json / fast-chat
│   ├── state.rs                # Deep validation, file lock, atomic publish + rollback, history
│   ├── types.rs                # Shared domain & published JSON schema types
│   └── validate.rs             # Schema & cross-file validator for public/v1/
├── data/                       # state.json, overrides.json, tracked-consumers.json, history/
├── public/                     # Published output (v1/, index.html, feed.xml, badges, assets)
├── tests/                      # Offline fixture-driven unit & CLI integration tests
└── .github/workflows/          # ci.yml (Rust + Docker checks) & radar.yml (cron + Pages)
```

## Live Catalog Snapshot

<!-- RADAR:TABLE:START -->
### Active Free Models (Kilo)

Last discovered: **2026-12-29T14:46:07.021Z** | Catalog total: **482** | Free active: **14** | Revoked tombstones: **7**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | logged-upstream | 262K | 236K | — | — | — | — | — | — | — | may train on prompts |
| `kilo-auto/free` | router | logged-upstream | 256K | 33K | — | — | — | — | — | — | — | may train on prompts; Auto-rotates free models; upstream warns prompts may be logged and used for training. |
| `liquid/lfm-3-1.7b:free` | chat | logged-upstream | 262K | 8K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | logged-upstream | 256K | 66K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3.5-lightning:free` | chat | logged-upstream | 1M | 65K | — | — | — | — | — | — | — | may train on prompts; Observed inaccurate finance arithmetic in benchmarks despite valid chat responses. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | logged-upstream | 1M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `openrouter/free` | router | logged-upstream | 200K | — | — | — | — | — | — | — | — | may train on prompts; Routes to an unpredictable free OpenRouter model per request. |
| `particle-ai/particle-1:free` | chat | logged-upstream | 1.0M | 944K | — | — | — | — | — | — | — | may train on prompts |
| `prime-intellect/intellect-4:free` | chat | logged-upstream | 1.0M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `recursive/flint-v1.1:free` | chat | logged-upstream | 262K | 236K | — | — | — | — | — | — | — | may train on prompts; Known in benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `reflection/beam-contributor` | chat | logged-upstream | 1.0M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `scaledown/toolcall:free` | chat | logged-upstream | 1M | 900K | — | — | — | — | — | — | — | tool-only; may train on prompts; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `stealth/glyph-cluster` | chat | stealth | 256K | 256K | — | — | — | — | — | — | — | may train on prompts; Anonymous early-access reasoning model; prompts and outputs are retained by the provider. |
| `upstage/solar-mini-4-5-free` | chat | logged-upstream | 524K | 131K | — | — | — | — | — | — | — | may train on prompts |

#### Revoked Tombstones (Kilo)

| Model ID | Reason | Detected | Free Suffix Trap | Note |
| --- | --- | --- | :---: | --- |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | removed_from_catalog | 2026-12-28 | yes | Removed from free catalog; paid counterpart nvidia/nemotron-3-ultra-550b-a55b is present. |
| `scaledown/toolcall-fast:free` | removed_from_catalog | 2026-12-22 | yes | Removed from free catalog; paid counterpart scaledown/toolcall-fast is present. |
| `baidu/ernie-5.5-flash-preview:free` | flipped_paid | 2026-12-15 | yes | Left the free tier (paid counterpart: baidu/ernie-5.5-flash-preview). |
| `inclusionai/ling-3.0-flash-fin:free` | removed_from_catalog | 2026-12-15 | yes | Retired from the free catalog. |
| `inclusionai/ling-3.0-flash:free` | removed_from_catalog | 2026-12-15 | yes | Retired previous default model. |
| `inclusionai/ling-3.1-flash` | flipped_paid | 2026-12-15 | no | Left the free catalog (now paid). |
| `thinkingmachines/inkling-2-small:free` | flipped_paid | 2026-11-22 | yes | Billing per token (isFree=false) while keeping :free suffix. |

### Active Free Models (OpenRouter)

Last discovered: **2026-12-29T14:46:07.080Z** | Catalog total: **491** | Free active: **15** | Revoked tombstones: **1**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | router | 262K | 236K | — | — | — | — | — | — | — | — |
| `~z-ai/glm-latest:free` | router | router | 1.0M | 944K | — | — | — | — | — | — | — | — |
| `google/gemma-4-26b-a4b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `google/gemma-4-31b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `liquid/lfm-3-1.7b:free` | chat | standard | 262K | 8K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | standard | 256K | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3.5-lightning:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | Observed inaccurate finance arithmetic in benchmarks despite valid chat responses. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | standard | 1M | 131K | — | — | — | — | — | — | — | — |
| `openrouter/free` | router | router | 200K | — | — | — | — | — | — | — | — | Routes to an unpredictable free OpenRouter model per request. |
| `particle-ai/particle-1:free` | chat | standard | 1.0M | 944K | — | — | — | — | — | — | — | — |
| `prime-intellect/intellect-4:free` | chat | standard | 1.0M | 131K | — | — | — | — | — | — | — | — |
| `recursive/flint-v1.1:free` | chat | standard | 262K | 236K | — | — | — | — | — | — | — | Known in benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `scaledown/toolcall:free` | chat | standard | 1M | 900K | — | — | — | — | — | — | — | tool-only; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `z-ai/glm-5.3:free` | chat | standard | 1.0M | 944K | — | — | — | — | — | — | — | Known to require reasoning enabled (400s on reasoning: { enabled: false }). |

#### Revoked Tombstones (OpenRouter)

| Model ID | Reason | Detected | Free Suffix Trap | Note |
| --- | --- | --- | :---: | --- |
| `scaledown/toolcall-fast:free` | removed_from_catalog | 2026-12-22 | yes | Removed from free catalog; paid counterpart scaledown/toolcall-fast is present. |
<!-- RADAR:TABLE:END -->
