import { mkdir, readdir, rename, rm, unlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import { isReservedId } from "./adapters/shared";
import { validateServiceUrl } from "./config";
import type {
	HistorySnapshot,
	OverridesFile,
	ProviderState,
	RadarState,
	TrackedConsumer,
	TrackedConsumersFile,
} from "./types";

export const RADAR_MANIFEST_FILE = ".radar-manifest.json";

const SAFE_PROVIDER_PATTERN = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const VALID_KINDS = new Set([
	"chat",
	"moderation",
	"audio",
	"image",
	"embedding",
	"video",
	"router",
	"unknown",
]);
const VALID_PRIVACY = new Set(["standard", "router", "stealth", "logged-upstream"]);
const VALID_FREE_SOURCES = new Set(["isFree", "pricing"]);
const VALID_REVOKED_REASONS = new Set(["flipped_paid", "removed_from_catalog"]);
const VALID_EVENT_KINDS = new Set([
	"added",
	"removed",
	"flipped_paid",
	"reinstated",
	"capability_changed",
	"privacy_changed",
]);
const VALID_PROFILE_KEYS = ["coding-agent", "finance-json", "fast-chat"] as const;

export function assertSafeProviderName(provider: string): void {
	if (!SAFE_PROVIDER_PATTERN.test(provider) || isReservedId(provider)) {
		throw new Error(`Invalid provider name "${provider}".`);
	}
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isIsoString(value: unknown): value is string {
	return typeof value === "string" && Number.isFinite(Date.parse(value));
}

function isEnoent(error: unknown): boolean {
	return (
		typeof error === "object" &&
		error !== null &&
		"code" in error &&
		(error as { code?: string }).code === "ENOENT"
	);
}

export async function readJsonFile<T>(filePath: string): Promise<T | undefined> {
	try {
		const raw = await Bun.file(filePath).text();
		return JSON.parse(raw) as T;
	} catch (error) {
		if (isEnoent(error)) return undefined;
		throw new Error(
			`Failed to read JSON file ${filePath}: ${error instanceof Error ? error.message : String(error)}`,
		);
	}
}

export async function writeTextAtomic(filePath: string, content: string): Promise<void> {
	await mkdir(dirname(filePath), { recursive: true });
	const tmpPath = `${filePath}.tmp-${process.pid}-${Date.now()}`;
	await Bun.write(tmpPath, content);
	await rename(tmpPath, filePath);
}

export async function writeJsonAtomic(filePath: string, data: unknown): Promise<void> {
	await writeTextAtomic(filePath, `${JSON.stringify(data, null, 2)}\n`);
}

function isStringArray(value: unknown): value is string[] {
	return Array.isArray(value) && value.every((item) => typeof item === "string");
}

function isFiniteNonNeg(value: unknown): value is number {
	return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function isSafeSourceString(source: string): boolean {
	if (!source.trim()) return false;
	if (/^https?:\/\//i.test(source)) {
		try {
			validateServiceUrl(source, "source");
			return true;
		} catch {
			return false;
		}
	}
	// Reject dangerous URL schemes (javascript:, data:, file:, ftp:, etc.)
	if (/^[a-z][a-z0-9+.-]*:/i.test(source) && !/^fixture:\/\//i.test(source)) {
		return false;
	}
	return true;
}

function isSafeRelativeManifestPath(relPath: string): boolean {
	if (!relPath || relPath.includes("\0") || relPath.includes("\\")) return false;
	if (relPath.startsWith("/") || /^[a-zA-Z]:/.test(relPath)) return false;
	const parts = relPath.split("/");
	return parts.every((part) => part.length > 0 && part !== "." && part !== "..");
}

async function listRelativeFiles(rootDir: string, prefix = ""): Promise<string[]> {
	let entries: import("node:fs").Dirent[];
	try {
		entries = await readdir(rootDir, { withFileTypes: true });
	} catch (error) {
		if (isEnoent(error)) return [];
		throw error;
	}
	const out: string[] = [];
	for (const entry of entries) {
		const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
		if (entry.isDirectory()) {
			out.push(...(await listRelativeFiles(join(rootDir, entry.name), rel)));
		} else if (entry.isFile()) {
			out.push(rel);
		}
	}
	return out.sort();
}

function isLegacyGeneratedPath(relPath: string): boolean {
	if (relPath === "feed.xml" || relPath === "index.html" || relPath === "badge.json") {
		return true;
	}
	if (relPath === "badge.svg" || /^badge-[a-z0-9][a-z0-9_-]{0,31}\.svg$/.test(relPath)) {
		return true;
	}
	if (/^v1\/[a-z0-9][a-z0-9_-]{0,31}\.json$/.test(relPath)) return true;
	if (/^v1\/profiles\/(coding-agent|finance-json|fast-chat)\.json$/.test(relPath)) {
		return true;
	}
	return false;
}

async function pruneEmptySubdirs(rootDir: string, dir = rootDir): Promise<void> {
	let entries: import("node:fs").Dirent[];
	try {
		entries = await readdir(dir, { withFileTypes: true });
	} catch (error) {
		if (isEnoent(error)) return;
		throw error;
	}
	for (const entry of entries) {
		if (entry.isDirectory()) {
			await pruneEmptySubdirs(rootDir, join(dir, entry.name));
		}
	}
	if (dir !== rootDir) {
		const remaining = await readdir(dir).catch(() => ["keep"]);
		if (remaining.length === 0) {
			await rm(dir, { recursive: true, force: true }).catch(() => {});
		}
	}
}

export interface PublicCommitHandle {
	generatedFiles: string[];
	rollback(): Promise<void>;
	finalize(): Promise<void>;
}

/**
 * Crash-safe, manifest-preserving publish into `targetDir`:
 * - Never renames or deletes `targetDir` itself.
 * - Never touches non-generated user files (e.g. `CNAME`, `.nojekyll`).
 * - Atomically replaces each generated file via temp-file + `rename()`.
 * - Prunes orphaned previously-generated files only after new files succeed,
 *   writing `.radar-manifest.json` last.
 * - Returns `rollback()` / `finalize()` so multi-target commits can roll back.
 */
export async function commitPublicDirectory(
	stageDir: string,
	targetDir: string,
): Promise<PublicCommitHandle> {
	const newFiles = (await listRelativeFiles(stageDir)).filter(
		(f) => f !== RADAR_MANIFEST_FILE,
	);
	for (const rel of newFiles) {
		if (!isSafeRelativeManifestPath(rel)) {
			throw new Error(`Unsafe generated relative path "${rel}".`);
		}
	}
	const newFileSet = new Set(newFiles);

	const manifestPath = join(targetDir, RADAR_MANIFEST_FILE);
	const rawManifest = await readJsonFile<unknown>(manifestPath);
	let oldFiles: string[];
	if (rawManifest !== undefined) {
		if (
			!isRecord(rawManifest) ||
			rawManifest.schemaVersion !== 1 ||
			!isStringArray(rawManifest.files)
		) {
			throw new Error(`Invalid ${RADAR_MANIFEST_FILE} in ${targetDir}.`);
		}
		for (const rel of rawManifest.files) {
			if (!isSafeRelativeManifestPath(rel)) {
				throw new Error(`Unsafe path "${rel}" in ${RADAR_MANIFEST_FILE}.`);
			}
		}
		oldFiles = rawManifest.files;
	} else {
		oldFiles = (await listRelativeFiles(targetDir)).filter(isLegacyGeneratedPath);
	}

	const orphans = oldFiles.filter((f) => !newFileSet.has(f));
	const allAffected = [...new Set([...newFiles, ...orphans, RADAR_MANIFEST_FILE])];

	const backups = new Map<string, Uint8Array | null>();
	for (const rel of allAffected) {
		const file = Bun.file(join(targetDir, rel));
		if (await file.exists()) {
			backups.set(rel, new Uint8Array(await file.arrayBuffer()));
		} else {
			backups.set(rel, null);
		}
	}

	const rollback = async (): Promise<void> => {
		for (const [rel, prevBytes] of backups) {
			const dest = join(targetDir, rel);
			if (prevBytes === null) {
				await unlink(dest).catch(() => {});
			} else {
				await mkdir(dirname(dest), { recursive: true });
				const tmp = `${dest}.rollback-${process.pid}-${Date.now()}`;
				await Bun.write(tmp, prevBytes);
				await rename(tmp, dest);
			}
		}
		await pruneEmptySubdirs(targetDir);
	};

	const finalize = async (): Promise<void> => {
		backups.clear();
		await rm(stageDir, { recursive: true, force: true }).catch(() => {});
	};

	await mkdir(targetDir, { recursive: true });
	try {
		for (const rel of newFiles) {
			const bytes = new Uint8Array(await Bun.file(join(stageDir, rel)).arrayBuffer());
			const dest = join(targetDir, rel);
			await mkdir(dirname(dest), { recursive: true });
			const tmp = `${dest}.tmp-${process.pid}-${Date.now()}`;
			await Bun.write(tmp, bytes);
			await rename(tmp, dest);
		}
		for (const rel of orphans) {
			await unlink(join(targetDir, rel)).catch((error) => {
				if (!isEnoent(error)) throw error;
			});
		}
		await pruneEmptySubdirs(targetDir);
		await writeJsonAtomic(manifestPath, {
			schemaVersion: 1,
			files: newFiles,
		});
	} catch (error) {
		await rollback().catch(() => {});
		throw error;
	}

	return { generatedFiles: newFiles, rollback, finalize };
}

export async function replaceDirectoryAtomic(
	stageDir: string,
	targetDir: string,
): Promise<void> {
	const handle = await commitPublicDirectory(stageDir, targetDir);
	await handle.finalize();
}

function validateProbeOutcomeState(value: unknown, label: string): void {
	if (!isRecord(value) || typeof value.ok !== "boolean") {
		throw new Error(`Invalid state.json: ${label} must be an object with boolean ok.`);
	}
	if (value.latencyMs !== undefined && !isFiniteNonNeg(value.latencyMs)) {
		throw new Error(`Invalid state.json: ${label}.latencyMs must be non-negative.`);
	}
	if (
		value.score !== undefined &&
		(typeof value.score !== "number" ||
			!Number.isFinite(value.score) ||
			value.score < 0 ||
			value.score > 1)
	) {
		throw new Error(`Invalid state.json: ${label}.score must be in [0, 1].`);
	}
}

function validateHealthState(value: unknown, label: string): void {
	if (!isRecord(value)) {
		throw new Error(`Invalid state.json: ${label} must be an object.`);
	}
	if (!Array.isArray(value.samples)) {
		throw new Error(`Invalid state.json: ${label}.samples must be an array.`);
	}
	for (let i = 0; i < value.samples.length; i++) {
		const s = value.samples[i];
		if (!isRecord(s) || !isIsoString(s.at) || typeof s.ok !== "boolean") {
			throw new Error(`Invalid state.json: ${label}.samples[${i}] is malformed.`);
		}
	}
	if (!isFiniteNonNeg(value.consecutiveFailures)) {
		throw new Error(`Invalid state.json: ${label}.consecutiveFailures is invalid.`);
	}
	if (
		value.successRate7d !== null &&
		value.successRate7d !== undefined &&
		(typeof value.successRate7d !== "number" ||
			!Number.isFinite(value.successRate7d) ||
			value.successRate7d < 0 ||
			value.successRate7d > 1)
	) {
		throw new Error(`Invalid state.json: ${label}.successRate7d must be in [0, 1].`);
	}
	if (
		value.rateLimitHits7d !== null &&
		value.rateLimitHits7d !== undefined &&
		!isFiniteNonNeg(value.rateLimitHits7d)
	) {
		throw new Error(`Invalid state.json: ${label}.rateLimitHits7d is invalid.`);
	}
	const p50 = value.latencyP50Ms;
	const p95 = value.latencyP95Ms;
	if (p50 !== null && p50 !== undefined && !isFiniteNonNeg(p50)) {
		throw new Error(`Invalid state.json: ${label}.latencyP50Ms is invalid.`);
	}
	if (p95 !== null && p95 !== undefined && !isFiniteNonNeg(p95)) {
		throw new Error(`Invalid state.json: ${label}.latencyP95Ms is invalid.`);
	}
	if (typeof p50 === "number" && typeof p95 === "number" && p95 < p50) {
		throw new Error(`Invalid state.json: ${label}.latencyP95Ms must be >= latencyP50Ms.`);
	}
}

export function validateStateObject(raw: unknown, dataDir: string): RadarState {
	if (!isRecord(raw) || raw.schemaVersion !== 1 || !isRecord(raw.providers)) {
		throw new Error(
			`Unsupported state.json format in ${dataDir} (expected schemaVersion: 1 and providers object).`,
		);
	}
	for (const [name, providerState] of Object.entries(raw.providers)) {
		assertSafeProviderName(name);
		if (!isRecord(providerState)) {
			throw new Error(`Invalid state.json: providers.${name} must be an object.`);
		}
		if (providerState.provider !== name) {
			throw new Error(
				`Invalid state.json: providers.${name}.provider mismatch ("${String(providerState.provider)}").`,
			);
		}
		if (
			typeof providerState.source !== "string" ||
			!isSafeSourceString(providerState.source)
		) {
			throw new Error(
				`Invalid state.json: providers.${name}.source must be a safe URL or identifier.`,
			);
		}
		if (!isIsoString(providerState.lastRunAt)) {
			throw new Error(
				`Invalid state.json: providers.${name}.lastRunAt must be an ISO date.`,
			);
		}
		if (!isFiniteNonNeg(providerState.lastCatalogCount)) {
			throw new Error(
				`Invalid state.json: providers.${name}.lastCatalogCount must be a non-negative number.`,
			);
		}
		if (
			providerState.peakCatalogCount !== undefined &&
			!isFiniteNonNeg(providerState.peakCatalogCount)
		) {
			throw new Error(
				`Invalid state.json: providers.${name}.peakCatalogCount must be a non-negative number.`,
			);
		}
		if (
			providerState.peakFreeCount !== undefined &&
			!isFiniteNonNeg(providerState.peakFreeCount)
		) {
			throw new Error(
				`Invalid state.json: providers.${name}.peakFreeCount must be a non-negative number.`,
			);
		}
		if (!isRecord(providerState.activeModels)) {
			throw new Error(
				`Invalid state.json: providers.${name}.activeModels must be an object.`,
			);
		}
		const activeIds = new Set<string>();
		for (const [id, model] of Object.entries(providerState.activeModels)) {
			const mLabel = `providers.${name}.activeModels["${id}"]`;
			if (isReservedId(id) || !id.trim() || !isRecord(model) || model.id !== id) {
				throw new Error(`Invalid state.json: ${mLabel} is malformed.`);
			}
			if (
				typeof model.qualifiedId !== "string" ||
				model.qualifiedId !== `${name}/${id}`
			) {
				throw new Error(`Invalid state.json: ${mLabel}.qualifiedId is invalid.`);
			}
			if (typeof model.kind !== "string" || !VALID_KINDS.has(model.kind)) {
				throw new Error(`Invalid state.json: ${mLabel}.kind is invalid.`);
			}
			if (
				typeof model.privacyTier !== "string" ||
				!VALID_PRIVACY.has(model.privacyTier)
			) {
				throw new Error(`Invalid state.json: ${mLabel}.privacyTier is invalid.`);
			}
			if (typeof model.free !== "boolean") {
				throw new Error(`Invalid state.json: ${mLabel}.free must be boolean.`);
			}
			if (
				typeof model.freeSource !== "string" ||
				!VALID_FREE_SOURCES.has(model.freeSource)
			) {
				throw new Error(`Invalid state.json: ${mLabel}.freeSource is invalid.`);
			}
			if (typeof model.toolOnly !== "boolean") {
				throw new Error(`Invalid state.json: ${mLabel}.toolOnly must be boolean.`);
			}
			if (model.name !== undefined && typeof model.name !== "string") {
				throw new Error(`Invalid state.json: ${mLabel}.name must be string.`);
			}
			if (model.description !== undefined && typeof model.description !== "string") {
				throw new Error(`Invalid state.json: ${mLabel}.description must be string.`);
			}
			if (model.notes !== undefined && typeof model.notes !== "string") {
				throw new Error(`Invalid state.json: ${mLabel}.notes must be string.`);
			}
			if (
				model.contextLength !== undefined &&
				(!isFiniteNonNeg(model.contextLength) || model.contextLength <= 0)
			) {
				throw new Error(`Invalid state.json: ${mLabel}.contextLength is invalid.`);
			}
			if (
				model.maxOutput !== undefined &&
				(!isFiniteNonNeg(model.maxOutput) || model.maxOutput <= 0)
			) {
				throw new Error(`Invalid state.json: ${mLabel}.maxOutput is invalid.`);
			}
			if (!isIsoString(model.firstSeenAt) || !isIsoString(model.lastSeenAt)) {
				throw new Error(
					`Invalid state.json: ${mLabel}.firstSeenAt/lastSeenAt must be ISO dates.`,
				);
			}
			if (!isStringArray(model.tags)) {
				throw new Error(`Invalid state.json: ${mLabel}.tags must be string[].`);
			}
			if (!isRecord(model.advertised)) {
				throw new Error(`Invalid state.json: ${mLabel}.advertised must be an object.`);
			}
			if (
				typeof model.advertised.tools !== "boolean" ||
				typeof model.advertised.vision !== "boolean" ||
				!isStringArray(model.advertised.inputModalities) ||
				!isStringArray(model.advertised.outputModalities) ||
				!isStringArray(model.advertised.supportedParameters)
			) {
				throw new Error(`Invalid state.json: ${mLabel}.advertised is malformed.`);
			}
			if (
				model.advertised.mayTrainOnYourPrompts !== undefined &&
				typeof model.advertised.mayTrainOnYourPrompts !== "boolean"
			) {
				throw new Error(
					`Invalid state.json: ${mLabel}.advertised.mayTrainOnYourPrompts must be boolean.`,
				);
			}
			for (const key of [
				"reasoning",
				"reasoningEffort",
				"structuredOutputs",
				"responseFormat",
				"toolOnlyHint",
			] as const) {
				const optional = model.advertised[key];
				if (optional !== undefined && typeof optional !== "boolean") {
					throw new Error(
						`Invalid state.json: ${mLabel}.advertised.${key} must be boolean.`,
					);
				}
			}
			if (
				model.advertised.tokenizer !== undefined &&
				typeof model.advertised.tokenizer !== "string"
			) {
				throw new Error(
					`Invalid state.json: ${mLabel}.advertised.tokenizer must be string.`,
				);
			}
			if (
				model.advertised.autoRoutingModels !== undefined &&
				!isStringArray(model.advertised.autoRoutingModels)
			) {
				throw new Error(
					`Invalid state.json: ${mLabel}.advertised.autoRoutingModels must be string[].`,
				);
			}
			if (model.probes !== undefined && model.probes !== null) {
				if (!isRecord(model.probes) || !isIsoString(model.probes.lastProbedAt)) {
					throw new Error(`Invalid state.json: ${mLabel}.probes is malformed.`);
				}
				for (const key of [
					"chatText",
					"toolCall",
					"reasoningDisableable",
					"jsonExtraction",
					"financeMath",
				]) {
					validateProbeOutcomeState(model.probes[key], `${mLabel}.probes.${key}`);
				}
				if (model.probes.vision !== undefined) {
					validateProbeOutcomeState(model.probes.vision, `${mLabel}.probes.vision`);
				}
			}
			if (model.health !== undefined) {
				validateHealthState(model.health, `${mLabel}.health`);
			}
			activeIds.add(id);
		}
		if (!isRecord(providerState.revoked)) {
			throw new Error(`Invalid state.json: providers.${name}.revoked must be an object.`);
		}
		for (const [id, entry] of Object.entries(providerState.revoked)) {
			const rLabel = `providers.${name}.revoked["${id}"]`;
			if (isReservedId(id) || !id.trim() || !isRecord(entry) || entry.id !== id) {
				throw new Error(`Invalid state.json: ${rLabel} is malformed.`);
			}
			if (activeIds.has(id)) {
				throw new Error(`Invalid state.json: ${rLabel} is both active and revoked.`);
			}
			if (
				typeof entry.qualifiedId !== "string" ||
				entry.qualifiedId !== `${name}/${id}`
			) {
				throw new Error(`Invalid state.json: ${rLabel}.qualifiedId is invalid.`);
			}
			if (typeof entry.reason !== "string" || !VALID_REVOKED_REASONS.has(entry.reason)) {
				throw new Error(`Invalid state.json: ${rLabel}.reason is invalid.`);
			}
			if (!isIsoString(entry.detectedAt)) {
				throw new Error(`Invalid state.json: ${rLabel}.detectedAt must be an ISO date.`);
			}
			if (typeof entry.looksFreeBySuffix !== "boolean") {
				throw new Error(
					`Invalid state.json: ${rLabel}.looksFreeBySuffix must be boolean.`,
				);
			}
			if (entry.note !== undefined && typeof entry.note !== "string") {
				throw new Error(`Invalid state.json: ${rLabel}.note must be string.`);
			}
		}
		if (providerState.profiles !== undefined) {
			if (!isRecord(providerState.profiles)) {
				throw new Error(
					`Invalid state.json: providers.${name}.profiles must be an object.`,
				);
			}
			for (const pk of VALID_PROFILE_KEYS) {
				if (!isStringArray(providerState.profiles[pk])) {
					throw new Error(
						`Invalid state.json: providers.${name}.profiles.${pk} must be string[].`,
					);
				}
			}
		}
		if (!Array.isArray(providerState.events)) {
			throw new Error(`Invalid state.json: providers.${name}.events must be an array.`);
		}
		for (let i = 0; i < providerState.events.length; i++) {
			const ev = providerState.events[i];
			if (
				!isRecord(ev) ||
				typeof ev.id !== "string" ||
				typeof ev.kind !== "string" ||
				!VALID_EVENT_KINDS.has(ev.kind) ||
				typeof ev.provider !== "string" ||
				typeof ev.modelId !== "string" ||
				typeof ev.qualifiedId !== "string" ||
				!isIsoString(ev.detectedAt) ||
				typeof ev.summary !== "string"
			) {
				throw new Error(
					`Invalid state.json: providers.${name}.events[${i}] is malformed.`,
				);
			}
			if (ev.provider !== name) {
				throw new Error(
					`Invalid state.json: providers.${name}.events[${i}].provider is invalid.`,
				);
			}
			if (ev.qualifiedId !== `${name}/${ev.modelId}`) {
				throw new Error(
					`Invalid state.json: providers.${name}.events[${i}].qualifiedId is invalid.`,
				);
			}
		}
	}
	return raw as unknown as RadarState;
}

export function validateOverridesObject(raw: unknown, dataDir: string): OverridesFile {
	if (!isRecord(raw) || raw.schemaVersion !== 1) {
		throw new Error(
			`Unsupported overrides.json format in ${dataDir} (expected schemaVersion: 1).`,
		);
	}
	const modelsRaw = raw.models === undefined ? {} : raw.models;
	if (!isRecord(modelsRaw)) {
		throw new Error(`Invalid overrides.json: "models" must be an object.`);
	}
	for (const [id, ov] of Object.entries(modelsRaw)) {
		if (isReservedId(id) || !id.trim() || !isRecord(ov)) {
			throw new Error(`Invalid overrides.json: models["${id}"] must be an object.`);
		}
		if (
			ov.kind !== undefined &&
			(typeof ov.kind !== "string" || !VALID_KINDS.has(ov.kind))
		) {
			throw new Error(`Invalid overrides.json: models["${id}"].kind is invalid.`);
		}
		if (
			ov.privacyTier !== undefined &&
			(typeof ov.privacyTier !== "string" || !VALID_PRIVACY.has(ov.privacyTier))
		) {
			throw new Error(`Invalid overrides.json: models["${id}"].privacyTier is invalid.`);
		}
		if (ov.toolOnly !== undefined && typeof ov.toolOnly !== "boolean") {
			throw new Error(
				`Invalid overrides.json: models["${id}"].toolOnly must be boolean.`,
			);
		}
		if (ov.notes !== undefined && typeof ov.notes !== "string") {
			throw new Error(`Invalid overrides.json: models["${id}"].notes must be string.`);
		}
		if (
			ov.tags !== undefined &&
			(!Array.isArray(ov.tags) || !ov.tags.every((t) => typeof t === "string"))
		) {
			throw new Error(`Invalid overrides.json: models["${id}"].tags must be string[].`);
		}
	}

	const seedRevoked = raw.seedRevoked === undefined ? [] : raw.seedRevoked;
	if (!Array.isArray(seedRevoked)) {
		throw new Error(`Invalid overrides.json: "seedRevoked" must be an array.`);
	}
	for (let i = 0; i < seedRevoked.length; i++) {
		const entry = seedRevoked[i];
		if (
			!isRecord(entry) ||
			typeof entry.id !== "string" ||
			!entry.id.trim() ||
			isReservedId(entry.id)
		) {
			throw new Error(`Invalid overrides.json: seedRevoked[${i}].id is invalid.`);
		}
		if (typeof entry.reason !== "string" || !VALID_REVOKED_REASONS.has(entry.reason)) {
			throw new Error(`Invalid overrides.json: seedRevoked[${i}].reason is invalid.`);
		}
		if (!isIsoString(entry.detectedAt)) {
			throw new Error(
				`Invalid overrides.json: seedRevoked[${i}].detectedAt must be an ISO date.`,
			);
		}
		if (entry.qualifiedId !== undefined && typeof entry.qualifiedId !== "string") {
			throw new Error(
				`Invalid overrides.json: seedRevoked[${i}].qualifiedId must be a string.`,
			);
		}
		if (
			entry.looksFreeBySuffix !== undefined &&
			typeof entry.looksFreeBySuffix !== "boolean"
		) {
			throw new Error(
				`Invalid overrides.json: seedRevoked[${i}].looksFreeBySuffix must be boolean.`,
			);
		}
		if (entry.note !== undefined && typeof entry.note !== "string") {
			throw new Error(`Invalid overrides.json: seedRevoked[${i}].note must be string.`);
		}
	}

	return {
		schemaVersion: 1,
		models: modelsRaw as OverridesFile["models"],
		seedRevoked: seedRevoked as OverridesFile["seedRevoked"],
	};
}

export function validateTrackedConsumersObject(
	raw: unknown,
	dataDir: string,
): TrackedConsumersFile {
	if (!isRecord(raw) || raw.schemaVersion !== 1 || !Array.isArray(raw.consumers)) {
		throw new Error(
			"Unsupported tracked-consumers.json format in " +
				dataDir +
				" (expected schemaVersion: 1 and consumers array).",
		);
	}
	const consumers: TrackedConsumer[] = [];
	for (let i = 0; i < raw.consumers.length; i++) {
		const consumer = raw.consumers[i];
		const label = `Invalid tracked-consumers.json: consumers[${i}]`;
		if (!isRecord(consumer)) throw new Error(`${label} must be an object.`);
		if (typeof consumer.name !== "string" || !consumer.name.trim()) {
			throw new Error(`${label}.name must be a non-empty string.`);
		}
		if (typeof consumer.provider !== "string") {
			throw new Error(`${label}.provider must be a string.`);
		}
		try {
			assertSafeProviderName(consumer.provider);
		} catch (error) {
			throw new Error(
				`${label}.provider: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
		if (!isIsoString(consumer.verifiedAt)) {
			throw new Error(`${label}.verifiedAt must be an ISO date.`);
		}
		if (typeof consumer.source !== "string" || !isSafeSourceString(consumer.source)) {
			throw new Error(`${label}.source must be a safe non-empty string.`);
		}
		if (typeof consumer.defaultModel !== "string" || !consumer.defaultModel.trim()) {
			throw new Error(`${label}.defaultModel must be a non-empty string.`);
		}
		if (typeof consumer.requireStandardPrivacy !== "boolean") {
			throw new Error(`${label}.requireStandardPrivacy must be boolean.`);
		}
		if (!isStringArray(consumer.models)) {
			throw new Error(`${label}.models must be string[].`);
		}
		consumers.push({
			name: consumer.name,
			provider: consumer.provider,
			verifiedAt: consumer.verifiedAt,
			source: consumer.source,
			defaultModel: consumer.defaultModel,
			requireStandardPrivacy: consumer.requireStandardPrivacy,
			models: consumer.models,
		});
	}
	return { schemaVersion: 1, consumers };
}

export async function loadState(dataDir: string): Promise<RadarState> {
	const existing = await readJsonFile<unknown>(join(dataDir, "state.json"));
	if (existing === undefined) {
		return { schemaVersion: 1, providers: {} };
	}
	return validateStateObject(existing, dataDir);
}

export async function saveState(dataDir: string, state: RadarState): Promise<void> {
	validateStateObject(state, dataDir);
	await writeJsonAtomic(join(dataDir, "state.json"), state);
}

export async function loadOverrides(dataDir: string): Promise<OverridesFile> {
	const existing = await readJsonFile<unknown>(join(dataDir, "overrides.json"));
	if (existing === undefined) {
		return { schemaVersion: 1, models: {}, seedRevoked: [] };
	}
	return validateOverridesObject(existing, dataDir);
}

export async function loadTrackedConsumers(
	dataDir: string,
): Promise<TrackedConsumersFile> {
	const existing = await readJsonFile<unknown>(join(dataDir, "tracked-consumers.json"));
	if (existing === undefined) {
		return { schemaVersion: 1, consumers: [] };
	}
	return validateTrackedConsumersObject(existing, dataDir);
}

export async function saveHistorySnapshot(
	dataDir: string,
	providerState: ProviderState,
	newEvents: HistorySnapshot["events"],
	retentionDays = 30,
): Promise<string> {
	assertSafeProviderName(providerState.provider);
	const date = providerState.lastRunAt.slice(0, 10);
	const historyDir = join(dataDir, "history");
	const snapshotPath = join(historyDir, `${providerState.provider}-${date}.json`);
	const existing = await readJsonFile<HistorySnapshot>(snapshotPath);

	const mergedEventMap = new Map<string, HistorySnapshot["events"][number]>();
	for (const ev of [...newEvents, ...(existing?.events ?? [])]) {
		mergedEventMap.set(ev.id, ev);
	}

	const snapshot: HistorySnapshot = {
		schemaVersion: 1,
		date,
		capturedAt: providerState.lastRunAt,
		provider: providerState.provider,
		source: providerState.source,
		catalogCount: providerState.lastCatalogCount,
		freeIds: Object.keys(providerState.activeModels).sort(),
		revokedIds: Object.keys(providerState.revoked).sort(),
		events: [...mergedEventMap.values()].sort((a, b) =>
			b.detectedAt.localeCompare(a.detectedAt),
		),
	};

	await writeJsonAtomic(snapshotPath, snapshot);
	await pruneHistory(historyDir, date, retentionDays);
	return snapshotPath;
}

async function pruneHistory(
	historyDir: string,
	currentDate: string,
	retentionDays: number,
): Promise<void> {
	let files: string[];
	try {
		files = await readdir(historyDir);
	} catch (error) {
		if (isEnoent(error)) return;
		throw error;
	}

	const cutoffMs =
		Date.parse(`${currentDate}T00:00:00.000Z`) - retentionDays * 86_400_000;
	for (const file of files) {
		const match = /^(?:[a-z0-9_-]+-)?(\d{4}-\d{2}-\d{2})\.json$/i.exec(file);
		if (!match) continue;
		const fileMs = Date.parse(`${match[1]}T00:00:00.000Z`);
		if (Number.isFinite(fileMs) && fileMs < cutoffMs) {
			await unlink(join(historyDir, file)).catch(() => {});
		}
	}
}
