# free-llm-radar

Zero-runtime-dependency tracker and drift monitor for free LLM endpoints, starting with **Kilo Gateway**.

Built to keep downstream apps (`claude-code-proxy` and `ai-personal-finance-tracker`) from drifting out of sync as free models rotate, get retired, or flip paid while keeping `:free` suffixes.

## Status

- **Phase 1 (done):** Kilo catalog discovery, classification, persistent `revoked` tombstones, consumer drift reporting, versioned JSON (`public/v1/kilo.json`), RSS changelog (`public/feed.xml`), and this auto-updated table.
- **Phase 2 (done):** Double-gated cost gate (`src/cost-gate.ts`), bounded live probes (`chat`, `tools`, `reasoning`, `json-math`, `vision`), rolling 7-day uptime & p50/p95 latency health tracking, flap-resistant profiles (`public/v1/profiles/*.json`), and scheduled GitHub Actions + Pages workflow (`.github/workflows/radar.yml`, with discovery-only fallback when API keys are unset).
- **Phase 3 (done):** Consumer drift hooks wired into `claude-code-proxy` (`scripts/check-catalog.ts --radar-url=...` + weekly draft-PR workflow `.github/workflows/catalog-drift.yml`) and `ai-personal-finance-tracker` (`scripts/check-models.ts` + `models:check` script verifying client/server sync and `finance-json` profile health).
- **Phase 4 (done):** Shared adapter interface + OpenRouter adapter (`src/adapters/openrouter.ts`), multi-provider `public/v1/all.json`, filterable dark-mode static status page (`public/index.html`) with diff timeline, zero-dep schema validator (`src/validate.ts` + `radar:validate`), and reusable SVG/JSON badges (`public/badge.svg`, `public/badge-*.svg`, `public/badge.json`).

## Commands

```bash
bun install
bun run radar:discover   # Fetch Kilo & OpenRouter catalogs, update state, public/ & README
bun run radar:probe      # Re-check live catalogs + run double-gated probes (needs API keys)
bun run radar:run        # Discovery + bounded probes (skips healthy models probed within 20h)
bun run radar:diff       # Print latest changelog, profiles & consumer drift (offline)
bun run radar:build      # Re-render public/ artifacts & README table (offline)
bun run radar:validate   # Validate published JSON schemas under public/v1/
bun run check            # Format check, lint, typecheck, and fixture-based unit tests
```

Optional environment variables:

- `RADAR_PROVIDERS` — comma-separated list (default `kilo,openrouter`; also `--providers=...`).
- `KILO_BASE_URL` — defaults to `https://api.kilo.ai/api/gateway`.
- `KILO_API_KEY` — optional for `/models` discovery; required for live Kilo probes. Uses `x-api-key` first on `/chat/completions` and falls back once to `Authorization: Bearer` on `401`.
- `OPENROUTER_BASE_URL` — defaults to `https://openrouter.ai/api/v1`.
- `OPENROUTER_API_KEY` — optional for `/models` discovery; required for live OpenRouter probes (uses `Authorization: Bearer`).
- `RADAR_PROBE_TIMEOUT_MS` — per-probe timeout in ms (default `20000`).
- `RADAR_PROBE_CONCURRENCY` — concurrent models probed (default `2`, clamped `1–4`).
- `RADAR_PROBE_FRESH_HOURS` — skip healthy unchanged models probed within this window (`0` for `radar:probe`, `20` for `radar:run`).
- `RADAR_ALLOW_STEALTH_CODING` — opt `stealth/*` models into `coding-agent` profile (default `false`).
- `RADAR_MIN_CATALOG_RATIO` — fail-loud guard threshold against truncated catalogs (default `0.5`).
- `RADAR_DATA_DIR` / `RADAR_PUBLIC_DIR` / `RADAR_README_PATH` — path overrides.

## Output Artifacts

- `public/index.html` — self-contained dark-mode filterable status page + diff timeline + tombstones.
- `public/v1/all.json` — aggregated multi-provider feed (`schemaVersion: 1`).
- `public/v1/kilo.json` & `public/v1/openrouter.json` — per-provider feeds (`schemaVersion: 1`).
- `public/v1/profiles/{coding-agent,finance-json,fast-chat}.json` — filtered, ranked Kilo profile feeds.
- `public/badge.svg`, `public/badge-*.svg`, `public/badge.json` — reusable SVG and Shields.io endpoint badges.
- `public/feed.xml` — RSS 2.0 changelog of added, reinstated, flipped-paid, removed, capability, and privacy events.
- `data/state.json` — persistent discovery state (`firstSeenAt`, `lastSeenAt`, `revoked`, rolling event log).
- `data/overrides.json` — manual `kind`, `privacyTier`, `toolOnly`, and `seedRevoked` entries.
- `data/tracked-consumers.json` — dated snapshots of consumer allowlists for offline/CI drift reporting.
- `data/history/YYYY-MM-DD.json` — daily catalog snapshots.

## Live Catalog Snapshot

<!-- RADAR:TABLE:START -->
### Active Free Models (Kilo)

Last discovered: **2026-12-19T13:09:57.941Z** | Catalog total: **477** | Free active: **14** | Revoked tombstones: **5**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | router | 262K | 236K | — | — | — | — | — | — | — | may train on prompts |
| `kilo-auto/free` | router | logged-upstream | 256K | 33K | — | — | — | — | — | — | — | may train on prompts; Auto-rotates free models; Kilo warns prompts may be logged upstream and used for training. |
| `liquid/lfm-3-1.7b:free` | chat | standard | 262K | 8K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | standard | 256K | 66K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | may train on prompts |
| `nvidia/nemotron-3.5-lightning:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | may train on prompts; Demoted from finance-tracker default due to inaccurate finance arithmetic despite valid chat. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | standard | 1M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `openrouter/free` | router | router | 200K | — | — | — | — | — | — | — | — | may train on prompts; Routes to an unpredictable free OpenRouter model per request. |
| `prime-intellect/intellect-4:free` | chat | standard | 1.0M | 131K | — | — | — | — | — | — | — | may train on prompts |
| `recursive/flint-v1.1:free` | chat | standard | 262K | 236K | — | — | — | — | — | — | — | may train on prompts; Known in finance-tracker benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `scaledown/toolcall-fast:free` | chat | standard | 100K | 90K | — | — | — | — | — | — | — | tool-only; may train on prompts; Low-latency Constrained Decoding Model (CDM) capped at 100K input tokens — tool calls only. |
| `scaledown/toolcall:free` | chat | standard | 1M | 900K | — | — | — | — | — | — | — | tool-only; may train on prompts; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `stealth/glyph-cluster` | chat | stealth | 256K | 256K | — | — | — | — | — | — | — | may train on prompts; Anonymous early-access reasoning model; prompts and outputs are retained by the provider. |
| `upstage/solar-mini-4-5-free` | chat | standard | 524K | 131K | — | — | — | — | — | — | — | may train on prompts |

#### Revoked Tombstones (Kilo)

| Model ID | Reason | Detected | Free Suffix Trap | Note |
| --- | --- | --- | :---: | --- |
| `baidu/ernie-5.5-flash-preview:free` | flipped_paid | 2026-12-15 | yes | Recorded in ai-personal-finance-tracker as leaving the free tier (paid counterpart: baidu/ernie-5.5-flash-preview). |
| `inclusionai/ling-3.0-flash-fin:free` | removed_from_catalog | 2026-12-15 | yes | Recorded in ai-personal-finance-tracker LEGACY_DEFAULT_MODELS as retired from the free catalog. |
| `inclusionai/ling-3.0-flash:free` | removed_from_catalog | 2026-12-15 | yes | Recorded in ai-personal-finance-tracker LEGACY_DEFAULT_MODELS as a retired previous default. |
| `inclusionai/ling-3.1-flash` | flipped_paid | 2026-12-15 | no | Recorded in ai-personal-finance-tracker LEGACY_DEFAULT_MODELS as leaving the free catalog (now paid). |
| `thinkingmachines/inkling-2-small:free` | flipped_paid | 2026-11-22 | yes | Recorded in claude-code-proxy/src/providers.ts as billing per token (isFree=false) while keeping :free suffix. |

### Active Free Models (OpenRouter)

Last discovered: **2026-12-19T13:09:58.242Z** | Catalog total: **479** | Free active: **15** | Revoked tombstones: **0**

| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |
| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |
| `~recursive/flint-latest:free` | router | router | 262K | 236K | — | — | — | — | — | — | — | — |
| `~z-ai/glm-latest:free` | router | router | 1.0M | 944K | — | — | — | — | — | — | — | — |
| `google/gemma-4-26b-a4b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `google/gemma-4-31b-it:free` | chat | standard | 262K | 33K | — | — | — | — | — | — | — | — |
| `liquid/lfm-3-1.7b:free` | chat | standard | 262K | 8K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-nano-omni-30b-a3b-reasoning:free` | chat | standard | 256K | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3-ultra-550b-a55b:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | — |
| `nvidia/nemotron-3.5-lightning:free` | chat | standard | 1M | 66K | — | — | — | — | — | — | — | Demoted from finance-tracker default due to inaccurate finance arithmetic despite valid chat. |
| `nvidia/nemotron-3.5-super-vl:free` | chat | standard | 1M | 131K | — | — | — | — | — | — | — | — |
| `openrouter/free` | router | router | 200K | — | — | — | — | — | — | — | — | Routes to an unpredictable free OpenRouter model per request. |
| `prime-intellect/intellect-4:free` | chat | standard | 1.0M | 131K | — | — | — | — | — | — | — | — |
| `recursive/flint-v1.1:free` | chat | standard | 262K | 236K | — | — | — | — | — | — | — | Known in finance-tracker benchmarks to spend budget on reasoning when reasoning cannot be disabled. |
| `scaledown/toolcall-fast:free` | chat | standard | 100K | 90K | — | — | — | — | — | — | — | tool-only; Low-latency Constrained Decoding Model (CDM) capped at 100K input tokens — tool calls only. |
| `scaledown/toolcall:free` | chat | standard | 1M | 900K | — | — | — | — | — | — | — | tool-only; Constrained Decoding Model (CDM) — returns tool calls only, never answer text. |
| `z-ai/glm-5.3:free` | chat | standard | 1.0M | 944K | — | — | — | — | — | — | — | Known to require reasoning enabled (400s on reasoning: { enabled: false }). |
<!-- RADAR:TABLE:END -->
