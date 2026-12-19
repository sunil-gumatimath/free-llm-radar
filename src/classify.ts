import type {
	ClassifiedModel,
	ModelKind,
	ModelOverride,
	NormalizedCatalogEntry,
	PrivacyTier,
} from "./types";

const MODERATION_PATTERN = /content[-_ ]?safety|safeguard|llama-guard|moderation/i;
const AUDIO_PATTERN = /\blyria\b|\btts\b|\bwhisper\b|text-to-speech/i;
const EMBEDDING_PATTERN = /\bembed(?:ding|dings)?\b|\brerank(?:er)?\b/i;
const VIDEO_PATTERN = /\bvideo[-_ ]?gen\b|\btext[-_ ]?to[-_ ]?video\b|\bsora\b|\bveo\b/i;
const ROUTER_ID_PATTERN = /(?:^|\/)(?:auto|smart-router|router)(?::|-|$)|-router(?::|$)/i;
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

export function classifyKind(
	entry: NormalizedCatalogEntry,
	override?: ModelOverride,
): ModelKind {
	if (override?.kind) return override.kind;

	const idLower = entry.id.toLowerCase();
	const outMods = entry.advertised.outputModalities;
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

	if (
		EMBEDDING_PATTERN.test(entry.id) ||
		(outMods.length > 0 && outMods.every((m) => m === "embeddings" || m === "embedding"))
	) {
		return "embedding";
	}

	if (
		VIDEO_PATTERN.test(entry.id) ||
		(outMods.length > 0 && outMods.every((m) => m === "video"))
	) {
		return "video";
	}

	if (
		AUDIO_PATTERN.test(entry.id) ||
		(outMods.includes("audio") && outMods.length > 0 && !outMods.includes("text")) ||
		(outMods.includes("audio") && /\bmusic\b|\bclip\b|\baudio\b/i.test(entry.id))
	) {
		return "audio";
	}

	if (outMods.length > 0 && outMods.every((m) => m === "image")) {
		return "image";
	}

	return "chat";
}

export function classifyPrivacyTier(
	entry: NormalizedCatalogEntry,
	kind: ModelKind,
	override?: ModelOverride,
): PrivacyTier {
	if (override?.privacyTier) return override.privacyTier;

	const idLower = entry.id.toLowerCase();
	const description = entry.description ?? "";

	if (idLower.startsWith("stealth/") || STEALTH_DESCRIPTION_PATTERN.test(description)) {
		return "stealth";
	}

	if (
		entry.advertised.mayTrainOnYourPrompts === true ||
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

function deriveTags(
	entry: NormalizedCatalogEntry,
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
	const override = overrides[entry.id];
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
