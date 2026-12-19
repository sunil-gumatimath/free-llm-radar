import { readdir } from "node:fs/promises";
import { join } from "node:path";
import { kiloAdapter } from "./adapters/kilo";
import { openrouterAdapter } from "./adapters/openrouter";
import type { ProviderAdapter, ProviderName } from "./adapters/types";
import { parseCli, type RadarConfig, sanitizeErrorMessage } from "./config";
import { computeConsumerDrift, reconcileCatalog } from "./diff";
import { recordProbeSample } from "./health";
import { createProbeClient } from "./probes/client";
import { runLiveProbes } from "./probes/runner";
import { computeProfiles } from "./profiles";
import { emitBadges } from "./render/badge";
import { emitAllProvidersJson, emitProviderJson } from "./render/json";
import { updateReadmeTable } from "./render/readme";
import { emitRssFeed } from "./render/rss";
import { emitStatusPage } from "./render/site";
import {
	loadOverrides,
	loadState,
	loadTrackedConsumers,
	readJsonFile,
	saveHistorySnapshot,
	saveState,
} from "./state";
import type {
	ChangeEvent,
	ConsumerDriftReport,
	NormalizedCatalogEntry,
	ProviderState,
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

async function emitAllArtifacts(
	publicDir: string,
	readmePath: string,
	feedSiteUrl: string,
	providerStates: readonly ProviderState[],
): Promise<void> {
	const emitted: string[] = [];
	for (const providerState of providerStates) {
		const { providerPath, profilePaths } = await emitProviderJson(
			publicDir,
			providerState,
			providerState.provider === "kilo",
		);
		emitted.push(providerPath, ...profilePaths);
	}
	const { allPath, output: allOutput } = await emitAllProvidersJson(
		publicDir,
		providerStates,
	);
	emitted.push(allPath);
	emitted.push(await emitRssFeed(publicDir, providerStates, { siteUrl: feedSiteUrl }));
	emitted.push(...(await emitBadges(publicDir, allOutput)));
	emitted.push(await emitStatusPage(publicDir, allOutput));
	await updateReadmeTable(readmePath, providerStates);
	emitted.push(readmePath);

	console.log("\nArtifacts updated:");
	for (const filePath of emitted) {
		console.log(`  - ${filePath}`);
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
		`  Running double-gated live probes for ${adapter.name} (concurrency=${config.probeConcurrency}, timeout=${config.probeTimeoutMs}ms, skipFreshHours=${config.probeFreshHours})...`,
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

async function validatePublishedOutputs(publicDir: string): Promise<void> {
	const v1Dir = join(publicDir, "v1");
	const entries = await readdir(v1Dir);
	let checked = 0;

	for (const file of entries.sort()) {
		if (!file.endsWith(".json")) continue;
		const fullPath = join(v1Dir, file);
		const json = await readJsonFile<unknown>(fullPath);
		if (file === "all.json") {
			assertValid(validateAllProvidersOutput(json), `v1/${file}`);
		} else {
			assertValid(validateProviderOutput(json), `v1/${file}`);
		}
		checked += 1;
	}

	const profilesDir = join(v1Dir, "profiles");
	try {
		const profileFiles = await readdir(profilesDir);
		for (const file of profileFiles.sort()) {
			if (!file.endsWith(".json")) continue;
			const json = await readJsonFile<unknown>(join(profilesDir, file));
			assertValid(validateProfileOutput(json), `v1/profiles/${file}`);
			checked += 1;
		}
	} catch {
		// Profiles directory is optional if not yet emitted.
	}

	console.log(`Validated ${checked} JSON artifacts under ${v1Dir}.`);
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

	if (command === "discover" || command === "run") {
		const historyPaths: string[] = [];

		for (const providerName of config.providers) {
			const adapter = ADAPTERS[providerName];
			const { baseUrl, apiKey } = providerCredentials(providerName, config);
			console.log(`\nFetching ${adapter.name} catalog: ${baseUrl}/models`);
			const catalog = await adapter.fetchCatalog({
				baseUrl,
				apiKey,
				timeoutMs: config.fetchTimeoutMs,
			});

			const previous = state.providers[providerName] ?? null;
			const nowIso = new Date().toISOString();
			const { state: nextProviderState, newEvents } = reconcileCatalog({
				catalog,
				previousState: previous,
				overrides,
				nowIso,
				minCatalogRatio: config.minCatalogRatio,
				maxEvents: config.maxEvents,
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

			if (command === "run") {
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
			if (!config.dryRun) {
				historyPaths.push(
					await saveHistorySnapshot(
						config.dataDir,
						nextProviderState,
						newEvents,
						config.historyRetentionDays,
					),
				);
			}
		}

		if (config.dryRun) {
			console.log("\nDry run enabled — no files written.");
			return;
		}

		await saveState(config.dataDir, state);
		await emitAllArtifacts(
			config.publicDir,
			config.readmePath,
			config.feedSiteUrl,
			Object.values(state.providers),
		);
		for (const hp of historyPaths) {
			console.log(`  - ${hp}`);
		}
		return;
	}

	if (command === "probe") {
		let anyProbed = false;
		const historyPaths: string[] = [];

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
				`Fetching live ${adapter.name} catalog for cost gate: ${baseUrl}/models`,
			);
			const catalog = await adapter.fetchCatalog({
				baseUrl,
				apiKey,
				timeoutMs: config.fetchTimeoutMs,
			});
			const nowIso = new Date().toISOString();
			const { state: nextProviderState, newEvents } = reconcileCatalog({
				catalog,
				previousState: previous,
				overrides,
				nowIso,
				minCatalogRatio: config.minCatalogRatio,
				maxEvents: config.maxEvents,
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
			anyProbed = true;
			if (!config.dryRun) {
				historyPaths.push(
					await saveHistorySnapshot(
						config.dataDir,
						nextProviderState,
						newEvents,
						config.historyRetentionDays,
					),
				);
			}
		}

		if (!anyProbed || config.dryRun) {
			if (config.dryRun) console.log("\nDry run enabled — no files written.");
			return;
		}

		await saveState(config.dataDir, state);
		await emitAllArtifacts(
			config.publicDir,
			config.readmePath,
			config.feedSiteUrl,
			Object.values(state.providers),
		);
		for (const hp of historyPaths) console.log(`  - ${hp}`);
		return;
	}

	const providerStates = Object.values(state.providers);
	if (providerStates.length === 0) {
		throw new Error(
			`No persisted provider state found in ${config.dataDir}/state.json. Run "bun run radar:discover" first.`,
		);
	}

	if (command === "diff") {
		for (const providerState of providerStates.sort((a, b) =>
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

	// command === "build"
	for (const providerState of providerStates) {
		providerState.profiles = computeProfiles(providerState, {
			allowStealthInCoding: config.allowStealthInCoding,
			allowTrainOnPromptsInCoding: config.allowTrainOnPromptsInCoding,
			nowIso: new Date().toISOString(),
		});
	}
	await emitAllArtifacts(
		config.publicDir,
		config.readmePath,
		config.feedSiteUrl,
		providerStates,
	);
}

main().catch((error) => {
	const secrets = [Bun.env.KILO_API_KEY, Bun.env.OPENROUTER_API_KEY].filter(
		(s): s is string => Boolean(s),
	);
	console.error(`Error: ${sanitizeErrorMessage(error, secrets, 500)}`);
	process.exit(1);
});
