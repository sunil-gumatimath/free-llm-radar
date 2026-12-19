import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { reconcileCatalog } from "../src/diff";
import { validatePublishedOutputs } from "../src/index";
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

	test("enforces cross-field, duplicate, range, and profile membership checks", () => {
		const valid = buildProviderOutput(state);
		const badProvider = {
			...valid,
			models: [
				{
					...valid.models[0],
					qualifiedId: "wrong-provider/id",
					health: {
						...valid.models[0].health,
						successRate7d: 1.5,
						latencyP50Ms: 500,
						latencyP95Ms: 100,
					},
				},
				valid.models[0], // duplicate
			],
			revoked: [
				{
					id: valid.models[0].id,
					qualifiedId: valid.models[0].qualifiedId,
					reason: "flipped_paid",
					detectedAt: "2026-12-19T12:00:00.000Z",
					looksFreeBySuffix: true,
				},
			],
			profiles: {
				"coding-agent": ["missing/model"],
				"finance-json": [],
				"fast-chat": [],
			},
		};
		const res = validateProviderOutput(badProvider);
		expect(res.ok).toBe(false);
		expect(res.errors.some((e) => e.includes("qualifiedId"))).toBe(true);
		expect(res.errors.some((e) => e.includes("successRate7d"))).toBe(true);
		expect(res.errors.some((e) => e.includes("latencyP95Ms"))).toBe(true);
		expect(res.errors.some((e) => e.includes("duplicate model ID"))).toBe(true);
		expect(res.errors.some((e) => e.includes("both active and revoked"))).toBe(true);
		expect(res.errors.some((e) => e.includes("not in active models"))).toBe(true);

		const allOut = buildAllProvidersOutput([state]);
		const badAll = {
			...allOut,
			summary: { ...allOut.summary, activeFreeCount: 999 },
			events: [{ bad: true }],
		};
		const allRes = validateAllProvidersOutput(badAll);
		expect(allRes.ok).toBe(false);
		expect(allRes.errors.some((e) => e.includes("summary.activeFreeCount"))).toBe(true);
		expect(allRes.errors.some((e) => e.includes("events[0]"))).toBe(true);
	});

	test("validatePublishedOutputs fails on empty v1/ and invalid profile JSON", async () => {
		const dir = await mkdtemp(join(tmpdir(), "radar-validate-"));
		try {
			await mkdir(join(dir, "v1"), { recursive: true });
			await expect(validatePublishedOutputs(dir)).rejects.toThrow(/No JSON artifacts/);

			const providerOut = buildProviderOutput(state);
			const allOut = buildAllProvidersOutput([state]);
			await writeFile(join(dir, "v1", "kilo.json"), JSON.stringify(providerOut));
			await writeFile(join(dir, "v1", "all.json"), JSON.stringify(allOut));
			await mkdir(join(dir, "v1", "profiles"), { recursive: true });
			await writeFile(join(dir, "v1", "profiles", "finance-json.json"), "{bad json");

			await expect(validatePublishedOutputs(dir)).rejects.toThrow(/Failed to read JSON/);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});
});
