import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { reconcileCatalog } from "../src/diff";
import { buildAllProvidersOutput, buildProviderOutput } from "../src/render/json";
import {
	validateAllProvidersOutput,
	validateProfileOutput,
	validateProviderOutput,
} from "../src/validate";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

describe("schema validator", () => {
	const catalog = normalizeKiloCatalog(baselineFixture, "https://kilo.test/models");
	const { state } = reconcileCatalog({
		catalog,
		previousState: null,
		overrides: { schemaVersion: 1, models: {}, seedRevoked: [] },
		nowIso: "2026-12-19T12:00:00.000Z",
	});

	test("accepts valid ProviderOutput, ProfileOutput, and AllProvidersOutput", () => {
		const providerOut = buildProviderOutput(state);
		expect(validateProviderOutput(providerOut)).toEqual({ ok: true, errors: [] });

		const profileOut = {
			schemaVersion: 1,
			provider: "kilo",
			profile: "finance-json",
			generatedAt: state.lastRunAt,
			source: state.source,
			models: [],
			entries: [],
		};
		expect(validateProfileOutput(profileOut)).toEqual({ ok: true, errors: [] });

		const allOut = buildAllProvidersOutput([state]);
		expect(validateAllProvidersOutput(allOut)).toEqual({ ok: true, errors: [] });
	});

	test("rejects malformed schemaVersion, non-free model, and invalid privacyTier", () => {
		const bad = {
			...buildProviderOutput(state),
			schemaVersion: 2,
			models: [
				{
					...buildProviderOutput(state).models[0],
					free: false,
					privacyTier: "unknown-tier",
				},
			],
		};
		const res = validateProviderOutput(bad);
		expect(res.ok).toBe(false);
		expect(res.errors.some((e) => e.includes("schemaVersion"))).toBe(true);
		expect(res.errors.some((e) => e.includes(".free"))).toBe(true);
		expect(res.errors.some((e) => e.includes(".privacyTier"))).toBe(true);
	});
});
