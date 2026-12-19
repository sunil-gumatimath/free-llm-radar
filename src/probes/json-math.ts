import type { ProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

function parseJsonObject(raw: string): {
	obj: Record<string, unknown> | null;
	rawJson: boolean;
} {
	const trimmed = raw.trim();
	try {
		const parsed = JSON.parse(trimmed);
		if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
			return { obj: parsed as Record<string, unknown>, rawJson: true };
		}
	} catch {
		// Try stripping markdown code fences (mirrors finance-tracker ai-parse.ts).
	}

	const unfenced = trimmed
		.replace(/^```(?:json)?\s*/i, "")
		.replace(/\s*```$/, "")
		.trim();
	try {
		const parsed = JSON.parse(unfenced);
		if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
			return { obj: parsed as Record<string, unknown>, rawJson: false };
		}
	} catch {
		// Invalid JSON
	}
	return { obj: null, rawJson: false };
}

function asFiniteNumber(value: unknown): number | null {
	if (typeof value === "number" && Number.isFinite(value)) return value;
	if (typeof value === "string") {
		const cleaned = value
			.trim()
			.replace(/^[₹$€£¥%]\s*/, "")
			.replace(/%$/, "")
			.replace(/,(?=\d{3}\b)/g, "");
		if (!cleaned) return null;
		const parsed = Number(cleaned);
		return Number.isFinite(parsed) ? parsed : null;
	}
	return null;
}

function approxEqual(actual: number | null, expected: number, tolerance = 0.05): boolean {
	return actual !== null && Math.abs(actual - expected) <= tolerance;
}

export async function probeJsonExtraction(
	client: ProbeClient,
	modelId: string,
): Promise<ProbeOutcome> {
	const startedAt = Date.now();
	const cases = [
		{
			name: "transaction_parse",
			prompt:
				'Extract this expense as strict JSON only (no markdown): "Spent $45.50 at Trader Joe\'s on 2026-12-10 for groceries". Required keys: type ("expense"), amount (number), date (YYYY-MM-DD), description (string).',
			check: (obj: Record<string, unknown>) =>
				obj.type === "expense" &&
				approxEqual(asFiniteNumber(obj.amount), 45.5, 0.01) &&
				obj.date === "2026-12-10" &&
				typeof obj.description === "string" &&
				obj.description.trim().length > 0,
		},
		{
			name: "insight_json",
			prompt:
				'Return strict JSON only (no markdown) matching {"insights":[{"type":"anomaly","amount":number,"category":string}]} for: Dining spend was $180.25, far above usual $60 average.',
			check: (obj: Record<string, unknown>) => {
				if (!Array.isArray(obj.insights) || obj.insights.length === 0) return false;
				const first = obj.insights[0] as Record<string, unknown> | undefined;
				if (!first || typeof first !== "object") return false;
				return (
					first.type === "anomaly" &&
					approxEqual(asFiniteNumber(first.amount), 180.25, 0.01) &&
					typeof first.category === "string" &&
					first.category.toLowerCase().includes("dining")
				);
			},
		},
	];

	let passed = 0;
	let lastStatus = 200;
	let lastError: string | undefined;
	const results: Record<string, boolean> = {};

	for (const testCase of cases) {
		const res = await client.chat({
			model: modelId,
			messages: [{ role: "user", content: testCase.prompt }],
			response_format: { type: "json_object" },
			reasoning: { enabled: false },
			max_tokens: 256,
			temperature: 0,
		});
		lastStatus = res.status;
		if (!res.ok) {
			lastError = res.error;
			results[testCase.name] = false;
			if (
				res.abortedByGuard ||
				res.status === 429 ||
				res.status === 404 ||
				res.status === 401
			)
				break;
			continue;
		}
		const { obj } = parseJsonObject(res.text);
		const ok = Boolean(obj && testCase.check(obj));
		results[testCase.name] = ok;
		if (ok) passed += 1;
	}

	const score = passed / cases.length;
	return {
		ok: score === 1,
		score,
		status: lastStatus,
		latencyMs: Date.now() - startedAt,
		...(passed < cases.length && lastError ? { error: lastError } : {}),
		details: { passed, total: cases.length, results },
	};
}

export async function probeFinanceMath(
	client: ProbeClient,
	modelId: string,
): Promise<ProbeOutcome> {
	const startedAt = Date.now();
	const cases = [
		{
			name: "net_savings_rate",
			prompt:
				'Income is 5000. Expenses are 1250, 730.50, and 419.50. Return strict JSON only: {"totalExpenses": number, "netSavings": number, "savingsRatePct": number}.',
			check: (obj: Record<string, unknown>) =>
				approxEqual(asFiniteNumber(obj.totalExpenses), 2400) &&
				approxEqual(asFiniteNumber(obj.netSavings), 2600) &&
				approxEqual(asFiniteNumber(obj.savingsRatePct), 52, 0.2),
		},
		{
			name: "budget_remaining",
			prompt:
				'Monthly budget is 600. Recorded spends are 142.35, 89.65, and 210.00. Return strict JSON only: {"remaining": number}.',
			check: (obj: Record<string, unknown>) =>
				approxEqual(asFiniteNumber(obj.remaining), 158, 0.05),
		},
		{
			name: "anomaly_ratio",
			prompt:
				'Baseline expenses are 40, 50, and 60 (compute the mean). A new expense is 115. Anomaly threshold is ratio > 1.8. Return strict JSON only: {"ratio": number, "isAnomaly": boolean}.',
			check: (obj: Record<string, unknown>) =>
				approxEqual(asFiniteNumber(obj.ratio), 2.3, 0.05) && obj.isAnomaly === true,
		},
	];

	let passed = 0;
	let lastStatus = 200;
	let lastError: string | undefined;
	const results: Record<string, boolean> = {};

	for (const testCase of cases) {
		const res = await client.chat({
			model: modelId,
			messages: [{ role: "user", content: testCase.prompt }],
			response_format: { type: "json_object" },
			reasoning: { enabled: false },
			max_tokens: 256,
			temperature: 0,
		});
		lastStatus = res.status;
		if (!res.ok) {
			lastError = res.error;
			results[testCase.name] = false;
			if (
				res.abortedByGuard ||
				res.status === 429 ||
				res.status === 404 ||
				res.status === 401
			)
				break;
			continue;
		}
		const { obj } = parseJsonObject(res.text);
		const ok = Boolean(obj && testCase.check(obj));
		results[testCase.name] = ok;
		if (ok) passed += 1;
	}

	const score = passed / cases.length;
	return {
		ok: score === 1,
		score,
		status: lastStatus,
		latencyMs: Date.now() - startedAt,
		...(passed < cases.length && lastError ? { error: lastError } : {}),
		details: { passed, total: cases.length, results },
	};
}
