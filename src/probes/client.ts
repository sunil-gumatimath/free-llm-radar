import { sanitizeErrorMessage } from "../config";

export interface ChatToolCall {
	id: string;
	type: "function";
	function: {
		name: string;
		arguments: string;
	};
}

export interface ChatCompletionMessage {
	role: string;
	content?:
		| string
		| Array<
				{ type: "text"; text: string } | { type: "image_url"; image_url: { url: string } }
		  >
		| null;
	tool_calls?: ChatToolCall[];
	tool_call_id?: string;
}

export interface ChatCompletionRequest {
	model: string;
	messages: ChatCompletionMessage[];
	max_tokens: number;
	temperature?: number;
	tools?: Array<{
		type: "function";
		function: {
			name: string;
			description: string;
			parameters: Record<string, unknown>;
		};
	}>;
	tool_choice?:
		| "auto"
		| "none"
		| "required"
		| { type: "function"; function: { name: string } };
	response_format?: { type: "json_object" };
	reasoning?: { enabled: boolean };
	reasoning_effort?: string;
}

export interface ChatCompletionResult {
	ok: boolean;
	status: number;
	latencyMs: number;
	text: string;
	toolCalls: ChatToolCall[];
	finishReason?: string;
	error?: string;
	abortedByGuard?: boolean;
}

export interface ProbeClient {
	baseUrl: string;
	apiKey: string;
	timeoutMs: number;
	fetchFn?: typeof fetch;
	chat(request: ChatCompletionRequest): Promise<ChatCompletionResult>;
	withAttemptGuard?(guard: () => string | undefined): ProbeClient;
}

export function chatCompletionsUrl(baseUrl: string): string {
	const trimmed = baseUrl.replace(/\/+$/, "");
	return trimmed.endsWith("/v1")
		? `${trimmed}/chat/completions`
		: `${trimmed}/v1/chat/completions`;
}

function extractTextContent(raw: unknown): string {
	if (typeof raw === "string") return raw.trim();
	if (Array.isArray(raw)) {
		const parts: string[] = [];
		for (const part of raw) {
			if (
				part &&
				typeof part === "object" &&
				"type" in part &&
				(part as { type?: unknown }).type === "text" &&
				typeof (part as { text?: unknown }).text === "string"
			) {
				parts.push((part as { text: string }).text);
			}
		}
		return parts.join("").trim();
	}
	return "";
}

function extractToolCalls(raw: unknown): ChatToolCall[] {
	if (!Array.isArray(raw)) return [];
	const calls: ChatToolCall[] = [];
	for (const item of raw) {
		if (!item || typeof item !== "object") continue;
		const obj = item as {
			id?: unknown;
			type?: unknown;
			function?: { name?: unknown; arguments?: unknown };
		};
		if (
			typeof obj.function?.name === "string" &&
			obj.function.name.length > 0 &&
			typeof obj.function.arguments === "string"
		) {
			calls.push({
				id: typeof obj.id === "string" && obj.id ? obj.id : `call_${calls.length + 1}`,
				type: "function",
				function: {
					name: obj.function.name,
					arguments: obj.function.arguments,
				},
			});
		}
	}
	return calls;
}

export function createProbeClient(options: {
	baseUrl: string;
	apiKey: string;
	timeoutMs?: number;
	preferXApiKey?: boolean;
	fetchFn?: typeof fetch;
}): ProbeClient {
	const baseUrl = options.baseUrl.replace(/\/+$/, "");
	const url = chatCompletionsUrl(baseUrl);
	const apiKey = options.apiKey.trim();
	const timeoutMs = options.timeoutMs ?? 20_000;
	const preferXApiKey = options.preferXApiKey ?? true;
	const fetchFn = options.fetchFn ?? fetch;
	const secrets = apiKey ? [apiKey] : [];
	// Cache the winning auth scheme across calls so Bearer-only Kilo keys don't
	// pay a wasted 401 round-trip on every single probe request.
	const authState = { useBearer: !preferXApiKey };

	const makeInstance = (guard?: () => string | undefined): ProbeClient => {
		const send = (request: ChatCompletionRequest, useBearer: boolean) =>
			fetchFn(url, {
				method: "POST",
				headers: {
					"Content-Type": "application/json",
					...(useBearer
						? { Authorization: `Bearer ${apiKey}` }
						: { "x-api-key": apiKey }),
				},
				body: JSON.stringify(request),
				signal: AbortSignal.timeout(timeoutMs),
			});

		return {
			baseUrl,
			apiKey,
			timeoutMs,
			fetchFn,
			withAttemptGuard(nextGuard: () => string | undefined): ProbeClient {
				return makeInstance(nextGuard);
			},
			async chat(request: ChatCompletionRequest): Promise<ChatCompletionResult> {
				const startedAt = Date.now();
				let response: Response;
				try {
					const firstBlock = guard?.();
					if (firstBlock) {
						return {
							ok: false,
							status: 0,
							latencyMs: 0,
							text: "",
							toolCalls: [],
							error: firstBlock,
							abortedByGuard: true,
						};
					}
					const usedBearer = authState.useBearer;
					response = await send(request, usedBearer);
					if (response.status === 401 && apiKey && !usedBearer) {
						await response.body?.cancel().catch(() => {});
						const retryBlock = guard?.();
						if (retryBlock) {
							return {
								ok: false,
								status: 0,
								latencyMs: Date.now() - startedAt,
								text: "",
								toolCalls: [],
								error: retryBlock,
								abortedByGuard: true,
							};
						}
						response = await send(request, true);
						if (response.status !== 401) {
							authState.useBearer = true;
						}
					}
				} catch (error) {
					return {
						ok: false,
						status: 0,
						latencyMs: Date.now() - startedAt,
						text: "",
						toolCalls: [],
						error: sanitizeErrorMessage(error, secrets, 180),
					};
				}

				const latencyMs = Date.now() - startedAt;
				if (!response.ok) {
					const body = await response.text().catch(() => "");
					return {
						ok: false,
						status: response.status,
						latencyMs,
						text: "",
						toolCalls: [],
						error: body
							? sanitizeErrorMessage(body, secrets, 160)
							: `HTTP ${response.status}`,
					};
				}

				let json: unknown;
				try {
					json = await response.json();
				} catch (error) {
					return {
						ok: false,
						status: response.status,
						latencyMs,
						text: "",
						toolCalls: [],
						error: `Invalid JSON response: ${sanitizeErrorMessage(error, secrets, 120)}`,
					};
				}

				const choice = (
					json as {
						choices?: Array<{
							message?: { content?: unknown; tool_calls?: unknown };
							finish_reason?: unknown;
						}>;
					}
				)?.choices?.[0];

				return {
					ok: true,
					status: response.status,
					latencyMs,
					text: extractTextContent(choice?.message?.content),
					toolCalls: extractToolCalls(choice?.message?.tool_calls),
					finishReason:
						typeof choice?.finish_reason === "string" ? choice.finish_reason : undefined,
				};
			},
		};
	};

	return makeInstance();
}
