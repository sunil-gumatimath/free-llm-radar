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
	fetchTimeoutMs: number;
	probeTimeoutMs: number;
	probeConcurrency: number;
	probeFreshHours: number;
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

/**
 * Parse a finite number inside [min, max], failing closed to `fallback` on
 * empty, NaN, or out-of-range input.
 */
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

function parseArgValue(argv: readonly string[], name: string): string | undefined {
	const prefix = `--${name}=`;
	for (const arg of argv) {
		if (arg.startsWith(prefix)) {
			const value = arg.slice(prefix.length).trim();
			return value || undefined;
		}
	}
	return undefined;
}

function hasFlag(argv: readonly string[], name: string): boolean {
	return argv.includes(`--${name}`);
}

function normalizeUrl(url: string): string {
	return url.replace(/\/+$/, "");
}

function validateHttpUrl(value: string, label: string): string {
	let parsed: URL;
	try {
		parsed = new URL(value);
	} catch {
		throw new Error(`Invalid ${label}: "${value}"`);
	}
	if (parsed.protocol !== "https:" && parsed.protocol !== "http:") {
		throw new Error(
			`Invalid ${label} protocol "${parsed.protocol}" (expected http/https)`,
		);
	}
	return normalizeUrl(value);
}

export function loadConfig(
	env: Env = Bun.env,
	argv: readonly string[] = [],
	defaultProbeFreshHours = 0,
): RadarConfig {
	const baseUrlRaw =
		parseArgValue(argv, "base-url") ??
		envStr(env, "KILO_BASE_URL", "https://api.kilo.ai/api/gateway");
	const openrouterBaseUrlRaw = envStr(
		env,
		"OPENROUTER_BASE_URL",
		"https://openrouter.ai/api/v1",
	);
	const providersRaw =
		parseArgValue(argv, "providers") ?? envStr(env, "RADAR_PROVIDERS", "kilo,openrouter");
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
	const minRatioRaw = parseArgValue(argv, "min-catalog-ratio");
	const minCatalogRatio =
		minRatioRaw !== undefined
			? envRatio({ RATIO: minRatioRaw }, "RATIO", 0.5, 0.05, 1)
			: envRatio(env, "RADAR_MIN_CATALOG_RATIO", 0.5, 0.05, 1);

	const concurrencyRaw = parseArgValue(argv, "concurrency");
	const probeConcurrency =
		concurrencyRaw !== undefined
			? envInt({ C: concurrencyRaw }, "C", 2, 1, 4)
			: envInt(env, "RADAR_PROBE_CONCURRENCY", 2, 1, 4);

	const freshHoursRaw = parseArgValue(argv, "skip-fresh-hours");
	const probeFreshHours =
		freshHoursRaw !== undefined
			? envNumber({ H: freshHoursRaw }, "H", defaultProbeFreshHours, 0, 168)
			: envNumber(env, "RADAR_PROBE_FRESH_HOURS", defaultProbeFreshHours, 0, 168);

	const probeModelsRaw =
		parseArgValue(argv, "models") ?? envStr(env, "RADAR_PROBE_MODELS", "");
	const probeModels = probeModelsRaw
		.split(",")
		.map((s) => s.trim())
		.filter(Boolean);

	const dataDir = resolve(
		parseArgValue(argv, "data-dir") ?? envStr(env, "RADAR_DATA_DIR", "data"),
	);
	const publicDir = resolve(
		parseArgValue(argv, "public-dir") ?? envStr(env, "RADAR_PUBLIC_DIR", "public"),
	);
	const readmePath = resolve(
		parseArgValue(argv, "readme-path") ?? envStr(env, "RADAR_README_PATH", "README.md"),
	);
	const feedSiteUrl = validateHttpUrl(
		parseArgValue(argv, "feed-url") ??
			envStr(
				env,
				"RADAR_FEED_SITE_URL",
				"https://sunil-gumatimath.github.io/free-llm-radar",
			),
		"feed site URL",
	);

	return {
		kiloBaseUrl: validateHttpUrl(baseUrlRaw, "KILO_BASE_URL"),
		kiloApiKey: envStr(env, "KILO_API_KEY", ""),
		openrouterBaseUrl: validateHttpUrl(openrouterBaseUrlRaw, "OPENROUTER_BASE_URL"),
		openrouterApiKey: envStr(env, "OPENROUTER_API_KEY", ""),
		providers,
		minCatalogRatio,
		fetchTimeoutMs: envInt(env, "RADAR_FETCH_TIMEOUT_MS", 20_000, 1_000),
		probeTimeoutMs: envInt(env, "RADAR_PROBE_TIMEOUT_MS", 20_000, 1_000, 60_000),
		probeConcurrency,
		probeFreshHours,
		allowStealthInCoding:
			hasFlag(argv, "allow-stealth") || envBool(env, "RADAR_ALLOW_STEALTH_CODING", false),
		allowTrainOnPromptsInCoding:
			hasFlag(argv, "allow-train-on-prompts") ||
			envBool(env, "RADAR_ALLOW_TRAIN_CODING", false),
		probeModels,
		dataDir,
		publicDir,
		readmePath,
		feedSiteUrl,
		historyRetentionDays: envInt(env, "RADAR_HISTORY_RETENTION_DAYS", 30, 1),
		maxEvents: envInt(env, "RADAR_MAX_EVENTS", 200, 10),
		dryRun: hasFlag(argv, "dry-run"),
	};
}

export function parseCli(
	argv: readonly string[] = Bun.argv.slice(2),
	env: Env = Bun.env,
): ParsedCli {
	const firstPositional = argv.find((arg) => !arg.startsWith("-"));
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
