import { mkdir, readdir, rm } from "node:fs/promises";
import { dirname, join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { kiloAdapter } from "./adapters/kilo";
import { openrouterAdapter } from "./adapters/openrouter";
import type { ProviderAdapter, ProviderName } from "./adapters/types";
import {
	parseCli,
	type RadarConfig,
	sanitizeErrorMessage,
	stripUrlSensitiveParts,
} from "./config";
import { computeConsumerDrift, reclassifyProviderState, reconcileCatalog } from "./diff";
import { recordProbeSample } from "./health";
import { createProbeClient } from "./probes/client";
import { runLiveProbes } from "./probes/runner";
import { computeProfiles, PROFILE_NAMES } from "./profiles";
import { emitBadges } from "./render/badge";
import { emitAllProvidersJson, emitProviderJson } from "./render/json";
import { renderMultiProviderReadmeSection, replaceReadmeSection } from "./render/readme";
import { emitRssFeed } from "./render/rss";
import { emitStatusPage } from "./render/site";
import {
	commitPublicDirectory,
	loadOverrides,
	loadState,
	loadTrackedConsumers,
	type PublicCommitHandle,
	readJsonFile,
	saveHistorySnapshot,
	saveState,
	validateStateObject,
	writeTextAtomic,
} from "./state";
import type {
	AllProvidersOutput,
	ChangeEvent,
	ConsumerDriftReport,
	NormalizedCatalogEntry,
	ProfileOutput,
	ProviderOutput,
	ProviderState,
	RadarState,
} from "./types";
import {
	assertValid,
	validateAllProvidersOutput,
	validateProfileOutput,
	validateProviderOutput,
} from "./validate";

const ADAPTERS: Record<ProviderName, ProviderAdapter> = {
	kilo: kiloAdapter,
	openrouter: openrouterAdapter,
};

function allPersistedStates(state: RadarState): ProviderState[] {
	return Object.values(state.providers).sort((a, b) =>
		a.provider.localeCompare(b.provider),
	);
}

function providerCredentials(
	provider: ProviderName,
	config: RadarConfig,
): { baseUrl: string; apiKey: string } {
	if (provider === "openrouter") {
		return {
			baseUrl: config.openrouterBaseUrl,
			apiKey: config.openrouterApiKey,
		};
	}
	return {
		baseUrl: config.kiloBaseUrl,
		apiKey: config.kiloApiKey,
	};
}

function printEvents(label: string, events: readonly ChangeEvent[]): void {
	console.log(`${label}: ${events.length}`);
	for (const event of events) {
		console.log(`  - [${event.kind}] ${event.summary}`);
	}
}

function printConsumerDrift(reports: readonly ConsumerDriftReport[]): void {
	if (reports.length === 0) return;
	console.log("\nConsumer Drift Report:");
	for (const report of reports) {
		console.log(
			`\n  ${report.name} (verified ${report.verifiedAt}, default=${report.defaultModel} [${report.defaultModelStatus}]):`,
		);
		console.log(`    Still free: ${report.stillFree.length}`);
		if (report.flippedPaid.length > 0) {
			console.log(`    Flipped paid (${report.flippedPaid.length}):`);
			for (const entry of report.flippedPaid) {
				console.log(`      - ${entry.id}: ${entry.note}`);
			}
		}
		if (report.missingFromCatalog.length > 0) {
			console.log(`    Missing from catalog (${report.missingFromCatalog.length}):`);
			for (const entry of report.missingFromCatalog) {
				console.log(`      - ${entry.id}: ${entry.note}`);
			}
		}
		if (report.flaggedNonIdeal.length > 0) {
			console.log(`    Flagged non-ideal (${report.flaggedNonIdeal.length}):`);
			for (const entry of report.flaggedNonIdeal) {
				console.log(`      - ${entry.id}: ${entry.note}`);
			}
		}
		if (report.newFreeInCatalog.length > 0) {
			console.log(
				`    New/unlisted free chat models (${report.newFreeInCatalog.length}):`,
			);
			for (const id of report.newFreeInCatalog) {
				console.log(`      - ${id}`);
			}
		}
	}
}

function printProbeSummary(
	providerState: ProviderState,
	probedIds: readonly string[],
): void {
	if (probedIds.length === 0) return;
	console.log(`\nProbed ${providerState.provider} models (${probedIds.length}):`);
	for (const id of probedIds) {
		const model = providerState.activeModels[id];
		const probes = model?.probes;
		if (!model || !probes) continue;
		const flag = (ok: boolean, skipped?: boolean) =>
			skipped ? "skip" : ok ? "ok" : "FAIL";
		console.log(
			`  - ${id}: chat=${flag(probes.chatText.ok, probes.chatText.skipped)} tool=${flag(probes.toolCall.ok, probes.toolCall.skipped)} noReason=${flag(probes.reasoningDisableable.ok, probes.reasoningDisableable.skipped)} json=${flag(probes.jsonExtraction.ok, probes.jsonExtraction.skipped)} math=${flag(probes.financeMath.ok, probes.financeMath.skipped)}${probes.vision ? ` vision=${flag(probes.vision.ok, probes.vision.skipped)}` : ""} | 7d=${model.health?.successRate7d ?? "n/a"} p50=${model.health?.latencyP50Ms ?? "n/a"}ms`,
		);
	}
}

function printProfiles(providerState: ProviderState): void {
	const profiles = providerState.profiles;
	if (!profiles) return;
	console.log(`\nProfiles (${providerState.provider}):`);
	console.log(`  - coding-agent: ${profiles["coding-agent"].join(", ") || "(none)"}`);
	console.log(`  - finance-json: ${profiles["finance-json"].join(", ") || "(none)"}`);
	console.log(`  - fast-chat: ${profiles["fast-chat"].join(", ") || "(none)"}`);
}

async function commitAllArtifacts(options: {
	config: RadarConfig;
	state: RadarState;
	saveStateFile: boolean;
	providerStates: readonly ProviderState[];
	pendingHistory: ReadonlyArray<{ state: ProviderState; newEvents: ChangeEvent[] }>;
	nowIso: string;
}): Promise<void> {
	const { config, state, saveStateFile, providerStates, pendingHistory, nowIso } =
		options;
	if (providerStates.length === 0) {
		throw new Error("Refusing to publish zero provider states.");
	}

	// Stage and validate EVERY output before mutating any target file.
	const stageDir = join(
		dirname(config.publicDir),
		`.public-stage-${process.pid}-${Date.now()}`,
	);
	await mkdir(stageDir, { recursive: true });
	const buildOptions = {
		nowIso,
		maxProviderAgeHours: config.maxProviderAgeHours,
		allowStealthInCoding: config.allowStealthInCoding,
		allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
	};
	const emitted: string[] = [];
	let publicHandle: PublicCommitHandle | null = null;
	let stateBackup: Uint8Array | null = null;
	let hadState = false;
	let readmeBackup: string | null = null;
	let stateWritten = false;
	let readmeWritten = false;
	const statePath = join(config.dataDir, "state.json");

	try {
		const outputStates = providerStates.map((providerState) => ({
			...providerState,
			profiles: computeProfiles(providerState, buildOptions),
		}));
		for (const providerState of outputStates) {
			const { providerPath, profilePaths } = await emitProviderJson(
				stageDir,
				providerState,
				providerState.provider === "kilo",
				buildOptions,
			);
			emitted.push(providerPath, ...profilePaths);
		}
		const { allPath, output: allOutput } = await emitAllProvidersJson(
			stageDir,
			outputStates,
			buildOptions,
		);
		emitted.push(allPath);
		emitted.push(
			await emitRssFeed(stageDir, providerStates, { siteUrl: config.feedSiteUrl }),
		);
		emitted.push(...(await emitBadges(stageDir, allOutput)));
		emitted.push(await emitStatusPage(stageDir, allOutput));

		await validatePublishedOutputs(stageDir);

		const existingReadme = await Bun.file(config.readmePath).text();
		const nextReadme = replaceReadmeSection(
			existingReadme,
			renderMultiProviderReadmeSection(outputStates),
		);
		if (saveStateFile) {
			for (const outputState of outputStates) {
				state.providers[outputState.provider] = outputState;
			}
		}
		validateStateObject(state, config.dataDir);

		if (saveStateFile) {
			const sf = Bun.file(statePath);
			if (await sf.exists()) {
				hadState = true;
				stateBackup = new Uint8Array(await sf.arrayBuffer());
			}
		}
		readmeBackup = existingReadme;

		// Commit phase: state -> in-place atomic public/ -> README -> history.
		if (saveStateFile) {
			await saveState(config.dataDir, state);
			stateWritten = true;
		}
		publicHandle = await commitPublicDirectory(stageDir, config.publicDir);
		await writeTextAtomic(config.readmePath, nextReadme);
		readmeWritten = true;

		const historyPaths: string[] = [];
		for (const item of pendingHistory) {
			historyPaths.push(
				await saveHistorySnapshot(
					config.dataDir,
					item.state,
					item.newEvents,
					config.historyRetentionDays,
				),
			);
		}

		await publicHandle.finalize();
		console.log("\nArtifacts updated (staged, validated, and committed atomically):");
		for (const filePath of emitted) {
			console.log(`  - ${filePath.replace(stageDir, config.publicDir)}`);
		}
		console.log(`  - ${config.readmePath}`);
		for (const hp of historyPaths) {
			console.log(`  - ${hp}`);
		}
	} catch (error) {
		if (readmeWritten && readmeBackup !== null) {
			await writeTextAtomic(config.readmePath, readmeBackup).catch(() => {});
		}
		if (publicHandle) {
			await publicHandle.rollback().catch(() => {});
		}
		if (stateWritten) {
			if (hadState && stateBackup !== null) {
				await writeTextAtomic(statePath, new TextDecoder().decode(stateBackup)).catch(
					() => {},
				);
			} else {
				await rm(statePath, { force: true }).catch(() => {});
			}
		}
		await rm(stageDir, { recursive: true, force: true }).catch(() => {});
		throw error;
	}
}

async function applyProbes(
	adapter: ProviderAdapter,
	providerState: ProviderState,
	catalogById: ReadonlyMap<string, NormalizedCatalogEntry>,
	config: RadarConfig,
	apiKey: string,
	baseUrl: string,
	nowIso: string,
): Promise<string[]> {
	if (!apiKey) {
		console.log(
			`  ${adapter.apiKeyEnv} is not set — skipping live probes for ${adapter.name} (discovery-only fallback).`,
		);
		providerState.profiles = computeProfiles(providerState, {
			allowStealthInCoding: config.allowStealthInCoding,
			allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
			nowIso,
		});
		return [];
	}

	const client = createProbeClient({
		baseUrl,
		apiKey,
		timeoutMs: config.probeTimeoutMs,
		preferXApiKey: adapter.preferXApiKeyOnChat,
	});

	console.log(
		`  Running double-gated live probes for ${adapter.name} (concurrency=${config.probeConcurrency}, timeout=${config.probeTimeoutMs}ms, skipFreshHours=${config.probeFreshHours}, maxRequests=${config.probeMaxRequests})...`,
	);
	const { snapshots, skipped, incompleteIds, aborted, abortReason } = await runLiveProbes(
		{
			client,
			state: providerState,
			catalogById,
			nowIso,
			concurrency: config.probeConcurrency,
			skipFreshHours: config.probeFreshHours,
			onlyModelIds: config.probeModels,
			maxRequests: config.probeMaxRequests,
			maxDurationMs: config.probeMaxDurationMs,
		},
	);

	if (aborted) {
		console.warn(`  [abort] ${abortReason ?? "provider sweep aborted"}`);
	}
	for (const item of skipped) {
		console.log(`    - [skip] ${item.id}: ${item.reason}`);
	}

	const probedIds: string[] = [];
	for (const [id, snapshot] of snapshots) {
		const model = providerState.activeModels[id];
		if (!model) continue;
		if (incompleteIds.has(id)) {
			console.log(
				`    - [incomplete] ${id}: keeping prior snapshot and health unchanged (sweep abort, budget cap, or auth/billing error).`,
			);
			continue;
		}
		model.probes = snapshot;
		model.health = recordProbeSample(model, snapshot, nowIso);
		probedIds.push(id);
	}

	providerState.profiles = computeProfiles(providerState, {
		allowStealthInCoding: config.allowStealthInCoding,
		allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
		nowIso,
	});
	printProbeSummary(providerState, probedIds);
	printProfiles(providerState);
	return probedIds;
}

export async function validatePublishedOutputs(publicDir: string): Promise<number> {
	const v1Dir = join(publicDir, "v1");
	const entries = await readdir(v1Dir);
	const jsonFiles = entries.filter((f) => f.endsWith(".json")).sort();
	if (jsonFiles.length === 0) {
		throw new Error(`No JSON artifacts found under ${v1Dir}.`);
	}
	if (!jsonFiles.includes("all.json")) {
		throw new Error(`Missing required v1/all.json under ${v1Dir}.`);
	}

	let checked = 0;
	const providerOutputs = new Map<string, ProviderOutput>();
	let allOutput: AllProvidersOutput | null = null;

	for (const file of jsonFiles) {
		const fullPath = join(v1Dir, file);
		const json = await readJsonFile<unknown>(fullPath);
		if (file === "all.json") {
			assertValid(validateAllProvidersOutput(json), `v1/${file}`);
			allOutput = json as AllProvidersOutput;
		} else {
			assertValid(validateProviderOutput(json), `v1/${file}`);
			const parsed = json as ProviderOutput;
			const expectedName = file.slice(0, -".json".length);
			if (parsed.provider !== expectedName) {
				throw new Error(
					`Provider mismatch in v1/${file}: expected "${expectedName}", got "${parsed.provider}".`,
				);
			}
			providerOutputs.set(parsed.provider, parsed);
		}
		checked += 1;
	}
	if (providerOutputs.size === 0 || !allOutput) {
		throw new Error(`No provider JSON artifacts found under ${v1Dir}.`);
	}

	// Cross-file consistency: v1/<provider>.json set must match all.json.providers.
	const allProviderNames = Object.keys(allOutput.providers).sort();
	const fileProviderNames = [...providerOutputs.keys()].sort();
	if (!isDeepStrictEqual(allProviderNames, fileProviderNames)) {
		throw new Error(
			`Cross-file mismatch: v1/ provider files [${fileProviderNames.join(", ")}] do not match all.json.providers [${allProviderNames.join(", ")}].`,
		);
	}
	for (const [name, pOut] of providerOutputs) {
		if (!isDeepStrictEqual(pOut, allOutput.providers[name])) {
			throw new Error(
				`Cross-file mismatch: v1/${name}.json does not match all.json.providers.${name}.`,
			);
		}
	}

	// Profile JSONs are only emitted for providers that publish profiles (kilo
	// today). Require the directory + all 3 profile files only when a profiles
	// directory exists; a provider set without profile emitters must still pass.
	const profilesDir = join(v1Dir, "profiles");
	const profileDirExists = entries.includes("profiles");
	let profileFiles: string[] = [];
	if (profileDirExists) {
		profileFiles = (await readdir(profilesDir)).filter((f) => f.endsWith(".json"));
		const expectedProfiles = PROFILE_NAMES.map((name) => `${name}.json`).sort();
		for (const expected of expectedProfiles) {
			if (!profileFiles.includes(expected)) {
				throw new Error(`Missing required profile artifact v1/profiles/${expected}.`);
			}
		}
	}

	for (const file of profileFiles.sort()) {
		const json = await readJsonFile<unknown>(join(profilesDir, file));
		assertValid(validateProfileOutput(json), `v1/profiles/${file}`);
		const parsed = json as ProfileOutput;
		const expectedProfile = file.slice(0, -".json".length);
		if (parsed.profile !== expectedProfile) {
			throw new Error(
				`Profile mismatch in v1/profiles/${file}: expected "${expectedProfile}", got "${parsed.profile}".`,
			);
		}
		const owner = providerOutputs.get(parsed.provider);
		if (!owner) {
			throw new Error(
				`Cross-file mismatch: v1/profiles/${file} references missing provider "${parsed.provider}".`,
			);
		}
		if (
			parsed.generatedAt !== owner.generatedAt ||
			parsed.source !== owner.source ||
			!isDeepStrictEqual(parsed.models, owner.profiles[parsed.profile])
		) {
			throw new Error(
				`Cross-file mismatch: v1/profiles/${file} does not match v1/${parsed.provider}.json.`,
			);
		}
		const ownerById = new Map(owner.models.map((m) => [m.id, m]));
		for (const entry of parsed.entries) {
			if (!isDeepStrictEqual(entry, ownerById.get(entry.id))) {
				throw new Error(
					`Cross-file mismatch: v1/profiles/${file} entry "${entry.id}" differs from v1/${parsed.provider}.json.`,
				);
			}
		}
		checked += 1;
	}

	console.log(`Validated ${checked} JSON artifacts under ${v1Dir}.`);
	return checked;
}

async function main(): Promise<void> {
	const { command, config } = parseCli();

	if (command === "validate") {
		await validatePublishedOutputs(config.publicDir);
		return;
	}

	const state = await loadState(config.dataDir);
	const overrides = await loadOverrides(config.dataDir);
	const trackedConsumers = await loadTrackedConsumers(config.dataDir);
	const runNowIso = config.asOfIso ?? new Date().toISOString();

	if (command === "discover" || command === "run") {
		const pendingHistory: Array<{
			state: ProviderState;
			newEvents: ChangeEvent[];
		}> = [];

		for (const providerName of config.providers) {
			const adapter = ADAPTERS[providerName];
			const { baseUrl, apiKey } = providerCredentials(providerName, config);
			console.log(
				`\nFetching ${adapter.name} catalog: ${stripUrlSensitiveParts(`${baseUrl}/models`)}`,
			);
			const catalog = await adapter.fetchCatalog({
				baseUrl,
				apiKey,
				timeoutMs: config.fetchTimeoutMs,
			});

			const previous = state.providers[providerName] ?? null;
			const nowIso = config.asOfIso ?? new Date().toISOString();
			const { state: nextProviderState, newEvents } = reconcileCatalog({
				catalog,
				previousState: previous,
				overrides,
				nowIso,
				minCatalogRatio: config.minCatalogRatio,
				minFreeRatio: config.minFreeRatio,
				minFreeCount: config.minFreeCount,
				minCumulativeFreeRatio: config.minCumulativeFreeRatio,
				allowFreeCollapse: config.allowFreeCollapse,
				unsafeDisableCatalogGuard: config.unsafeDisableCatalogGuard,
				maxEvents: config.maxEvents,
				tombstoneRetentionDays: config.tombstoneRetentionDays,
			});

			const catalogById = new Map(catalog.entries.map((entry) => [entry.id, entry]));
			const activeCount = Object.keys(nextProviderState.activeModels).length;
			const revokedCount = Object.keys(nextProviderState.revoked).length;
			const pricingFallbackCount = Object.values(nextProviderState.activeModels).filter(
				(m) => m.freeSource === "pricing",
			).length;

			console.log(
				`Catalog (${providerName}): ${catalog.entries.length} total | ${activeCount} free active | ${revokedCount} revoked tombstones | ${pricingFallbackCount} pricing-fallback`,
			);
			printEvents(`New events (${providerName})`, newEvents);

			if (command === "run" && !config.dryRun) {
				await applyProbes(
					adapter,
					nextProviderState,
					catalogById,
					config,
					apiKey,
					baseUrl,
					nowIso,
				);
			} else {
				if (command === "run" && config.dryRun) {
					console.log(`  Dry run enabled — skipping live probes for ${adapter.name}.`);
				}
				nextProviderState.profiles = computeProfiles(nextProviderState, {
					allowStealthInCoding: config.allowStealthInCoding,
					allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
					nowIso,
				});
			}

			const driftReports = computeConsumerDrift(
				trackedConsumers.consumers,
				nextProviderState,
				catalogById,
			);
			printConsumerDrift(driftReports);

			state.providers[providerName] = nextProviderState;
			pendingHistory.push({ state: nextProviderState, newEvents });
		}

		if (config.dryRun) {
			console.log("\nDry run enabled — no probes executed and no files written.");
			return;
		}

		// Always emit ALL persisted providers so --providers=<subset> never deletes others.
		await commitAllArtifacts({
			config,
			state,
			saveStateFile: true,
			providerStates: allPersistedStates(state),
			pendingHistory,
			nowIso: runNowIso,
		});
		return;
	}

	if (command === "probe") {
		if (config.dryRun) {
			console.log("Dry run enabled — skipping live probes and all file writes.");
			return;
		}

		let anyProbed = false;
		const pendingHistory: Array<{
			state: ProviderState;
			newEvents: ChangeEvent[];
		}> = [];

		for (const providerName of config.providers) {
			const adapter = ADAPTERS[providerName];
			const { baseUrl, apiKey } = providerCredentials(providerName, config);
			if (!apiKey) {
				console.log(
					`${adapter.apiKeyEnv} is not set — skipping live probes for ${providerName} (discovery-only fallback).`,
				);
				continue;
			}
			const previous = state.providers[providerName] ?? null;
			console.log(
				`Fetching live ${adapter.name} catalog for cost gate: ${stripUrlSensitiveParts(`${baseUrl}/models`)}`,
			);
			const catalog = await adapter.fetchCatalog({
				baseUrl,
				apiKey,
				timeoutMs: config.fetchTimeoutMs,
			});
			const nowIso = config.asOfIso ?? new Date().toISOString();
			const { state: nextProviderState, newEvents } = reconcileCatalog({
				catalog,
				previousState: previous,
				overrides,
				nowIso,
				minCatalogRatio: config.minCatalogRatio,
				minFreeRatio: config.minFreeRatio,
				minFreeCount: config.minFreeCount,
				minCumulativeFreeRatio: config.minCumulativeFreeRatio,
				allowFreeCollapse: config.allowFreeCollapse,
				unsafeDisableCatalogGuard: config.unsafeDisableCatalogGuard,
				maxEvents: config.maxEvents,
				tombstoneRetentionDays: config.tombstoneRetentionDays,
			});
			const catalogById = new Map(catalog.entries.map((entry) => [entry.id, entry]));
			await applyProbes(
				adapter,
				nextProviderState,
				catalogById,
				config,
				apiKey,
				baseUrl,
				nowIso,
			);
			state.providers[providerName] = nextProviderState;
			pendingHistory.push({ state: nextProviderState, newEvents });
			anyProbed = true;
		}

		if (!anyProbed) return;

		await commitAllArtifacts({
			config,
			state,
			saveStateFile: true,
			providerStates: allPersistedStates(state),
			pendingHistory,
			nowIso: runNowIso,
		});
		return;
	}

	const configuredStates = config.providers
		.map((name) => state.providers[name])
		.filter((s): s is ProviderState => s !== undefined);

	if (configuredStates.length === 0) {
		throw new Error(
			`No persisted provider state found for [${config.providers.join(", ")}] in ${config.dataDir}/state.json. Run "bun run radar:discover" first.`,
		);
	}

	if (command === "diff") {
		for (const providerState of configuredStates.sort((a, b) =>
			a.provider.localeCompare(b.provider),
		)) {
			console.log(
				`\n${providerState.provider} snapshot: ${providerState.lastRunAt} (${providerState.lastCatalogCount} catalog total, ${Object.keys(providerState.activeModels).length} free active, ${Object.keys(providerState.revoked).length} revoked)`,
			);
			printEvents("Recent events", providerState.events.slice(0, 20));
			printProfiles(providerState);
			printConsumerDrift(computeConsumerDrift(trackedConsumers.consumers, providerState));
		}
		return;
	}

	// command === "build": reclassify ALL persisted active models using current
	// rules + wall-clock staleness (or explicit --as-of for deterministic CI checks)
	// so partial --providers never deletes other providers and stale profiles expire.
	let totalReclassified = 0;
	let stateNeedsSave = false;
	const persistedStates = allPersistedStates(state);
	const rebuiltStates: ProviderState[] = [];
	for (const providerState of persistedStates) {
		const { state: reclassified, changed } = reclassifyProviderState(
			providerState,
			overrides,
		);
		totalReclassified += changed;
		const previousProfiles = JSON.stringify(providerState.profiles ?? null);
		reclassified.profiles = computeProfiles(reclassified, {
			allowStealthInCoding: config.allowStealthInCoding,
			allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
			nowIso: runNowIso,
		});
		if (JSON.stringify(reclassified.profiles) !== previousProfiles) {
			stateNeedsSave = true;
		}
		state.providers[reclassified.provider] = reclassified;
		rebuiltStates.push(reclassified);
	}
	if (totalReclassified > 0) {
		console.log(
			`Reclassified ${totalReclassified} persisted model(s) under current rules.`,
		);
	}
	if (config.dryRun) {
		console.log("Dry run enabled — no files written.");
		return;
	}
	await commitAllArtifacts({
		config,
		state,
		saveStateFile: totalReclassified > 0 || stateNeedsSave,
		providerStates: rebuiltStates,
		pendingHistory: [],
		nowIso: runNowIso,
	});
}

if (import.meta.main) {
	main().catch((error) => {
		const secrets = [Bun.env.KILO_API_KEY, Bun.env.OPENROUTER_API_KEY].filter(
			(s): s is string => Boolean(s),
		);
		console.error(`Error: ${sanitizeErrorMessage(error, secrets, 500)}`);
		process.exit(1);
	});
}
