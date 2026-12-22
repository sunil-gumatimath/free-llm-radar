import type {
	KiloCatalogModelRaw,
	NormalizedCatalog,
	NormalizedCatalogEntry,
} from "../types";
import {
	fetchCatalogJson,
	type FreeResolution,
	inspectPricing,
	normalizeOpenAiCatalog,
} from "./shared";
import type { AdapterFetchOptions, ProviderAdapter } from "./types";

export const KILO_PROVIDER = "kilo" as const;
export const KILO_DEFAULT_BASE_URL = "https://api.kilo.ai/api/gateway";

/**
 * Resolve free-tier status from a Kilo catalog entry.
 *
 * - Non-boolean defined `isFree` (e.g. `"false"`, `0`) fails closed (`free: false`).
 * - `isFree: true` still requires pricing (when present) to confirm exact $0
 *   prompt/completion with no non-zero or unparseable extra fees.
 * - Pricing fallback applies ONLY when `isFree` is omitted/null.
 * - Model ID suffixes (`:free` / `-free`) are never trusted.
 */
export function resolveKiloFreeStatus(raw: KiloCatalogModelRaw): FreeResolution {
	const pricing = inspectPricing(raw.pricing);
	const { hasZeroTokenPricing, hasNonZeroExtraPricing } = pricing;

	if (raw.isFree !== undefined && raw.isFree !== null) {
		if (typeof raw.isFree !== "boolean") {
			return {
				free: false,
				freeSource: "isFree",
				hasZeroTokenPricing,
				hasNonZeroExtraPricing,
				pricingPresent: pricing.pricingPresent,
				hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
				invalidIsFree: true,
			};
		}
		const pricingContradictsFree =
			pricing.pricingPresent &&
			(!hasZeroTokenPricing || hasNonZeroExtraPricing || pricing.hasPositiveTokenPricing);
		return {
			free: raw.isFree && !pricingContradictsFree,
			freeSource: "isFree",
			hasZeroTokenPricing,
			hasNonZeroExtraPricing,
			pricingPresent: pricing.pricingPresent,
			hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
			invalidIsFree: false,
		};
	}

	return {
		free: hasZeroTokenPricing && !hasNonZeroExtraPricing,
		freeSource: "pricing",
		hasZeroTokenPricing,
		hasNonZeroExtraPricing,
		pricingPresent: pricing.pricingPresent,
		hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
		invalidIsFree: false,
	};
}

export function normalizeKiloModel(
	raw: KiloCatalogModelRaw,
): NormalizedCatalogEntry | null {
	const catalog = normalizeOpenAiCatalog(
		KILO_PROVIDER,
		[raw],
		"inline",
		resolveKiloFreeStatus,
	);
	return catalog.entries[0] ?? null;
}

export function normalizeKiloCatalog(json: unknown, source: string): NormalizedCatalog {
	return normalizeOpenAiCatalog(KILO_PROVIDER, json, source, resolveKiloFreeStatus);
}

export type FetchKiloOptions = AdapterFetchOptions;

export async function fetchKiloCatalog(
	options: FetchKiloOptions,
): Promise<NormalizedCatalog> {
	const baseUrl = options.baseUrl.replace(/\/+$/, "");
	const url = `${baseUrl}/models`;
	const json = await fetchCatalogJson({
		providerLabel: "Kilo",
		url,
		apiKey: options.apiKey,
		timeoutMs: options.timeoutMs,
		allowXApiKeyFallback: true,
		fetchFn: options.fetchFn,
	});
	return normalizeKiloCatalog(json, url);
}

export const kiloAdapter: ProviderAdapter = {
	name: KILO_PROVIDER,
	defaultBaseUrl: KILO_DEFAULT_BASE_URL,
	baseUrlEnv: "KILO_BASE_URL",
	apiKeyEnv: "KILO_API_KEY",
	preferXApiKeyOnChat: true,
	normalizeCatalog: normalizeKiloCatalog,
	fetchCatalog: fetchKiloCatalog,
};
