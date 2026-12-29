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

Zero-runtime-dependency tracker, live probe runner, and catalog drift monitor for free LLM endpoints across **Kilo Gateway** and **OpenRouter**.

Built to keep downstream apps from drifting out of sync as free models rotate, get retired, fail capability checks, or flip paid while keeping `:free` / `-free` suffixes.

- **Status page (GitHub Pages):** `https://sunil-gumatimath.github.io/free-llm-radar/`
- **Aggregated feed:** `public/v1/all.json` (plus `public/v1/kilo.json`, `public/v1/openrouter.json`, and `public/v1/profiles/*.json`)
- **Changelog:** `public/feed.xml` (RSS 2.0)

## Features

- **Multi-provider discovery:** Common `ProviderAdapter` interface with **Kilo** (`isFree` authoritative, strict pricing fallback) and **OpenRouter** (strict zero token pricing + zero extra fee check; filters out `google/lyria-*` per-request fees).
- **Edge-case classification:** Tags `kind` (`chat`, `router`, `moderation`, `audio`, `image`), `privacyTier` (`standard`, `router`, `stealth`, `logged-upstream`), `toolOnly` hints, and raw `mayTrainOnYourPrompts` disclosures, with manual overrides in `data/overrides.json`.
- **Persistent `revoked` tombstones:** Tracks `flipped_paid` and `removed_from_catalog` models — including proactive `:free` / `-free` suffix-trap detection — instead of silently deleting them. `flipped_paid` tombstones never expire; `removed_from_catalog` tombstones age out after `RADAR_TOMBSTONE_RETENTION_DAYS` (default `180`, `0` disables).
- **Double-gated live probes:** Refuses to probe unless live catalog confirms `$0` and the model is not tombstoned (no paid-probe override flag exists). Router models are never probed, each provider run is capped at 150 live HTTP requests (including auth retries), and a 401/402/429 aborts the rest of that provider's sweep without overwriting complete prior snapshots or penalizing 7-day health. All inference probes send `reasoning: { enabled: false }` where supported so reasoning-by-default models cannot burn the token budget on hidden reasoning. Covers `chat`, `tools` (+ round-trip), `reasoning: { enabled: false }` (+ effort vocabulary), finance JSON extraction & arithmetic, and 16×16 PNG `vision`.
- **Health & flap-resistant profiles:** Tracks rolling 7-day uptime, p50/p95 latency, and 429 hits. Ranks `coding-agent`, `finance-json`, and `fast-chat` profiles, tolerating 1 transient failure before demoting on 2 consecutive failures (immediate drop on revoked, policy violation, or `404`).
- **Schema validation & static UI:** Zero-dependency validator (`src/validate.ts`), self-contained dark-mode status page (`public/index.html`) with filters and diff timeline, RSS 2.0 changelog, and SVG/Shields.io endpoint badges.

## Safety & Reliability Guardrails

- **Double-locked cost gate** (`src/cost-gate.ts`): checks authoritative free flags, requires zero prompt/completion pricing whenever pricing is present (`isFree` does not override it), rejects any non-zero or unparseable extra/unknown pricing field (including `"-1"` dynamic sentinels and cache fees), and blocks `revoked` IDs before any probe request. Models disclosing `mayTrainOnYourPrompts: true` classify as `logged-upstream` (excluded from `finance-json`, excluded from `coding-agent` unless opted in via `RADAR_ALLOW_TRAIN_CODING` / `--allow-train-on-prompts`, still eligible for `fast-chat`; note OpenRouter omits this field, so `standard` means no disclosure published). Profile eligibility expires 48h after the last probe across all profiles.
- **Fail-loud catalog guard:** aborts without overwriting `data/state.json` if an upstream `/models` call fails, returns empty, or shrinks below `50%` of the previous catalog count.
- **Bounded probing:** hard timeout (`20s`), low `max_tokens` (`64–256`), concurrency cap (`1–4`), short-circuit on `401`/`402`/`404`/`429`, and `--skip-fresh-hours` on scheduled runs.
- **Secret hygiene:** redacts configured API keys, `Bearer` tokens, `x-api-key` headers, and `sk-*` patterns before logging or persisting error snippets.
- **Single-runner constraint:** `data/state.json` is read-modify-write with no lock — do not run concurrent `radar` commands against the same checkout (cron + manual overlap can lose state). CI serializes scheduled runs via a workflow concurrency group.
- **Discovery-only CI fallback:** when `KILO_API_KEY` or `OPENROUTER_API_KEY` is unset, `radar:probe` and `radar:run` skip probing cleanly and still publish catalogs, feeds, badges, and the status page.

## Implementation Status

All planned phases are implemented:

| Phase | Scope | Status |
| --- | --- | --- |
| 1 | Kilo discovery, classification, `revoked` tombstones, `v1/kilo.json`, `feed.xml`, README table, tests | Done |
| 2 | Cost gate, 5 live probes, 7-day health metrics, flap-resistant profiles, `radar.yml` cron + Pages deploy | Done |
| 3 | Consumer drift integration (radar feed URL checks, profile checks, and scheduled drift PR workflows) | Done |
| 4 | OpenRouter adapter, `v1/all.json`, filterable `public/index.html`, zero-dep schema validator, SVG/JSON badges | Done |

## Commands

```bash
bun install
bun run radar:discover   # Fetch Kilo & OpenRouter catalogs, update state, public/ & README
bun run radar:probe      # Re-check live catalogs + run double-gated probes (needs API keys)
bun run radar:run        # Discovery + bounded probes (skips healthy models probed within 20h)
bun run radar:diff       # Print latest changelog, profiles & consumer drift (offline)
bun run radar:build      # Re-render public/ artifacts & README table (offline)
bun run radar:validate   # Validate published JSON schemas under public/v1/
bun run check            # Format check, lint, typecheck, and offline tests
```

### Environment Variables & Flags

- `RADAR_PROVIDERS` — comma-separated list (default `kilo,openrouter`; CLI `--providers=...`).
- `KILO_BASE_URL` — defaults to `https://api.kilo.ai/api/gateway`.
- `KILO_API_KEY` — optional for `/models` discovery; required for live Kilo probes (`x-api-key` first on `/chat/completions`, falling back once to `Authorization: Bearer` on `401`).
- `OPENROUTER_BASE_URL` — defaults to `https://openrouter.ai/api/v1`.
- `OPENROUTER_API_KEY` — optional for `/models` discovery; required for live OpenRouter probes (`Authorization: Bearer`).
- `RADAR_PROBE_TIMEOUT_MS` — per-probe timeout in ms (default `20000`).
- `RADAR_PROBE_CONCURRENCY` — concurrent models probed (default `2`, clamped `1–4`).
- `RADAR_PROBE_MAX_REQUESTS` — hard cap on live HTTP inference requests per provider sweep, counting retries (default `150`; CLI `--max-requests=...`).
- `RADAR_PROBE_MAX_DURATION_MS` — wall-clock deadline per provider sweep (default `300000`).
- `RADAR_FETCH_TIMEOUT_MS` — catalog fetch timeout in ms (default `20000`).
- `RADAR_PROBE_FRESH_HOURS` — skip healthy unchanged models probed within this window (`0` for `radar:probe`, `20` for `radar:run`; CLI `--skip-fresh-hours=...`).
- `RADAR_MAX_PROVIDER_AGE_HOURS` — max age of a provider snapshot before artifacts warn (default `48`).
- `RADAR_HISTORY_RETENTION_DAYS` — daily snapshot retention (default `30`).
- `RADAR_MAX_EVENTS` — rolling changelog cap in `state.json` (default `200`).
- `RADAR_MIN_FREE_RATIO` / `RADAR_MIN_FREE_COUNT` / `RADAR_MIN_CUMULATIVE_FREE_RATIO` — additional fail-loud free-count floors (CLI `--min-free-ratio=...`, `--min-free-count=...`, `--min-cumulative-free-ratio=...`).
- `RADAR_ALLOW_STEALTH_CODING` — opt `stealth/*` models into `coding-agent` profile (default `false`; CLI `--allow-stealth`).
- `RADAR_ALLOW_TRAIN_CODING` — opt `mayTrainOnYourPrompts: true` models into `coding-agent` profile (default `false`; CLI `--allow-train-on-prompts`).
- `RADAR_MIN_CATALOG_RATIO` — fail-loud guard threshold against truncated catalogs (default `0.5`; CLI `--min-catalog-ratio=...`).
- `RADAR_DATA_DIR` / `RADAR_PUBLIC_DIR` / `RADAR_README_PATH` — path overrides.
- `RADAR_TOMBSTONE_RETENTION_DAYS` — days before `removed_from_catalog` tombstones expire (default `180`; CLI `--tombstone-retention-days=...`).
- `--dry-run` — run discovery/probing without writing files.
- `--models=id1,id2` — limit probing to specific free model IDs (still strictly cost-gated).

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
├── src/
│   ├── adapters/           # ProviderAdapter contract, shared helpers, Kilo & OpenRouter
│   ├── probes/             # client, chat, tools, reasoning, json-math, vision, runner
│   ├── render/             # json, rss, readme, badge, site
│   ├── classify.ts         # kind, privacyTier, toolOnly & tags
│   ├── config.ts           # fail-closed env/CLI parser & secret redaction
│   ├── cost-gate.ts        # double-locked $0 probe guard
│   ├── diff.ts             # catalog guard, reconcile & consumer drift
│   ├── health.ts           # rolling 7d uptime, p50/p95 latency & 429 rate
│   ├── index.ts            # CLI: discover | probe | diff | build | validate | run
│   ├── profiles.ts         # flap-resistant coding-agent / finance-json / fast-chat
│   ├── state.ts            # atomic JSON persistence & history pruning
│   ├── types.ts            # shared TypeScript types
│   └── validate.ts         # zero-dependency schema validator
├── data/                   # state.json, overrides.json, tracked-consumers.json, history/
├── public/                 # GitHub Pages output (v1/, index.html, feed.xml, badges)
├── tests/                  # offline fixture-driven unit tests
└── .github/workflows/      # ci.yml (checks) & radar.yml (cron + Pages deploy)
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
