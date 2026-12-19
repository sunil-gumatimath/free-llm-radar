import { describe, expect, test } from "bun:test";
import { normalizeKiloCatalog } from "../src/adapters/kilo";
import { classifyModel, looksFreeBySuffix } from "../src/classify";
import baselineFixture from "./fixtures/kilo-catalog-baseline.json";

describe("classify", () => {
	const entries = normalizeKiloCatalog(baselineFixture, "fixture://baseline").entries;
	const byId = new Map(entries.map((entry) => [entry.id, entry]));

	test("detects free-tier suffixes", () => {
		expect(looksFreeBySuffix("foo/bar:free")).toBe(true);
		expect(looksFreeBySuffix("upstage/solar-mini-4-5-free")).toBe(true);
		expect(looksFreeBySuffix("stealth/glyph-cluster")).toBe(false);
	});

	test("classifies audio, moderation, router, stealth, and tool-only models", () => {
		const lyria = classifyModel(byId.get("google/lyria-3-pro-preview")!);
		expect(lyria.kind).toBe("audio");

		const safety = classifyModel(byId.get("nvidia/nemotron-3.5-content-safety:free")!);
		expect(safety.kind).toBe("moderation");
		expect(safety.tags).toContain("moderation");

		const autoFree = classifyModel(byId.get("kilo-auto/free")!);
		expect(autoFree.kind).toBe("router");
		expect(autoFree.privacyTier).toBe("logged-upstream");
		expect(autoFree.advertised.mayTrainOnYourPrompts).toBe(true);

		const glyph = classifyModel(byId.get("stealth/glyph-cluster")!);
		expect(glyph.kind).toBe("chat");
		expect(glyph.privacyTier).toBe("stealth");

		const toolcall = classifyModel(byId.get("scaledown/toolcall:free")!);
		expect(toolcall.kind).toBe("chat");
		expect(toolcall.toolOnly).toBe(true);
		expect(toolcall.tags).toContain("tool-only");
	});

	test("classifies image-only output modality as image", () => {
		const imageModel = classifyModel({
			id: "example/image-gen:free",
			qualifiedId: "kilo/example/image-gen:free",
			free: true,
			freeSource: "isFree",
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: false,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["image"],
				supportedParameters: [],
			},
		});
		expect(imageModel.kind).toBe("image");
	});

	test("classifies mayTrainOnYourPrompts models as logged-upstream, not standard", () => {
		const entry = byId.get("nvidia/nemotron-3.5-super-vl:free")!;
		expect(entry.advertised.mayTrainOnYourPrompts).toBe(true);
		expect(classifyModel(entry).privacyTier).toBe("logged-upstream");
	});

	test("classifies embedding, video, router IDs, and fails closed on non-boolean mayTrainOnYourPrompts", () => {
		const base = {
			qualifiedId: "kilo/x",
			free: true,
			freeSource: "isFree" as const,
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: false,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				supportedParameters: [],
			},
		};
		expect(classifyModel({ ...base, id: "vendor/text-embedding-3:free" }).kind).toBe(
			"embedding",
		);
		expect(classifyModel({ ...base, id: "vendor/video-gen:free" }).kind).toBe("video");
		expect(classifyModel({ ...base, id: "vendor/smart-router:free" }).kind).toBe(
			"router",
		);
		expect(
			classifyModel({
				...base,
				id: "vendor/chat:free",
				advertised: { ...base.advertised, mayTrainOnYourPrompts: true },
			}).privacyTier,
		).toBe("logged-upstream");
	});

	test("applies manual overrides with precedence over heuristics", () => {
		const entry = byId.get("baidu/ernie-5.5-flash-preview:free")!;
		const model = classifyModel(entry, {
			[entry.id]: {
				privacyTier: "logged-upstream",
				toolOnly: true,
				notes: "manual override",
				tags: ["curated"],
			},
		});
		expect(model.privacyTier).toBe("logged-upstream");
		expect(model.toolOnly).toBe(true);
		expect(model.notes).toBe("manual override");
		expect(model.tags).toContain("curated");
	});

	test("scopes qualified overrides per provider and blocks override privacy downgrades", () => {
		const base = {
			id: "openrouter/free",
			free: true,
			freeSource: "isFree" as const,
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: false,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				supportedParameters: [],
			},
		};
		const overrides = {
			"openrouter/free": { kind: "router" as const, privacyTier: "router" as const },
			"kilo/openrouter/free": { kind: "router" as const, notes: "kilo-specific" },
		};
		const kilo = classifyModel(
			{
				...base,
				qualifiedId: "kilo/openrouter/free",
				advertised: { ...base.advertised, mayTrainOnYourPrompts: true },
			},
			overrides,
		);
		expect(kilo.privacyTier).toBe("logged-upstream");
		expect(kilo.notes).toBe("kilo-specific");

		const or = classifyModel(
			{ ...base, qualifiedId: "openrouter/openrouter/free" },
			overrides,
		);
		expect(or.privacyTier).toBe("router");

		// Even a direct override attempting standard/router cannot mask training disclosure.
		const forcedStandard = classifyModel(
			{
				...base,
				qualifiedId: "kilo/openrouter/free",
				advertised: { ...base.advertised, mayTrainOnYourPrompts: true },
			},
			{ "kilo/openrouter/free": { privacyTier: "standard" } },
		);
		expect(forcedStandard.privacyTier).toBe("logged-upstream");
	});

	test("handles uppercase/mixed/unknown modalities and tightened non-chat ID regexes", () => {
		const base = {
			qualifiedId: "kilo/x",
			free: true,
			freeSource: "isFree" as const,
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: false,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				supportedParameters: [],
			},
		};
		expect(
			classifyModel({
				...base,
				id: "vendor/clip:free",
				advertised: { ...base.advertised, outputModalities: ["VIDEO"] },
			}).kind,
		).toBe("video");
		expect(
			classifyModel({
				...base,
				id: "vendor/mixed:free",
				advertised: { ...base.advertised, outputModalities: ["text", "EMBEDDING"] },
			}).kind,
		).toBe("embedding");
		expect(
			classifyModel({
				...base,
				id: "vendor/mesh:free",
				advertised: { ...base.advertised, outputModalities: ["text", "3d"] },
			}).kind,
		).toBe("unknown");
		expect(classifyModel({ ...base, id: "google/veo3:free" }).kind).toBe("video");
		expect(classifyModel({ ...base, id: "google/embeddinggemma-300m:free" }).kind).toBe(
			"embedding",
		);
		expect(classifyModel({ ...base, id: "vendor/model-router-v2:free" }).kind).toBe(
			"router",
		);
		expect(classifyModel({ ...base, id: "vendor/foo_router:free" }).kind).toBe("router");
	});
});
