import type { KiloCatalogModelRaw, NormalizedCatalog } from "../types";
import {
	fetchCatalogJson,
	type FreeResolution,
	inspectPricing,
	normalizeOpenAiCatalog,
} from "./shared";
import type { AdapterFetchOptions, ProviderAdapter } from "./types";

export const OPENROUTER_PROVIDER = "openrouter" as const;
export const OPENROUTER_DEFAULT_BASE_URL = "https://openrouter.ai/api/v1";

/**
 * OpenRouter normally exposes no `isFree` boolean on `/api/v1/models`, so
 * pricing is authoritative (`prompt === 0`, `completion === 0`, and no non-zero
 * or unparseable extra fees). If an explicit `isFree` field IS present and is
 * `false` or non-boolean, fail closed (`free: false`).
 */
export function resolveOpenRouterFreeStatus(raw: KiloCatalogModelRaw): FreeResolution {
	const pricing = inspectPricing(raw.pricing);
	const { hasZeroTokenPricing, hasNonZeroExtraPricing } = pricing;
	const hasIsFree = raw.isFree !== undefined && raw.isFree !== null;
	const invalidIsFree = hasIsFree && typeof raw.isFree !== "boolean";
	const explicitlyNotFree = raw.isFree === false || invalidIsFree;
	return {
		free: !explicitlyNotFree && hasZeroTokenPricing && !hasNonZeroExtraPricing,
		freeSource: "pricing",
		hasZeroTokenPricing,
		hasNonZeroExtraPricing,
		pricingPresent: pricing.pricingPresent,
		hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
		invalidIsFree,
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
