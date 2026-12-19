import { mkdir, readdir, rename, unlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import type {
	HistorySnapshot,
	OverridesFile,
	ProviderState,
	RadarState,
	TrackedConsumersFile,
} from "./types";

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

export async function loadState(dataDir: string): Promise<RadarState> {
	const existing = await readJsonFile<RadarState>(join(dataDir, "state.json"));
	if (!existing) {
		return { schemaVersion: 1, providers: {} };
	}
	if (existing.schemaVersion !== 1 || !existing.providers) {
		throw new Error(
			`Unsupported state.json format in ${dataDir} (expected schemaVersion: 1).`,
		);
	}
	return existing;
}

export async function saveState(dataDir: string, state: RadarState): Promise<void> {
	await writeJsonAtomic(join(dataDir, "state.json"), state);
}

export async function loadOverrides(dataDir: string): Promise<OverridesFile> {
	const existing = await readJsonFile<OverridesFile>(join(dataDir, "overrides.json"));
	if (!existing) {
		return { schemaVersion: 1, models: {}, seedRevoked: [] };
	}
	return {
		schemaVersion: 1,
		models: existing.models ?? {},
		seedRevoked: existing.seedRevoked ?? [],
	};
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
