import { describe, expect, test } from "bun:test";
import { loadConfig, parseCli, redactSecrets, sanitizeErrorMessage } from "../src/config";

describe("config", () => {
	test("fails loud on invalid ratio, timeout, boolean env, and conflicting duplicate flags", () => {
		expect(() => loadConfig({ RADAR_MIN_CATALOG_RATIO: "not-a-number" }, [])).toThrow(
			/Invalid env RADAR_MIN_CATALOG_RATIO/,
		);
		expect(() => loadConfig({ RADAR_FETCH_TIMEOUT_MS: "-10" }, [])).toThrow(
			/Invalid env RADAR_FETCH_TIMEOUT_MS/,
		);
		expect(() => loadConfig({ RADAR_DRY_RUN: "maybe" }, [])).toThrow(
			/Invalid boolean env RADAR_DRY_RUN/,
		);
		expect(loadConfig({ RADAR_DRY_RUN: "1" }, []).dryRun).toBe(true);
		expect(
			loadConfig({ KILO_BASE_URL: "https://api.kilo.ai/api/gateway///" }, []).kiloBaseUrl,
		).toBe("https://api.kilo.ai/api/gateway");
		expect(() => parseCli(["discover", "--dry-run", "--dry-run=false"], {})).toThrow(
			/Conflicting duplicate CLI flag/,
		);
		expect(() =>
			parseCli(["discover", "--min-free-ratio=0.5", "--min-free-ratio=0.3"], {}),
		).toThrow(/Conflicting duplicate CLI flag/);
		expect(() => parseCli(["run", "--concurrency=1.5"], {})).toThrow(/expected integer/);
	});

	test("requires --unsafe-disable-catalog-guard to disable catalog guards and rejects dangerous publicDir", () => {
		expect(() =>
			parseCli(["discover", "--min-free-ratio=0", "--min-free-count=0"], {}),
		).toThrow(/unsafe-disable-catalog-guard/);
		expect(() => parseCli(["discover", "--min-cumulative-free-ratio=0"], {})).toThrow(
			/unsafe-disable-catalog-guard/,
		);
		expect(
			parseCli(
				[
					"discover",
					"--min-free-ratio=0",
					"--min-free-count=0",
					"--min-cumulative-free-ratio=0",
					"--unsafe-disable-catalog-guard",
				],
				{},
			).config.unsafeDisableCatalogGuard,
		).toBe(true);

		expect(() => parseCli(["build", "--public-dir=."], {})).toThrow(
			/Unsafe --public-dir/,
		);
		expect(() => parseCli(["build", "--public-dir=.."], {})).toThrow(
			/Unsafe --public-dir/,
		);
		expect(() => parseCli(["build", "--public-dir=data"], {})).toThrow(
			/Unsafe --public-dir/,
		);
		expect(() => parseCli(["build", "--public-dir=.git/out"], {})).toThrow(
			/Unsafe --public-dir/,
		);
	});

	test("rejects non-http base URLs", () => {
		expect(() => loadConfig({ KILO_BASE_URL: "ftp://example.com" }, [])).toThrow(
			/protocol/i,
		);
	});

	test("rejects remote http URLs, credentials, query strings, and fragments; allows loopback http", () => {
		expect(() =>
			loadConfig({ KILO_BASE_URL: "http://api.kilo.ai/api/gateway" }, []),
		).toThrow(/Insecure http:/);
		expect(() =>
			loadConfig({ KILO_BASE_URL: "https://user:pass@api.kilo.ai/api/gateway" }, []),
		).toThrow(/Credentials/);
		expect(() =>
			loadConfig({ KILO_BASE_URL: "https://api.kilo.ai/api/gateway?token=secret" }, []),
		).toThrow(/Query strings/);
		expect(() =>
			loadConfig({ KILO_BASE_URL: "https://api.kilo.ai/api/gateway#frag" }, []),
		).toThrow(/Query strings/);
		expect(
			loadConfig({ KILO_BASE_URL: "http://127.0.0.1:8080/v1" }, []).kiloBaseUrl,
		).toBe("http://127.0.0.1:8080/v1");
	});

	test("rejects unknown CLI flags, bad booleans, and extra positional arguments", () => {
		expect(() => parseCli(["discover", "--dryrun"], {})).toThrow(/Unknown CLI flag/);
		expect(() => parseCli(["discover", "--dry-run=maybe"], {})).toThrow(
			/Invalid boolean value/,
		);
		expect(parseCli(["discover", "--dry-run=true"], {}).config.dryRun).toBe(true);
		expect(parseCli(["discover", "--dry-run=false"], {}).config.dryRun).toBe(false);
		expect(() => parseCli(["discover", "extra"], {})).toThrow(/extra argument/i);
		expect(() => parseCli(["run", "--max-requests=NaN"], {})).toThrow(
			/Invalid --max-requests/,
		);
	});

	test("parses CLI command and flags", () => {
		const parsed = parseCli(
			[
				"build",
				"--dry-run",
				"--allow-train-on-prompts",
				"--min-catalog-ratio=0.75",
				"--base-url=https://kilo.test/v1/",
			],
			{},
		);
		expect(parsed.command).toBe("build");
		expect(parsed.config.dryRun).toBe(true);
		expect(parsed.config.allowTrainOnPromptsInCoding).toBe(true);
		expect(parsed.config.minCatalogRatio).toBe(0.75);
		expect(parsed.config.kiloBaseUrl).toBe("https://kilo.test/v1");
	});

	test("rejects unknown CLI command", () => {
		expect(() => parseCli(["bogus"], {})).toThrow(/Unknown command/);
	});

	test("redacts secrets, bearer tokens, and x-api-key headers", () => {
		const secret = "super-secret-kilo-token";
		const input = `auth failed with ${secret}, Authorization: Bearer abc.def_123, x-api-key: xyz987, sk-abcdefgh123456`;
		const out = redactSecrets(input, [secret]);
		expect(out).not.toContain(secret);
		expect(out).not.toContain("abc.def_123");
		expect(out).not.toContain("xyz987");
		expect(out).not.toContain("sk-abcdefgh123456");
		expect(out).toContain("[REDACTED]");
	});

	test("truncates sanitized error messages", () => {
		const msg = sanitizeErrorMessage(new Error("x".repeat(300)), [], 40);
		expect(msg.length).toBe(41);
		expect(msg.endsWith("…")).toBe(true);
	});
});
