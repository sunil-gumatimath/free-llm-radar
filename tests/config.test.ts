import { describe, expect, test } from "bun:test";
import { loadConfig, parseCli, redactSecrets, sanitizeErrorMessage } from "../src/config";

describe("config", () => {
	test("fails closed on invalid ratio and numeric env values", () => {
		const cfg = loadConfig(
			{
				RADAR_MIN_CATALOG_RATIO: "not-a-number",
				RADAR_FETCH_TIMEOUT_MS: "-10",
				KILO_BASE_URL: "https://api.kilo.ai/api/gateway///",
			},
			[],
		);
		expect(cfg.minCatalogRatio).toBe(0.5);
		expect(cfg.fetchTimeoutMs).toBe(20_000);
		expect(cfg.kiloBaseUrl).toBe("https://api.kilo.ai/api/gateway");
	});

	test("rejects non-http base URLs", () => {
		expect(() => loadConfig({ KILO_BASE_URL: "ftp://example.com" }, [])).toThrow(
			/protocol/i,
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
