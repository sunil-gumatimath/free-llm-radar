import { describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

const CLI_PATH = join(import.meta.dir, "..", "src", "index.ts");

async function runCli(args: string[], env: Record<string, string | undefined>) {
	const proc = Bun.spawn([process.execPath, "run", CLI_PATH, ...args], {
		env: { ...process.env, ...env },
		stdout: "pipe",
		stderr: "pipe",
	});
	const [exitCode, stdout, stderr] = await Promise.all([
		proc.exited,
		new Response(proc.stdout).text(),
		new Response(proc.stderr).text(),
	]);
	return { exitCode, stdout, stderr };
}

describe("CLI integration: partial-provider emit, wall-clock staleness, and dry-run", () => {
	test("per-command dry-run (discover, run, probe, build, RADAR_DRY_RUN=1) performs zero writes and zero probe POSTs", async () => {
		let probePosts = 0;
		const server = Bun.serve({
			port: 0,
			fetch(req) {
				const url = new URL(req.url);
				if (req.method === "POST" && url.pathname.endsWith("/chat/completions")) {
					probePosts += 1;
					return new Response("should not happen", { status: 500 });
				}
				if (url.pathname.endsWith("/models")) {
					return new Response(JSON.stringify(baselineFixture), {
						status: 200,
						headers: { "Content-Type": "application/json" },
					});
				}
				return new Response("not found", { status: 404 });
			},
		});

		const root = await mkdtemp(join(tmpdir(), "radar-cli-dry-"));
		try {
			const dataDir = join(root, "data");
			const publicDir = join(root, "public");
			const readmePath = join(root, "README.md");
			await writeFile(
				readmePath,
				"# Test\n\n<!-- RADAR:TABLE:START -->\nold\n<!-- RADAR:TABLE:END -->\n",
			);
			const baseUrl = `http://127.0.0.1:${server.port}`;

			// 1. discover --dry-run
			const discoverDry = await runCli(
				[
					"discover",
					"--dry-run",
					"--providers=kilo",
					`--base-url=${baseUrl}`,
					`--data-dir=${dataDir}`,
					`--public-dir=${publicDir}`,
					`--readme-path=${readmePath}`,
				],
				{ KILO_API_KEY: "test-key" },
			);
			expect(discoverDry.exitCode).toBe(0);
			expect(await Bun.file(join(dataDir, "state.json")).exists()).toBe(false);
			expect(await Bun.file(join(publicDir, "v1", "kilo.json")).exists()).toBe(false);

			// 2. run with RADAR_DRY_RUN=1
			const runDryEnv = await runCli(
				[
					"run",
					"--providers=kilo",
					`--base-url=${baseUrl}`,
					`--data-dir=${dataDir}`,
					`--public-dir=${publicDir}`,
					`--readme-path=${readmePath}`,
				],
				{ KILO_API_KEY: "test-key", RADAR_DRY_RUN: "1" },
			);
			expect(runDryEnv.exitCode).toBe(0);
			expect(await Bun.file(join(dataDir, "state.json")).exists()).toBe(false);
			expect(probePosts).toBe(0);

			// 3. probe --dry-run
			const probeDry = await runCli(
				[
					"probe",
					"--dry-run",
					"--providers=kilo",
					`--base-url=${baseUrl}`,
					`--data-dir=${dataDir}`,
					`--public-dir=${publicDir}`,
					`--readme-path=${readmePath}`,
				],
				{ KILO_API_KEY: "test-key" },
			);
			expect(probeDry.exitCode).toBe(0);
			expect(await Bun.file(join(dataDir, "state.json")).exists()).toBe(false);
			expect(probePosts).toBe(0);

			// Real discover writes initial state + public + README (with non-generated CNAME kept).
			await Bun.write(join(publicDir, "CNAME"), "radar.example.com\n");
			const realDiscover = await runCli(
				[
					"discover",
					"--providers=kilo",
					`--base-url=${baseUrl}`,
					`--data-dir=${dataDir}`,
					`--public-dir=${publicDir}`,
					`--readme-path=${readmePath}`,
				],
				{},
			);
			expect(realDiscover.exitCode).toBe(0);
			expect(await Bun.file(join(publicDir, "CNAME")).text()).toBe("radar.example.com\n");
			const readmeBefore = await readFile(readmePath, "utf8");

			// 4. build --dry-run leaves README untouched.
			const buildDry = await runCli(
				[
					"build",
					"--dry-run",
					`--data-dir=${dataDir}`,
					`--public-dir=${publicDir}`,
					`--readme-path=${readmePath}`,
				],
				{},
			);
			expect(buildDry.exitCode).toBe(0);
			expect(await readFile(readmePath, "utf8")).toBe(readmeBefore);
		} finally {
			server.stop(true);
			await rm(root, { recursive: true, force: true });
		}
	}, 30_000);

	test("partial --providers emit preserves other persisted providers and build uses wall-clock staleness", async () => {
		const server = Bun.serve({
			port: 0,
			fetch(req) {
				const url = new URL(req.url);
				if (url.pathname.endsWith("/models")) {
					return new Response(JSON.stringify(baselineFixture), {
						status: 200,
						headers: { "Content-Type": "application/json" },
					});
				}
				return new Response("not found", { status: 404 });
			},
		});

		const root = await mkdtemp(join(tmpdir(), "radar-cli-partial-"));
		try {
			const dataDir = join(root, "data");
			const publicDir = join(root, "public");
			const readmePath = join(root, "README.md");
			await writeFile(
				readmePath,
				"# Test\n\n<!-- RADAR:TABLE:START -->\nold\n<!-- RADAR:TABLE:END -->\n",
			);
			await Bun.write(join(publicDir, "CNAME"), "radar.example.com\n");

			const baseUrl = `http://127.0.0.1:${server.port}`;
			const common = [
				`--base-url=${baseUrl}`,
				`--data-dir=${dataDir}`,
				`--public-dir=${publicDir}`,
				`--readme-path=${readmePath}`,
			];

			// Seed both kilo and openrouter in state.json (dated 2026-10-01 — stale vs wall clock).
			const seed = await runCli(
				["discover", "--as-of=2026-10-01T00:00:00.000Z", ...common],
				{
					OPENROUTER_BASE_URL: baseUrl,
				},
			);
			expect(seed.stderr).toBe("");
			expect(seed.exitCode).toBe(0);
			expect(await Bun.file(join(publicDir, "v1", "openrouter.json")).exists()).toBe(
				true,
			);

			// Seed a stale derived profile for the provider that will not be refreshed.
			const statePath = join(dataDir, "state.json");
			const seededState = JSON.parse(await readFile(statePath, "utf8")) as {
				providers: Record<
					string,
					{
						activeModels: Record<string, unknown>;
						profiles: Record<string, string[]>;
					}
				>;
			};
			const staleOpenRouterId = Object.keys(
				seededState.providers.openrouter.activeModels,
			)[0]!;
			seededState.providers.openrouter.profiles["coding-agent"] = [staleOpenRouterId];
			await writeFile(statePath, `${JSON.stringify(seededState, null, 2)}\n`);

			// Re-run discover for --providers=kilo ONLY: openrouter artifact must stay intact.
			const partial = await runCli(
				["discover", "--providers=kilo", "--as-of=2026-10-02T00:00:00.000Z", ...common],
				{ OPENROUTER_BASE_URL: baseUrl },
			);
			expect(partial.exitCode).toBe(0);
			expect(await Bun.file(join(publicDir, "v1", "openrouter.json")).exists()).toBe(
				true,
			);
			expect(await Bun.file(join(publicDir, "CNAME")).text()).toBe("radar.example.com\n");
			const allAfterPartial = JSON.parse(
				await Bun.file(join(publicDir, "v1", "all.json")).text(),
			) as { providers: Record<string, unknown> };
			expect(Object.keys(allAfterPartial.providers).sort()).toEqual([
				"kilo",
				"openrouter",
			]);

			// The untouched provider's derived profiles must be recomputed, not copied stale.
			const partialState = JSON.parse(await readFile(statePath, "utf8")) as {
				providers: Record<string, { profiles: Record<string, string[]> }>;
			};
			expect(partialState.providers.openrouter.profiles["coding-agent"]).toEqual([]);

			// Wall-clock build (no --as-of) flags both old providers as stale!
			const staleBuild = await runCli(["build", ...common], {
				OPENROUTER_BASE_URL: baseUrl,
			});
			expect(staleBuild.exitCode).toBe(0);
			const allStale = JSON.parse(
				await Bun.file(join(publicDir, "v1", "all.json")).text(),
			) as { staleProviders: string[] };
			expect(allStale.staleProviders.sort()).toEqual(["kilo", "openrouter"]);

			// Explicit --as-of matching snapshot keeps them fresh.
			const freshBuild = await runCli(
				["build", "--as-of=2026-10-02T12:00:00.000Z", ...common],
				{ OPENROUTER_BASE_URL: baseUrl },
			);
			expect(freshBuild.exitCode).toBe(0);
			const allFresh = JSON.parse(
				await Bun.file(join(publicDir, "v1", "all.json")).text(),
			) as { staleProviders: string[] };
			expect(allFresh.staleProviders).toEqual([]);
		} finally {
			server.stop(true);
			await rm(root, { recursive: true, force: true });
		}
	}, 30_000);
});
