import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import {
	assertCatalogHealthy,
	computeConsumerDrift,
	reconcileCatalog,
} from "../src/diff";
import type { OverridesFile, TrackedConsumer } from "../src/types";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";
import nextFixture from "./fixtures/kilo-catalog-next.json";

const EMPTY_OVERRIDES: OverridesFile = {
	schemaVersion: 1,
	models: {},
	seedRevoked: [],
};

describe("diff & reconcile", () => {
	test("aborts on empty catalog", () => {
		expect(() =>
			assertCatalogHealthy({ provider: "kilo", source: "test", entries: [] }, null, 0.5),
		).toThrow(/empty/i);
	});

	test("aborts when catalog shrinks below minCatalogRatio", () => {
		const baseline = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const { state } = reconcileCatalog({
			catalog: baseline,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-18T00:00:00.000Z",
		});

		const truncated = {
			provider: "kilo" as const,
			source: "fixture://truncated",
			entries: baseline.entries.slice(0, 4),
		};
		expect(() =>
			reconcileCatalog({
				catalog: truncated,
				previousState: state,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-19T00:00:00.000Z",
				minCatalogRatio: 0.5,
			}),
		).toThrow(/shrank from 10 to 4/);
	});

	test("tracks suffix traps, flips, removals, additions, capability & privacy drift", () => {
		const baseline = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const first = reconcileCatalog({
			catalog: baseline,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-18T00:00:00.000Z",
		});

		// Unseen `:free` model with isFree=false is proactively tombstoned.
		expect(first.state.revoked["thinkingmachines/inkling-2-small:free"]).toMatchObject({
			reason: "flipped_paid",
			looksFreeBySuffix: true,
		});
		// $0-token non-free model without :free suffix is NOT added to activeModels or revoked.
		expect(first.state.activeModels["google/lyria-3-pro-preview"]).toBeUndefined();
		expect(first.state.activeModels["recursive/flint-v1.1"]).toBeUndefined();
		expect(first.state.revoked["recursive/flint-v1.1"]).toBeUndefined();

		const next = normalizeKiloCatalog(nextFixture, "fixture://next");
		const second = reconcileCatalog({
			catalog: next,
			previousState: first.state,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});

		expect(second.state.revoked["baidu/ernie-5.5-flash-preview:free"]).toMatchObject({
			reason: "flipped_paid",
			looksFreeBySuffix: true,
		});
		expect(second.state.revoked["inclusionai/ling-3.2-flash:free"]).toMatchObject({
			reason: "removed_from_catalog",
			looksFreeBySuffix: true,
		});
		expect(second.state.revoked["thinkingmachines/inkling-2-small:free"]).toMatchObject({
			detectedAt: "2026-12-18T00:00:00.000Z",
		});

		expect(
			second.state.activeModels["nvidia/nemotron-3.5-super-vl:free"]?.firstSeenAt,
		).toBe("2026-12-18T00:00:00.000Z");
		expect(second.state.activeModels["~recursive/flint-latest:free"]?.kind).toBe(
			"router",
		);
		expect(second.state.activeModels["prime-intellect/intellect-4:free"]).toBeDefined();

		const kinds = new Set(second.newEvents.map((e) => `${e.kind}:${e.modelId}`));
		expect(kinds.has("flipped_paid:baidu/ernie-5.5-flash-preview:free")).toBe(true);
		expect(kinds.has("removed:inclusionai/ling-3.2-flash:free")).toBe(true);
		expect(kinds.has("added:prime-intellect/intellect-4:free")).toBe(true);
		expect(kinds.has("capability_changed:nvidia/nemotron-3.5-super-vl:free")).toBe(true);
		expect(kinds.has("privacy_changed:nvidia/nemotron-3.5-super-vl:free")).toBe(true);
	});

	test("reinstates a previously revoked seeded model when it returns as free", () => {
		const catalog = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const overrides: OverridesFile = {
			schemaVersion: 1,
			models: {},
			seedRevoked: [
				{
					id: "baidu/ernie-5.5-flash-preview:free",
					qualifiedId: "kilo/baidu/ernie-5.5-flash-preview:free",
					reason: "flipped_paid",
					detectedAt: "2026-12-15T00:00:00.000Z",
					looksFreeBySuffix: true,
				},
			],
		};

		const result = reconcileCatalog({
			catalog,
			previousState: null,
			overrides,
			nowIso: "2026-12-19T00:00:00.000Z",
		});

		expect(result.state.activeModels["baidu/ernie-5.5-flash-preview:free"]).toBeDefined();
		expect(result.state.revoked["baidu/ernie-5.5-flash-preview:free"]).toBeUndefined();
		expect(
			result.newEvents.some(
				(e) =>
					e.kind === "reinstated" && e.modelId === "baidu/ernie-5.5-flash-preview:free",
			),
		).toBe(true);
	});

	test("computes consumer drift with paid counterpart hints and privacy flags", () => {
		const next = normalizeKiloCatalog(nextFixture, "fixture://next");
		const { state } = reconcileCatalog({
			catalog: next,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});
		const catalogById = new Map(next.entries.map((entry) => [entry.id, entry]));
		const consumers: TrackedConsumer[] = [
			{
				name: "finance-app",
				provider: "kilo",
				verifiedAt: "2026-12-15",
				source: "test",
				defaultModel: "baidu/ernie-5.5-flash-preview:free",
				requireStandardPrivacy: true,
				models: [
					"baidu/ernie-5.5-flash-preview:free",
					"inclusionai/ling-3.2-flash:free",
					"nvidia/nemotron-3.5-content-safety:free",
					"stealth/glyph-cluster",
					"nvidia/nemotron-3.5-super-vl:free",
				],
			},
		];

		const [report] = computeConsumerDrift(consumers, state, catalogById);
		expect(report.defaultModelStatus).toBe("flipped_paid");
		expect(report.flippedPaid[0]).toMatchObject({
			id: "baidu/ernie-5.5-flash-preview:free",
			paidCounterpartId: "baidu/ernie-5.5-flash-preview",
		});
		expect(report.missingFromCatalog.map((e) => e.id)).toEqual([
			"inclusionai/ling-3.2-flash:free",
		]);
		expect(report.flaggedNonIdeal.map((e) => e.id).sort()).toEqual([
			"nvidia/nemotron-3.5-content-safety:free",
			"stealth/glyph-cluster",
		]);
		expect(report.newFreeInCatalog).toEqual(["prime-intellect/intellect-4:free"]);
	});
});
