import { describe, expect, test } from "bun:test";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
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

	test("rejects empty catalogs, training/privacy contradictions, unsafe source, and cross-file drift", async () => {
		const valid = buildProviderOutput(state);

		const emptyRes = validateProviderOutput({ ...valid, models: [] });
		expect(emptyRes.ok).toBe(false);
		expect(emptyRes.errors.some((e) => e.includes("must not be empty"))).toBe(true);

		const badPrivacy = validateProviderOutput({
			...valid,
			source: "https://user:pass@kilo.test/models?token=1",
			models: [
				{
					...valid.models[0],
					privacyTier: "router",
					advertised: { ...valid.models[0].advertised, mayTrainOnYourPrompts: true },
				},
			],
		});
		expect(badPrivacy.ok).toBe(false);
		expect(badPrivacy.errors.some((e) => e.includes("contradicts"))).toBe(true);
		expect(badPrivacy.errors.some((e) => e.includes(".source:"))).toBe(true);

		// buildProviderOutput refuses to publish a corrupted free:false active model.
		const mutatedState = structuredClone(state);
		const firstKey = Object.keys(mutatedState.activeModels)[0];
		mutatedState.activeModels[firstKey].free = false;
		expect(() => buildProviderOutput(mutatedState)).toThrow(/non-free model/);

		// Profile JSONs are validated only when v1/profiles/ exists; provider sets
		// without profile emitters must still pass.
		const dir = await mkdtemp(join(tmpdir(), "radar-validate-cross-"));
		try {
			const allOut = buildAllProvidersOutput([state]);
			await mkdir(join(dir, "v1"), { recursive: true });
			await writeFile(join(dir, "v1", "kilo.json"), JSON.stringify(valid));
			await writeFile(join(dir, "v1", "all.json"), JSON.stringify(allOut));
			expect(await validatePublishedOutputs(dir)).toBe(2);

			await mkdir(join(dir, "v1", "profiles"), { recursive: true });
			for (const profile of ["coding-agent", "finance-json", "fast-chat"] as const) {
				await writeFile(
					join(dir, "v1", "profiles", `${profile}.json`),
					JSON.stringify({
						schemaVersion: 1,
						provider: "kilo",
						profile,
						generatedAt: valid.generatedAt,
						source: valid.source,
						models: [],
						entries: [],
					}),
				);
			}
			expect(await validatePublishedOutputs(dir)).toBe(5);

			// Profile filename must match the embedded profile field.
			await writeFile(
				join(dir, "v1", "profiles", "coding-agent.json"),
				JSON.stringify({
					schemaVersion: 1,
					provider: "kilo",
					profile: "finance-json",
					generatedAt: valid.generatedAt,
					source: valid.source,
					models: [],
					entries: [],
				}),
			);
			await expect(validatePublishedOutputs(dir)).rejects.toThrow(/Profile mismatch/);
			await writeFile(
				join(dir, "v1", "profiles", "coding-agent.json"),
				JSON.stringify({
					schemaVersion: 1,
					provider: "kilo",
					profile: "coding-agent",
					generatedAt: valid.generatedAt,
					source: valid.source,
					models: [],
					entries: [],
				}),
			);

			// Mutating v1/kilo.json without updating all.json fails cross-file check.
			await writeFile(
				join(dir, "v1", "kilo.json"),
				JSON.stringify({ ...valid, catalogCount: valid.catalogCount + 1 }),
			);
			await expect(validatePublishedOutputs(dir)).rejects.toThrow(/Cross-file mismatch/);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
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
			for (const profile of ["coding-agent", "fast-chat"] as const) {
				await writeFile(
					join(dir, "v1", "profiles", `${profile}.json`),
					JSON.stringify({
						schemaVersion: 1,
						provider: "kilo",
						profile,
						generatedAt: providerOut.generatedAt,
						source: providerOut.source,
						models: [],
						entries: [],
					}),
				);
			}
			await writeFile(join(dir, "v1", "profiles", "finance-json.json"), "{bad json");

			await expect(validatePublishedOutputs(dir)).rejects.toThrow(/Failed to read JSON/);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});
});
