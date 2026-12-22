import { sanitizeErrorMessage } from "../config";
import type { ProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

const ACCOUNT_ABORT_STATUSES = new Set([401, 402, 429]);

const WEATHER_TOOL = {
	type: "function" as const,
	function: {
		name: "get_weather",
		description: "Get the current weather for a city.",
		parameters: {
			type: "object",
			properties: {
				city: { type: "string", description: "City name" },
			},
			required: ["city"],
		},
	},
};

export async function probeToolCall(
	client: ProbeClient,
	modelId: string,
	options: { skipRoundTrip?: boolean } = {},
): Promise<ProbeOutcome> {
	const secrets = client.apiKey ? [client.apiKey] : [];
	const first = await client.chat({
		model: modelId,
		messages: [
			{
				role: "user",
				content: "Call the get_weather tool for Tokyo.",
			},
		],
		tools: [WEATHER_TOOL],
		tool_choice: "auto",
		max_tokens: 128,
		temperature: 0,
		reasoning: { enabled: false },
	});

	if (!first.ok) {
		return {
			ok: false,
			status: first.status,
			abortStatus:
				first.abortStatus ??
				(first.status === 401 || first.status === 402 ? first.status : undefined),
			...(first.retryAfterMs !== undefined ? { retryAfterMs: first.retryAfterMs } : {}),
			...(first.rateLimitScope ? { rateLimitScope: first.rateLimitScope } : {}),
			abortedByGuard: first.abortedByGuard,
			latencyMs: first.latencyMs,
			error: first.error,
		};
	}

	const call = first.toolCalls.find((c) => c.function.name === "get_weather");
	if (!call) {
		return {
			ok: false,
			status: first.status,
			latencyMs: first.latencyMs,
			error: "Model did not emit a get_weather tool call.",
		};
	}

	let parsedCity = "";
	try {
		const args = JSON.parse(call.function.arguments) as { city?: unknown };
		parsedCity = typeof args.city === "string" ? args.city : "";
	} catch {
		return {
			ok: false,
			status: first.status,
			latencyMs: first.latencyMs,
			error: "Tool call arguments were not valid JSON.",
		};
	}

	if (!parsedCity.toLowerCase().includes("tokyo")) {
		return {
			ok: false,
			status: first.status,
			latencyMs: first.latencyMs,
			error: `Unexpected city argument "${sanitizeErrorMessage(parsedCity, secrets, 40)}".`,
		};
	}

	if (options.skipRoundTrip) {
		return {
			ok: true,
			status: first.status,
			latencyMs: first.latencyMs,
			details: { roundTripSkipped: true },
		};
	}

	const second = await client.chat({
		model: modelId,
		messages: [
			{ role: "user", content: "Call the get_weather tool for Tokyo." },
			{ role: "assistant", content: null, tool_calls: [call] },
			{
				role: "tool",
				tool_call_id: call.id,
				content: JSON.stringify({ tempC: 18, condition: "clear" }),
			},
		],
		tools: [WEATHER_TOOL],
		max_tokens: 128,
		temperature: 0,
		reasoning: { enabled: false },
	});

	if (
		second.abortedByGuard ||
		second.abortStatus !== undefined ||
		ACCOUNT_ABORT_STATUSES.has(second.status)
	) {
		return {
			ok: false,
			status: second.status,
			abortStatus:
				second.abortStatus ??
				(second.status === 401 || second.status === 402 ? second.status : undefined),
			...(second.retryAfterMs !== undefined ? { retryAfterMs: second.retryAfterMs } : {}),
			...(second.rateLimitScope ? { rateLimitScope: second.rateLimitScope } : {}),
			abortedByGuard: second.abortedByGuard,
			latencyMs: first.latencyMs,
			error: second.error ?? `Tool round-trip aborted (HTTP ${second.status}).`,
		};
	}

	const roundTripOk = second.ok && second.text.length > 0;
	if (!roundTripOk) {
		return {
			ok: false,
			status: second.status,
			...(second.abortStatus !== undefined ? { abortStatus: second.abortStatus } : {}),
			...(second.retryAfterMs !== undefined ? { retryAfterMs: second.retryAfterMs } : {}),
			...(second.rateLimitScope ? { rateLimitScope: second.rateLimitScope } : {}),
			...(second.abortedByGuard ? { abortedByGuard: true } : {}),
			latencyMs: first.latencyMs,
			error: second.error
				? sanitizeErrorMessage(second.error, secrets, 160)
				: second.ok
					? "Tool round-trip returned empty assistant text."
					: `Tool round-trip failed with HTTP ${second.status}.`,
			details: {
				roundTripOk: false,
				roundTripStatus: second.status,
				roundTripLatencyMs: second.latencyMs,
			},
		};
	}

	return {
		ok: true,
		status: first.status,
		latencyMs: first.latencyMs,
		details: {
			roundTripOk: true,
			roundTripStatus: second.status,
			roundTripLatencyMs: second.latencyMs,
		},
	};
}
