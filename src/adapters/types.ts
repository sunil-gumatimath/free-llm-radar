import type { NormalizedCatalog } from "../types";

export type ProviderName = "kilo" | "openrouter";

export interface AdapterFetchOptions {
	baseUrl: string;
	apiKey?: string;
	timeoutMs?: number;
	fetchFn?: typeof fetch;
}

export interface ProviderAdapter {
	readonly name: ProviderName;
	readonly defaultBaseUrl: string;
	readonly baseUrlEnv: string;
	readonly apiKeyEnv: string;
	readonly preferXApiKeyOnChat: boolean;
	normalizeCatalog(json: unknown, source: string): NormalizedCatalog;
	fetchCatalog(options: AdapterFetchOptions): Promise<NormalizedCatalog>;
}
