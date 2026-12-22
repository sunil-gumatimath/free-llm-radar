import { describe, expect, test } from "bun:test";
import { percentile, recordProbeSample } from "../src/health";
import type { ModelProbeSnapshot } from "../src/types";

function makeSnapshot(
	at: string,
	overrides: {
		chatOk?: boolean;
		chatLatencyMs?: number;
		chatStatus?: number;
		toolOk?: boolean;
		toolLatencyMs?: number;
		mathStatus?: number;
	} = {},
): ModelProbeSnapshot {
	return {
		lastProbedAt: at,
		chatText: {
			ok: overrides.chatOk ?? true,
			latencyMs: overrides.chatLatencyMs ?? 500,
			status: overrides.chatStatus ?? 200,
		},
		toolCall: {
			ok: overrides.toolOk ?? true,
			latencyMs: overrides.toolLatencyMs ?? 600,
			status: 200,
		},
		reasoningDisableable: { ok: true, latencyMs: 400, status: 200 },
		jsonExtraction: { ok: true, score: 1, latencyMs: 700, status: 200 },
		financeMath: {
			ok: overrides.mathStatus !== 429,
			score: overrides.mathStatus === 429 ? 0 : 1,
			latencyMs: 800,
			status: overrides.mathStatus ?? 200,
		},
	};
}

describe("health", () => {
	test("computes nearest-rank percentiles", () => {
		expect(percentile([], 50)).toBeNull();
		expect(percentile([100, 200, 300, 400, 500], 50)).toBe(300);
		expect(percentile([100, 200, 300, 400, 500], 95)).toBe(500);
	});

	test("tracks rolling 7d uptime, latency, 429 count, and prunes old samples", () => {
		let health = recordProbeSample(
			{ toolOnly: false },
			makeSnapshot("2026-12-01T00:00:00.000Z", { chatOk: false, chatStatus: 500 }),
		);
		health = recordProbeSample(
			{ toolOnly: false, health },
			makeSnapshot("2026-12-15T00:00:00.000Z", { chatOk: true, chatLatencyMs: 200 }),
		);
		health = recordProbeSample(
			{ toolOnly: false, health },
			makeSnapshot("2026-12-16T00:00:00.000Z", {
				chatOk: true,
				chatLatencyMs: 800,
				mathStatus: 429,
			}),
		);
		health = recordProbeSample(
			{ toolOnly: false, health },
			makeSnapshot("2026-12-17T00:00:00.000Z", { chatOk: false, chatStatus: 404 }),
		);

		expect(health.samples.length).toBe(3); // 2026-12-01 pruned
		expect(health.successRate7d).toBeCloseTo(0.6667, 4);
		expect(health.rateLimitHits7d).toBe(1);
		expect(health.latencyP50Ms).toBe(200);
		expect(health.latencyP95Ms).toBe(800);
		expect(health.consecutiveFailures).toBe(1);
		expect(health.lastFailureStatus).toBe(404);
		expect(health.lastOkAt).toBe("2026-12-16T00:00:00.000Z");

		// Recovery resets consecutiveFailures and clears lastFailureStatus
		health = recordProbeSample(
			{ toolOnly: false, health },
			makeSnapshot("2026-12-18T00:00:00.000Z", { chatOk: true, chatLatencyMs: 300 }),
		);
		expect(health.consecutiveFailures).toBe(0);
		expect(health.lastFailureStatus).toBeNull();
	});

	test("uses toolCall outcome for toolOnly models", () => {
		const health = recordProbeSample(
			{ toolOnly: true },
			makeSnapshot("2026-12-19T00:00:00.000Z", {
				chatOk: false,
				toolOk: true,
				toolLatencyMs: 350,
			}),
		);
		expect(health.successRate7d).toBe(1);
		expect(health.latencyP50Ms).toBe(350);
		expect(health.consecutiveFailures).toBe(0);
	});

	test("marks tool-only chat 404 as notFound even when the tool probe was skipped", () => {
		const snapshot = makeSnapshot("2026-12-19T00:00:00.000Z", {
			chatOk: false,
			chatStatus: 404,
			toolOk: false,
		});
		snapshot.toolCall = {
			ok: false,
			skipped: true,
			skipReason: "short-circuited after chat HTTP 404",
		};
		const health = recordProbeSample({ toolOnly: true }, snapshot);
		expect(health.samples[0]?.notFound).toBe(true);
		expect(health.lastFailureStatus).toBeNull();
	});
});
