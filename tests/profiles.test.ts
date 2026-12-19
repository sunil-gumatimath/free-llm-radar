import { describe, expect, test } from "bun:test";
import { classifyModel } from "../src/classify";
import { recordProbeSample } from "../src/health";
import { computeProfiles } from "../src/profiles";
import type { ActiveModelState, ModelProbeSnapshot } from "../src/types";

function makeProbedModel(
	id: string,
	options: {
		privacyTier?: ActiveModelState["privacyTier"];
		kind?: ActiveModelState["kind"];
		toolOnly?: boolean;
		contextLength?: number;
		maxOutput?: number;
		chatOk?: boolean;
		chatStatus?: number;
		toolOk?: boolean;
		noReasonOk?: boolean;
		jsonOk?: boolean;
		mathOk?: boolean;
		latencyMs?: number;
		previous?: ActiveModelState;
		at?: string;
	} = {},
): ActiveModelState {
	const at = options.at ?? "2026-12-19T00:00:00.000Z";
	const snapshot: ModelProbeSnapshot = {
		lastProbedAt: at,
		chatText: {
			ok: options.chatOk ?? true,
			status: options.chatStatus ?? 200,
			latencyMs: options.latencyMs ?? 500,
		},
		toolCall: { ok: options.toolOk ?? true, status: 200, latencyMs: 500 },
		reasoningDisableable: {
			ok: options.noReasonOk ?? true,
			status: 200,
			latencyMs: 500,
		},
		jsonExtraction: { ok: options.jsonOk ?? true, score: 1, status: 200 },
		financeMath: { ok: options.mathOk ?? true, score: 1, status: 200 },
	};
	const model: ActiveModelState = {
		id,
		qualifiedId: `kilo/${id}`,
		status: "active",
		kind: options.kind ?? "chat",
		free: true,
		freeSource: "isFree",
		privacyTier: options.privacyTier ?? "standard",
		toolOnly: options.toolOnly ?? false,
		contextLength: options.contextLength ?? 256_000,
		maxOutput: options.maxOutput ?? 65_536,
		firstSeenAt: "2026-12-18T00:00:00.000Z",
		lastSeenAt: at,
		advertised: {
			tools: true,
			vision: false,
			inputModalities: ["text"],
			outputModalities: ["text"],
			supportedParameters: ["tools", "max_tokens"],
		},
		tags: [],
		probes: snapshot,
	};
	model.health = recordProbeSample(
		{ toolOnly: model.toolOnly, health: options.previous?.health },
		snapshot,
		at,
	);
	return model;
}

describe("profiles", () => {
	test("enforces coding-agent, finance-json, and fast-chat policies with stealth opt-in", () => {
		const good = makeProbedModel("good/standard:free", {
			maxOutput: 131_072,
			latencyMs: 700,
		});
		const fast = makeProbedModel("fast/compact:free", {
			maxOutput: 8_192,
			mathOk: false,
			latencyMs: 200,
		});
		const stealth = makeProbedModel("stealth/glyph-cluster", {
			privacyTier: "stealth",
			maxOutput: 256_000,
			latencyMs: 400,
		});
		const toolOnly = makeProbedModel("scaledown/toolcall:free", {
			toolOnly: true,
		});
		const router = makeProbedModel("openrouter/free", {
			kind: "router",
			privacyTier: "router",
		});

		const baseState = {
			activeModels: {
				[good.id]: good,
				[fast.id]: fast,
				[stealth.id]: stealth,
				[toolOnly.id]: toolOnly,
				[router.id]: router,
			},
			revoked: {},
		};

		const profiles = computeProfiles(baseState, {
			nowIso: "2026-12-19T12:00:00.000Z",
		});
		expect(profiles["coding-agent"]).toEqual(["good/standard:free"]);
		expect(profiles["finance-json"]).toEqual(["good/standard:free"]);
		expect(profiles["fast-chat"]).toEqual(["fast/compact:free", "good/standard:free"]);

		const withStealth = computeProfiles(baseState, {
			allowStealthInCoding: true,
			nowIso: "2026-12-19T12:00:00.000Z",
		});
		expect(withStealth["coding-agent"]).toEqual([
			"stealth/glyph-cluster",
			"good/standard:free",
		]);
		expect(withStealth["finance-json"]).toEqual(["good/standard:free"]);
	});

	test("flap resistance keeps member on 1 failure, demotes on 2 failures, drops immediately on 404 or revoked", () => {
		const t1 = makeProbedModel("vendor/model:free", {
			at: "2026-12-17T00:00:00.000Z",
		});
		const initial = computeProfiles(
			{ activeModels: { [t1.id]: t1 }, revoked: {} },
			{ nowIso: "2026-12-17T12:00:00.000Z" },
		);
		expect(initial["finance-json"]).toEqual(["vendor/model:free"]);

		// Single transient failure: stays in profile
		const t2 = makeProbedModel("vendor/model:free", {
			previous: t1,
			mathOk: false,
			at: "2026-12-18T00:00:00.000Z",
		});
		const afterOneFail = computeProfiles(
			{ activeModels: { [t2.id]: t2 }, revoked: {}, profiles: initial },
			{ nowIso: "2026-12-18T12:00:00.000Z" },
		);
		expect(afterOneFail["finance-json"]).toEqual(["vendor/model:free"]);

		// Second consecutive failure: demoted
		const t3 = makeProbedModel("vendor/model:free", {
			previous: t2,
			mathOk: false,
			at: "2026-12-19T00:00:00.000Z",
		});
		const afterTwoFails = computeProfiles(
			{ activeModels: { [t3.id]: t3 }, revoked: {}, profiles: afterOneFail },
			{ nowIso: "2026-12-19T12:00:00.000Z" },
		);
		expect(afterTwoFails["finance-json"]).toEqual([]);

		// Immediate drop on 404
		const t404 = makeProbedModel("vendor/model:free", {
			previous: t1,
			chatOk: false,
			chatStatus: 404,
			at: "2026-12-18T00:00:00.000Z",
		});
		const after404 = computeProfiles(
			{ activeModels: { [t404.id]: t404 }, revoked: {}, profiles: initial },
			{ nowIso: "2026-12-18T12:00:00.000Z" },
		);
		expect(after404["coding-agent"]).toEqual([]);
		expect(after404["finance-json"]).toEqual([]);
		expect(after404["fast-chat"]).toEqual([]);

		// Immediate drop if revoked
		const afterRevoked = computeProfiles(
			{
				activeModels: { [t1.id]: t1 },
				revoked: {
					[t1.id]: {
						id: t1.id,
						qualifiedId: t1.qualifiedId,
						reason: "flipped_paid",
						detectedAt: "2026-12-17T06:00:00.000Z",
						looksFreeBySuffix: true,
					},
				},
				profiles: initial,
			},
			{ nowIso: "2026-12-17T12:00:00.000Z" },
		);
		expect(afterRevoked["coding-agent"]).toEqual([]);
	});
	test("expires stale probes, fails closed on invalid nowIso, and routes train-on-prompts accurately", () => {
		const stale = makeProbedModel("stale/model:free", {
			at: "2026-12-15T00:00:00.000Z",
		});
		const classifiedTrain = classifyModel({
			id: "trains/model:free",
			qualifiedId: "kilo/trains/model:free",
			free: true,
			freeSource: "isFree",
			contextLength: 256_000,
			maxOutput: 65_536,
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: true,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				mayTrainOnYourPrompts: true,
				supportedParameters: ["tools", "max_tokens"],
			},
		});
		expect(classifiedTrain.privacyTier).toBe("logged-upstream");
		const trains: ActiveModelState = {
			...makeProbedModel("trains/model:free"),
			privacyTier: classifiedTrain.privacyTier,
			advertised: classifiedTrain.advertised,
		};
		const classifiedStealthTrain = classifyModel({
			id: "stealth/glyph-cluster",
			qualifiedId: "kilo/stealth/glyph-cluster",
			free: true,
			freeSource: "isFree",
			contextLength: 256_000,
			maxOutput: 256_000,
			hasZeroTokenPricing: true,
			hasNonZeroExtraPricing: false,
			advertised: {
				tools: true,
				vision: false,
				inputModalities: ["text"],
				outputModalities: ["text"],
				mayTrainOnYourPrompts: true,
				supportedParameters: ["tools", "max_tokens"],
			},
		});
		const stealthTrain: ActiveModelState = {
			...makeProbedModel("stealth/glyph-cluster"),
			privacyTier: classifiedStealthTrain.privacyTier,
			advertised: classifiedStealthTrain.advertised,
		};

		const defaultProfiles = computeProfiles(
			{
				activeModels: {
					[stale.id]: stale,
					[trains.id]: trains,
					[stealthTrain.id]: stealthTrain,
				},
				revoked: {},
			},
			{ nowIso: "2026-12-19T00:00:00.000Z" },
		);
		expect(defaultProfiles["coding-agent"]).toEqual([]);
		expect(defaultProfiles["finance-json"]).toEqual([]);
		expect(defaultProfiles["fast-chat"]).toEqual(["trains/model:free"]);

		const optInCoding = computeProfiles(
			{
				activeModels: { [trains.id]: trains, [stealthTrain.id]: stealthTrain },
				revoked: {},
			},
			{
				nowIso: "2026-12-19T00:00:00.000Z",
				allowTrainOnPromptsInCoding: true,
				allowStealthInCoding: true,
			},
		);
		expect(optInCoding["coding-agent"]).toEqual([
			"stealth/glyph-cluster",
			"trains/model:free",
		]);
		expect(optInCoding["finance-json"]).toEqual([]);

		// Invalid nowIso fails closed rather than letting stale/all models pass.
		const invalidNow = computeProfiles(
			{ activeModels: { [trains.id]: trains }, revoked: {} },
			{ nowIso: "not-a-date" },
		);
		expect(invalidNow).toEqual({
			"coding-agent": [],
			"finance-json": [],
			"fast-chat": [],
		});

		// Future lastProbedAt (beyond 5m clock skew) fails closed.
		const future = makeProbedModel("future/model:free", {
			at: "2027-01-01T00:00:00.000Z",
		});
		expect(
			computeProfiles(
				{ activeModels: { [future.id]: future }, revoked: {} },
				{ nowIso: "2026-12-19T00:00:00.000Z" },
			),
		).toEqual({
			"coding-agent": [],
			"finance-json": [],
			"fast-chat": [],
		});
	});
});
