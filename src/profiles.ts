import type {
	ActiveModelState,
	ProbeSample,
	ProfileName,
	ProviderProfiles,
	ProviderState,
} from "./types";

export interface ComputeProfilesOptions {
	allowStealthInCoding?: boolean;
	/** Opt models disclosing `mayTrainOnYourPrompts: true` into `coding-agent`. */
	allowTrainOnPromptsInCoding?: boolean;
	/** Reference time for probe-staleness; defaults to now. */
	nowIso?: string;
	/** Max probe age for profile eligibility. Default 48h. */
	maxProbeAgeHours?: number;
}

export const DEFAULT_MAX_PROBE_AGE_HOURS = 48;

export const PROFILE_NAMES: readonly ProfileName[] = [
	"coding-agent",
	"finance-json",
	"fast-chat",
];

export function emptyProfiles(): ProviderProfiles {
	return {
		"coding-agent": [],
		"finance-json": [],
		"fast-chat": [],
	};
}

function meetsStaticPolicy(
	model: ActiveModelState,
	profile: ProfileName,
	options: ComputeProfilesOptions,
): boolean {
	if (model.kind !== "chat" || model.toolOnly) return false;
	const trainsOnPrompts = model.advertised.mayTrainOnYourPrompts === true;

	switch (profile) {
		case "coding-agent": {
			if (trainsOnPrompts && !options.allowTrainOnPromptsInCoding) return false;
			const privacyOk =
				model.privacyTier === "standard" ||
				(Boolean(options.allowStealthInCoding) && model.privacyTier === "stealth") ||
				(Boolean(options.allowTrainOnPromptsInCoding) &&
					model.privacyTier === "logged-upstream" &&
					trainsOnPrompts);
			if (!privacyOk) return false;
			if ((model.contextLength ?? 0) < 128_000) return false;
			if ((model.maxOutput ?? 0) < 32_768) return false;
			return true;
		}
		case "finance-json":
			// Strictly exclude train-on-prompts and non-standard privacy tiers.
			return model.privacyTier === "standard" && !trainsOnPrompts;
		case "fast-chat":
			// Allow chat models whose only privacy flag is upstream training
			// disclosure (routers like kilo-auto/* and stealth/* stay excluded).
			return (
				model.privacyTier === "standard" ||
				(model.privacyTier === "logged-upstream" && trainsOnPrompts)
			);
	}
}

function samplePassesProfile(sample: ProbeSample, profile: ProfileName): boolean {
	switch (profile) {
		case "coding-agent":
			return sample.chatOk && sample.toolOk;
		case "finance-json":
			return (
				sample.chatOk && sample.reasoningDisableableOk && sample.jsonOk && sample.mathOk
			);
		case "fast-chat":
			return sample.chatOk;
	}
}

function currentProbePassesProfile(
	model: ActiveModelState,
	profile: ProfileName,
): boolean {
	const probes = model.probes;
	if (!probes) return false;
	switch (profile) {
		case "coding-agent":
			return probes.chatText.ok && probes.toolCall.ok;
		case "finance-json":
			return (
				probes.chatText.ok &&
				probes.reasoningDisableable.ok &&
				probes.jsonExtraction.ok &&
				probes.financeMath.ok
			);
		case "fast-chat":
			return probes.chatText.ok;
	}
}

/**
 * Flap-resistant profile eligibility:
 * - Immediate exclusion if removed/revoked, static policy violated, or HTTP 404.
 * - Otherwise, if already in the profile, tolerate 1 failing probe cycle and
 *   demote only on 2 consecutive failing samples.
 */
function qualifiesForProfile(
	model: ActiveModelState,
	profile: ProfileName,
	previouslyIncluded: ReadonlySet<string>,
	options: ComputeProfilesOptions,
	nowMs: number,
): boolean {
	if (!meetsStaticPolicy(model, profile, options)) return false;
	if (!model.probes) return false;
	const probedMs = Date.parse(model.probes.lastProbedAt);
	const maxAgeMs = (options.maxProbeAgeHours ?? DEFAULT_MAX_PROBE_AGE_HOURS) * 3_600_000;
	const maxFutureSkewMs = 5 * 60_000;
	if (
		!Number.isFinite(nowMs) ||
		!Number.isFinite(probedMs) ||
		probedMs > nowMs + maxFutureSkewMs ||
		nowMs - probedMs > maxAgeMs
	) {
		return false;
	}
	if (model.health?.lastFailureStatus === 404) return false;

	if (currentProbePassesProfile(model, profile)) {
		return true;
	}

	if (!previouslyIncluded.has(model.id)) {
		return false;
	}

	const samples = model.health?.samples ?? [];
	const latest = samples[samples.length - 1];
	if (!latest || latest.notFound) return false;

	// If fewer than 2 samples exist, keep for 1 transient failure cycle.
	if (samples.length < 2) return true;

	const prev = samples[samples.length - 2];
	const failedLastTwo =
		!samplePassesProfile(latest, profile) && !samplePassesProfile(prev, profile);
	return !failedLastTwo;
}

function compareCodingAgent(a: ActiveModelState, b: ActiveModelState): number {
	const srDiff = (b.health?.successRate7d ?? -1) - (a.health?.successRate7d ?? -1);
	if (srDiff !== 0) return srDiff;
	const outDiff = (b.maxOutput ?? 0) - (a.maxOutput ?? 0);
	if (outDiff !== 0) return outDiff;
	const ctxDiff = (b.contextLength ?? 0) - (a.contextLength ?? 0);
	if (ctxDiff !== 0) return ctxDiff;
	const latDiff =
		(a.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER) -
		(b.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER);
	if (latDiff !== 0) return latDiff;
	return a.id.localeCompare(b.id);
}

function compareFinanceJson(a: ActiveModelState, b: ActiveModelState): number {
	const srDiff = (b.health?.successRate7d ?? -1) - (a.health?.successRate7d ?? -1);
	if (srDiff !== 0) return srDiff;
	const latDiff =
		(a.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER) -
		(b.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER);
	if (latDiff !== 0) return latDiff;
	return a.id.localeCompare(b.id);
}

function compareFastChat(a: ActiveModelState, b: ActiveModelState): number {
	const aHealthy = (a.health?.successRate7d ?? 0) >= 0.8 ? 1 : 0;
	const bHealthy = (b.health?.successRate7d ?? 0) >= 0.8 ? 1 : 0;
	if (bHealthy !== aHealthy) return bHealthy - aHealthy;
	const latDiff =
		(a.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER) -
		(b.health?.latencyP50Ms ?? Number.MAX_SAFE_INTEGER);
	if (latDiff !== 0) return latDiff;
	const srDiff = (b.health?.successRate7d ?? -1) - (a.health?.successRate7d ?? -1);
	if (srDiff !== 0) return srDiff;
	return a.id.localeCompare(b.id);
}

export function computeProfiles(
	state: Pick<ProviderState, "activeModels" | "revoked" | "profiles">,
	options: ComputeProfilesOptions = {},
): ProviderProfiles {
	const active = Object.values(state.activeModels).filter(
		(model) => !Object.hasOwn(state.revoked, model.id),
	);
	const prevProfiles = state.profiles ?? emptyProfiles();
	const nowMs = options.nowIso ? Date.parse(options.nowIso) : Date.now();

	const build = (
		profile: ProfileName,
		comparator: (a: ActiveModelState, b: ActiveModelState) => number,
	): string[] => {
		const prevSet = new Set(prevProfiles[profile] ?? []);
		return active
			.filter((model) => qualifiesForProfile(model, profile, prevSet, options, nowMs))
			.sort(comparator)
			.map((model) => model.id);
	};

	return {
		"coding-agent": build("coding-agent", compareCodingAgent),
		"finance-json": build("finance-json", compareFinanceJson),
		"fast-chat": build("fast-chat", compareFastChat),
	};
}
