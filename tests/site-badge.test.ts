import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { normalizeOpenRouterCatalog } from "../src/adapters/openrouter";
import { reconcileCatalog } from "../src/diff";
import { buildBadgeEndpoint, renderBadgeSvg } from "../src/render/badge";
import { buildAllProvidersOutput } from "../src/render/json";
import { renderReadmeSection } from "../src/render/readme";
import { escapeXml } from "../src/render/rss";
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
		// Dynamic provider links + escaped latency/uptime/context values in innerHTML.
		expect(html).toContain('<a href="v1/kilo.json">kilo.json</a>');
		expect(html).toContain('<a href="v1/openrouter.json">openrouter.json</a>');
		expect(html).toContain("esc(lat)");
		expect(html).toContain("esc(up)");
		expect(html).toContain("esc(fmtTok(m.contextLength))");
		// Loads self-hosted Paper Mono variable webfont and project logo/favicon.
		expect(html).toContain('font-family: "Paper Mono"');
		expect(html).toContain('url("fonts/PaperMono-Variable.woff2")');
		expect(html).toContain('href="favicon.svg"');
		expect(html).toContain('src="logo.svg"');
	});

	test("strips invalid XML control chars, uses uniqueFreeCount, and escapes README backticks", () => {
		// Escape XML 1.0 control chars using String.fromCharCode so source stays clean.
		const nul = String.fromCharCode(0);
		const bel = String.fromCharCode(7);
		const bs = String.fromCharCode(8);
		expect(escapeXml(`ok${nul}bad${bel}end`)).toBe("okbadend");
		const svg = renderBadgeSvg(`radar${nul}`, `2${bs} free`);
		expect(svg).not.toContain(nul);
		expect(svg).not.toContain(bs);

		// Overlapping model ID counted once in summary.uniqueFreeCount.
		const overlapCatalog = normalizeOpenRouterCatalog(
			{
				data: [
					{
						id: "nvidia/nemotron-3.5-super-vl:free",
						pricing: { prompt: "0", completion: "0" },
					},
				],
			},
			"https://openrouter.ai/api/v1/models",
		);
		const overlapState = reconcileCatalog({
			catalog: overlapCatalog,
			previousState: null,
			overrides: { schemaVersion: 1, models: {}, seedRevoked: [] },
			nowIso: "2026-12-19T12:05:00.000Z",
		}).state;
		const all = buildAllProvidersOutput([kiloState, overlapState]);
		expect(all.summary.activeFreeCount).toBe(
			Object.keys(kiloState.activeModels).length + 1,
		);
		expect(all.summary.uniqueFreeCount).toBe(Object.keys(kiloState.activeModels).length);

		// Model ID with backticks uses wider CommonMark code fence.
		const mdState = {
			...kiloState,
			activeModels: {
				"bad`id": {
					...Object.values(kiloState.activeModels)[0],
					id: "bad`id",
				},
			},
		};
		const md = renderReadmeSection(mdState);
		expect(md).toContain("``bad`id``");
	});
});
