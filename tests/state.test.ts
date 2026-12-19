import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test } from "bun:test";
import {
	assertSafeProviderName,
	replaceDirectoryAtomic,
	validateOverridesObject,
	validateStateObject,
} from "../src/state";

describe("state validation & atomic swap", () => {
	test("rejects traversal and reserved provider names", () => {
		expect(() => assertSafeProviderName("kilo")).not.toThrow();
		expect(() => assertSafeProviderName("openrouter")).not.toThrow();
		expect(() => assertSafeProviderName("../evil")).toThrow(/Invalid provider name/);
		expect(() => assertSafeProviderName("constructor")).toThrow(/Invalid provider name/);
		expect(() => assertSafeProviderName("Kilo!")).toThrow(/Invalid provider name/);
	});

	test("validates state.json and overrides.json shapes strictly", () => {
		expect(() =>
			validateStateObject({ schemaVersion: 1, providers: { "../x": {} } }, "data"),
		).toThrow(/Invalid provider name/);

		expect(() =>
			validateStateObject(
				{
					schemaVersion: 1,
					providers: {
						kilo: {
							provider: "kilo",
							source: "https://api.kilo.ai/api/gateway/models",
							lastRunAt: "2026-12-19T00:00:00.000Z",
							lastCatalogCount: 1,
							activeModels: {
								"a/b": {
									id: "a/b",
									kind: "bad-kind",
									privacyTier: "standard",
									free: true,
								},
							},
							revoked: {},
							events: [],
						},
					},
				},
				"data",
			),
		).toThrow(/kind is invalid/);

		expect(() =>
			validateOverridesObject(
				{ schemaVersion: 1, models: { "a/b": { privacyTier: "bogus" } } },
				"data",
			),
		).toThrow(/privacyTier is invalid/);

		const rawProtoOverride = JSON.parse(
			'{"schemaVersion":1,"models":{"__proto__":{"notes":"x"}}}',
		);
		expect(() => validateOverridesObject(rawProtoOverride, "data")).toThrow();
	});

	test("atomically swaps staging directory into target", async () => {
		const root = await mkdtemp(join(tmpdir(), "radar-swap-"));
		try {
			const target = join(root, "public");
			const stage = join(root, ".stage");
			await Bun.write(join(target, "old.txt"), "old");
			await Bun.write(join(stage, "new.txt"), "new");

			await replaceDirectoryAtomic(stage, target);
			expect(await Bun.file(join(target, "new.txt")).text()).toBe("new");
			expect(await Bun.file(join(target, "old.txt")).exists()).toBe(false);
		} finally {
			await rm(root, { recursive: true, force: true });
		}
	});
});
