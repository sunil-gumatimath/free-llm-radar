const VALID_KINDS = new Set(["chat", "moderation", "audio", "image", "router"]);
const VALID_PRIVACY = new Set(["standard", "router", "stealth", "logged-upstream"]);
const VALID_FREE_SOURCES = new Set(["isFree", "pricing"]);
const VALID_REVOKED_REASONS = new Set(["flipped_paid", "removed_from_catalog"]);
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

function validateProbeOutcome(value: unknown, path: string, errors: string[]): void {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return;
	}
	if (typeof value.ok !== "boolean") errors.push(`${path}.ok: expected boolean`);
	if (value.latencyMs !== undefined && typeof value.latencyMs !== "number") {
		errors.push(`${path}.latencyMs: expected number`);
	}
	if (value.score !== undefined && typeof value.score !== "number") {
		errors.push(`${path}.score: expected number`);
	}
}

function validatePublishedModel(value: unknown, path: string, errors: string[]): void {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return;
	}
	if (!isNonEmptyString(value.id)) errors.push(`${path}.id: expected non-empty string`);
	if (!isNonEmptyString(value.qualifiedId)) {
		errors.push(`${path}.qualifiedId: expected non-empty string`);
	}
	if (value.status !== "active") errors.push(`${path}.status: expected "active"`);
	if (typeof value.kind !== "string" || !VALID_KINDS.has(value.kind)) {
		errors.push(`${path}.kind: invalid value "${String(value.kind)}"`);
	}
	if (value.free !== true) errors.push(`${path}.free: expected true`);
	if (typeof value.freeSource !== "string" || !VALID_FREE_SOURCES.has(value.freeSource)) {
		errors.push(`${path}.freeSource: invalid value "${String(value.freeSource)}"`);
	}
	if (typeof value.privacyTier !== "string" || !VALID_PRIVACY.has(value.privacyTier)) {
		errors.push(`${path}.privacyTier: invalid value "${String(value.privacyTier)}"`);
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
	}
	if (value.probes !== null && value.probes !== undefined) {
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
		if (
			typeof value.health.consecutiveFailures !== "number" ||
			value.health.consecutiveFailures < 0
		) {
			errors.push(`${path}.health.consecutiveFailures: expected non-negative number`);
		}
	}
	if (!isStringArray(value.tags)) errors.push(`${path}.tags: expected string[]`);
}

function validateRevokedEntry(value: unknown, path: string, errors: string[]): void {
	if (!isRecord(value)) {
		errors.push(`${path}: expected object`);
		return;
	}
	if (!isNonEmptyString(value.id)) errors.push(`${path}.id: expected non-empty string`);
	if (!isNonEmptyString(value.qualifiedId)) {
		errors.push(`${path}.qualifiedId: expected non-empty string`);
	}
	if (typeof value.reason !== "string" || !VALID_REVOKED_REASONS.has(value.reason)) {
		errors.push(`${path}.reason: invalid value "${String(value.reason)}"`);
	}
	if (!isIsoDate(value.detectedAt)) errors.push(`${path}.detectedAt: expected ISO date`);
	if (typeof value.looksFreeBySuffix !== "boolean") {
		errors.push(`${path}.looksFreeBySuffix: expected boolean`);
	}
}

export function validateProviderOutput(data: unknown, prefix = "$"): ValidationResult {
	const errors: string[] = [];
	if (!isRecord(data)) return { ok: false, errors: [`${prefix}: expected object`] };

	if (data.schemaVersion !== 1) {
		errors.push(`${prefix}.schemaVersion: expected 1`);
	}
	if (!isNonEmptyString(data.provider)) {
		errors.push(`${prefix}.provider: expected non-empty string`);
	}
	if (!isIsoDate(data.generatedAt)) {
		errors.push(`${prefix}.generatedAt: expected ISO date`);
	}
	if (!isNonEmptyString(data.source)) {
		errors.push(`${prefix}.source: expected non-empty string`);
	}
	if (typeof data.catalogCount !== "number" || data.catalogCount < 0) {
		errors.push(`${prefix}.catalogCount: expected non-negative number`);
	}
	if (!Array.isArray(data.models)) {
		errors.push(`${prefix}.models: expected array`);
	} else {
		data.models.forEach((m, i) => {
			validatePublishedModel(m, `${prefix}.models[${i}]`, errors);
		});
	}
	if (!Array.isArray(data.revoked)) {
		errors.push(`${prefix}.revoked: expected array`);
	} else {
		data.revoked.forEach((r, i) => {
			validateRevokedEntry(r, `${prefix}.revoked[${i}]`, errors);
		});
	}
	if (!isRecord(data.profiles)) {
		errors.push(`${prefix}.profiles: expected object`);
	} else {
		for (const profile of VALID_PROFILES) {
			if (!isStringArray(data.profiles[profile])) {
				errors.push(`${prefix}.profiles.${profile}: expected string[]`);
			}
		}
	}

	return { ok: errors.length === 0, errors };
}

export function validateProfileOutput(data: unknown, prefix = "$"): ValidationResult {
	const errors: string[] = [];
	if (!isRecord(data)) return { ok: false, errors: [`${prefix}: expected object`] };

	if (data.schemaVersion !== 1) errors.push(`${prefix}.schemaVersion: expected 1`);
	if (!isNonEmptyString(data.provider)) {
		errors.push(`${prefix}.provider: expected non-empty string`);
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
	if (!isStringArray(data.models)) errors.push(`${prefix}.models: expected string[]`);
	if (!Array.isArray(data.entries)) {
		errors.push(`${prefix}.entries: expected array`);
	} else {
		data.entries.forEach((entry, i) => {
			validatePublishedModel(entry, `${prefix}.entries[${i}]`, errors);
		});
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
	if (!isRecord(data.summary)) {
		errors.push(`${prefix}.summary: expected object`);
	} else {
		for (const key of [
			"providerCount",
			"activeFreeCount",
			"revokedCount",
			"probeVerifiedCount",
		]) {
			if (typeof data.summary[key] !== "number" || data.summary[key] < 0) {
				errors.push(`${prefix}.summary.${key}: expected non-negative number`);
			}
		}
	}
	if (!isRecord(data.providers)) {
		errors.push(`${prefix}.providers: expected object`);
	} else {
		for (const [name, providerData] of Object.entries(data.providers)) {
			const res = validateProviderOutput(providerData, `${prefix}.providers.${name}`);
			errors.push(...res.errors);
		}
	}
	if (!Array.isArray(data.models)) {
		errors.push(`${prefix}.models: expected array`);
	} else {
		data.models.forEach((model, i) => {
			validatePublishedModel(model, `${prefix}.models[${i}]`, errors);
			if (!isRecord(model) || !isNonEmptyString(model.provider)) {
				errors.push(`${prefix}.models[${i}].provider: expected non-empty string`);
			}
		});
	}
	if (!Array.isArray(data.revoked)) {
		errors.push(`${prefix}.revoked: expected array`);
	} else {
		data.revoked.forEach((r, i) => {
			validateRevokedEntry(r, `${prefix}.revoked[${i}]`, errors);
		});
	}
	if (!Array.isArray(data.events)) errors.push(`${prefix}.events: expected array`);

	return { ok: errors.length === 0, errors };
}

export function assertValid(result: ValidationResult, label: string): void {
	if (!result.ok) {
		throw new Error(
			`Schema validation failed for ${label}: ${result.errors.slice(0, 8).join("; ")}`,
		);
	}
}
