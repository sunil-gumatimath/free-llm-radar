import { join } from "node:path";
import { stripUrlSensitiveParts } from "../config";
import { computeProfiles, PROFILE_NAMES } from "../profiles";
import { assertSafeProviderName, writeJsonAtomic } from "../state";
import type {
	ActiveModelState,
	AllProvidersOutput,
	ChangeEvent,
	ProfileName,
	ProfileOutput,
	ProviderOutput,
	ProviderState,
	PublishedModel,
	PublishedModelWithProvider,
	RevokedEntry,
} from "../types";
import {
	assertValid,
	validateAllProvidersOutput,
	validateProfileOutput,
	validateProviderOutput,
} from "../validate";

export interface BuildOutputOptions {
	nowIso?: string;
	maxProviderAgeHours?: number;
	allowStealthInCoding?: boolean;
	allowTrainOnPromptsInCoding?: boolean;
}

function sanitizeSource(source: string): string {
	return /^https?:\/\//i.test(source) ? stripUrlSensitiveParts(source) : source;
}

function toPublishedModel(
	model: ActiveModelState,
	profileTags: readonly ProfileName[],
): PublishedModel {
	if (model.free !== true) {
		throw new Error(
			`Refusing to publish non-free model "${model.qualifiedId}" as free: true.`,
		);
	}
	const mergedTags = [...new Set([...model.tags, ...profileTags])].sort();
	return {
		id: model.id,
		qualifiedId: model.qualifiedId,
		...(model.name ? { name: model.name } : {}),
		status: "active",
		kind: model.kind,
		free: true,
		freeSource: model.freeSource,
		privacyTier: model.privacyTier,
		toolOnly: model.toolOnly,
		...(model.contextLength !== undefined ? { contextLength: model.contextLength } : {}),
		...(model.maxOutput !== undefined ? { maxOutput: model.maxOutput } : {}),
		advertised: model.advertised,
		probes: model.probes ?? null,
		health: {
			firstSeenAt: model.firstSeenAt,
			lastSeenAt: model.lastSeenAt,
			lastProbedAt: model.health?.lastProbedAt ?? model.probes?.lastProbedAt ?? null,
			successRate7d: model.health?.successRate7d ?? null,
			rateLimitHits7d: model.health?.rateLimitHits7d ?? null,
			latencyP50Ms: model.health?.latencyP50Ms ?? null,
			latencyP95Ms: model.health?.latencyP95Ms ?? null,
			consecutiveFailures: model.health?.consecutiveFailures ?? 0,
			lastOkAt: model.health?.lastOkAt ?? null,
		},
		...(model.notes ? { notes: model.notes } : {}),
		tags: mergedTags,
	};
}

export function buildProviderOutput(
	state: ProviderState,
	options: BuildOutputOptions = {},
): ProviderOutput {
	assertSafeProviderName(state.provider);
	// Always recompute/expire profiles rather than trusting stored arrays verbatim.
	const profiles = computeProfiles(state, {
		allowStealthInCoding: options.allowStealthInCoding,
		allowTrainOnPromptsInCoding: options.allowTrainOnPromptsInCoding,
		nowIso: options.nowIso ?? state.lastRunAt,
	});
	const modelsByProfileTag = new Map<string, ProfileName[]>();
	for (const profile of PROFILE_NAMES) {
		for (const id of profiles[profile]) {
			const existing = modelsByProfileTag.get(id) ?? [];
			existing.push(profile);
			modelsByProfileTag.set(id, existing);
		}
	}

	const models: PublishedModel[] = Object.values(state.activeModels)
		.sort((a, b) => a.id.localeCompare(b.id))
		.map((model) => toPublishedModel(model, modelsByProfileTag.get(model.id) ?? []));

	const revoked = Object.values(state.revoked).sort((a, b) => {
		const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
		return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
	});

	return {
		schemaVersion: 1,
		provider: state.provider,
		generatedAt: state.lastRunAt,
		source: sanitizeSource(state.source),
		catalogCount: state.lastCatalogCount,
		models,
		revoked,
		profiles,
	};
}

export function buildAllProvidersOutput(
	states: readonly ProviderState[],
	options: BuildOutputOptions = {},
): AllProvidersOutput {
	const sortedStates = [...states].sort((a, b) => a.provider.localeCompare(b.provider));
	const providers: Record<string, ProviderOutput> = {};
	const models: PublishedModelWithProvider[] = [];
	const revoked: Array<RevokedEntry & { provider: string }> = [];
	const events: ChangeEvent[] = [];
	const staleProviders: string[] = [];

	const refNowMs = options.nowIso ? Date.parse(options.nowIso) : undefined;
	const maxAgeMs = (options.maxProviderAgeHours ?? 48) * 3_600_000;

	let newestAt = "1970-01-01T00:00:00.000Z";
	let oldestAt = sortedStates[0]?.lastRunAt ?? "1970-01-01T00:00:00.000Z";

	for (const state of sortedStates) {
		assertSafeProviderName(state.provider);
		if (state.lastRunAt > newestAt) newestAt = state.lastRunAt;
		if (state.lastRunAt < oldestAt) oldestAt = state.lastRunAt;
		if (refNowMs !== undefined && Number.isFinite(refNowMs)) {
			const ts = Date.parse(state.lastRunAt);
			if (!Number.isFinite(ts) || refNowMs - ts > maxAgeMs) {
				staleProviders.push(state.provider);
			}
		}

		const output = buildProviderOutput(state, options);
		providers[state.provider] = output;

		const profileMap = new Map<string, ProfileName[]>();
		for (const profile of PROFILE_NAMES) {
			for (const id of output.profiles[profile]) {
				const list = profileMap.get(id) ?? [];
				list.push(profile);
				profileMap.set(id, list);
			}
		}

		for (const model of output.models) {
			models.push({
				...model,
				provider: state.provider,
				profiles: (profileMap.get(model.id) ?? []).sort(),
			});
		}
		for (const entry of output.revoked) {
			revoked.push({ ...entry, provider: state.provider });
		}
		events.push(...state.events);
	}

	models.sort((a, b) => {
		const provCmp = a.provider.localeCompare(b.provider);
		return provCmp !== 0 ? provCmp : a.id.localeCompare(b.id);
	});
	revoked.sort((a, b) => {
		const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
		if (dateCmp !== 0) return dateCmp;
		const provCmp = a.provider.localeCompare(b.provider);
		return provCmp !== 0 ? provCmp : a.id.localeCompare(b.id);
	});
	events.sort((a, b) => {
		const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
		return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
	});

	const probeVerifiedCount = models.filter((m) => m.probes !== null).length;
	const uniqueFreeCount = new Set(models.map((m) => m.id)).size;

	return {
		schemaVersion: 1,
		// Report the conservative oldest timestamp when providers diverge in age.
		generatedAt: sortedStates.length > 0 ? oldestAt : newestAt,
		oldestProviderAt: sortedStates.length > 0 ? oldestAt : newestAt,
		staleProviders,
		summary: {
			providerCount: sortedStates.length,
			activeFreeCount: models.length,
			uniqueFreeCount,
			revokedCount: revoked.length,
			probeVerifiedCount,
		},
		providers,
		models,
		revoked,
		events: events.slice(0, 100),
	};
}

export async function emitProviderJson(
	publicDir: string,
	state: ProviderState,
	emitProfiles = state.provider === "kilo",
	options: BuildOutputOptions = {},
): Promise<{ providerPath: string; profilePaths: string[] }> {
	assertSafeProviderName(state.provider);
	const output = buildProviderOutput(state, options);
	assertValid(validateProviderOutput(output), `v1/${state.provider}.json`);
	const providerPath = join(publicDir, "v1", `${state.provider}.json`);
	await writeJsonAtomic(providerPath, output);

	const profilePaths: string[] = [];
	if (emitProfiles) {
		const byId = new Map(output.models.map((m) => [m.id, m]));
		for (const profile of PROFILE_NAMES) {
			const ids = output.profiles[profile];
			const profileOutput: ProfileOutput = {
				schemaVersion: 1,
				provider: state.provider,
				profile,
				generatedAt: state.lastRunAt,
				source: sanitizeSource(state.source),
				models: ids,
				entries: ids
					.map((id) => byId.get(id))
					.filter((m): m is PublishedModel => m !== undefined),
			};
			assertValid(validateProfileOutput(profileOutput), `v1/profiles/${profile}.json`);
			const profilePath = join(publicDir, "v1", "profiles", `${profile}.json`);
			await writeJsonAtomic(profilePath, profileOutput);
			profilePaths.push(profilePath);
		}
	}

	return { providerPath, profilePaths };
}

export async function emitAllProvidersJson(
	publicDir: string,
	states: readonly ProviderState[],
	options: BuildOutputOptions = {},
): Promise<{ allPath: string; output: AllProvidersOutput }> {
	const output = buildAllProvidersOutput(states, options);
	assertValid(validateAllProvidersOutput(output), "v1/all.json");
	const allPath = join(publicDir, "v1", "all.json");
	await writeJsonAtomic(allPath, output);
	return { allPath, output };
}
