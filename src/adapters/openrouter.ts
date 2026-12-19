import type { FreeSource, KiloCatalogModelRaw, NormalizedCatalog } from "../types";
import { fetchCatalogJson, inspectPricing, normalizeOpenAiCatalog } from "./shared";
import type { AdapterFetchOptions, ProviderAdapter } from "./types";

export const OPENROUTER_PROVIDER = "openrouter" as const;
export const OPENROUTER_DEFAULT_BASE_URL = "https://openrouter.ai/api/v1";

/**
 * OpenRouter exposes no `isFree` boolean on `/api/v1/models`, so pricing is
 * authoritative: both `prompt` and `completion` must parse to exactly `0` and
 * no extra fee field (`request`, `image`, `audio`, `web_search`,
 * `internal_reasoning`) may be positive (blocks `google/lyria-*` per-request fees).
 * `:free` / `-free` suffixes are never trusted.
 */
export function resolveOpenRouterFreeStatus(raw: KiloCatalogModelRaw): {
	free: boolean;
	freeSource: FreeSource;
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
	pricingPresent: boolean;
	hasPositiveTokenPricing: boolean;
} {
	const pricing = inspectPricing(raw.pricing);
	const { hasZeroTokenPricing, hasNonZeroExtraPricing } = pricing;
	return {
		free: hasZeroTokenPricing && !hasNonZeroExtraPricing,
		freeSource: "pricing",
		hasZeroTokenPricing,
		hasNonZeroExtraPricing,
		pricingPresent: pricing.pricingPresent,
		hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
	};
}

export function normalizeOpenRouterCatalog(
	json: unknown,
	source: string,
): NormalizedCatalog {
	return normalizeOpenAiCatalog(
		OPENROUTER_PROVIDER,
		json,
		source,
		resolveOpenRouterFreeStatus,
	);
}

export async function fetchOpenRouterCatalog(
	options: AdapterFetchOptions,
): Promise<NormalizedCatalog> {
	const baseUrl = options.baseUrl.replace(/\/+$/, "");
	const url = `${baseUrl}/models`;
	const json = await fetchCatalogJson({
		providerLabel: "OpenRouter",
		url,
		apiKey: options.apiKey,
		timeoutMs: options.timeoutMs,
		allowXApiKeyFallback: false,
		fetchFn: options.fetchFn,
	});
	return normalizeOpenRouterCatalog(json, url);
}

export const openrouterAdapter: ProviderAdapter = {
	name: OPENROUTER_PROVIDER,
	defaultBaseUrl: OPENROUTER_DEFAULT_BASE_URL,
	baseUrlEnv: "OPENROUTER_BASE_URL",
	apiKeyEnv: "OPENROUTER_API_KEY",
	preferXApiKeyOnChat: false,
	normalizeCatalog: normalizeOpenRouterCatalog,
	fetchCatalog: fetchOpenRouterCatalog,
};
