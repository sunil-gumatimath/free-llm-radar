import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { normalizeOpenRouterCatalog } from "../src/adapters/openrouter";
import { reconcileCatalog } from "../src/diff";
import { buildBadgeEndpoint, renderBadgeSvg } from "../src/render/badge";
import { buildAllProvidersOutput } from "../src/render/json";
import { renderStatusPage } from "../src/render/site";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

describe("multi-provider site & badges", () => {
	const kiloCatalog = normalizeKiloCatalog(baselineFixture, "https://kilo.test/models");
	const kiloState = reconcileCatalog({
		catalog: kiloCatalog,
		previousState: null,
		overrides: { schemaVersion: 1, models: {}, seedRevoked: [] },
		nowIso: "2026-12-19T12:00:00.000Z",
	}).state;

	const orCatalog = normalizeOpenRouterCatalog(
		{
			data: [
				{
					id: "prime-intellect/intellect-4:free",
					name: "INTELLECT-4 </script><img src=x onerror=alert(1)>",
					context_length: 1_048_576,
					top_provider: { max_completion_tokens: 131_072 },
					pricing: { prompt: "0", completion: "0" },
					architecture: { input_modalities: ["text"], output_modalities: ["text"] },
					supported_parameters: ["tools", "max_tokens"],
				},
			],
		},
		"https://openrouter.ai/api/v1/models",
	);
	const orState = reconcileCatalog({
		catalog: orCatalog,
		previousState: null,
		overrides: { schemaVersion: 1, models: {}, seedRevoked: [] },
		nowIso: "2026-12-19T12:05:00.000Z",
	}).state;

	test("aggregates multiple providers into AllProvidersOutput", () => {
		const all = buildAllProvidersOutput([kiloState, orState]);
		expect(all.summary.providerCount).toBe(2);
		expect(all.summary.activeFreeCount).toBe(
			Object.keys(kiloState.activeModels).length + 1,
		);
		expect(Object.keys(all.providers).sort()).toEqual(["kilo", "openrouter"]);
		expect(all.models.some((m) => m.provider === "openrouter")).toBe(true);
		expect(all.events.length).toBeGreaterThan(0);
	});

	test("renders valid XML-escaped SVG badge and shields endpoint JSON", () => {
		const svg = renderBadgeSvg("free & <radar>", "29 free");
		expect(svg).toContain("<svg ");
		expect(svg).toContain("free &amp; &lt;radar&gt;");
		expect(svg).toContain("29 free");
		expect(buildBadgeEndpoint("free-llm-radar", 29)).toEqual({
			schemaVersion: 1,
			label: "free-llm-radar",
			message: "29 free",
			color: "brightgreen",
		});
		expect(buildBadgeEndpoint("free-llm-radar", 0).color).toBe("red");
	});

	test("renders filterable static HTML status page with injection-safe JSON", () => {
		const all = buildAllProvidersOutput([kiloState, orState]);
		const html = renderStatusPage(all);
		expect(html).toContain("<!doctype html>");
		expect(html).toContain('id="f-profile"');
		expect(html).toContain('id="f-privacy"');
		expect(html).toContain('id="f-max-lat"');
		expect(html).toContain('id="f-min-up"');
		expect(html).toContain('id="timeline"');
		expect(html).toContain('id="revoked-body"');
		// Raw closing script tag from model name must be escaped inside embedded JSON.
		expect(html).not.toContain("INTELLECT-4 </script>");
		expect(html).toContain("INTELLECT-4 \\u003c/script\\u003e");
	});
});
