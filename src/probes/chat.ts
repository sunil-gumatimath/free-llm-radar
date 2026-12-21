import type { ProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

export async function probeChatText(
	client: ProbeClient,
	modelId: string,
): Promise<ProbeOutcome> {
	const result = await client.chat({
		model: modelId,
		messages: [
			{
				role: "user",
				content: "Reply with exactly the word OK and nothing else.",
			},
		],
		max_tokens: 64,
		temperature: 0,
		// Disable hidden reasoning so reasoning-by-default models cannot burn the
		// whole token budget before emitting text (matches json-math/reasoning probes).
		reasoning: { enabled: false },
	});

	if (!result.ok) {
		return {
			ok: false,
			status: result.status,
			...(result.abortStatus !== undefined ? { abortStatus: result.abortStatus } : {}),
			...(result.retryAfterMs !== undefined ? { retryAfterMs: result.retryAfterMs } : {}),
			...(result.rateLimitScope ? { rateLimitScope: result.rateLimitScope } : {}),
			...(result.abortedByGuard ? { abortedByGuard: true } : {}),
			latencyMs: result.latencyMs,
			error: result.error,
		};
	}

	if (!result.text) {
		return {
			ok: false,
			status: result.status,
			latencyMs: result.latencyMs,
			error: "Empty assistant text content (reasoning burn or tool-only response).",
			details: { finishReason: result.finishReason },
		};
	}

	return {
		ok: true,
		status: result.status,
		latencyMs: result.latencyMs,
		details: {
			exactOk: result.text.trim().toUpperCase() === "OK",
			finishReason: result.finishReason,
		},
	};
}
