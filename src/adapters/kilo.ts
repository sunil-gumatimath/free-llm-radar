import type {
	FreeSource,
	KiloCatalogModelRaw,
	NormalizedCatalog,
	NormalizedCatalogEntry,
} from "../types";
import { fetchCatalogJson, inspectPricing, normalizeOpenAiCatalog } from "./shared";
import type { AdapterFetchOptions, ProviderAdapter } from "./types";

export const KILO_PROVIDER = "kilo" as const;
export const KILO_DEFAULT_BASE_URL = "https://api.kilo.ai/api/gateway";

/**
 * Resolve free-tier status from a Kilo catalog entry.
 *
 * `isFree` is authoritative because Kilo bills against it and marks $0-token
 * non-free models (e.g., `google/lyria-*` with per-request fees, or paid
 * variants with zero token pricing fields) as `isFree: false`.
 *
 * Pricing fallback applies ONLY when `isFree` is omitted, and requires both
 * prompt and completion to parse to 0 with no positive extra fee fields.
 * Model ID suffixes (`:free` / `-free`) are never trusted here.
 */
export function resolveKiloFreeStatus(raw: KiloCatalogModelRaw): {
	free: boolean;
	freeSource: FreeSource;
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
	pricingPresent: boolean;
	hasPositiveTokenPricing: boolean;
} {
	const pricing = inspectPricing(raw.pricing);
	const { hasZeroTokenPricing, hasNonZeroExtraPricing } = pricing;

	if (typeof raw.isFree === "boolean") {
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
		};
	}

	return {
		free: hasZeroTokenPricing && !hasNonZeroExtraPricing,
		freeSource: "pricing",
		hasZeroTokenPricing,
		hasNonZeroExtraPricing,
		pricingPresent: pricing.pricingPresent,
		hasPositiveTokenPricing: pricing.hasPositiveTokenPricing,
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
