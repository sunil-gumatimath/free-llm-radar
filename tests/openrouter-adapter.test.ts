import { describe, expect, test } from "bun:test";
import {
	fetchOpenRouterCatalog,
	normalizeOpenRouterCatalog,
	resolveOpenRouterFreeStatus,
} from "../src/adapters/openrouter";

describe("openrouter adapter", () => {
	test("marks models with exact zero prompt/completion and no extra fees as free", () => {
		const res = resolveOpenRouterFreeStatus({
			id: "prime-intellect/intellect-4:free",
			pricing: { prompt: "0", completion: "0" },
		});
		expect(res.free).toBe(true);
		expect(res.freeSource).toBe("pricing");
	});

	test("rejects $0 token models with positive per-request fee (lyria)", () => {
		const res = resolveOpenRouterFreeStatus({
			id: "google/lyria-4",
			pricing: { prompt: "0", completion: "0", request: "0.1" },
		});
		expect(res.free).toBe(false);
		expect(res.hasNonZeroExtraPricing).toBe(true);
	});

	test("respects explicit isFree:false on OpenRouter responses", () => {
		const res = resolveOpenRouterFreeStatus({
			id: "example/paid:free",
			isFree: false,
			pricing: { prompt: "0", completion: "0" },
		});
		expect(res.free).toBe(false);
	});

	test("never trusts :free suffix when pricing is missing or non-zero", () => {
		expect(resolveOpenRouterFreeStatus({ id: "foo/bar:free" }).free).toBe(false);
		expect(
			resolveOpenRouterFreeStatus({
				id: "foo/bar:free",
				pricing: { prompt: "0.0001", completion: "0" },
			}).free,
		).toBe(false);
	});

	test("normalizes OpenRouter payload with provider-qualified IDs", () => {
		const catalog = normalizeOpenRouterCatalog(
			{
				data: [
					{
						id: "nvidia/nemotron-3.5-super-vl:free",
						name: "Nemotron Super VL",
						context_length: 1_000_000,
						top_provider: { max_completion_tokens: 131_072 },
						pricing: { prompt: "0", completion: "0" },
						architecture: {
							input_modalities: ["text", "image"],
							output_modalities: ["text"],
						},
						supported_parameters: ["tools", "max_tokens"],
					},
					{
						id: "google/lyria-3-pro-preview",
						pricing: { prompt: "0", completion: "0", request: "0.08" },
					},
				],
			},
			"https://openrouter.ai/api/v1/models",
		);
		expect(catalog.provider).toBe("openrouter");
		expect(catalog.entries[0]?.qualifiedId).toBe(
			"openrouter/nvidia/nemotron-3.5-super-vl:free",
		);
		expect(catalog.entries[0]?.free).toBe(true);
		expect(catalog.entries[1]?.free).toBe(false);
	});

	test("sends Bearer header and redacts secrets on error", async () => {
		const authHeaders: Array<string | null> = [];
		const okFetch = (async (_url: string | URL | Request, init?: RequestInit) => {
			authHeaders.push(new Headers(init?.headers).get("Authorization"));
			return new Response(JSON.stringify({ data: [] }), { status: 200 });
		}) as unknown as typeof fetch;
		await fetchOpenRouterCatalog({
			baseUrl: "https://openrouter.test/api/v1",
			apiKey: "or-secret-777",
			fetchFn: okFetch,
		});
		expect(authHeaders).toEqual(["Bearer or-secret-777"]);

		const failFetch = (async () =>
			new Response("denied or-secret-777", { status: 401 })) as unknown as typeof fetch;
		await expect(
			fetchOpenRouterCatalog({
				baseUrl: "https://openrouter.test/api/v1",
				apiKey: "or-secret-777",
				fetchFn: failFetch,
			}),
		).rejects.toThrow(/\[REDACTED\]/);
	});
});
