# `free-llm-radar` — Implementation Plan

## Why This Exists (Grounded in Your Two Repos)

You already maintain free Kilo model lists by hand in **two** Bun + TypeScript repos — and they have already drifted apart:

- [claude-code-proxy](file:///C:/Users/sunil/Desktop/Project/claude-code-proxy/src/providers.ts) (verified **2026-11-22**) still ships `baidu/ernie-5.5-flash-preview:free`, `stealth/glyph-cluster`, `inclusionai/ling-3.2-flash:free`, `recursive/flint-v1.0:free`, and `nvidia/nemotron-3.5-lightning:free`.
- [ai-personal-finance-tracker](file:///C:/Users/sunil/Desktop/Project/ai-personal-finance-tracker/api/_services/_ai_kilocode.ts) (verified **2026-12-15**) already recorded that `baidu/ernie-5.5-flash-preview(:free)` went paid, moved to `reflection/beam-contributor`, `meta/muse-ember-1.1:free`, and `upstage/solar-mini-4-5-free`, and documented hard-won quirks that a naive `/models` check misses.

Every edge case below comes straight from your existing code comments and must be a first-class feature of `free-llm-radar`:

| Real-world failure mode already seen | Where discovered | How `free-llm-radar` handles it |
| --- | --- | --- |
| Model flips paid while keeping `:free` suffix (`thinkingmachines/inkling-2-small:free`) | `claude-code-proxy/src/providers.ts` | Persistent **`revoked`** tombstone list — never delete flipped IDs silently |
| `$0` non-chat endpoints (`google/lyria-*` music, `nvidia/nemotron-3.5-content-safety:free` guardrail) | `check-catalog.ts`, `_ai_kilocode.ts` | Classify model kind (`chat`, `moderation`, `audio`, `image`, `router`) and exclude non-chat from defaults |
| Tool-only output (`scaledown/toolcall:free` never returns answer text) | `_ai_kilocode.ts` | Separate **`textOutput`** and **`toolCall`** probes |
| Mandatory reasoning (`z-ai/glm-5.3:free` 400s on `reasoning: { enabled: false }`; `recursive/flint-v1.1:free` burns full budget on reasoning) | `_ai_kilocode.ts` | Dedicated **`reasoningDisableable`** probe + supported `reasoningEfforts` vocabulary |
| Privacy/logging downgrade (`stealth/*`, `kilo-auto/free` logs upstream) | `_ai_kilocode.ts` | Explicit **`privacyTier`** (`standard`, `router`, `stealth`, `logged-upstream`) so finance apps exclude them while coding tools can opt in |
| Broken arithmetic / JSON despite valid chat (`nvidia/nemotron-3.5-lightning:free`) | `_ai_kilocode.ts` | Tiny deterministic **JSON extraction + arithmetic** eval suite |
| Unstable free routers (`openrouter/free`, rate-limited endpoints) | `_ai_kilocode.ts` | Rolling **uptime & 429 rate** history across runs |

---

## Architecture

Zero runtime dependencies (matching `claude-code-proxy`): **Bun + TypeScript**, **Biome**, **`bun test`**, **GitHub Actions** (cron + commit/PR), and **GitHub Pages** (static JSON + RSS + tiny dark-mode status page). No database or server to host.

```mermaid
flowchart LR
    K["Kilo Gateway /models"] --> D["Stage 1: Discovery"]
    O["OpenRouter /models (Phase 2)"] --> D
    D --> C["Cost Gate (isFree === true only)"]
    C --> P["Stage 2: Bounded Live Probes"]
    P --> F["Stage 3: Diff & Classify"]
    H[("data/state.json & history/")] <--> F
    F --> OUT1["public/v1/kilo.json (versioned)"]
    F --> OUT2["public/v1/all.json"]
    F --> OUT3["public/feed.xml (RSS changelog)"]
    F --> OUT4["public/index.html + README table"]
    OUT1 --> R1["claude-code-proxy (check-catalog / PR)"]
    OUT1 --> R2["ai-personal-finance-tracker (sync / PR)"]
```

### Repo Layout

```text
free-llm-radar/
├── src/
│   ├── adapters/
│   │   ├── kilo.ts           # Fetch & normalize Kilo /models (isFree authoritative)
│   │   └── openrouter.ts     # Phase 2: pricing==0 fallback + normalization
│   ├── classify.ts           # Model kind, privacyTier, context/output, heuristics
│   ├── cost-gate.ts          # Hard abort unless catalog confirms $0
│   ├── probes/
│   │   ├── chat.ts           # Basic text output + TTFT / latency
│   │   ├── tools.ts          # Single tool call + tool-result round-trip
│   │   ├── reasoning.ts      # Probes reasoning:{enabled:false} + effort clamping
│   │   ├── json-math.ts      # Structured JSON extraction + tiny finance arithmetic
│   │   └── vision.ts         # Optional 16x16 PNG test for vision-flagged models
│   ├── diff.ts               # Detect added, removed, flipped-paid, capability drift
│   ├── profiles.ts           # Build ranked lists: coding-agent, finance-json, fast-chat
│   ├── render/
│   │   ├── json.ts           # Emits public/v1/*.json with schemaVersion
│   │   ├── rss.ts            # Emits public/feed.xml
│   │   ├── readme.ts         # Updates marked table inside README.md
│   │   └── site.ts           # Static HTML status page (no framework required)
│   ├── config.ts             # Fail-closed env/CLI parser (reuse style from proxy)
│   └── index.ts              # CLI: discover | probe | diff | build | run
├── data/
│   ├── state.json            # Persistent history, firstSeen, lastSeen, revoked map
│   ├── overrides.json        # Manual privacy/notes overrides (e.g. guardrail tags)
│   └── history/              # Daily snapshots (pruned/rolled up weekly)
├── public/                   # Deployed to GitHub Pages
│   ├── v1/kilo.json
│   ├── v1/profiles/coding-agent.json
│   ├── v1/profiles/finance-json.json
│   ├── feed.xml
│   └── index.html
├── tests/                    # Fixture-driven unit tests (zero network calls)
├── .github/workflows/
│   ├── ci.yml                # format:check + lint + typecheck + test
│   └── radar.yml             # Scheduled discovery + probing + artifact commit + Pages
├── biome.json
├── package.json
└── tsconfig.json
```

---

## Output Schema (`public/v1/kilo.json`)

One versioned JSON contract that serves **both** consumers without duplicating logic:

```json
{
  "schemaVersion": 1,
  "provider": "kilo",
  "generatedAt": "2026-12-19T12:00:00Z",
  "source": "https://api.kilo.ai/api/gateway/models",
  "models": [
    {
      "id": "nvidia/nemotron-3.5-super-vl:free",
      "qualifiedId": "kilo/nvidia/nemotron-3.5-super-vl:free",
      "status": "active",
      "kind": "chat",
      "free": true,
      "freeSource": "isFree",
      "privacyTier": "standard",
      "contextLength": 1000000,
      "maxOutput": 131072,
      "advertised": { "tools": true, "vision": true },
      "probes": {
        "lastProbedAt": "2026-12-19T12:00:00Z",
        "chatText": { "ok": true, "latencyMs": 840 },
        "toolCall": { "ok": true, "latencyMs": 920 },
        "reasoningDisableable": { "ok": true },
        "jsonExtraction": { "ok": true, "score": 1.0 },
        "financeMath": { "ok": true, "score": 1.0 },
        "vision": { "ok": true }
      },
      "health": {
        "successRate7d": 0.96,
        "rateLimitHits7d": 1,
        "firstSeenAt": "2026-10-01T00:00:00Z",
        "lastOkAt": "2026-12-19T12:00:00Z"
      },
      "tags": ["coding-agent", "finance-json", "vision"]
    }
  ],
  "revoked": [
    {
      "id": "thinkingmachines/inkling-2-small:free",
      "qualifiedId": "kilo/thinkingmachines/inkling-2-small:free",
      "reason": "flipped_paid",
      "detectedAt": "2026-11-22T00:00:00Z",
      "looksFreeBySuffix": true
    },
    {
      "id": "baidu/ernie-5.5-flash-preview:free",
      "qualifiedId": "kilo/baidu/ernie-5.5-flash-preview:free",
      "reason": "flipped_paid",
      "detectedAt": "2026-12-15T00:00:00Z",
      "looksFreeBySuffix": true
    }
  ],
  "profiles": {
    "coding-agent": ["nvidia/nemotron-3.5-super-vl:free"],
    "finance-json": ["reflection/beam-contributor", "meta/muse-ember-1.1:free"],
    "fast-chat": ["upstage/solar-mini-4-5-free"]
  }
}
```

Key design wins:
- **`revoked`** gives `claude-code-proxy` an automatic cost-gate guard against `:free`-suffixed models that turned paid, and gives `ai-personal-finance-tracker` its `LEGACY_DEFAULT_MODELS` fallback list.
- **`profiles`** encodes each app's policy separately (e.g. `finance-json` requires `privacyTier === "standard"`, `reasoningDisableable`, `chatText`, `jsonExtraction`, `financeMath`; `coding-agent` requires `toolCall`, large context/output, and allows `stealth` only if opted in).

---

## Safety & Reliability Guardrails

1. **Double-locked cost gate before any probe:** Abort immediately unless `free === true` from the authoritative flag (and when pricing is present, both `prompt` and `completion` parse to `0`). `--allow-paid-probes` does not exist.
2. **Bounded probe budget:** Hard timeout per request (e.g. `20s`), low `max_tokens` (`64–256`), concurrency cap (`2`–`3` at a time), skip re-probing healthy unchanged models on every single discovery tick if rate-limited (e.g., discovery every 6h, full live probe daily).
3. **Flap resistance:** Require 2 consecutive failures before demoting a model from a profile (immediate demotion on `flipped_paid` or `404`!).
4. **No leaked secrets or raw error dumps:** Redact auth headers/keys, truncate/sanitize upstream error snippets before saving to `data/` or `public/`.
5. **Fail-loud CI:** If `/models` fails or returns an empty/truncated list (e.g. `< 50%` of previous catalog count), abort without overwriting `state.json` or marking models retired.
6. **Review-gated consumer updates:** Never auto-push straight to `main` on `claude-code-proxy` or `ai-personal-finance-tracker` — generate a drift report or open a PR so a human approves any `DEFAULT_MODEL` change.

---

## Phased Delivery Plan

### Phase 1 — MVP Discovery, Tombstones & Publishing (1 weekend)
- Scaffold Bun + TS repo with `biome.json`, `tsconfig.json`, `ci.yml`.
- Build `adapters/kilo.ts` (verify whether `https://api.kilo.ai/api/gateway/models` vs `/v1/models` returns `isFree` consistently, with and without `KILO_API_KEY`).
- Implement `classify.ts`, `diff.ts`, `state.json` persistence, and `revoked` tracking (`flipped_paid`, `removed_from_catalog`).
- Emit `public/v1/kilo.json`, `public/feed.xml`, and auto-updated `README.md` status table.
- Add fixture-based unit tests covering every edge case above (`inkling-2-small:free`, `lyria-*`, empty/partial catalog guard, suffix trap).
- **Done when:** Running `bun run radar:discover` locally produces a valid `kilo.json` that immediately flags the exact drift between `claude-code-proxy` (`2026-11-22`) and `ai-personal-finance-tracker` (`2026-12-15`).

### Phase 2 — Live Capability Probes & Profiles (Next 1–2 sessions)
- Implement `cost-gate.ts` + probes: `chat`, `tools`, `reasoning` (`enabled: false` + effort clamp), `json-math` (3–5 tiny deterministic prompts extracted from finance-tracker's failure modes), and optional `vision` (tiny 16×16 PNG).
- Track rolling 7-day uptime, p50/p95 latency, and 429 rate inside `state.json`.
- Implement `profiles.ts` (`coding-agent`, `finance-json`, `fast-chat`) with flap resistance.
- Wire `.github/workflows/radar.yml` (cron + `workflow_dispatch`) and deploy `public/` to **GitHub Pages** (`KILO_API_KEY` stored as Actions secret; discovery-only fallback when unset).
- **Done when:** GitHub Pages serves live probe-verified `kilo.json` and `feed.xml` updated daily with zero manual commits.

### Phase 3 — Consumer Integration (`claude-code-proxy` & `ai-personal-finance-tracker`)
- **`claude-code-proxy`:** Update [check-catalog.ts](file:///C:/Users/sunil/Desktop/Project/claude-code-proxy/scripts/check-catalog.ts) to optionally read `--radar-url=<pages>/v1/kilo.json` (falling back to live Kilo `/models` if unreachable), validate `revoked` IDs carry `free: false`, and compare `tools`/`vision`/`contextLength`/`maxOutput`. Add an optional weekly workflow that opens a draft PR on drift.
- **`ai-personal-finance-tracker`:** Add a small `scripts/check-models.ts` reading `public/v1/profiles/finance-json.json` to flag when `DEFAULT_AI_MODEL` or any entry in `FREE_AI_MODELS` is revoked, failing probes, or outperformed — and keep `src/lib/ai-models.ts` + `api/_services/_ai_kilocode.ts` synced automatically.
- Optional: Dogfood `feed.xml` inside `web-observer` or `repowatch` for instant Discord/Telegram/email alerts when a model joins or flips paid!

### Phase 4 — Multi-Provider & Minimal Status Page (Optional Expansion)
- Add `adapters/openrouter.ts` (and any other OpenAI-compatible free gateway you adopt later) behind the same adapter interface.
- Render a clean static `public/index.html` filterable table (filter by profile, vision, tools, privacy tier, latency, uptime) + diff timeline showing "added / flipped paid / degraded" events.
- Add per-provider JSON Schema validation (`zod` or tiny hand-rolled validator to keep zero runtime deps) and publish a reusable badge endpoint/SVG.

---

## Decisions Before Scaffolding

1. **Where to create the repo:** New folder `C:\Users\sunil\Desktop\Project\free-llm-radar` (plus a public GitHub repo `sunil-gumatimath/free-llm-radar` for free GitHub Pages + Actions cron)?
2. **Probing cadence & secret:** Do you want **GitHub Actions running daily live probes** (needs a `KILO_API_KEY` Actions secret — free-tier only, double-gated), or **discovery-only in CI + probes run locally**?
3. **Starting scope:** Stop at **Phase 1 + Kilo only** first so it's live fast, then add live probes & consumer hooks in Phase 2–3?
