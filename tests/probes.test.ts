import { describe, expect, test } from "bun:test";
import { CostGateError } from "../src/cost-gate";
import { probeChatText } from "../src/probes/chat";
import { chatCompletionsUrl, createProbeClient } from "../src/probes/client";
import { probeFinanceMath, probeJsonExtraction } from "../src/probes/json-math";
import { probeReasoning } from "../src/probes/reasoning";
import { runLiveProbes } from "../src/probes/runner";
import { probeToolCall } from "../src/probes/tools";
import { probeVision, RED_16X16_PNG_DATA_URL } from "../src/probes/vision";
import type {
	ActiveModelState,
	NormalizedCatalogEntry,
	ProviderState,
} from "../src/types";

function jsonResponse(body: unknown, status = 200): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { "Content-Type": "application/json" },
	});
}

function makeModel(overrides: Partial<ActiveModelState> = {}): ActiveModelState {
	return {
		id: "vendor/chat:free",
		qualifiedId: "kilo/vendor/chat:free",
		status: "active",
		kind: "chat",
		free: true,
		freeSource: "isFree",
		privacyTier: "standard",
		toolOnly: false,
		contextLength: 256_000,
		maxOutput: 65_536,
		firstSeenAt: "2026-12-18T00:00:00.000Z",
		lastSeenAt: "2026-12-19T00:00:00.000Z",
		advertised: {
			tools: true,
			vision: false,
			reasoning: true,
			reasoningEffort: false,
			inputModalities: ["text"],
			outputModalities: ["text"],
			supportedParameters: ["tools", "max_tokens", "reasoning"],
		},
		tags: ["tools"],
		...overrides,
	};
}

function makeCatalogEntry(
	overrides: Partial<NormalizedCatalogEntry> = {},
): NormalizedCatalogEntry {
	return {
		id: "vendor/chat:free",
		qualifiedId: "kilo/vendor/chat:free",
		free: true,
		freeSource: "isFree",
		rawIsFree: true,
		hasZeroTokenPricing: true,
		hasNonZeroExtraPricing: false,
		advertised: {
			tools: true,
			vision: false,
			inputModalities: ["text"],
			outputModalities: ["text"],
			supportedParameters: ["tools", "max_tokens"],
		},
		...overrides,
	};
}

describe("probes", () => {
	test("builds chat/completions URL with or without /v1 suffix", () => {
		expect(chatCompletionsUrl("https://api.kilo.ai/api/gateway")).toBe(
			"https://api.kilo.ai/api/gateway/v1/chat/completions",
		);
		expect(chatCompletionsUrl("https://api.kilo.ai/api/gateway/v1/")).toBe(
			"https://api.kilo.ai/api/gateway/v1/chat/completions",
		);
	});

	test("uses x-api-key first, falls back to Bearer on 401, and redacts errors", async () => {
		const seen: Array<{ xApiKey: string | null; auth: string | null }> = [];
		const client = createProbeClient({
			baseUrl: "https://kilo.test/api/gateway",
			apiKey: "kilo-secret-123",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const headers = new Headers(init?.headers);
				seen.push({
					xApiKey: headers.get("x-api-key"),
					auth: headers.get("Authorization"),
				});
				if (seen.length === 1) return new Response("bad key", { status: 401 });
				return jsonResponse({ choices: [{ message: { content: "OK" } }] });
			}) as unknown as typeof fetch,
		});

		const res = await client.chat({
			model: "vendor/chat:free",
			messages: [{ role: "user", content: "hi" }],
			max_tokens: 16,
		});
		expect(res.ok).toBe(true);
		expect(res.text).toBe("OK");
		expect(seen).toEqual([
			{ xApiKey: "kilo-secret-123", auth: null },
			{ xApiKey: null, auth: "Bearer kilo-secret-123" },
		]);

		const failClient = createProbeClient({
			baseUrl: "https://kilo.test/api/gateway",
			apiKey: "kilo-secret-123",
			fetchFn: (async () =>
				new Response("leaked kilo-secret-123", {
					status: 500,
				})) as unknown as typeof fetch,
		});
		const fail = await failClient.chat({
			model: "vendor/chat:free",
			messages: [{ role: "user", content: "hi" }],
			max_tokens: 16,
		});
		expect(fail.ok).toBe(false);
		expect(fail.error).toContain("[REDACTED]");
		expect(fail.error).not.toContain("kilo-secret-123");
	});

	test("chatText rejects empty content (reasoning burn / tool-only)", async () => {
		const client = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async () =>
				jsonResponse({
					choices: [{ message: { content: "" }, finish_reason: "length" }],
				})) as unknown as typeof fetch,
		});
		const outcome = await probeChatText(client, "m");
		expect(outcome.ok).toBe(false);
		expect(outcome.error).toMatch(/empty/i);
	});

	test("toolCall validates tool name, JSON args, and round-trip", async () => {
		let callCount = 0;
		const client = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async () => {
				callCount += 1;
				if (callCount === 1) {
					return jsonResponse({
						choices: [
							{
								message: {
									content: null,
									tool_calls: [
										{
											id: "call_1",
											type: "function",
											function: {
												name: "get_weather",
												arguments: JSON.stringify({ city: "Tokyo" }),
											},
										},
									],
								},
							},
						],
					});
				}
				return jsonResponse({
					choices: [{ message: { content: "It is 18C and clear in Tokyo." } }],
				});
			}) as unknown as typeof fetch,
		});

		const outcome = await probeToolCall(client, "m");
		expect(outcome.ok).toBe(true);
		expect(outcome.details?.roundTripOk).toBe(true);
	});

	test("reasoning checks enabled:false and supported efforts", async () => {
		const client = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const body = JSON.parse(String(init?.body)) as {
					reasoning?: { enabled: boolean };
					reasoning_effort?: string;
				};
				if (body.reasoning?.enabled === false) {
					return jsonResponse({ choices: [{ message: { content: "OK" } }] });
				}
				if (body.reasoning_effort === "low" || body.reasoning_effort === "high") {
					return jsonResponse({ choices: [{ message: { content: "OK" } }] });
				}
				return new Response("unsupported effort", { status: 400 });
			}) as unknown as typeof fetch,
		});

		const outcome = await probeReasoning(client, "m", { checkEfforts: true });
		expect(outcome.ok).toBe(true);
		expect(outcome.supportedEfforts).toEqual(["low", "high"]);
	});

	test("jsonExtraction and financeMath score deterministic payloads", async () => {
		const jsonClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const body = JSON.parse(String(init?.body)) as {
					messages: Array<{ content: string }>;
				};
				const prompt = body.messages[0].content;
				if (prompt.includes("Trader Joe")) {
					return jsonResponse({
						choices: [
							{
								message: {
									content:
										'```json\n{"type":"expense","amount":45.5,"date":"2026-12-10","description":"Trader Joe\'s groceries"}\n```',
								},
							},
						],
					});
				}
				if (prompt.includes("Dining spend")) {
					return jsonResponse({
						choices: [
							{
								message: {
									content:
										'{"insights":[{"type":"anomaly","amount":180.25,"category":"Dining"}]}',
								},
							},
						],
					});
				}
				if (prompt.includes("savingsRatePct")) {
					return jsonResponse({
						choices: [
							{
								message: {
									content: '{"totalExpenses":2400,"netSavings":2600,"savingsRatePct":52}',
								},
							},
						],
					});
				}
				if (prompt.includes("remaining")) {
					return jsonResponse({
						choices: [{ message: { content: '{"remaining":158}' } }],
					});
				}
				return jsonResponse({
					choices: [{ message: { content: '{"ratio":2.3,"isAnomaly":true}' } }],
				});
			}) as unknown as typeof fetch,
		});

		const jsonOutcome = await probeJsonExtraction(jsonClient, "m");
		expect(jsonOutcome.ok).toBe(true);
		expect(jsonOutcome.score).toBe(1);

		const mathOutcome = await probeFinanceMath(jsonClient, "m");
		expect(mathOutcome.ok).toBe(true);
		expect(mathOutcome.score).toBe(1);
	});

	test("vision embeds a valid 16x16 PNG and checks dominant color", async () => {
		const base64 = RED_16X16_PNG_DATA_URL.replace("data:image/png;base64,", "");
		const png = Buffer.from(base64, "base64");
		expect([...png.subarray(0, 8)]).toEqual([137, 80, 78, 71, 13, 10, 26, 10]);
		expect(png.readUInt32BE(16)).toBe(16);
		expect(png.readUInt32BE(20)).toBe(16);

		const client = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async () =>
				jsonResponse({
					choices: [{ message: { content: "Red" } }],
				})) as unknown as typeof fetch,
		});
		const outcome = await probeVision(client, "m");
		expect(outcome.ok).toBe(true);
	});

	test("runner enforces cost gate, short-circuits 404, skips fresh healthy, and runs toolOnly", async () => {
		const paidState: ProviderState = {
			provider: "kilo",
			source: "test",
			lastRunAt: "2026-12-19T00:00:00.000Z",
			lastCatalogCount: 1,
			activeModels: { "vendor/chat:free": makeModel() },
			revoked: {},
			events: [],
		};
		const noopClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async () => {
				throw new Error("Should never be called!");
			}) as unknown as typeof fetch,
		});
		await expect(
			runLiveProbes({
				client: noopClient,
				state: paidState,
				catalogById: new Map([
					["vendor/chat:free", makeCatalogEntry({ free: false, rawIsFree: false })],
				]),
				nowIso: "2026-12-19T01:00:00.000Z",
			}),
		).rejects.toThrow(CostGateError);

		const state: ProviderState = {
			provider: "kilo",
			source: "test",
			lastRunAt: "2026-12-19T00:00:00.000Z",
			lastCatalogCount: 3,
			activeModels: {
				"vendor/dead:free": makeModel({ id: "vendor/dead:free" }),
				"vendor/fresh:free": makeModel({
					id: "vendor/fresh:free",
					health: {
						samples: [],
						consecutiveFailures: 0,
						lastOkAt: "2026-12-19T00:00:00.000Z",
						lastProbedAt: "2026-12-19T00:00:00.000Z",
						lastFailedAt: null,
						lastFailureStatus: null,
						successRate7d: 1,
						rateLimitHits7d: 0,
						latencyP50Ms: 500,
						latencyP95Ms: 500,
					},
				}),
				"vendor/toolonly:free": makeModel({
					id: "vendor/toolonly:free",
					toolOnly: true,
				}),
			},
			revoked: {},
			events: [],
		};

		const calledModels: string[] = [];
		const mockClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "key",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const body = JSON.parse(String(init?.body)) as {
					model: string;
					tools?: unknown[];
				};
				calledModels.push(body.model);
				if (body.model === "vendor/dead:free") {
					return new Response("not found", { status: 404 });
				}
				if (body.tools) {
					return jsonResponse({
						choices: [
							{
								message: {
									content: null,
									tool_calls: [
										{
											id: "c1",
											type: "function",
											function: {
												name: "get_weather",
												arguments: '{"city":"Tokyo"}',
											},
										},
									],
								},
							},
						],
					});
				}
				return jsonResponse({ choices: [{ message: { content: "" } }] });
			}) as unknown as typeof fetch,
		});

		const result = await runLiveProbes({
			client: mockClient,
			state,
			catalogById: new Map([
				["vendor/dead:free", makeCatalogEntry({ id: "vendor/dead:free" })],
				["vendor/fresh:free", makeCatalogEntry({ id: "vendor/fresh:free" })],
				["vendor/toolonly:free", makeCatalogEntry({ id: "vendor/toolonly:free" })],
			]),
			nowIso: "2026-12-19T02:00:00.000Z",
			skipFreshHours: 20,
			concurrency: 2,
		});

		expect(result.skipped).toEqual([
			{ id: "vendor/fresh:free", reason: "probed within 20h and healthy" },
		]);
		expect(result.snapshots.get("vendor/dead:free")?.chatText.status).toBe(404);
		expect(result.snapshots.get("vendor/dead:free")?.toolCall.skipped).toBe(true);
		expect(calledModels.filter((m) => m === "vendor/dead:free").length).toBe(1);
		expect(result.snapshots.get("vendor/toolonly:free")?.chatText.ok).toBe(false);
		expect(result.snapshots.get("vendor/toolonly:free")?.toolCall.ok).toBe(true);
		expect(result.snapshots.get("vendor/toolonly:free")?.jsonExtraction.skipped).toBe(
			true,
		);
	});
	test("runner skips routers, aborts sweep on 429, and enforces request budget", async () => {
		const mkState = (ids: string[]): ProviderState => ({
			provider: "kilo",
			source: "test",
			lastRunAt: "2026-12-19T00:00:00.000Z",
			lastCatalogCount: ids.length,
			activeModels: Object.fromEntries(
				ids.map((id) => [
					id,
					makeModel({
						id,
						kind: id.includes("router") ? "router" : "chat",
					}),
				]),
			),
			revoked: {},
			events: [],
		});
		const catalog = (ids: string[]) =>
			new Map(ids.map((id) => [id, makeCatalogEntry({ id })]));

		// 429 on first model aborts the rest of the sweep (concurrency 1).
		const abortIds = ["a/first:free", "b/second:free", "c/router:free"];
		let calls = 0;
		const rateLimited = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "test-key",
			fetchFn: (async () => {
				calls += 1;
				return new Response("slow down", { status: 429 });
			}) as unknown as typeof fetch,
		});
		const aborted = await runLiveProbes({
			client: rateLimited,
			state: mkState(abortIds),
			catalogById: catalog(abortIds),
			nowIso: "2026-12-19T01:00:00.000Z",
			concurrency: 1,
		});
		expect(calls).toBe(1);
		expect(aborted.aborted).toBe(true);
		expect(aborted.snapshots.size).toBe(1);
		expect(aborted.incompleteIds.has("a/first:free")).toBe(true);
		expect(aborted.skipped.map((s) => s.id).sort()).toEqual([
			"b/second:free",
			"c/router:free",
		]);

		// Budget caps total live requests and marks cut-short snapshot incomplete.
		let budgetCalls = 0;
		const okClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "test-key",
			fetchFn: (async () => {
				budgetCalls += 1;
				return jsonResponse({ choices: [{ message: { content: "ok" } }] });
			}) as unknown as typeof fetch,
		});
		const budgetIds = ["a/one:free", "b/two:free"];
		const budgeted = await runLiveProbes({
			client: okClient,
			state: mkState(budgetIds),
			catalogById: catalog(budgetIds),
			nowIso: "2026-12-19T01:00:00.000Z",
			concurrency: 1,
			maxRequests: 3,
		});
		expect(budgetCalls).toBe(3);
		expect(budgeted.incompleteIds.has("a/one:free")).toBe(true);
	});

	test("caches Bearer auth after 401 retry and counts HTTP attempts against maxRequests", async () => {
		const attempts: Array<{ xApiKey: string | null; auth: string | null }> = [];
		const bearerOnlyClient = createProbeClient({
			baseUrl: "https://kilo.test/api/gateway",
			apiKey: "kilo-bearer-key",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const headers = new Headers(init?.headers);
				attempts.push({
					xApiKey: headers.get("x-api-key"),
					auth: headers.get("Authorization"),
				});
				if (headers.get("x-api-key")) {
					return new Response("invalid scheme", { status: 401 });
				}
				return jsonResponse({ choices: [{ message: { content: "OK" } }] });
			}) as unknown as typeof fetch,
		});

		const first = await bearerOnlyClient.chat({
			model: "vendor/chat:free",
			messages: [{ role: "user", content: "hi" }],
			max_tokens: 16,
		});
		const second = await bearerOnlyClient.chat({
			model: "vendor/chat:free",
			messages: [{ role: "user", content: "hi again" }],
			max_tokens: 16,
		});
		expect(first.ok).toBe(true);
		expect(second.ok).toBe(true);
		// Only the first call retried; second call went straight to Bearer.
		expect(attempts).toEqual([
			{ xApiKey: "kilo-bearer-key", auth: null },
			{ xApiKey: null, auth: "Bearer kilo-bearer-key" },
			{ xApiKey: null, auth: "Bearer kilo-bearer-key" },
		]);

		// Now verify a fresh client under maxRequests=2 counts the 401 + Bearer retry as 2 HTTP calls.
		let httpAttempts = 0;
		const freshClient = createProbeClient({
			baseUrl: "https://kilo.test/api/gateway",
			apiKey: "kilo-bearer-key",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				httpAttempts += 1;
				const headers = new Headers(init?.headers);
				if (headers.get("x-api-key")) {
					return new Response("invalid scheme", { status: 401 });
				}
				return jsonResponse({ choices: [{ message: { content: "OK" } }] });
			}) as unknown as typeof fetch,
		});
		const state: ProviderState = {
			provider: "kilo",
			source: "test",
			lastRunAt: "2026-12-19T00:00:00.000Z",
			lastCatalogCount: 1,
			activeModels: { "a/one:free": makeModel({ id: "a/one:free" }) },
			revoked: {},
			events: [],
		};
		const run = await runLiveProbes({
			client: freshClient,
			state,
			catalogById: new Map([["a/one:free", makeCatalogEntry({ id: "a/one:free" })]]),
			nowIso: "2026-12-19T01:00:00.000Z",
			concurrency: 1,
			maxRequests: 2,
		});
		expect(httpAttempts).toBe(2);
		expect(run.incompleteIds.has("a/one:free")).toBe(true);
	});

	test("propagates abortStatus from tool round-trip, reasoning effort loop, and json-math 402", async () => {
		let toolStep = 0;
		const toolClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			fetchFn: (async () => {
				toolStep += 1;
				if (toolStep === 1) {
					return jsonResponse({
						choices: [
							{
								message: {
									content: null,
									tool_calls: [
										{
											id: "c1",
											type: "function",
											function: { name: "get_weather", arguments: '{"city":"Tokyo"}' },
										},
									],
								},
							},
						],
					});
				}
				return new Response("rate limited", { status: 429 });
			}) as unknown as typeof fetch,
		});
		const toolOutcome = await probeToolCall(toolClient, "m");
		expect(toolOutcome.ok).toBe(false);
		expect(toolOutcome.abortStatus).toBe(429);

		let reasonStep = 0;
		const reasonClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			fetchFn: (async () => {
				reasonStep += 1;
				if (reasonStep === 1) {
					return jsonResponse({ choices: [{ message: { content: "OK" } }] });
				}
				return new Response("payment required", { status: 402 });
			}) as unknown as typeof fetch,
		});
		const reasonOutcome = await probeReasoning(reasonClient, "m", { checkEfforts: true });
		expect(reasonStep).toBe(2); // stopped immediately on 402
		expect(reasonOutcome.abortStatus).toBe(402);

		let mathStep = 0;
		const mathClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			fetchFn: (async () => {
				mathStep += 1;
				return new Response("payment required", { status: 402 });
			}) as unknown as typeof fetch,
		});
		const mathOutcome = await probeFinanceMath(mathClient, "m");
		expect(mathStep).toBe(1);
		expect(mathOutcome.abortStatus).toBe(402);
	});

	test("caps oversized responses, avoids Bearer cache poisoning on 500, and handles maxRequests:NaN", async () => {
		const hugeClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			maxResponseBytes: 64,
			fetchFn: (async () =>
				new Response(JSON.stringify({ pad: "x".repeat(500) }), {
					status: 200,
				})) as unknown as typeof fetch,
		});
		const huge = await hugeClient.chat({
			model: "m",
			messages: [{ role: "user", content: "hi" }],
			max_tokens: 16,
		});
		expect(huge.ok).toBe(false);
		expect(huge.error).toMatch(/byte limit/i);

		// 500 on Bearer retry must NOT cache Bearer for the next call.
		const headersSeen: Array<{ xApiKey: string | null; auth: string | null }> = [];
		const flakyClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			fetchFn: (async (_url: string | URL | Request, init?: RequestInit) => {
				const h = new Headers(init?.headers);
				headersSeen.push({
					xApiKey: h.get("x-api-key"),
					auth: h.get("Authorization"),
				});
				if (headersSeen.length === 1) return new Response("unauth", { status: 401 });
				if (headersSeen.length === 2) return new Response("err", { status: 500 });
				return jsonResponse({ choices: [{ message: { content: "OK" } }] });
			}) as unknown as typeof fetch,
		});
		await flakyClient.chat({
			model: "m",
			messages: [{ role: "user", content: "1" }],
			max_tokens: 8,
		});
		await flakyClient.chat({
			model: "m",
			messages: [{ role: "user", content: "2" }],
			max_tokens: 8,
		});
		expect(headersSeen[2]).toEqual({ xApiKey: "k", auth: null });

		// maxRequests: NaN falls back to bounded default instead of disabling cap.
		let calls = 0;
		const nanClient = createProbeClient({
			baseUrl: "https://kilo.test",
			apiKey: "k",
			fetchFn: (async () => {
				calls += 1;
				return jsonResponse({ choices: [{ message: { content: "OK" } }] });
			}) as unknown as typeof fetch,
		});
		const state: ProviderState = {
			provider: "kilo",
			source: "test",
			lastRunAt: "2026-12-19T00:00:00.000Z",
			lastCatalogCount: 1,
			activeModels: { "a/one:free": makeModel({ id: "a/one:free" }) },
			revoked: {},
			events: [],
		};
		await runLiveProbes({
			client: nanClient,
			state,
			catalogById: new Map([["a/one:free", makeCatalogEntry({ id: "a/one:free" })]]),
			nowIso: "2026-12-19T01:00:00.000Z",
			maxRequests: Number.NaN,
			maxDurationMs: 0,
		});
		expect(calls).toBe(0);
	});
});
