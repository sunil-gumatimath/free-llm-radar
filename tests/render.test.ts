import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { reconcileCatalog } from "../src/diff";
import { buildProviderOutput, emitProviderJson } from "../src/render/json";
import {
	README_END_MARKER,
	README_START_MARKER,
	renderReadmeSection,
	replaceReadmeSection,
} from "../src/render/readme";
import { escapeXml, renderRssFeed } from "../src/render/rss";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

describe("renderers", () => {
	const catalog = normalizeKiloCatalog(
		baselineFixture,
		"https://api.kilo.ai/api/gateway/models",
	);
	const { state } = reconcileCatalog({
		catalog,
		previousState: null,
		overrides: { schemaVersion: 1, models: {}, seedRevoked: [] },
		nowIso: "2026-12-19T12:00:00.000Z",
	});

	test("emits schemaVersion 1 JSON output with sorted models and tombstones", () => {
		const output = buildProviderOutput(state);
		expect(output.schemaVersion).toBe(1);
		expect(output.provider).toBe("kilo");
		expect(output.catalogCount).toBe(10);
		expect(output.models.every((m) => m.free === true && m.status === "active")).toBe(
			true,
		);
		expect(
			output.models.some((m) => m.id === "thinkingmachines/inkling-2-small:free"),
		).toBe(false);
		expect(
			output.revoked.some((r) => r.id === "thinkingmachines/inkling-2-small:free"),
		).toBe(true);
		expect(output.profiles).toEqual({
			"coding-agent": [],
			"finance-json": [],
			"fast-chat": [],
		});
	});

	test("renders valid RSS XML with escaped characters and stable guids", () => {
		const mutatedState = {
			...state,
			events: [
				{
					id: 'kilo:added:a<b&c:"test":2026-12-19T12:00:00.000Z',
					kind: "added" as const,
					provider: "kilo",
					modelId: 'a<b&c:"test"',
					qualifiedId: 'kilo/a<b&c:"test"',
					detectedAt: "2026-12-19T12:00:00.000Z",
					summary: "Contains <tag> & 'quote'",
				},
			],
		};

		const xml = renderRssFeed(mutatedState, {
			siteUrl: "https://example.github.io/free-llm-radar/",
		});
		expect(xml).toContain('<?xml version="1.0" encoding="UTF-8"?>');
		expect(xml).toContain('<rss version="2.0"');
		expect(xml).toContain(escapeXml("Contains <tag> & 'quote'"));
		expect(xml).toContain('isPermaLink="false"');
		expect(xml).not.toContain("<tag>");
	});

	test("replaces only the marked README section and rejects missing markers", () => {
		const section = renderReadmeSection(state);
		const doc = `# Title\n\n${README_START_MARKER}\nold\n${README_END_MARKER}\n\nFooter\n`;
		const updated = replaceReadmeSection(doc, section);
		expect(updated).toContain("# Title");
		expect(updated).toContain("Footer");
		expect(updated).not.toContain("\nold\n");
		expect(updated).toContain("nvidia/nemotron-3.5-super-vl:free");
		expect(updated).toContain("thinkingmachines/inkling-2-small:free");

		expect(() => replaceReadmeSection("# No markers here", section)).toThrow(/markers/);
	});

	test("emits per-profile JSON files alongside v1/kilo.json", async () => {
		const dir = await mkdtemp(join(tmpdir(), "radar-render-"));
		try {
			const id = "nvidia/nemotron-3.5-super-vl:free";
			const probedAt = state.lastRunAt;
			const probedState = {
				...state,
				activeModels: {
					...state.activeModels,
					[id]: {
						...state.activeModels[id],
						privacyTier: "standard" as const,
						advertised: {
							...state.activeModels[id].advertised,
							mayTrainOnYourPrompts: false,
						},
						probes: {
							lastProbedAt: probedAt,
							chatText: { ok: true, status: 200, latencyMs: 400 },
							toolCall: { ok: true, status: 200, latencyMs: 500 },
							reasoningDisableable: { ok: true, status: 200, latencyMs: 400 },
							jsonExtraction: { ok: true, score: 1, status: 200 },
							financeMath: { ok: true, score: 1, status: 200 },
						},
						health: {
							samples: [],
							consecutiveFailures: 0,
							lastOkAt: probedAt,
							lastProbedAt: probedAt,
							lastFailedAt: null,
							lastFailureStatus: null,
							successRate7d: 1,
							rateLimitHits7d: 0,
							latencyP50Ms: 400,
							latencyP95Ms: 400,
						},
					},
				},
			};
			const { providerPath, profilePaths } = await emitProviderJson(dir, probedState);
			expect(providerPath).toContain("kilo.json");
			expect(profilePaths.length).toBe(3);

			const coding = JSON.parse(
				await Bun.file(join(dir, "v1", "profiles", "coding-agent.json")).text(),
			) as { profile: string; models: string[]; entries: Array<{ id: string }> };
			expect(coding.profile).toBe("coding-agent");
			expect(coding.models).toEqual([id]);
			expect(coding.entries[0]?.id).toBe(id);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});
});
