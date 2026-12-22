import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import {
	assertCatalogHealthy,
	computeConsumerDrift,
	reclassifyProviderState,
	reconcileCatalog,
} from "../src/diff";
import { validateOverridesObject, validateStateObject } from "../src/state";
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

	test("blocks free-tier wipe even when total catalog count stays stable unless overridden", () => {
		const baseline = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const { state } = reconcileCatalog({
			catalog: baseline,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-18T00:00:00.000Z",
		});

		const wiped = {
			...baseline,
			entries: baseline.entries.map((entry) => ({ ...entry, free: false })),
		};
		expect(() =>
			reconcileCatalog({
				catalog: wiped,
				previousState: state,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-19T00:00:00.000Z",
			}),
		).toThrow(/free model count.*below (absolute )?floor/i);

		const allowed = reconcileCatalog({
			catalog: wiped,
			previousState: state,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
			allowFreeCollapse: true,
		});
		expect(Object.keys(allowed.state.activeModels)).toEqual([]);
	});

	test("ignores reserved prototype IDs and deduplicates free-first duplicates fail-closed", () => {
		const baseline = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const baseFree = baseline.entries.find((e) => e.free)!;
		const withBad = {
			...baseline,
			entries: [
				{ ...baseFree, id: "constructor", qualifiedId: "kilo/constructor" },
				{ ...baseFree, id: "__proto__", qualifiedId: "kilo/__proto__" },
				{
					...baseFree,
					id: "vendor/legit:free",
					qualifiedId: "kilo/vendor/legit:free",
					free: true,
				},
				{
					...baseFree,
					id: "dup/model:free",
					qualifiedId: "kilo/dup/model:free",
					free: true,
				},
				{
					...baseFree,
					id: "dup/model:free",
					qualifiedId: "kilo/dup/model:free",
					free: false,
				},
			],
		};
		const { state } = reconcileCatalog({
			catalog: withBad,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});
		expect(Object.keys(state.activeModels)).toEqual(["vendor/legit:free"]);
		expect(Object.hasOwn(state.revoked, "dup/model:free")).toBe(true);
		expect(Object.hasOwn(state.activeModels, "constructor")).toBe(false);
		expect(Object.hasOwn(state.activeModels, "__proto__")).toBe(false);
	});

	test("reclassifyProviderState updates stale privacyTier in-place", () => {
		const baseline = normalizeKiloCatalog(baselineFixture, "fixture://baseline");
		const { state } = reconcileCatalog({
			catalog: baseline,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});
		const id = "nvidia/nemotron-3.5-super-vl:free";
		state.activeModels[id].privacyTier = "standard";
		const { state: reclassified, changed } = reclassifyProviderState(
			state,
			EMPTY_OVERRIDES,
		);
		expect(changed).toBe(1);
		expect(reclassified.activeModels[id].privacyTier).toBe("logged-upstream");
	});

	test("persists description and never downgrades privacyTier or toolOnly on reclassify", () => {
		const catalog = normalizeKiloCatalog(
			{
				data: [
					{
						id: "vendor/desc-logged:free",
						isFree: true,
						description: "Prompts may be logged by the upstream provider.",
						pricing: { prompt: "0", completion: "0" },
					},
					{
						id: "vendor/desc-tool:free",
						isFree: true,
						description: "Constrained decoding model — never generates text.",
						pricing: { prompt: "0", completion: "0" },
					},
				],
			},
			"fixture://desc",
		);
		const { state } = reconcileCatalog({
			catalog,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});
		expect(state.activeModels["vendor/desc-logged:free"]?.description).toContain(
			"logged",
		);
		expect(state.activeModels["vendor/desc-logged:free"]?.privacyTier).toBe(
			"logged-upstream",
		);
		expect(state.activeModels["vendor/desc-tool:free"]?.toolOnly).toBe(true);

		// Even if an older state entry lacked description, reclassify never downgrades.
		delete state.activeModels["vendor/desc-logged:free"].description;
		delete state.activeModels["vendor/desc-tool:free"].description;
		const { state: rebuilt } = reclassifyProviderState(state, EMPTY_OVERRIDES);
		expect(rebuilt.activeModels["vendor/desc-logged:free"]?.privacyTier).toBe(
			"logged-upstream",
		);
		expect(rebuilt.activeModels["vendor/desc-logged:free"]?.tags).toContain(
			"logged-upstream",
		);
		expect(rebuilt.activeModels["vendor/desc-tool:free"]?.toolOnly).toBe(true);
		expect(rebuilt.activeModels["vendor/desc-tool:free"]?.tags).toContain("tool-only");
	});

	test("arms absolute free floor on first run, re-arms after collapse, and blocks cumulative halving", () => {
		const mkCatalog = (freeCount: number, paidCount = 2) => ({
			provider: "kilo" as const,
			source: "fixture://guard",
			entries: [
				...Array.from({ length: freeCount }, (_, i) => ({
					id: `vendor/free-${i}:free`,
					qualifiedId: `kilo/vendor/free-${i}:free`,
					free: true,
					freeSource: "isFree" as const,
					rawIsFree: true,
					hasZeroTokenPricing: true,
					hasNonZeroExtraPricing: false,
					advertised: {
						tools: false,
						vision: false,
						inputModalities: ["text"],
						outputModalities: ["text"],
						supportedParameters: [],
					},
				})),
				...Array.from({ length: paidCount }, (_, i) => ({
					id: `vendor/paid-${i}`,
					qualifiedId: `kilo/vendor/paid-${i}`,
					free: false,
					freeSource: "isFree" as const,
					rawIsFree: false,
					hasZeroTokenPricing: false,
					hasNonZeroExtraPricing: false,
					advertised: {
						tools: false,
						vision: false,
						inputModalities: ["text"],
						outputModalities: ["text"],
						supportedParameters: [],
					},
				})),
			],
		});

		// First run with 0 free models fails closed.
		expect(() =>
			reconcileCatalog({
				catalog: mkCatalog(0, 5),
				previousState: null,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-18T00:00:00.000Z",
			}),
		).toThrow(/absolute floor/i);

		// Gradual halving 100 -> 50 -> 25 -> 24 trips cumulative peak floor (25).
		const s100 = reconcileCatalog({
			catalog: mkCatalog(100, 10),
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-16T00:00:00.000Z",
		}).state;
		expect(s100.peakFreeCount).toBe(100);
		const s50 = reconcileCatalog({
			catalog: mkCatalog(50, 60),
			previousState: s100,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-17T00:00:00.000Z",
		}).state;
		expect(s50.peakFreeCount).toBe(100);
		const s25 = reconcileCatalog({
			catalog: mkCatalog(25, 85),
			previousState: s50,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-18T00:00:00.000Z",
		}).state;
		expect(() =>
			reconcileCatalog({
				catalog: mkCatalog(24, 86),
				previousState: s25,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-19T00:00:00.000Z",
			}),
		).toThrow(/cumulative floor/i);

		// Accepted collapse resets peak, and next run without override re-arms floor.
		const collapsed = reconcileCatalog({
			catalog: mkCatalog(0, 110),
			previousState: s25,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
			allowFreeCollapse: true,
		}).state;
		expect(collapsed.peakFreeCount).toBe(0);
		expect(() =>
			reconcileCatalog({
				catalog: mkCatalog(0, 110),
				previousState: collapsed,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-20T00:00:00.000Z",
			}),
		).toThrow(/absolute floor/i);

		// Explicit unsafeDisableCatalogGuard bypasses all checks.
		expect(() =>
			reconcileCatalog({
				catalog: mkCatalog(0, 5),
				previousState: s100,
				overrides: EMPTY_OVERRIDES,
				nowIso: "2026-12-20T00:00:00.000Z",
				unsafeDisableCatalogGuard: true,
			}),
		).not.toThrow();
	});

	test("dedupe in reconcileCatalog merges modalities and training flags fail-closed", () => {
		const base = normalizeKiloCatalog(baselineFixture, "fixture://baseline").entries.find(
			(e) => e.free,
		)!;
		const catalog = {
			provider: "kilo" as const,
			source: "fixture://dup",
			entries: [
				{
					...base,
					id: "dup/mixed:free",
					qualifiedId: "kilo/dup/mixed:free",
					free: true,
					advertised: {
						...base.advertised,
						mayTrainOnYourPrompts: false,
						outputModalities: ["text"],
					},
				},
				{
					...base,
					id: "dup/mixed:free",
					qualifiedId: "kilo/dup/mixed:free",
					free: true,
					advertised: {
						...base.advertised,
						mayTrainOnYourPrompts: true,
						outputModalities: ["embedding"],
					},
				},
			],
		};
		const { state } = reconcileCatalog({
			catalog,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-12-19T00:00:00.000Z",
		});
		const model = state.activeModels["dup/mixed:free"];
		expect(model?.kind).toBe("embedding");
		expect(model?.privacyTier).toBe("logged-upstream");
		expect(model?.advertised.mayTrainOnYourPrompts).toBe(true);
	});

	test("normalizes seeded revoked entries into valid state", () => {
		const catalog = normalizeKiloCatalog(
			{
				data: [
					{
						id: "vendor/chat:free",
						isFree: true,
						pricing: { prompt: "0", completion: "0" },
						architecture: {
							input_modalities: ["text"],
							output_modalities: ["text"],
						},
						supported_parameters: ["max_tokens"],
					},
				],
			},
			"https://kilo.test/models",
		);
		const overrides = validateOverridesObject(
			{
				schemaVersion: 1,
				models: {},
				seedRevoked: [
					{
						id: "vendor/removed:free",
						reason: "flipped_paid",
						detectedAt: "2026-01-01T00:00:00.000Z",
					},
				],
			},
			"data",
		);
		const { state } = reconcileCatalog({
			catalog,
			previousState: null,
			overrides,
			nowIso: "2026-01-02T00:00:00.000Z",
		});
		expect(state.revoked["vendor/removed:free"]?.qualifiedId).toBe(
			"kilo/vendor/removed:free",
		);
		expect(state.revoked["vendor/removed:free"]?.looksFreeBySuffix).toBe(true);
		expect(() =>
			validateStateObject({ schemaVersion: 1, providers: { kilo: state } }, "data"),
		).not.toThrow();
	});

	test("rejects malformed seed fields and active/revoked overlap", () => {
		expect(() =>
			validateOverridesObject(
				{
					schemaVersion: 1,
					models: {},
					seedRevoked: [
						{
							id: "vendor/removed:free",
							reason: "flipped_paid",
							detectedAt: "2026-01-01T00:00:00.000Z",
							looksFreeBySuffix: "yes",
						},
					],
				},
				"data",
			),
		).toThrow(/looksFreeBySuffix/);

		const catalog = normalizeKiloCatalog(
			{
				data: [
					{
						id: "vendor/chat:free",
						isFree: true,
						pricing: { prompt: "0", completion: "0" },
						architecture: {
							input_modalities: ["text"],
							output_modalities: ["text"],
						},
						supported_parameters: ["max_tokens"],
					},
				],
			},
			"https://kilo.test/models",
		);
		const { state } = reconcileCatalog({
			catalog,
			previousState: null,
			overrides: EMPTY_OVERRIDES,
			nowIso: "2026-01-02T00:00:00.000Z",
		});
		const id = Object.keys(state.activeModels)[0]!;
		state.revoked[id] = {
			id,
			qualifiedId: `kilo/${id}`,
			reason: "flipped_paid",
			detectedAt: "2026-01-02T00:00:00.000Z",
			looksFreeBySuffix: true,
		};
		expect(() =>
			validateStateObject({ schemaVersion: 1, providers: { kilo: state } }, "data"),
		).toThrow(/both active and revoked/);
	});
});
