import type { ReasoningProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

const EFFORT_CANDIDATES = ["no_think", "low", "high"] as const;
const STOP_STATUSES = new Set([401, 402, 404, 429]);
const ACCOUNT_ABORT_STATUSES = new Set([401, 402, 429]);

export async function probeReasoning(
	client: ProbeClient,
	modelId: string,
	options: { checkEfforts?: boolean } = {},
): Promise<ReasoningProbeOutcome> {
	const disabled = await client.chat({
		model: modelId,
		messages: [
			{
				role: "user",
				content: "Reply with exactly OK.",
			},
		],
		reasoning: { enabled: false },
		max_tokens: 128,
		temperature: 0,
	});

	const ok = disabled.ok && disabled.text.length > 0;
	let abortStatus: number | undefined =
		disabled.abortStatus ??
		(disabled.status === 401 || disabled.status === 402 ? disabled.status : undefined);
	let abortedByGuard: boolean | undefined = disabled.abortedByGuard;
	let retryAfterMs: number | undefined = disabled.retryAfterMs;
	let rateLimitScope: "account" | "model" | undefined = disabled.rateLimitScope;
	const outcome: ReasoningProbeOutcome = {
		ok,
		status: disabled.status,
		abortStatus,
		...(retryAfterMs !== undefined ? { retryAfterMs } : {}),
		...(rateLimitScope ? { rateLimitScope } : {}),
		abortedByGuard,
		latencyMs: disabled.latencyMs,
		...(ok
			? {}
			: {
					error: disabled.ok
						? "Empty text content with reasoning: { enabled: false }."
						: disabled.error,
				}),
	};

	if (
		options.checkEfforts &&
		!disabled.abortedByGuard &&
		disabled.abortStatus === undefined &&
		!STOP_STATUSES.has(disabled.status)
	) {
		const supportedEfforts: string[] = [];
		for (const effort of EFFORT_CANDIDATES) {
			const res = await client.chat({
				model: modelId,
				messages: [{ role: "user", content: "Reply with OK." }],
				reasoning_effort: effort,
				max_tokens: 64,
				temperature: 0,
			});
			if (res.ok && res.text.length > 0) {
				supportedEfforts.push(effort);
			}
			if (res.retryAfterMs !== undefined) retryAfterMs = res.retryAfterMs;
			if (res.rateLimitScope) rateLimitScope = res.rateLimitScope;
			if (res.abortedByGuard) {
				abortedByGuard = true;
				if (res.abortStatus !== undefined) abortStatus = res.abortStatus;
				break;
			}
			if (res.abortStatus !== undefined || ACCOUNT_ABORT_STATUSES.has(res.status)) {
				abortStatus =
					res.abortStatus ??
					(res.status === 401 || res.status === 402 ? res.status : undefined);
				break;
			}
			if (res.status === 404) {
				break;
			}
		}
		outcome.supportedEfforts = supportedEfforts;
		outcome.abortStatus = abortStatus;
		outcome.abortedByGuard = abortedByGuard;
		if (retryAfterMs !== undefined) outcome.retryAfterMs = retryAfterMs;
		if (rateLimitScope) outcome.rateLimitScope = rateLimitScope;
	}

	return outcome;
}
