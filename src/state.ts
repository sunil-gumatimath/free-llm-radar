import { mkdir, readdir, rename, rm, unlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import { isReservedId } from "./adapters/shared";
import type {
	HistorySnapshot,
	OverridesFile,
	ProviderState,
	RadarState,
	TrackedConsumersFile,
} from "./types";

const SAFE_PROVIDER_PATTERN = /^[a-z0-9][a-z0-9_-]{0,31}$/;
const VALID_KINDS = new Set([
	"chat",
	"moderation",
	"audio",
	"image",
	"embedding",
	"video",
	"router",
]);
const VALID_PRIVACY = new Set(["standard", "router", "stealth", "logged-upstream"]);
const VALID_REVOKED_REASONS = new Set(["flipped_paid", "removed_from_catalog"]);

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

export async function readJsonFile<T>(filePath: string): Promise<T | null> {
	try {
		const raw = await Bun.file(filePath).text();
		return JSON.parse(raw) as T;
	} catch (error) {
		if (isEnoent(error)) return null;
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

export async function replaceDirectoryAtomic(
	stageDir: string,
	targetDir: string,
): Promise<void> {
	const backupDir = `${targetDir}.bak-${process.pid}-${Date.now()}`;
	let hadExisting = false;
	try {
		await rename(targetDir, backupDir);
		hadExisting = true;
	} catch (error) {
		if (!isEnoent(error)) throw error;
	}

	try {
		await rename(stageDir, targetDir);
	} catch (error) {
		if (hadExisting) {
			await rename(backupDir, targetDir).catch(() => {});
		}
		throw error;
	}

	if (hadExisting) {
		await rm(backupDir, { recursive: true, force: true }).catch(() => {});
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
		if (typeof providerState.source !== "string" || !providerState.source.trim()) {
			throw new Error(`Invalid state.json: providers.${name}.source must be a string.`);
		}
		if (!isIsoString(providerState.lastRunAt)) {
			throw new Error(
				`Invalid state.json: providers.${name}.lastRunAt must be an ISO date.`,
			);
		}
		if (
			typeof providerState.lastCatalogCount !== "number" ||
			!Number.isFinite(providerState.lastCatalogCount) ||
			providerState.lastCatalogCount < 0
		) {
			throw new Error(
				`Invalid state.json: providers.${name}.lastCatalogCount must be a non-negative number.`,
			);
		}
		if (!isRecord(providerState.activeModels)) {
			throw new Error(
				`Invalid state.json: providers.${name}.activeModels must be an object.`,
			);
		}
		for (const [id, model] of Object.entries(providerState.activeModels)) {
			if (isReservedId(id) || !isRecord(model) || model.id !== id) {
				throw new Error(
					`Invalid state.json: providers.${name}.activeModels["${id}"] is malformed.`,
				);
			}
			if (typeof model.kind !== "string" || !VALID_KINDS.has(model.kind)) {
				throw new Error(
					`Invalid state.json: providers.${name}.activeModels["${id}"].kind is invalid.`,
				);
			}
			if (
				typeof model.privacyTier !== "string" ||
				!VALID_PRIVACY.has(model.privacyTier)
			) {
				throw new Error(
					`Invalid state.json: providers.${name}.activeModels["${id}"].privacyTier is invalid.`,
				);
			}
			if (typeof model.free !== "boolean") {
				throw new Error(
					`Invalid state.json: providers.${name}.activeModels["${id}"].free must be boolean.`,
				);
			}
		}
		if (!isRecord(providerState.revoked)) {
			throw new Error(`Invalid state.json: providers.${name}.revoked must be an object.`);
		}
		for (const [id, entry] of Object.entries(providerState.revoked)) {
			if (isReservedId(id) || !isRecord(entry) || entry.id !== id) {
				throw new Error(
					`Invalid state.json: providers.${name}.revoked["${id}"] is malformed.`,
				);
			}
			if (typeof entry.reason !== "string" || !VALID_REVOKED_REASONS.has(entry.reason)) {
				throw new Error(
					`Invalid state.json: providers.${name}.revoked["${id}"].reason is invalid.`,
				);
			}
		}
		if (!Array.isArray(providerState.events)) {
			throw new Error(`Invalid state.json: providers.${name}.events must be an array.`);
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
	const modelsRaw = raw.models ?? {};
	if (!isRecord(modelsRaw)) {
		throw new Error(`Invalid overrides.json: "models" must be an object.`);
	}
	for (const [id, ov] of Object.entries(modelsRaw)) {
		if (isReservedId(id) || !isRecord(ov)) {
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

	const seedRevoked = raw.seedRevoked ?? [];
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
	}

	return {
		schemaVersion: 1,
		models: modelsRaw as OverridesFile["models"],
		seedRevoked: seedRevoked as OverridesFile["seedRevoked"],
	};
}

export async function loadState(dataDir: string): Promise<RadarState> {
	const existing = await readJsonFile<unknown>(join(dataDir, "state.json"));
	if (!existing) {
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
	if (!existing) {
		return { schemaVersion: 1, models: {}, seedRevoked: [] };
	}
	return validateOverridesObject(existing, dataDir);
}

export async function loadTrackedConsumers(
	dataDir: string,
): Promise<TrackedConsumersFile> {
	const existing = await readJsonFile<TrackedConsumersFile>(
		join(dataDir, "tracked-consumers.json"),
	);
	if (!existing) {
		return { schemaVersion: 1, consumers: [] };
	}
	return {
		schemaVersion: 1,
		consumers: existing.consumers ?? [],
	};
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
