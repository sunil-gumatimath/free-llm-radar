import { describe, expect, test } from "bun:test";
import {
	fetchKiloCatalog,
	normalizeKiloCatalog,
	resolveKiloFreeStatus,
} from "../src/adapters/kilo";
import { fetchCatalogJson } from "../src/adapters/shared";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

describe("kilo adapter", () => {
	test("prefers authoritative isFree over zero pricing", () => {
		const result = resolveKiloFreeStatus({
			id: "recursive/flint-v1.1",
			isFree: false,
			pricing: { prompt: "0", completion: "0" },
		});
		expect(result.free).toBe(false);
		expect(result.freeSource).toBe("isFree");
		expect(result.hasZeroTokenPricing).toBe(true);
	});

	test("rejects $0 token pricing with positive per-request fee on fallback", () => {
		const result = resolveKiloFreeStatus({
			id: "google/lyria-3-pro-preview",
			pricing: { prompt: "0", completion: "0", request: "0.08" },
		});
		expect(result.free).toBe(false);
		expect(result.freeSource).toBe("pricing");
		expect(result.hasNonZeroExtraPricing).toBe(true);
	});

	test("accepts zero pricing fallback when isFree is omitted and no extra fees exist", () => {
		const result = resolveKiloFreeStatus({
			id: "example/free-chat",
			pricing: { prompt: "0", completion: "0", request: "0" },
		});
		expect(result.free).toBe(true);
		expect(result.freeSource).toBe("pricing");
	});

	test("flags positive, sentinel, unparseable, and malformed pricing and aligns free=false", () => {
		for (const pricing of [
			{ prompt: "0", completion: "0", input_cache_read: "0.001" },
			{ prompt: "0", completion: "0", some_future_fee: "1" },
			{ prompt: "0", completion: "0", request: "-1" },
			{ prompt: "0", completion: "0", request: "variable" },
		]) {
			const result = resolveKiloFreeStatus({ id: "example/x", isFree: true, pricing });
			expect(result.hasNonZeroExtraPricing).toBe(true);
			expect(result.free).toBe(false);
		}
		const paid = resolveKiloFreeStatus({
			id: "example/y",
			isFree: true,
			pricing: { prompt: "0.001", completion: "0" },
		});
		expect(paid.hasPositiveTokenPricing).toBe(true);
		expect(paid.pricingPresent).toBe(true);
		expect(paid.free).toBe(false);

		const arrayPricing = resolveKiloFreeStatus({
			id: "example/z",
			isFree: true,
			pricing: [] as unknown as Record<string, unknown>,
		});
		expect(arrayPricing.pricingPresent).toBe(true);
		expect(arrayPricing.hasZeroTokenPricing).toBe(false);
		expect(arrayPricing.free).toBe(false);
	});

	test("fails closed on non-boolean isFree, non-boolean mayTrainOnYourPrompts, reserved IDs, and free-first duplicates", () => {
		const nonBoolFree = resolveKiloFreeStatus({
			id: "example/str-false",
			isFree: "false",
			pricing: { prompt: "0", completion: "0" },
		});
		expect(nonBoolFree.free).toBe(false);
		expect(nonBoolFree.invalidIsFree).toBe(true);

		const catalog = normalizeKiloCatalog(
			{
				data: [
					{
						id: "constructor",
						isFree: true,
						pricing: { prompt: "0", completion: "0" },
					},
					{
						id: "dup/model:free",
						isFree: true,
						mayTrainOnYourPrompts: "true",
						pricing: { prompt: "0", completion: "0" },
					},
					{
						id: "dup/model:free",
						isFree: false,
						pricing: { prompt: "0", completion: "0" },
					},
				],
			},
			"https://kilo.test/models?secret=abc",
		);
		expect(catalog.source).toBe("https://kilo.test/models");
		expect(catalog.entries.length).toBe(1);
		expect(catalog.entries[0]?.id).toBe("dup/model:free");
		expect(catalog.entries[0]?.free).toBe(false);
		expect(catalog.entries[0]?.advertised.mayTrainOnYourPrompts).toBe(true);
	});

	test("never trusts :free suffix when isFree and pricing are absent", () => {
		const result = resolveKiloFreeStatus({ id: "example/trap:free" });
		expect(result.free).toBe(false);
	});

	test("normalizes { data } payload and bare array payloads", () => {
		const fromObject = normalizeKiloCatalog(baselineFixture, "https://kilo.test/models");
		expect(fromObject.entries.length).toBe(10);

		const superVl = fromObject.entries.find(
			(e) => e.id === "nvidia/nemotron-3.5-super-vl:free",
		);
		expect(superVl?.advertised.tools).toBe(true);
		expect(superVl?.advertised.vision).toBe(true);
		expect(superVl?.contextLength).toBe(1_000_000);
		expect(superVl?.maxOutput).toBe(131_072);
		expect(superVl?.advertised.mayTrainOnYourPrompts).toBe(true);

		const fromArray = normalizeKiloCatalog(
			baselineFixture.data,
			"https://kilo.test/models",
		);
		expect(fromArray.entries.length).toBe(10);
	});

	test("throws on unexpected catalog payload shape", () => {
		expect(() =>
			normalizeKiloCatalog({ models: [] }, "https://kilo.test/models"),
		).toThrow(/Unexpected kilo catalog payload/i);
	});

	test("falls back from Bearer to x-api-key on 401 and redacts secrets on errors", async () => {
		const seenHeaders: Array<{ auth?: string | null; xApiKey?: string | null }> = [];
		const fetchMock = (async (_url: string | URL | Request, init?: RequestInit) => {
			const headers = new Headers(init?.headers);
			seenHeaders.push({
				auth: headers.get("Authorization"),
				xApiKey: headers.get("x-api-key"),
			});
			if (seenHeaders.length === 1) {
				return new Response("invalid token", { status: 401 });
			}
			return new Response(JSON.stringify(baselineFixture), {
				status: 200,
				headers: { "Content-Type": "application/json" },
			});
		}) as unknown as typeof fetch;

		const catalog = await fetchKiloCatalog({
			baseUrl: "https://kilo.test/api/gateway",
			apiKey: "secret-key-999",
			fetchFn: fetchMock,
		});
		expect(catalog.entries.length).toBe(10);
		expect(seenHeaders).toEqual([
			{ auth: "Bearer secret-key-999", xApiKey: null },
			{ auth: null, xApiKey: "secret-key-999" },
		]);

		const failingFetch = (async () =>
			new Response("rejected secret-key-999", {
				status: 500,
			})) as unknown as typeof fetch;
		await expect(
			fetchKiloCatalog({
				baseUrl: "https://kilo.test/api/gateway",
				apiKey: "secret-key-999",
				fetchFn: failingFetch,
			}),
		).rejects.toThrow(/\[REDACTED\]/);
	});

	test("blocks redirects, caps catalog response bytes, parses architecture.modality, and merges duplicates", async () => {
		await expect(
			fetchCatalogJson({
				providerLabel: "Kilo",
				url: "https://kilo.test/models",
				apiKey: "secret-key-999",
				fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
					expect(init?.redirect).toBe("manual");
					return new Response(null, {
						status: 307,
						headers: { Location: "http://169.254.169.254/latest/meta-data" },
					});
				}) as unknown as typeof fetch,
			}),
		).rejects.toThrow(/Blocked HTTP 307 redirect/);

		await expect(
			fetchCatalogJson({
				providerLabel: "Kilo",
				url: "https://kilo.test/models",
				maxBytes: 64,
				fetchFn: (async () =>
					new Response(JSON.stringify({ data: "x".repeat(500) }), {
						status: 200,
					})) as unknown as typeof fetch,
			}),
		).rejects.toThrow(/byte limit/i);

		await expect(
			fetchCatalogJson({
				providerLabel: "Kilo",
				url: "https://kilo.test/models",
				maxBytes: Number.NaN,
				fetchFn: (async () => new Response("{}")) as unknown as typeof fetch,
			}),
		).rejects.toThrow(/Invalid maxBytes/);

		const merged = normalizeKiloCatalog(
			{
				data: [
					{
						id: "dup/mixed:free",
						isFree: true,
						pricing: { prompt: "0", completion: "0" },
						architecture: { modality: "text->TEXT+IMAGE", output_modalities: ["text"] },
					},
					{
						id: "dup/mixed:free",
						isFree: true,
						mayTrainOnYourPrompts: true,
						pricing: { prompt: "0", completion: "0" },
						architecture: { output_modalities: ["EMBEDDING"] },
					},
				],
			},
			"https://kilo.test/models",
		);
		expect(merged.entries.length).toBe(1);
		expect(merged.entries[0]?.advertised.outputModalities).toEqual([
			"embedding",
			"image",
			"text",
		]);
		expect(merged.entries[0]?.advertised.mayTrainOnYourPrompts).toBe(true);
	});
});
