import { sanitizeErrorMessage, stripUrlSensitiveParts } from "../config";
import {
	assertPositiveFiniteBytes,
	isRedirectStatus,
	MAX_CATALOG_BYTES,
	MAX_ERROR_BODY_BYTES,
	readResponseTextLimited,
} from "../http";
import type {
	AdvertisedCapabilities,
	FreeSource,
	KiloCatalogModelRaw,
	KiloPricingRaw,
	NormalizedCatalog,
	NormalizedCatalogEntry,
} from "../types";
import type { ProviderName } from "./types";

const TOKEN_PRICING_KEYS: ReadonlySet<string> = new Set(["prompt", "completion"]);

export const RESERVED_MODEL_IDS: ReadonlySet<string> = new Set([
	"__proto__",
	"constructor",
	"prototype",
	"toString",
	"valueOf",
	"hasOwnProperty",
]);

export function isReservedId(id: string): boolean {
	return RESERVED_MODEL_IDS.has(id);
}

export function parseFiniteNumber(value: unknown): number | undefined {
	if (value === undefined || value === null || value === "") return undefined;
	if (typeof value === "number") return Number.isFinite(value) ? value : undefined;
	if (typeof value === "string") {
		const trimmed = value.trim();
		if (!trimmed) return undefined;
		const parsed = Number(trimmed);
		return Number.isFinite(parsed) ? parsed : undefined;
	}
	return undefined;
}

export function priceIsZero(value: unknown): boolean {
	const n = parseFiniteNumber(value);
	return n !== undefined && n === 0;
}

export function priceIsPositive(value: unknown): boolean {
	const n = parseFiniteNumber(value);
	return n !== undefined && n > 0;
}

export function toStringArray(value: unknown): string[] {
	if (!Array.isArray(value)) return [];
	return value.filter(
		(item): item is string => typeof item === "string" && item.length > 0,
	);
}

export function positiveInt(value: unknown): number | undefined {
	const n = parseFiniteNumber(value);
	if (n === undefined || n <= 0) return undefined;
	return Math.floor(n);
}

function extraPricingDisallowed(value: unknown): boolean {
	if (value === undefined || value === null || value === "") return false;
	return !priceIsZero(value);
}

export function parseMayTrainDisclosure(value: unknown): boolean | undefined {
	if (value === undefined || value === null) return undefined;
	if (value === false) return false;
	return true;
}

export interface FreeResolution {
	free: boolean;
	freeSource: FreeSource;
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
	pricingPresent: boolean;
	hasPositiveTokenPricing: boolean;
	invalidIsFree: boolean;
}

export function inspectPricing(pricing: KiloPricingRaw | null | undefined): {
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
	pricingPresent: boolean;
	hasPositiveTokenPricing: boolean;
} {
	const pricingPresent = pricing !== undefined && pricing !== null;
	const isPricingObject = Boolean(
		pricingPresent && typeof pricing === "object" && !Array.isArray(pricing),
	);
	return {
		pricingPresent,
		hasZeroTokenPricing: Boolean(
			isPricingObject &&
				pricing &&
				priceIsZero(pricing.prompt) &&
				priceIsZero(pricing.completion),
		),
		hasPositiveTokenPricing: Boolean(
			isPricingObject &&
				pricing &&
				(priceIsPositive(pricing.prompt) || priceIsPositive(pricing.completion)),
		),
		hasNonZeroExtraPricing: Boolean(
			isPricingObject &&
				pricing &&
				Object.entries(pricing).some(
					([key, value]) => !TOKEN_PRICING_KEYS.has(key) && extraPricingDisallowed(value),
				),
		),
	};
}

export function extractAdvertisedCapabilities(
	raw: KiloCatalogModelRaw,
): AdvertisedCapabilities {
	const params = toStringArray(raw.supported_parameters).sort();
	const paramSet = new Set(params);
	const inputModalities = toStringArray(raw.architecture?.input_modalities).map((m) =>
		m.trim().toLowerCase(),
	);
	const outputModalitySet = new Set(
		toStringArray(raw.architecture?.output_modalities).map((m) => m.trim().toLowerCase()),
	);
	if (typeof raw.architecture?.modality === "string") {
		const parts = raw.architecture.modality.split("->");
		if (parts.length === 2) {
			for (const mod of parts[1].split(/[+,]/)) {
				const norm = mod.trim().toLowerCase();
				if (norm) outputModalitySet.add(norm);
			}
		}
	}
	const outputModalities = [...outputModalitySet];
	const autoRoutingModels = toStringArray(raw.autoRouting?.models);
	const tokenizer =
		typeof raw.architecture?.tokenizer === "string" && raw.architecture.tokenizer.trim()
			? raw.architecture.tokenizer.trim()
			: undefined;

	return {
		tools:
			paramSet.has("tools") || paramSet.has("tool_choice") || paramSet.has("functions"),
		vision: inputModalities.includes("image"),
		reasoning:
			paramSet.has("reasoning") ||
			paramSet.has("include_reasoning") ||
			Boolean(raw.reasoning),
		reasoningEffort: paramSet.has("reasoning_effort"),
		structuredOutputs: paramSet.has("structured_outputs"),
		responseFormat: paramSet.has("response_format"),
		inputModalities,
		outputModalities,
		tokenizer,
		mayTrainOnYourPrompts: parseMayTrainDisclosure(raw.mayTrainOnYourPrompts),
		autoRoutingModels: autoRoutingModels.length > 0 ? autoRoutingModels : undefined,
		supportedParameters: params,
	};
}

function mergeDescriptions(
	a: string | undefined,
	b: string | undefined,
): string | undefined {
	if (!a) return b;
	if (!b || a === b) return a;
	return `${a}\n${b}`.slice(0, 1024);
}

/**
 * Merge duplicate catalog entries fail-closed (most-restrictive wins):
 * non-free overrides free, training disclosures persist, modalities union so
 * non-chat outputs are never dropped, and tokenizer="Router" persists.
 */
export function mergeDuplicateEntries(
	existing: NormalizedCatalogEntry,
	candidate: NormalizedCatalogEntry,
): NormalizedCatalogEntry {
	const base = existing.free && !candidate.free ? candidate : existing;
	const mergedIn = [
		...new Set([
			...existing.advertised.inputModalities.map((m) => m.toLowerCase()),
			...candidate.advertised.inputModalities.map((m) => m.toLowerCase()),
		]),
	].sort();
	const mergedOut = [
		...new Set([
			...existing.advertised.outputModalities.map((m) => m.toLowerCase()),
			...candidate.advertised.outputModalities.map((m) => m.toLowerCase()),
		]),
	].sort();
	const mergedAutoRouting = [
		...new Set([
			...(existing.advertised.autoRoutingModels ?? []),
			...(candidate.advertised.autoRoutingModels ?? []),
		]),
	];
	const mayTrainOnYourPrompts =
		existing.advertised.mayTrainOnYourPrompts === true ||
		candidate.advertised.mayTrainOnYourPrompts === true
			? true
			: existing.advertised.mayTrainOnYourPrompts === false &&
					candidate.advertised.mayTrainOnYourPrompts === false
				? false
				: undefined;
	const tokenizer =
		existing.advertised.tokenizer?.toLowerCase() === "router" ||
		candidate.advertised.tokenizer?.toLowerCase() === "router"
			? "Router"
			: (base.advertised.tokenizer ??
				existing.advertised.tokenizer ??
				candidate.advertised.tokenizer);

	return {
		...base,
		description: mergeDescriptions(existing.description, candidate.description),
		contextLength:
			existing.contextLength !== undefined && candidate.contextLength !== undefined
				? Math.min(existing.contextLength, candidate.contextLength)
				: (base.contextLength ?? existing.contextLength ?? candidate.contextLength),
		maxOutput:
			existing.maxOutput !== undefined && candidate.maxOutput !== undefined
				? Math.min(existing.maxOutput, candidate.maxOutput)
				: (base.maxOutput ?? existing.maxOutput ?? candidate.maxOutput),
		free: existing.free && candidate.free,
		hasZeroTokenPricing:
			existing.pricingPresent === true &&
			candidate.pricingPresent === true &&
			existing.hasZeroTokenPricing &&
			candidate.hasZeroTokenPricing,
		hasNonZeroExtraPricing:
			existing.hasNonZeroExtraPricing || candidate.hasNonZeroExtraPricing,
		// Pricing counts as "present" only when BOTH duplicates carry a pricing
		// object; a copy without pricing must not veto a confirmed-zero sibling.
		pricingPresent:
			existing.pricingPresent === true && candidate.pricingPresent === true
				? true
				: undefined,
		hasPositiveTokenPricing: Boolean(
			existing.hasPositiveTokenPricing || candidate.hasPositiveTokenPricing,
		),
		invalidIsFree:
			Boolean(existing.invalidIsFree || candidate.invalidIsFree) || undefined,
		advertised: {
			...base.advertised,
			tools: existing.advertised.tools && candidate.advertised.tools,
			vision: existing.advertised.vision || candidate.advertised.vision,
			reasoning: existing.advertised.reasoning || candidate.advertised.reasoning,
			reasoningEffort:
				existing.advertised.reasoningEffort || candidate.advertised.reasoningEffort,
			structuredOutputs:
				existing.advertised.structuredOutputs || candidate.advertised.structuredOutputs,
			responseFormat:
				existing.advertised.responseFormat || candidate.advertised.responseFormat,
			inputModalities: mergedIn,
			outputModalities: mergedOut,
			tokenizer,
			mayTrainOnYourPrompts,
			autoRoutingModels: mergedAutoRouting.length > 0 ? mergedAutoRouting : undefined,
		},
	};
}

export function normalizeOpenAiCatalog(
	provider: ProviderName,
	json: unknown,
	source: string,
	resolveFree: (raw: KiloCatalogModelRaw) => FreeResolution,
): NormalizedCatalog {
	const rawList = Array.isArray(json)
		? json
		: json && typeof json === "object" && Array.isArray((json as { data?: unknown }).data)
			? (json as { data: unknown[] }).data
			: null;

	const cleanSource = source.startsWith("http") ? stripUrlSensitiveParts(source) : source;
	if (!rawList) {
		throw new Error(
			`Unexpected ${provider} catalog payload from ${cleanSource}: expected array or { data: [] }.`,
		);
	}

	const byId = new Map<string, NormalizedCatalogEntry>();
	for (const item of rawList) {
		if (!item || typeof item !== "object") continue;
		const raw = item as KiloCatalogModelRaw;
		if (typeof raw.id !== "string") continue;
		const id = raw.id.trim();
		if (!id || isReservedId(id)) continue;

		const freeInfo = resolveFree(raw);
		const contextLength =
			positiveInt(raw.context_length) ?? positiveInt(raw.top_provider?.context_length);
		const maxOutput =
			positiveInt(raw.top_provider?.max_completion_tokens) ??
			positiveInt(raw.max_completion_tokens);

		const candidate: NormalizedCatalogEntry = {
			id,
			qualifiedId: `${provider}/${id}`,
			name: typeof raw.name === "string" && raw.name.trim() ? raw.name.trim() : undefined,
			description:
				typeof raw.description === "string" && raw.description.trim()
					? raw.description.trim().slice(0, 1024)
					: undefined,
			free: freeInfo.free,
			freeSource: freeInfo.freeSource,
			contextLength,
			maxOutput,
			advertised: extractAdvertisedCapabilities(raw),
			rawIsFree: typeof raw.isFree === "boolean" ? raw.isFree : undefined,
			hasZeroTokenPricing: freeInfo.hasZeroTokenPricing,
			hasNonZeroExtraPricing: freeInfo.hasNonZeroExtraPricing,
			pricingPresent: freeInfo.pricingPresent,
			hasPositiveTokenPricing: freeInfo.hasPositiveTokenPricing,
			invalidIsFree: freeInfo.invalidIsFree || undefined,
		};

		const existing = byId.get(id);
		byId.set(id, existing ? mergeDuplicateEntries(existing, candidate) : candidate);
	}

	return {
		provider,
		source: cleanSource,
		entries: [...byId.values()],
	};
}

export async function fetchCatalogJson(options: {
	providerLabel: string;
	url: string;
	apiKey?: string;
	timeoutMs?: number;
	maxBytes?: number;
	allowXApiKeyFallback?: boolean;
	fetchFn?: typeof fetch;
}): Promise<unknown> {
	const fetchFn = options.fetchFn ?? fetch;
	const timeoutMs = options.timeoutMs ?? 20_000;
	const maxBytes = assertPositiveFiniteBytes(
		options.maxBytes ?? MAX_CATALOG_BYTES,
		"maxBytes",
	);
	const apiKey = options.apiKey?.trim() ?? "";
	const secrets = apiKey ? [apiKey] : [];
	const safeUrl = stripUrlSensitiveParts(options.url);

	const send = (useXApiKey: boolean) => {
		const headers: Record<string, string> = { Accept: "application/json" };
		if (apiKey) {
			if (useXApiKey) {
				headers["x-api-key"] = apiKey;
			} else {
				headers.Authorization = `Bearer ${apiKey}`;
			}
		}
		return fetchFn(options.url, {
			method: "GET",
			headers,
			redirect: "manual",
			signal: AbortSignal.timeout(timeoutMs),
		});
	};

	let response: Response;
	try {
		response = await send(false);
		if (response.status === 401 && apiKey && options.allowXApiKeyFallback) {
			await response.body?.cancel().catch(() => {});
			response = await send(true);
		}
	} catch (error) {
		throw new Error(
			`Failed to fetch ${options.providerLabel} catalog (${safeUrl}): ${sanitizeErrorMessage(error, secrets)}`,
		);
	}

	if (isRedirectStatus(response.status)) {
		await response.body?.cancel().catch(() => {});
		throw new Error(
			`Blocked HTTP ${response.status} redirect from ${options.providerLabel} catalog (${safeUrl}) to protect credentials.`,
		);
	}

	if (!response.ok) {
		const read = await readResponseTextLimited(response, MAX_ERROR_BODY_BYTES).catch(
			() => ({ text: "", exceeded: false }),
		);
		const body = read.exceeded ? "[error body exceeded cap]" : read.text;
		const snippet = body ? ` — ${sanitizeErrorMessage(body, secrets, 160)}` : "";
		throw new Error(
			`HTTP ${response.status} from ${options.providerLabel} catalog (${safeUrl})${snippet}`,
		);
	}

	const read = await readResponseTextLimited(response, maxBytes);
	if (read.exceeded) {
		throw new Error(
			`${options.providerLabel} catalog (${safeUrl}) exceeded ${maxBytes} byte limit.`,
		);
	}

	try {
		return JSON.parse(read.text);
	} catch (error) {
		throw new Error(
			`Invalid JSON from ${options.providerLabel} catalog (${safeUrl}): ${sanitizeErrorMessage(error, secrets)}`,
		);
	}
}
