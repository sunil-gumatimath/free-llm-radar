import { sanitizeErrorMessage } from "../config";
import type {
	AdvertisedCapabilities,
	FreeSource,
	KiloCatalogModelRaw,
	KiloPricingRaw,
	NormalizedCatalog,
	NormalizedCatalogEntry,
} from "../types";
import type { ProviderName } from "./types";

const EXTRA_PRICING_KEYS: ReadonlyArray<keyof KiloPricingRaw> = [
	"request",
	"image",
	"audio",
	"web_search",
	"internal_reasoning",
];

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

export function inspectPricing(pricing: KiloPricingRaw | null | undefined): {
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
} {
	return {
		hasZeroTokenPricing: Boolean(
			pricing && priceIsZero(pricing.prompt) && priceIsZero(pricing.completion),
		),
		hasNonZeroExtraPricing: Boolean(
			pricing && EXTRA_PRICING_KEYS.some((key) => priceIsPositive(pricing[key])),
		),
	};
}

export function extractAdvertisedCapabilities(
	raw: KiloCatalogModelRaw,
): AdvertisedCapabilities {
	const params = toStringArray(raw.supported_parameters).sort();
	const paramSet = new Set(params);
	const inputModalities = toStringArray(raw.architecture?.input_modalities);
	const outputModalities = toStringArray(raw.architecture?.output_modalities);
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
		mayTrainOnYourPrompts:
			typeof raw.mayTrainOnYourPrompts === "boolean"
				? raw.mayTrainOnYourPrompts
				: undefined,
		autoRoutingModels: autoRoutingModels.length > 0 ? autoRoutingModels : undefined,
		supportedParameters: params,
	};
}

export function normalizeOpenAiCatalog(
	provider: ProviderName,
	json: unknown,
	source: string,
	resolveFree: (raw: KiloCatalogModelRaw) => {
		free: boolean;
		freeSource: FreeSource;
		hasZeroTokenPricing: boolean;
		hasNonZeroExtraPricing: boolean;
	},
): NormalizedCatalog {
	const rawList = Array.isArray(json)
		? json
		: json && typeof json === "object" && Array.isArray((json as { data?: unknown }).data)
			? (json as { data: unknown[] }).data
			: null;

	if (!rawList) {
		throw new Error(
			`Unexpected ${provider} catalog payload from ${source}: expected array or { data: [] }.`,
		);
	}

	const seen = new Set<string>();
	const entries: NormalizedCatalogEntry[] = [];
	for (const item of rawList) {
		if (!item || typeof item !== "object") continue;
		const raw = item as KiloCatalogModelRaw;
		if (typeof raw.id !== "string") continue;
		const id = raw.id.trim();
		if (!id || seen.has(id)) continue;
		seen.add(id);

		const freeInfo = resolveFree(raw);
		const contextLength =
			positiveInt(raw.context_length) ?? positiveInt(raw.top_provider?.context_length);
		const maxOutput =
			positiveInt(raw.top_provider?.max_completion_tokens) ??
			positiveInt(raw.max_completion_tokens);

		entries.push({
			id,
			qualifiedId: `${provider}/${id}`,
			name: typeof raw.name === "string" && raw.name.trim() ? raw.name.trim() : undefined,
			description:
				typeof raw.description === "string" && raw.description.trim()
					? raw.description.trim()
					: undefined,
			free: freeInfo.free,
			freeSource: freeInfo.freeSource,
			contextLength,
			maxOutput,
			advertised: extractAdvertisedCapabilities(raw),
			rawIsFree: typeof raw.isFree === "boolean" ? raw.isFree : undefined,
			hasZeroTokenPricing: freeInfo.hasZeroTokenPricing,
			hasNonZeroExtraPricing: freeInfo.hasNonZeroExtraPricing,
		});
	}

	return {
		provider,
		source,
		entries,
	};
}

export async function fetchCatalogJson(options: {
	providerLabel: string;
	url: string;
	apiKey?: string;
	timeoutMs?: number;
	allowXApiKeyFallback?: boolean;
	fetchFn?: typeof fetch;
}): Promise<unknown> {
	const fetchFn = options.fetchFn ?? fetch;
	const timeoutMs = options.timeoutMs ?? 20_000;
	const apiKey = options.apiKey?.trim() ?? "";
	const secrets = apiKey ? [apiKey] : [];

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
			`Failed to fetch ${options.providerLabel} catalog (${options.url}): ${sanitizeErrorMessage(error, secrets)}`,
		);
	}

	if (!response.ok) {
		const body = await response.text().catch(() => "");
		const snippet = body ? ` — ${sanitizeErrorMessage(body, secrets, 160)}` : "";
		throw new Error(
			`HTTP ${response.status} from ${options.providerLabel} catalog (${options.url})${snippet}`,
		);
	}

	try {
		return await response.json();
	} catch (error) {
		throw new Error(
			`Invalid JSON from ${options.providerLabel} catalog (${options.url}): ${sanitizeErrorMessage(error, secrets)}`,
		);
	}
}
