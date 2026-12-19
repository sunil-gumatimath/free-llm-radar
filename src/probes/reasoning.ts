import type { ReasoningProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

const EFFORT_CANDIDATES = ["no_think", "low", "high"] as const;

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
	const outcome: ReasoningProbeOutcome = {
		ok,
		status: disabled.status,
		latencyMs: disabled.latencyMs,
		...(ok
			? {}
			: {
					error: disabled.ok
						? "Empty text content with reasoning: { enabled: false }."
						: disabled.error,
				}),
	};

	if (options.checkEfforts && disabled.status !== 404 && disabled.status !== 429) {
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
			if (res.abortedByGuard || res.status === 429 || res.status === 404) {
				break;
			}
		}
		outcome.supportedEfforts = supportedEfforts;
	}

	return outcome;
}
