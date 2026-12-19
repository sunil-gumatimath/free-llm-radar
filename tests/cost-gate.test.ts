import { describe, expect, test } from "bun:test";
import { assertFreeForProbe, canProbeModelKind, CostGateError } from "../src/cost-gate";
import type { NormalizedCatalogEntry } from "../src/types";

function makeEntry(
	overrides: Partial<NormalizedCatalogEntry> = {},
): NormalizedCatalogEntry {
	return {
		id: "example/model:free",
		qualifiedId: "kilo/example/model:free",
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

describe("cost gate", () => {
	test("allows verified isFree=true entry without extra fees or tombstone", () => {
		expect(() => assertFreeForProbe(makeEntry(), { revoked: {} })).not.toThrow();
	});

	test("blocks non-free entry", () => {
		expect(() =>
			assertFreeForProbe(makeEntry({ free: false, rawIsFree: false })),
		).toThrow(CostGateError);
	});

	test("blocks entry whose isFree flag is not strictly true", () => {
		expect(() => assertFreeForProbe(makeEntry({ rawIsFree: false }))).toThrow(
			CostGateError,
		);
	});

	test("blocks entry with positive extra pricing even when isFree is true", () => {
		expect(() => assertFreeForProbe(makeEntry({ hasNonZeroExtraPricing: true }))).toThrow(
			CostGateError,
		);
	});

	test("blocks pricing fallback without zero token rates", () => {
		expect(() =>
			assertFreeForProbe(
				makeEntry({
					freeSource: "pricing",
					rawIsFree: undefined,
					hasZeroTokenPricing: false,
				}),
			),
		).toThrow(CostGateError);
	});

	test("blocks tombstoned model in revoked map", () => {
		expect(() =>
			assertFreeForProbe(makeEntry(), {
				revoked: {
					"example/model:free": {
						id: "example/model:free",
						qualifiedId: "kilo/example/model:free",
						reason: "flipped_paid",
						detectedAt: "2026-12-19T00:00:00.000Z",
						looksFreeBySuffix: true,
					},
				},
			}),
		).toThrow(CostGateError);
	});

	test("blocks isFree=true entry with positive token pricing", () => {
		expect(() =>
			assertFreeForProbe(
				makeEntry({
					pricingPresent: true,
					hasZeroTokenPricing: false,
					hasPositiveTokenPricing: true,
				}),
			),
		).toThrow(CostGateError);
	});

	test("blocks isFree=true entry with incomplete pricing", () => {
		expect(() =>
			assertFreeForProbe(makeEntry({ pricingPresent: true, hasZeroTokenPricing: false })),
		).toThrow(CostGateError);
	});

	test("skips non-chat model kinds and allowlists chat only", () => {
		expect(canProbeModelKind({ kind: "chat" }).eligible).toBe(true);
		expect(canProbeModelKind({ kind: "router" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "moderation" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "audio" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "image" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "embedding" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "video" }).eligible).toBe(false);
		expect(canProbeModelKind({ kind: "unknown-future-kind" as "chat" }).eligible).toBe(
			false,
		);
	});

	test("blocks reserved prototype model IDs", () => {
		expect(() => assertFreeForProbe(makeEntry({ id: "constructor" }))).toThrow(
			CostGateError,
		);
		expect(() => assertFreeForProbe(makeEntry({ id: "__proto__" }))).toThrow(
			CostGateError,
		);
	});
});
