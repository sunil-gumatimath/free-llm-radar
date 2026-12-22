import type {
	ClassifiedModel,
	ModelKind,
	ModelOverride,
	NormalizedCatalogEntry,
	PrivacyTier,
} from "./types";

const MODERATION_PATTERN = /content[-_ ]?safety|safeguard|llama-guard|moderation/i;
const AUDIO_PATTERN = /\blyria\b|\btts\b|\bwhisper\b|text-to-speech/i;
const EMBEDDING_PATTERN = /embed(?:ding|dings)?|rerank(?:er)?/i;
const VIDEO_PATTERN =
	/video[-_ ]?gen|text[-_ ]?to[-_ ]?video|image[-_ ]?to[-_ ]?video|img2vid|\b(?:sora|veo\d*|kling|wan\d|t2v|i2v)\b/i;
const ROUTER_ID_PATTERN = /(?:^|\/|[-_])(?:auto|router)(?::|-|_|$)/i;

export const PRIVACY_STRICTNESS: Readonly<Record<PrivacyTier, number>> = {
	standard: 0,
	router: 1,
	"logged-upstream": 2,
	stealth: 3,
};
const TOOL_ONLY_DESCRIPTION_PATTERN =
	/never generates text|only returns? the tool|constrained to the tools|constrained decoding model/i;
const LOGGED_UPSTREAM_PATTERN =
	/not suitable for production or sensitive data|prompts may be logged by the upstream/i;
const STEALTH_DESCRIPTION_PATTERN = /\banonymous\b.*\b(model|reasoning)\b/i;

export function looksFreeBySuffix(id: string): boolean {
	const lower = id.toLowerCase();
	return lower.endsWith(":free") || lower.endsWith("-free");
}

export function stripFreeSuffix(id: string): string {
	return id.replace(/(:free|-free)$/i, "");
}

/**
 * Look up an override, preferring the provider-qualified key
 * (`"${provider}/${id}"`) over bare `id` so per-provider overrides never leak
 * across providers.
 */
export function resolveOverride(
	entry: Pick<NormalizedCatalogEntry, "id" | "qualifiedId">,
	overrides: Readonly<Record<string, ModelOverride>>,
): ModelOverride | undefined {
	if (Object.hasOwn(overrides, entry.qualifiedId)) {
		return overrides[entry.qualifiedId];
	}
	if (Object.hasOwn(overrides, entry.id)) {
		return overrides[entry.id];
	}
	return undefined;
}

export function classifyKind(
	entry: NormalizedCatalogEntry,
	override?: ModelOverride,
): ModelKind {
	if (override?.kind) return override.kind;

	const idLower = entry.id.toLowerCase();
	const outMods = entry.advertised.outputModalities.map((m) => m.trim().toLowerCase());
	const tokenizer = entry.advertised.tokenizer?.toLowerCase();

	if (
		idLower.startsWith("kilo-auto/") ||
		idLower === "openrouter/free" ||
		idLower.startsWith("~") ||
		tokenizer === "router" ||
		ROUTER_ID_PATTERN.test(idLower) ||
		(entry.advertised.autoRoutingModels?.length ?? 0) > 0
	) {
		return "router";
	}

	if (MODERATION_PATTERN.test(entry.id)) {
		return "moderation";
	}

	// Any non-text output modality classifies away from chat (even mixed modalities).
	if (
		EMBEDDING_PATTERN.test(entry.id) ||
		outMods.some((m) => m === "embedding" || m === "embeddings" || m === "vector")
	) {
		return "embedding";
	}

	if (VIDEO_PATTERN.test(entry.id) || outMods.some((m) => m === "video")) {
		return "video";
	}

	if (
		AUDIO_PATTERN.test(entry.id) ||
		outMods.some((m) => m === "audio" || m === "speech" || m === "music")
	) {
		return "audio";
	}

	if (outMods.some((m) => m === "image")) {
		return "image";
	}

	if (outMods.some((m) => m !== "text")) {
		return "unknown";
	}

	return "chat";
}

export function classifyPrivacyTier(
	entry: NormalizedCatalogEntry,
	kind: ModelKind,
	override?: ModelOverride,
): PrivacyTier {
	const idLower = entry.id.toLowerCase();
	const description = entry.description ?? "";
	const trainsOnPrompts = entry.advertised.mayTrainOnYourPrompts === true;

	if (override?.privacyTier) {
		// Never allow an override to mask explicit training disclosure as
		// "standard" or "router".
		if (
			trainsOnPrompts &&
			(override.privacyTier === "standard" || override.privacyTier === "router")
		) {
			return "logged-upstream";
		}
		return override.privacyTier;
	}

	if (idLower.startsWith("stealth/") || STEALTH_DESCRIPTION_PATTERN.test(description)) {
		return "stealth";
	}

	if (
		trainsOnPrompts ||
		idLower.startsWith("kilo-auto/") ||
		LOGGED_UPSTREAM_PATTERN.test(description)
	) {
		return "logged-upstream";
	}

	if (kind === "router") {
		return "router";
	}

	return "standard";
}

export function detectToolOnly(
	entry: NormalizedCatalogEntry,
	override?: ModelOverride,
): boolean {
	if (typeof override?.toolOnly === "boolean") return override.toolOnly;

	if (entry.description && TOOL_ONLY_DESCRIPTION_PATTERN.test(entry.description)) {
		return true;
	}

	const params = new Set(entry.advertised.supportedParameters);
	const hasTools = params.has("tools") || params.has("tool_choice");
	const hasTextGenerationControls =
		params.has("max_tokens") ||
		params.has("max_completion_tokens") ||
		params.has("temperature") ||
		params.has("top_p") ||
		params.has("stop");

	return hasTools && params.size > 0 && !hasTextGenerationControls;
}

export function deriveTags(
	entry: Pick<ClassifiedModel, "advertised">,
	kind: ModelKind,
	privacyTier: PrivacyTier,
	toolOnly: boolean,
	override?: ModelOverride,
): string[] {
	const tags = new Set<string>(override?.tags ?? []);
	if (kind !== "chat") tags.add(kind);
	if (privacyTier !== "standard") tags.add(privacyTier);
	if (toolOnly) tags.add("tool-only");
	if (entry.advertised.tools) tags.add("tools");
	if (entry.advertised.vision) tags.add("vision");
	if (entry.advertised.reasoning) tags.add("reasoning");
	if (entry.advertised.structuredOutputs || entry.advertised.responseFormat) {
		tags.add("structured-outputs");
	}
	return [...tags].sort();
}

export function classifyModel(
	entry: NormalizedCatalogEntry,
	overrides: Readonly<Record<string, ModelOverride>> = {},
): ClassifiedModel {
	const override = resolveOverride(entry, overrides);
	const kind = classifyKind(entry, override);
	const privacyTier = classifyPrivacyTier(entry, kind, override);
	const toolOnly = detectToolOnly(entry, override);
	const tags = deriveTags(entry, kind, privacyTier, toolOnly, override);

	return {
		id: entry.id,
		qualifiedId: entry.qualifiedId,
		name: entry.name,
		kind,
		free: entry.free,
		freeSource: entry.freeSource,
		privacyTier,
		toolOnly,
		contextLength: entry.contextLength,
		maxOutput: entry.maxOutput,
		advertised: {
			...entry.advertised,
			toolOnlyHint: toolOnly || undefined,
		},
		notes: override?.notes,
		tags,
	};
}
