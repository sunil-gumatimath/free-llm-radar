import { resolve } from "node:path";
import type { ProviderName } from "./adapters/types";

type Env = Record<string, string | undefined>;

export interface RadarConfig {
	kiloBaseUrl: string;
	kiloApiKey: string;
	openrouterBaseUrl: string;
	openrouterApiKey: string;
	providers: ProviderName[];
	minCatalogRatio: number;
	minFreeRatio: number;
	minFreeCount: number;
	allowFreeCollapse: boolean;
	maxProviderAgeHours: number;
	fetchTimeoutMs: number;
	probeTimeoutMs: number;
	probeConcurrency: number;
	probeFreshHours: number;
	probeMaxRequests: number;
	probeMaxDurationMs: number;
	allowStealthInCoding: boolean;
	allowTrainOnPromptsInCoding: boolean;
	probeModels: string[];
	dataDir: string;
	publicDir: string;
	readmePath: string;
	feedSiteUrl: string;
	historyRetentionDays: number;
	maxEvents: number;
	dryRun: boolean;
}

export type RadarCommand = "discover" | "probe" | "diff" | "build" | "validate" | "run";

export interface ParsedCli {
	command: RadarCommand;
	config: RadarConfig;
}

const VALID_COMMANDS = new Set<RadarCommand>([
	"discover",
	"probe",
	"diff",
	"build",
	"validate",
	"run",
]);

const BOOLEAN_FLAGS = new Set([
	"dry-run",
	"allow-stealth",
	"allow-train-on-prompts",
	"allow-free-collapse",
]);

const VALUE_FLAGS = new Set([
	"base-url",
	"providers",
	"min-catalog-ratio",
	"min-free-ratio",
	"min-free-count",
	"max-provider-age-hours",
	"concurrency",
	"skip-fresh-hours",
	"max-requests",
	"models",
	"data-dir",
	"public-dir",
	"readme-path",
	"feed-url",
]);

const VALID_PROVIDERS = new Set<ProviderName>(["kilo", "openrouter"]);

const TRUTHY = new Set(["1", "true", "yes", "y", "on"]);
const FALSY = new Set(["0", "false", "no", "n", "off"]);

function envStr(env: Env, key: string, fallback: string): string {
	const value = env[key]?.trim();
	return value ? value : fallback;
}

function envBool(env: Env, key: string, fallback = false): boolean {
	const raw = env[key]?.trim().toLowerCase();
	if (!raw) return fallback;
	if (TRUTHY.has(raw)) return true;
	if (FALSY.has(raw)) return false;
	return fallback;
}

function envRatio(env: Env, key: string, fallback: number, min = 0, max = 1): number {
	const raw = env[key]?.trim();
	if (!raw) return fallback;
	const n = Number(raw);
	return Number.isFinite(n) && n >= min && n <= max ? n : fallback;
}

function envNumber(
	env: Env,
	key: string,
	fallback: number,
	min = 0,
	max = Number.POSITIVE_INFINITY,
): number {
	const raw = env[key]?.trim();
	if (!raw) return fallback;
	const n = Number(raw);
	return Number.isFinite(n) && n >= min && n <= max ? n : fallback;
}

function envInt(
	env: Env,
	key: string,
	fallback: number,
	min = 1,
	max = Number.POSITIVE_INFINITY,
): number {
	const raw = env[key]?.trim();
	if (!raw) return fallback;
	const n = Number(raw);
	return Number.isFinite(n) && n >= min && n <= max ? Math.floor(n) : fallback;
}

function isLoopbackHostname(hostname: string): boolean {
	const bare = hostname
		.replace(/^\[|\]$/g, "")
		.trim()
		.toLowerCase();
	return (
		bare === "localhost" ||
		bare === "::1" ||
		bare === "0:0:0:0:0:0:0:1" ||
		/^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$/.test(bare) ||
		bare === "::ffff:127.0.0.1"
	);
}

/** Remove userinfo, query string, and fragment before logging or publishing URLs. */
export function stripUrlSensitiveParts(value: string): string {
	try {
		const parsed = new URL(value);
		parsed.username = "";
		parsed.password = "";
		parsed.search = "";
		parsed.hash = "";
		return parsed.toString().replace(/\/+$/, "");
	} catch {
		return "[invalid-url]";
	}
}

function validateServiceUrl(value: string, label: string): string {
	let parsed: URL;
	try {
		parsed = new URL(value);
	} catch {
		throw new Error(`Invalid ${label}: "${stripUrlSensitiveParts(value)}"`);
	}
	if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
		throw new Error(
			`Invalid ${label} protocol "${parsed.protocol}" (expected https; http allowed on localhost only)`,
		);
	}
	if (parsed.protocol === "http:" && !isLoopbackHostname(parsed.hostname)) {
		throw new Error(
			`Insecure http: URL rejected for ${label} ("${parsed.hostname}"). Use https:// (http:// is allowed for loopback only).`,
		);
	}
	if (parsed.username || parsed.password) {
		throw new Error(`Credentials in URL are not allowed for ${label}.`);
	}
	if (parsed.search || parsed.hash) {
		throw new Error(`Query strings and fragments are not allowed in ${label}.`);
	}
	return parsed.toString().replace(/\/+$/, "");
}

function parseStrictFlags(argv: readonly string[]): {
	positionals: string[];
	bools: Map<string, boolean>;
	values: Map<string, string>;
} {
	const positionals: string[] = [];
	const bools = new Map<string, boolean>();
	const values = new Map<string, string>();

	for (const arg of argv) {
		if (!arg.startsWith("-")) {
			positionals.push(arg);
			continue;
		}
		if (!arg.startsWith("--") || arg === "--") {
			throw new Error(`Unknown CLI flag "${arg}".`);
		}
		const eqIdx = arg.indexOf("=");
		const name = eqIdx === -1 ? arg.slice(2) : arg.slice(2, eqIdx);
		const rawVal = eqIdx === -1 ? undefined : arg.slice(eqIdx + 1);

		if (BOOLEAN_FLAGS.has(name)) {
			if (rawVal === undefined) {
				bools.set(name, true);
			} else {
				const norm = rawVal.trim().toLowerCase();
				if (TRUTHY.has(norm)) bools.set(name, true);
				else if (FALSY.has(norm)) bools.set(name, false);
				else {
					throw new Error(
						`Invalid boolean value "${rawVal}" for flag "--${name}". Expected true/false.`,
					);
				}
			}
			continue;
		}

		if (VALUE_FLAGS.has(name)) {
			if (rawVal === undefined || rawVal.trim() === "") {
				throw new Error(`Flag "--${name}" requires a non-empty value (--${name}=...).`);
			}
			values.set(name, rawVal.trim());
			continue;
		}

		throw new Error(`Unknown CLI flag "--${name}".`);
	}

	return { positionals, bools, values };
}

function parseStrictNumber(raw: string, label: string, min: number, max: number): number {
	const n = Number(raw);
	if (!Number.isFinite(n) || n < min || n > max) {
		throw new Error(`Invalid ${label} "${raw}": expected number in [${min}, ${max}].`);
	}
	return n;
}

export function loadConfig(
	env: Env = Bun.env,
	argv: readonly string[] = [],
	defaultProbeFreshHours = 0,
): RadarConfig {
	const { bools, values } = parseStrictFlags(argv);

	const baseUrlRaw =
		values.get("base-url") ??
		envStr(env, "KILO_BASE_URL", "https://api.kilo.ai/api/gateway");
	const openrouterBaseUrlRaw = envStr(
		env,
		"OPENROUTER_BASE_URL",
		"https://openrouter.ai/api/v1",
	);
	const providersRaw =
		values.get("providers") ?? envStr(env, "RADAR_PROVIDERS", "kilo,openrouter");
	const providers: ProviderName[] = [];
	for (const part of providersRaw.split(",")) {
		const normalized = part.trim().toLowerCase();
		if (!normalized) continue;
		if (!VALID_PROVIDERS.has(normalized as ProviderName)) {
			throw new Error(
				`Unknown provider "${part.trim()}". Expected one of: kilo, openrouter.`,
			);
		}
		const name = normalized as ProviderName;
		if (!providers.includes(name)) providers.push(name);
	}
	if (providers.length === 0) {
		throw new Error("At least one provider must be configured (kilo, openrouter).");
	}

	const minRatioRaw = values.get("min-catalog-ratio");
	const minCatalogRatio =
		minRatioRaw !== undefined
			? parseStrictNumber(minRatioRaw, "--min-catalog-ratio", 0.05, 1)
			: envRatio(env, "RADAR_MIN_CATALOG_RATIO", 0.5, 0.05, 1);

	const minFreeRatioRaw = values.get("min-free-ratio");
	const minFreeRatio =
		minFreeRatioRaw !== undefined
			? parseStrictNumber(minFreeRatioRaw, "--min-free-ratio", 0, 1)
			: envRatio(env, "RADAR_MIN_FREE_RATIO", 0.5, 0, 1);

	const minFreeCountRaw = values.get("min-free-count");
	const minFreeCount =
		minFreeCountRaw !== undefined
			? Math.floor(parseStrictNumber(minFreeCountRaw, "--min-free-count", 0, 10_000))
			: envInt(env, "RADAR_MIN_FREE_COUNT", 1, 0, 10_000);

	const maxAgeRaw = values.get("max-provider-age-hours");
	const maxProviderAgeHours =
		maxAgeRaw !== undefined
			? parseStrictNumber(maxAgeRaw, "--max-provider-age-hours", 1, 720)
			: envNumber(env, "RADAR_MAX_PROVIDER_AGE_HOURS", 48, 1, 720);

	const concurrencyRaw = values.get("concurrency");
	const probeConcurrency =
		concurrencyRaw !== undefined
			? Math.floor(parseStrictNumber(concurrencyRaw, "--concurrency", 1, 4))
			: envInt(env, "RADAR_PROBE_CONCURRENCY", 2, 1, 4);

	const freshHoursRaw = values.get("skip-fresh-hours");
	const probeFreshHours =
		freshHoursRaw !== undefined
			? parseStrictNumber(freshHoursRaw, "--skip-fresh-hours", 0, 168)
			: envNumber(env, "RADAR_PROBE_FRESH_HOURS", defaultProbeFreshHours, 0, 168);

	const maxRequestsRaw = values.get("max-requests");
	const probeMaxRequests =
		maxRequestsRaw !== undefined
			? Math.floor(parseStrictNumber(maxRequestsRaw, "--max-requests", 0, 1000))
			: envInt(env, "RADAR_PROBE_MAX_REQUESTS", 150, 0, 1000);

	const probeModelsRaw = values.get("models") ?? envStr(env, "RADAR_PROBE_MODELS", "");
	const probeModels = probeModelsRaw
		.split(",")
		.map((s) => s.trim())
		.filter(Boolean);

	const dataDir = resolve(
		values.get("data-dir") ?? envStr(env, "RADAR_DATA_DIR", "data"),
	);
	const publicDir = resolve(
		values.get("public-dir") ?? envStr(env, "RADAR_PUBLIC_DIR", "public"),
	);
	const readmePath = resolve(
		values.get("readme-path") ?? envStr(env, "RADAR_README_PATH", "README.md"),
	);
	const feedSiteUrl = validateServiceUrl(
		values.get("feed-url") ??
			envStr(
				env,
				"RADAR_FEED_SITE_URL",
				"https://sunil-gumatimath.github.io/free-llm-radar",
			),
		"feed site URL",
	);

	return {
		kiloBaseUrl: validateServiceUrl(baseUrlRaw, "KILO_BASE_URL"),
		kiloApiKey: envStr(env, "KILO_API_KEY", ""),
		openrouterBaseUrl: validateServiceUrl(openrouterBaseUrlRaw, "OPENROUTER_BASE_URL"),
		openrouterApiKey: envStr(env, "OPENROUTER_API_KEY", ""),
		providers,
		minCatalogRatio,
		minFreeRatio,
		minFreeCount,
		allowFreeCollapse:
			bools.get("allow-free-collapse") ??
			envBool(env, "RADAR_ALLOW_FREE_COLLAPSE", false),
		maxProviderAgeHours,
		fetchTimeoutMs: envInt(env, "RADAR_FETCH_TIMEOUT_MS", 20_000, 1_000),
		probeTimeoutMs: envInt(env, "RADAR_PROBE_TIMEOUT_MS", 20_000, 1_000, 60_000),
		probeConcurrency,
		probeFreshHours,
		probeMaxRequests,
		probeMaxDurationMs: envInt(
			env,
			"RADAR_PROBE_MAX_DURATION_MS",
			300_000,
			5_000,
			1_800_000,
		),
		allowStealthInCoding:
			bools.get("allow-stealth") ?? envBool(env, "RADAR_ALLOW_STEALTH_CODING", false),
		allowTrainOnPromptsInCoding:
			bools.get("allow-train-on-prompts") ??
			envBool(env, "RADAR_ALLOW_TRAIN_CODING", false),
		probeModels,
		dataDir,
		publicDir,
		readmePath,
		feedSiteUrl,
		historyRetentionDays: envInt(env, "RADAR_HISTORY_RETENTION_DAYS", 30, 1),
		maxEvents: envInt(env, "RADAR_MAX_EVENTS", 200, 10),
		dryRun: bools.get("dry-run") ?? false,
	};
}

export function parseCli(
	argv: readonly string[] = Bun.argv.slice(2),
	env: Env = Bun.env,
): ParsedCli {
	const { positionals } = parseStrictFlags(argv);
	if (positionals.length > 1) {
		throw new Error(
			`Unexpected extra argument "${positionals[1]}". Expected at most one command.`,
		);
	}
	const firstPositional = positionals[0];
	const candidate = (firstPositional ?? "discover").toLowerCase();
	if (!VALID_COMMANDS.has(candidate as RadarCommand)) {
		throw new Error(
			`Unknown command "${firstPositional}". Expected one of: discover, probe, diff, build, validate, run.`,
		);
	}
	const command = candidate as RadarCommand;
	return {
		command,
		config: loadConfig(env, argv, command === "run" ? 20 : 0),
	};
}

/**
 * Redact known secrets and bearer/API-key patterns before writing errors to
 * logs, state, or published output.
 */
export function redactSecrets(text: string, secrets: readonly string[] = []): string {
	let out = text;
	for (const secret of secrets) {
		if (secret && secret.length >= 4) {
			out = out.replaceAll(secret, "[REDACTED]");
		}
	}
	out = out.replace(/Bearer\s+[A-Za-z0-9._~+/=-]+/gi, "Bearer [REDACTED]");
	out = out.replace(/(x-api-key\s*[:=]\s*)[^\s,;}"']+/gi, "$1[REDACTED]");
	out = out.replace(/\bsk-[A-Za-z0-9_-]{8,}\b/g, "[REDACTED]");
	return out;
}

export function sanitizeErrorMessage(
	error: unknown,
	secrets: readonly string[] = [],
	maxLen = 240,
): string {
	const raw = error instanceof Error ? error.message : String(error);
	const singleLine = redactSecrets(raw, secrets).replace(/\s+/g, " ").trim();
	return singleLine.length > maxLen ? `${singleLine.slice(0, maxLen)}…` : singleLine;
}
