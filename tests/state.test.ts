import { describe, expect, test } from "bun:test";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
	assertSafeProviderName,
	commitPublicDirectory,
	loadState,
	loadTrackedConsumers,
	RADAR_MANIFEST_FILE,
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

	test("validates state.json and overrides.json shapes deeply", () => {
		expect(() =>
			validateStateObject({ schemaVersion: 1, providers: { "../x": {} } }, "data"),
		).toThrow(/Invalid provider name/);

		const baseModel = {
			id: "a/b",
			qualifiedId: "kilo/a/b",
			kind: "chat",
			privacyTier: "standard",
			free: true,
			freeSource: "isFree",
			toolOnly: false,
			firstSeenAt: "2026-12-19T00:00:00.000Z",
			lastSeenAt: "2026-12-19T00:00:00.000Z",
			tags: [],
			advertised: {
				tools: false,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				supportedParameters: [],
			},
		};
		const mkState = (
			modelOverride: Record<string, unknown>,
			providerOverride: Record<string, unknown> = {},
		) => ({
			schemaVersion: 1,
			providers: {
				kilo: {
					provider: "kilo",
					source: "https://api.kilo.ai/api/gateway/models",
					lastRunAt: "2026-12-19T00:00:00.000Z",
					lastCatalogCount: 1,
					activeModels: { "a/b": { ...baseModel, ...modelOverride } },
					revoked: {},
					events: [],
					...providerOverride,
				},
			},
		});

		expect(() => validateStateObject(mkState({ kind: "bad-kind" }), "data")).toThrow(
			/kind is invalid/,
		);
		expect(() => validateStateObject(mkState({ advertised: "nope" }), "data")).toThrow(
			/advertised must be an object/,
		);
		expect(() =>
			validateStateObject(mkState({ probes: { lastProbedAt: "bad" } }), "data"),
		).toThrow(/probes is malformed/);
		expect(() =>
			validateStateObject(
				mkState({
					health: {
						samples: [],
						consecutiveFailures: 0,
						latencyP50Ms: 500,
						latencyP95Ms: 100,
					},
				}),
				"data",
			),
		).toThrow(/latencyP95Ms/);
		expect(() =>
			validateStateObject(
				mkState({}, { source: "https://user:pass@api.kilo.ai/models" }),
				"data",
			),
		).toThrow(/source/);
		expect(() =>
			validateStateObject(mkState({}, { events: [{ bad: true }] }), "data"),
		).toThrow(/events\[0\]/);
		expect(() => validateStateObject(mkState({}, { peakFreeCount: -1 }), "data")).toThrow(
			/peakFreeCount/,
		);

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

	test("preserves non-generated files, prunes manifest orphans, and supports rollback", async () => {
		const root = await mkdtemp(join(tmpdir(), "radar-swap-"));
		try {
			const target = join(root, "public");
			const stage = join(root, ".stage");
			await Bun.write(join(target, "CNAME"), "radar.example.com\n");
			await Bun.write(join(target, "v1", "old.json"), '{"old":true}');
			await Bun.write(join(stage, "v1", "kilo.json"), '{"new":true}');

			await replaceDirectoryAtomic(stage, target);
			expect(await Bun.file(join(target, "CNAME")).text()).toBe("radar.example.com\n");
			expect(await Bun.file(join(target, "v1", "kilo.json")).text()).toBe('{"new":true}');
			// Legacy orphan path v1/old.json was pruned automatically.
			expect(await Bun.file(join(target, "v1", "old.json")).exists()).toBe(false);
			const manifest = JSON.parse(
				await Bun.file(join(target, RADAR_MANIFEST_FILE)).text(),
			) as { files: string[] };
			expect(manifest.files).toEqual(["v1/kilo.json"]);

			// Subsequent commit supports rollback back to previous file content.
			const stage2 = join(root, ".stage2");
			await Bun.write(join(stage2, "v1", "kilo.json"), '{"v2":true}');
			await Bun.write(join(stage2, "extra.txt"), "hello");
			const handle = await commitPublicDirectory(stage2, target);
			expect(await Bun.file(join(target, "v1", "kilo.json")).text()).toBe('{"v2":true}');
			expect(await Bun.file(join(target, "extra.txt")).text()).toBe("hello");
			await handle.rollback();
			expect(await Bun.file(join(target, "v1", "kilo.json")).text()).toBe('{"new":true}');
			expect(await Bun.file(join(target, "extra.txt")).exists()).toBe(false);
			expect(await Bun.file(join(target, "CNAME")).text()).toBe("radar.example.com\n");
		} finally {
			await rm(root, { recursive: true, force: true });
		}
	});

	test("rejects malformed tracked-consumers files", async () => {
		const dir = await mkdtemp(join(tmpdir(), "radar-tracked-"));
		try {
			await Bun.write(
				join(dir, "tracked-consumers.json"),
				JSON.stringify({
					schemaVersion: 1,
					consumers: [{ name: "broken", provider: "kilo" }],
				}),
			);
			await expect(loadTrackedConsumers(dir)).rejects.toThrow(/tracked-consumers/);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});

	test("rejects explicit null state files instead of resetting", async () => {
		const dir = await mkdtemp(join(tmpdir(), "radar-null-state-"));
		try {
			await Bun.write(join(dir, "state.json"), "null");
			await expect(loadState(dir)).rejects.toThrow(/Unsupported state.json/);
		} finally {
			await rm(dir, { recursive: true, force: true });
		}
	});
});
