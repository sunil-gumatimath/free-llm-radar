import { isDeepStrictEqual } from "node:util";
import { isReservedId } from "./adapters/shared";
import { validateServiceUrl } from "./config";
import { assertSafeProviderName } from "./state";

const VALID_KINDS = new Set([
	"chat",
	"moderation",
	"audio",
	"image",
	"embedding",
	"video",
	"router",
	"unknown",
]);
const VALID_PRIVACY = new Set(["standard", "router", "stealth", "logged-upstream"]);
const VALID_FREE_SOURCES = new Set(["isFree", "pricing"]);
const VALID_REVOKED_REASONS = new Set(["flipped_paid", "removed_from_catalog"]);
const VALID_EVENT_KINDS = new Set([
	"added",
	"removed",
	"flipped_paid",
	"reinstated",
	"capability_changed",
	"privacy_changed",
]);
const VALID_PROFILES = ["coding-agent", "finance-json", "fast-chat"] as const;

export interface ValidationResult {
	ok: boolean;
	errors: string[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonEmptyString(value: unknown): value is string {
	return typeof value === "string" && value.trim().length > 0;
}

function isIsoDate(value: unknown): boolean {
	return typeof value === "string" && Number.isFinite(Date.parse(value));
}

function isStringArray(value: unknown): boolean {
	return Array.isArray(value) && value.every((item) => typeof item === "string");
}

function isFiniteNonNeg(value: unknown): value is number {
	return typeof value === "number" && Number.isFinite(value) && value >= 0;
}

function validateSourceField(value: unknown, path: string, errors: string[]): void {
	if (!isNonEmptyString(value)) {
		errors.push(`${path}: expected non-empty string`);
		return;
	}
	if (/^https?:\/\//i.test(value)) {
		try {
			validateServiceUrl(value, path);
		} catch (error) {
			errors.push(`${path}: ${error instanceof Error ? error.message : String(error)}`);
		}
		return;
	}
	if (/^[a-z][a-z0-9+.-]*:/i.test(value) && !/^fixture:\/\//i.test(value)) {
		errors.push(`${path}: unsafe source scheme "${value}"`);
	}
}

function validateProbeOutcome(value: unknown, path: string, errors: string[]): void {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return;
	}
	if (typeof value.ok !== "boolean") errors.push(`${path}.ok: expected boolean`);
	if (value.latencyMs !== undefined && !isFiniteNonNeg(value.latencyMs)) {
		errors.push(`${path}.latencyMs: expected non-negative finite number`);
	}
	if (
		value.score !== undefined &&
		(typeof value.score !== "number" ||
			!Number.isFinite(value.score) ||
			value.score < 0 ||
			value.score > 1)
	) {
		errors.push(`${path}.score: expected number in [0, 1]`);
	}
}

function validatePublishedModel(
	value: unknown,
	path: string,
	errors: string[],
	expectedProvider?: string,
): { id?: string; hasProbes?: boolean } {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return {};
	}
	if (!isNonEmptyString(value.id)) {
		errors.push(`${path}.id: expected non-empty string`);
	} else if (isReservedId(value.id)) {
		errors.push(`${path}.id: reserved ID "${value.id}" is forbidden`);
	}
	if (!isNonEmptyString(value.qualifiedId)) {
		errors.push(`${path}.qualifiedId: expected non-empty string`);
	} else if (
		expectedProvider &&
		isNonEmptyString(value.id) &&
		value.qualifiedId !== `${expectedProvider}/${value.id}`
	) {
		errors.push(
			`${path}.qualifiedId: expected "${expectedProvider}/${value.id}", got "${value.qualifiedId}"`,
		);
	}
	if (value.status !== "active") errors.push(`${path}.status: expected "active"`);
	if (value.name !== undefined && typeof value.name !== "string") {
		errors.push(`${path}.name: expected string`);
	}
	if (value.notes !== undefined && typeof value.notes !== "string") {
		errors.push(`${path}.notes: expected string`);
	}
	if (typeof value.kind !== "string" || !VALID_KINDS.has(value.kind)) {
		errors.push(`${path}.kind: invalid value "${String(value.kind)}"`);
	}
	if (value.free !== true) errors.push(`${path}.free: expected true`);
	if (typeof value.freeSource !== "string" || !VALID_FREE_SOURCES.has(value.freeSource)) {
		errors.push(`${path}.freeSource: invalid value "${String(value.freeSource)}"`);
	}
	if (typeof value.privacyTier !== "string" || !VALID_PRIVACY.has(value.privacyTier)) {
		errors.push(`${path}.privacyTier: invalid value "${String(value.privacyTier)}"`);
	} else if (
		isRecord(value.advertised) &&
		value.advertised.mayTrainOnYourPrompts === true &&
		(value.privacyTier === "standard" || value.privacyTier === "router")
	) {
		errors.push(
			`${path}.privacyTier: "${value.privacyTier}" contradicts advertised.mayTrainOnYourPrompts=true`,
		);
	}
	if (typeof value.toolOnly !== "boolean") {
		errors.push(`${path}.toolOnly: expected boolean`);
	}
	if (!isRecord(value.advertised)) {
		errors.push(`${path}.advertised: expected object`);
	} else {
		if (typeof value.advertised.tools !== "boolean") {
			errors.push(`${path}.advertised.tools: expected boolean`);
		}
		if (typeof value.advertised.vision !== "boolean") {
			errors.push(`${path}.advertised.vision: expected boolean`);
		}
		if (!isStringArray(value.advertised.inputModalities)) {
			errors.push(`${path}.advertised.inputModalities: expected string[]`);
		}
		if (!isStringArray(value.advertised.outputModalities)) {
			errors.push(`${path}.advertised.outputModalities: expected string[]`);
		}
		if (!isStringArray(value.advertised.supportedParameters)) {
			errors.push(`${path}.advertised.supportedParameters: expected string[]`);
		}
		for (const key of [
			"reasoning",
			"reasoningEffort",
			"structuredOutputs",
			"responseFormat",
			"toolOnlyHint",
			"mayTrainOnYourPrompts",
		] as const) {
			const optional = value.advertised[key];
			if (optional !== undefined && typeof optional !== "boolean") {
				errors.push(`${path}.advertised.${key}: expected boolean`);
			}
		}
		if (
			value.advertised.tokenizer !== undefined &&
			typeof value.advertised.tokenizer !== "string"
		) {
			errors.push(`${path}.advertised.tokenizer: expected string`);
		}
		if (
			value.advertised.autoRoutingModels !== undefined &&
			!isStringArray(value.advertised.autoRoutingModels)
		) {
			errors.push(`${path}.advertised.autoRoutingModels: expected string[]`);
		}
	}
	const hasProbes = value.probes !== null && value.probes !== undefined;
	if (hasProbes) {
		if (!isRecord(value.probes)) {
			errors.push(`${path}.probes: expected object or null`);
		} else {
			if (!isIsoDate(value.probes.lastProbedAt)) {
				errors.push(`${path}.probes.lastProbedAt: expected ISO date`);
			}
			for (const key of [
				"chatText",
				"toolCall",
				"reasoningDisableable",
				"jsonExtraction",
				"financeMath",
			]) {
				validateProbeOutcome(value.probes[key], `${path}.probes.${key}`, errors);
			}
			if (value.probes.vision !== undefined) {
				validateProbeOutcome(value.probes.vision, `${path}.probes.vision`, errors);
			}
		}
	}
	if (!isRecord(value.health)) {
		errors.push(`${path}.health: expected object`);
	} else {
		if (!isIsoDate(value.health.firstSeenAt)) {
			errors.push(`${path}.health.firstSeenAt: expected ISO date`);
		}
		if (!isIsoDate(value.health.lastSeenAt)) {
			errors.push(`${path}.health.lastSeenAt: expected ISO date`);
		}
		if (value.health.lastProbedAt !== null && !isIsoDate(value.health.lastProbedAt)) {
			errors.push(`${path}.health.lastProbedAt: expected ISO date or null`);
		}
		if (value.health.lastOkAt !== null && !isIsoDate(value.health.lastOkAt)) {
			errors.push(`${path}.health.lastOkAt: expected ISO date or null`);
		}
		if (
			typeof value.health.consecutiveFailures !== "number" ||
			!Number.isFinite(value.health.consecutiveFailures) ||
			value.health.consecutiveFailures < 0
		) {
			errors.push(`${path}.health.consecutiveFailures: expected non-negative number`);
		}
		const sr = value.health.successRate7d;
		if (sr !== null) {
			if (typeof sr !== "number" || !Number.isFinite(sr) || sr < 0 || sr > 1) {
				errors.push(`${path}.health.successRate7d: expected number in [0, 1] or null`);
			}
		}
		const hits = value.health.rateLimitHits7d;
		if (hits !== null && !isFiniteNonNeg(hits)) {
			errors.push(
				`${path}.health.rateLimitHits7d: expected non-negative finite number or null`,
			);
		}
		const p50 = value.health.latencyP50Ms;
		const p95 = value.health.latencyP95Ms;
		if (p50 !== null && !isFiniteNonNeg(p50)) {
			errors.push(
				`${path}.health.latencyP50Ms: expected non-negative finite number or null`,
			);
		}
		if (p95 !== null && !isFiniteNonNeg(p95)) {
			errors.push(
				`${path}.health.latencyP95Ms: expected non-negative finite number or null`,
			);
		}
		if (typeof p50 === "number" && typeof p95 === "number" && p95 < p50) {
			errors.push(`${path}.health.latencyP95Ms: must be >= latencyP50Ms`);
		}
	}
	if (!isStringArray(value.tags)) errors.push(`${path}.tags: expected string[]`);

	return {
		id: isNonEmptyString(value.id) ? value.id : undefined,
		hasProbes,
	};
}

function validateRevokedEntry(
	value: unknown,
	path: string,
	errors: string[],
	expectedProvider?: string,
): string | undefined {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return undefined;
	}
	if (!isNonEmptyString(value.id)) {
		errors.push(`${path}.id: expected non-empty string`);
	} else if (isReservedId(value.id)) {
		errors.push(`${path}.id: reserved ID "${value.id}" is forbidden`);
	}
	if (!isNonEmptyString(value.qualifiedId)) {
		errors.push(`${path}.qualifiedId: expected non-empty string`);
	} else if (
		expectedProvider &&
		isNonEmptyString(value.id) &&
		value.qualifiedId !== `${expectedProvider}/${value.id}`
	) {
		errors.push(
			`${path}.qualifiedId: expected "${expectedProvider}/${value.id}", got "${value.qualifiedId}"`,
		);
	}
	if (typeof value.reason !== "string" || !VALID_REVOKED_REASONS.has(value.reason)) {
		errors.push(`${path}.reason: invalid value "${String(value.reason)}"`);
	}
	if (!isIsoDate(value.detectedAt)) errors.push(`${path}.detectedAt: expected ISO date`);
	if (typeof value.looksFreeBySuffix !== "boolean") {
		errors.push(`${path}.looksFreeBySuffix: expected boolean`);
	}
	if (value.note !== undefined && typeof value.note !== "string") {
		errors.push(`${path}.note: expected string`);
	}
	return isNonEmptyString(value.id) ? value.id : undefined;
}

function validateChangeEvent(value: unknown, path: string, errors: string[]): void {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return;
	}
	if (!isNonEmptyString(value.id)) errors.push(`${path}.id: expected non-empty string`);
	if (typeof value.kind !== "string" || !VALID_EVENT_KINDS.has(value.kind)) {
		errors.push(`${path}.kind: invalid value "${String(value.kind)}"`);
	}
	if (!isNonEmptyString(value.provider)) {
		errors.push(`${path}.provider: expected non-empty string`);
	}
	if (!isNonEmptyString(value.modelId)) {
		errors.push(`${path}.modelId: expected non-empty string`);
	}
	if (!isNonEmptyString(value.qualifiedId)) {
		errors.push(`${path}.qualifiedId: expected non-empty string`);
	}
	if (!isIsoDate(value.detectedAt)) errors.push(`${path}.detectedAt: expected ISO date`);
	if (!isNonEmptyString(value.summary)) {
		errors.push(`${path}.summary: expected non-empty string`);
	}
}

export function validateProviderOutput(data: unknown, prefix = "$"): ValidationResult {
	const errors: string[] = [];
	if (!isRecord(data)) return { ok: false, errors: [`${prefix}: expected object`] };

	if (data.schemaVersion !== 1) {
		errors.push(`${prefix}.schemaVersion: expected 1`);
	}
	let providerName: string | undefined;
	if (!isNonEmptyString(data.provider)) {
		errors.push(`${prefix}.provider: expected non-empty string`);
	} else {
		try {
			assertSafeProviderName(data.provider);
			providerName = data.provider;
		} catch (error) {
			errors.push(
				`${prefix}.provider: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
	}
	if (!isIsoDate(data.generatedAt)) {
		errors.push(`${prefix}.generatedAt: expected ISO date`);
	}
	validateSourceField(data.source, `${prefix}.source`, errors);
	if (!isFiniteNonNeg(data.catalogCount) || data.catalogCount === 0) {
		errors.push(`${prefix}.catalogCount: expected positive number`);
	}

	const activeIds = new Set<string>();
	if (!Array.isArray(data.models)) {
		errors.push(`${prefix}.models: expected array`);
	} else {
		if (data.models.length === 0) {
			errors.push(`${prefix}.models: must not be empty`);
		}
		data.models.forEach((m, i) => {
			const info = validatePublishedModel(
				m,
				`${prefix}.models[${i}]`,
				errors,
				providerName,
			);
			if (info.id) {
				if (activeIds.has(info.id)) {
					errors.push(`${prefix}.models[${i}].id: duplicate model ID "${info.id}"`);
				}
				activeIds.add(info.id);
			}
		});
	}

	const revokedIds = new Set<string>();
	if (!Array.isArray(data.revoked)) {
		errors.push(`${prefix}.revoked: expected array`);
	} else {
		data.revoked.forEach((r, i) => {
			const id = validateRevokedEntry(r, `${prefix}.revoked[${i}]`, errors, providerName);
			if (id) {
				if (revokedIds.has(id)) {
					errors.push(`${prefix}.revoked[${i}].id: duplicate revoked ID "${id}"`);
				}
				if (activeIds.has(id)) {
					errors.push(`${prefix}.revoked[${i}].id: "${id}" is both active and revoked`);
				}
				revokedIds.add(id);
			}
		});
	}

	if (!isRecord(data.profiles)) {
		errors.push(`${prefix}.profiles: expected object`);
	} else {
		for (const profile of VALID_PROFILES) {
			const list = data.profiles[profile];
			if (!isStringArray(list)) {
				errors.push(`${prefix}.profiles.${profile}: expected string[]`);
			} else {
				const seen = new Set<string>();
				for (const id of list as string[]) {
					if (seen.has(id)) {
						errors.push(`${prefix}.profiles.${profile}: duplicate ID "${id}"`);
					}
					seen.add(id);
					if (!activeIds.has(id)) {
						errors.push(`${prefix}.profiles.${profile}: "${id}" is not in active models`);
					}
				}
			}
		}
	}

	return { ok: errors.length === 0, errors };
}

export function validateProfileOutput(data: unknown, prefix = "$"): ValidationResult {
	const errors: string[] = [];
	if (!isRecord(data)) return { ok: false, errors: [`${prefix}: expected object`] };

	if (data.schemaVersion !== 1) errors.push(`${prefix}.schemaVersion: expected 1`);
	let providerName: string | undefined;
	if (!isNonEmptyString(data.provider)) {
		errors.push(`${prefix}.provider: expected non-empty string`);
	} else {
		try {
			assertSafeProviderName(data.provider);
			providerName = data.provider;
		} catch (error) {
			errors.push(
				`${prefix}.provider: ${error instanceof Error ? error.message : String(error)}`,
			);
		}
	}
	if (
		typeof data.profile !== "string" ||
		!VALID_PROFILES.includes(data.profile as (typeof VALID_PROFILES)[number])
	) {
		errors.push(`${prefix}.profile: invalid value "${String(data.profile)}"`);
	}
	if (!isIsoDate(data.generatedAt)) {
		errors.push(`${prefix}.generatedAt: expected ISO date`);
	}
	validateSourceField(data.source, `${prefix}.source`, errors);
	if (!isStringArray(data.models)) {
		errors.push(`${prefix}.models: expected string[]`);
	} else {
		const seenModels = new Set<string>();
		for (const id of data.models as string[]) {
			if (seenModels.has(id)) {
				errors.push(`${prefix}.models: duplicate ID "${id}"`);
			}
			seenModels.add(id);
		}
	}
	const entryIds: string[] = [];
	const seenEntryIds = new Set<string>();
	if (!Array.isArray(data.entries)) {
		errors.push(`${prefix}.entries: expected array`);
	} else {
		data.entries.forEach((entry, i) => {
			const info = validatePublishedModel(
				entry,
				`${prefix}.entries[${i}]`,
				errors,
				providerName,
			);
			if (info.id) {
				if (seenEntryIds.has(info.id)) {
					errors.push(`${prefix}.entries[${i}].id: duplicate ID "${info.id}"`);
				}
				seenEntryIds.add(info.id);
				entryIds.push(info.id);
			}
		});
	}
	if (isStringArray(data.models) && Array.isArray(data.entries)) {
		const modelIds = data.models as string[];
		if (
			modelIds.length !== entryIds.length ||
			modelIds.some((id, idx) => id !== entryIds[idx])
		) {
			errors.push(`${prefix}.models: does not match entries ID order`);
		}
	}

	return { ok: errors.length === 0, errors };
}

export function validateAllProvidersOutput(
	data: unknown,
	prefix = "$",
): ValidationResult {
	const errors: string[] = [];
	if (!isRecord(data)) return { ok: false, errors: [`${prefix}: expected object`] };

	if (data.schemaVersion !== 1) errors.push(`${prefix}.schemaVersion: expected 1`);
	if (!isIsoDate(data.generatedAt)) {
		errors.push(`${prefix}.generatedAt: expected ISO date`);
	}
	if (data.oldestProviderAt !== undefined && !isIsoDate(data.oldestProviderAt)) {
		errors.push(`${prefix}.oldestProviderAt: expected ISO date`);
	}
	if (data.staleProviders !== undefined && !isStringArray(data.staleProviders)) {
		errors.push(`${prefix}.staleProviders: expected string[]`);
	}
	const providerNames = isRecord(data.providers)
		? new Set(Object.keys(data.providers))
		: new Set<string>();

	let providerCountActual = 0;
	if (!isRecord(data.providers)) {
		errors.push(`${prefix}.providers: expected object`);
	} else {
		const providerKeys = Object.keys(data.providers);
		providerCountActual = providerKeys.length;
		for (const [name, providerData] of Object.entries(data.providers)) {
			const res = validateProviderOutput(providerData, `${prefix}.providers.${name}`);
			errors.push(...res.errors);
			if (isRecord(providerData) && providerData.provider !== name) {
				errors.push(`${prefix}.providers.${name}.provider: key mismatch`);
			}
		}
	}

	let activeCountActual = 0;
	let probeVerifiedActual = 0;
	const uniqueIds = new Set<string>();
	const qualifiedSeen = new Set<string>();
	if (!Array.isArray(data.models)) {
		errors.push(`${prefix}.models: expected array`);
	} else {
		activeCountActual = data.models.length;
		data.models.forEach((model, i) => {
			const prov =
				isRecord(model) && isNonEmptyString(model.provider) ? model.provider : undefined;
			const info = validatePublishedModel(model, `${prefix}.models[${i}]`, errors, prov);
			if (!prov) {
				errors.push(`${prefix}.models[${i}].provider: expected non-empty string`);
			}
			if (info.id && prov) {
				uniqueIds.add(info.id);
				const q = `${prov}/${info.id}`;
				if (qualifiedSeen.has(q)) {
					errors.push(`${prefix}.models[${i}]: duplicate qualifiedId "${q}"`);
				}
				qualifiedSeen.add(q);
			}
			if (info.hasProbes) probeVerifiedActual += 1;
		});
	}

	let revokedCountActual = 0;
	if (!Array.isArray(data.revoked)) {
		errors.push(`${prefix}.revoked: expected array`);
	} else {
		revokedCountActual = data.revoked.length;
		data.revoked.forEach((r, i) => {
			const prov = isRecord(r) && isNonEmptyString(r.provider) ? r.provider : undefined;
			validateRevokedEntry(r, `${prefix}.revoked[${i}]`, errors, prov);
		});
	}

	if (!isRecord(data.summary)) {
		errors.push(`${prefix}.summary: expected object`);
	} else {
		if (providerCountActual === 0) {
			errors.push(`${prefix}.providers: must contain at least one provider`);
		}
		if (data.summary.providerCount !== providerCountActual) {
			errors.push(
				`${prefix}.summary.providerCount: expected ${providerCountActual}, got ${String(data.summary.providerCount)}`,
			);
		}
		if (data.summary.activeFreeCount !== activeCountActual) {
			errors.push(
				`${prefix}.summary.activeFreeCount: expected ${activeCountActual}, got ${String(data.summary.activeFreeCount)}`,
			);
		}
		if (
			data.summary.uniqueFreeCount !== undefined &&
			data.summary.uniqueFreeCount !== uniqueIds.size
		) {
			errors.push(
				`${prefix}.summary.uniqueFreeCount: expected ${uniqueIds.size}, got ${String(data.summary.uniqueFreeCount)}`,
			);
		}
		if (data.summary.revokedCount !== revokedCountActual) {
			errors.push(
				`${prefix}.summary.revokedCount: expected ${revokedCountActual}, got ${String(data.summary.revokedCount)}`,
			);
		}
		if (data.summary.probeVerifiedCount !== probeVerifiedActual) {
			errors.push(
				`${prefix}.summary.probeVerifiedCount: expected ${probeVerifiedActual}, got ${String(data.summary.probeVerifiedCount)}`,
			);
		}
	}

	if (isRecord(data.providers) && Array.isArray(data.models)) {
		const expectedQualified = new Set<string>();
		for (const [name, pData] of Object.entries(data.providers)) {
			if (isRecord(pData) && Array.isArray(pData.models)) {
				for (const m of pData.models) {
					if (isRecord(m) && isNonEmptyString(m.id)) {
						expectedQualified.add(`${name}/${m.id}`);
					}
				}
			}
		}
		if (
			expectedQualified.size !== qualifiedSeen.size ||
			[...expectedQualified].some((q) => !qualifiedSeen.has(q))
		) {
			errors.push(`${prefix}.models: does not match flattened providers[*].models set`);
		}

		const expectedModels = new Map<string, Record<string, unknown>>();
		for (const [name, pData] of Object.entries(data.providers)) {
			if (!isRecord(pData) || !Array.isArray(pData.models)) continue;
			const profiles = isRecord(pData.profiles) ? pData.profiles : {};
			for (const model of pData.models) {
				if (!isRecord(model) || !isNonEmptyString(model.id)) continue;
				const modelId = model.id;
				const profileNames = VALID_PROFILES.filter(
					(profile) =>
						isStringArray(profiles[profile]) &&
						(profiles[profile] as string[]).includes(modelId),
				).sort();
				expectedModels.set(`${name}/${modelId}`, {
					...model,
					provider: name,
					profiles: profileNames,
				});
			}
		}
		data.models.forEach((model, i) => {
			if (
				!isRecord(model) ||
				!isNonEmptyString(model.provider) ||
				!isNonEmptyString(model.id)
			) {
				return;
			}
			const expected = expectedModels.get(`${model.provider}/${model.id}`);
			if (!expected || !isDeepStrictEqual(model, expected)) {
				errors.push(`${prefix}.models[${i}]: does not match flattened provider model`);
			}
		});
	}

	if (isRecord(data.providers) && Array.isArray(data.revoked)) {
		const expectedRevoked = new Set<string>();
		for (const [name, pData] of Object.entries(data.providers)) {
			if (isRecord(pData) && Array.isArray(pData.revoked)) {
				for (const r of pData.revoked) {
					if (isRecord(r) && isNonEmptyString(r.id)) {
						expectedRevoked.add(`${name}/${r.id}`);
					}
				}
			}
		}
		const actualRevoked = new Set<string>();
		for (const r of data.revoked) {
			if (isRecord(r) && isNonEmptyString(r.provider) && isNonEmptyString(r.id)) {
				actualRevoked.add(`${r.provider}/${r.id}`);
			}
		}
		if (
			expectedRevoked.size !== actualRevoked.size ||
			[...expectedRevoked].some((q) => !actualRevoked.has(q))
		) {
			errors.push(`${prefix}.revoked: does not match flattened providers[*].revoked set`);
		}

		const expectedRevokedEntries = new Map<string, Record<string, unknown>>();
		for (const [name, pData] of Object.entries(data.providers)) {
			if (!isRecord(pData) || !Array.isArray(pData.revoked)) continue;
			for (const entry of pData.revoked) {
				if (!isRecord(entry) || !isNonEmptyString(entry.id)) continue;
				expectedRevokedEntries.set(`${name}/${entry.id}`, {
					...entry,
					provider: name,
				});
			}
		}
		data.revoked.forEach((entry, i) => {
			if (
				!isRecord(entry) ||
				!isNonEmptyString(entry.provider) ||
				!isNonEmptyString(entry.id)
			) {
				return;
			}
			const expected = expectedRevokedEntries.get(`${entry.provider}/${entry.id}`);
			if (!expected || !isDeepStrictEqual(entry, expected)) {
				errors.push(`${prefix}.revoked[${i}]: does not match flattened provider entry`);
			}
		});
	}

	if (!Array.isArray(data.events)) {
		errors.push(`${prefix}.events: expected array`);
	} else {
		data.events.forEach((ev, i) => {
			validateChangeEvent(ev, `${prefix}.events[${i}]`, errors);
			if (
				isRecord(ev) &&
				isNonEmptyString(ev.provider) &&
				isNonEmptyString(ev.modelId) &&
				isNonEmptyString(ev.qualifiedId)
			) {
				if (!providerNames.has(ev.provider)) {
					errors.push(`${prefix}.events[${i}].provider: unknown provider`);
				} else if (ev.qualifiedId !== `${ev.provider}/${ev.modelId}`) {
					errors.push(`${prefix}.events[${i}].qualifiedId: expected provider/modelId`);
				}
			}
		});
	}

	return { ok: errors.length === 0, errors };
}

export function assertValid(result: ValidationResult, label: string): void {
	if (!result.ok) {
		throw new Error(
			`Schema validation failed for ${label}: ${result.errors.slice(0, 8).join("; ")}`,
		);
	}
}
