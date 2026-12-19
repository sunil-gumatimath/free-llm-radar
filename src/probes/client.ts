import { sanitizeErrorMessage } from "../config";

const MAX_RESPONSE_BYTES = 256 * 1024;
const MAX_ERROR_BODY_BYTES = 16 * 1024;
const MAX_TEXT_CHARS = 16 * 1024;
const MAX_TOOL_CALLS = 16;
const MAX_TOOL_ARGS_CHARS = 16 * 1024;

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

export async function readResponseTextLimited(
	response: Response,
	maxBytes: number,
): Promise<{ text: string; exceeded: boolean }> {
	if (!response.body) {
		return { text: "", exceeded: false };
	}
	const reader = response.body.getReader();
	const decoder = new TextDecoder();
	let total = 0;
	let text = "";
	try {
		while (true) {
			const { done, value } = await reader.read();
			if (done) break;
			if (!value) continue;
			total += value.byteLength;
			if (total > maxBytes) {
				await reader.cancel().catch(() => {});
				return { text: "", exceeded: true };
			}
			text += decoder.decode(value, { stream: true });
		}
		text += decoder.decode();
		return { text, exceeded: false };
	} finally {
		reader.releaseLock();
	}
}

function extractTextContent(raw: unknown): string {
	let text = "";
	if (typeof raw === "string") {
		text = raw.trim();
	} else if (Array.isArray(raw)) {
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
		text = parts.join("").trim();
	}
	return text.length > MAX_TEXT_CHARS ? text.slice(0, MAX_TEXT_CHARS) : text;
}

function extractToolCalls(raw: unknown): ChatToolCall[] {
	if (!Array.isArray(raw)) return [];
	const calls: ChatToolCall[] = [];
	for (const item of raw) {
		if (calls.length >= MAX_TOOL_CALLS) break;
		if (!item || typeof item !== "object") continue;
		const obj = item as {
			id?: unknown;
			type?: unknown;
			function?: { name?: unknown; arguments?: unknown };
		};
		if (
			typeof obj.function?.name === "string" &&
			obj.function.name.length > 0 &&
			typeof obj.function.arguments === "string" &&
			obj.function.arguments.length <= MAX_TOOL_ARGS_CHARS
		) {
			calls.push({
				id:
					typeof obj.id === "string" && obj.id
						? obj.id.slice(0, 128)
						: `call_${calls.length + 1}`,
				type: "function",
				function: {
					name: obj.function.name.slice(0, 128),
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
	maxResponseBytes?: number;
	preferXApiKey?: boolean;
	fetchFn?: typeof fetch;
}): ProbeClient {
	const baseUrl = options.baseUrl.replace(/\/+$/, "");
	const url = chatCompletionsUrl(baseUrl);
	const apiKey = options.apiKey.trim();
	const timeoutMs = options.timeoutMs ?? 20_000;
	const maxResponseBytes = options.maxResponseBytes ?? MAX_RESPONSE_BYTES;
	const preferXApiKey = options.preferXApiKey ?? true;
	const fetchFn = options.fetchFn ?? fetch;
	const secrets = apiKey ? [apiKey] : [];
	// Cache the winning auth scheme ONLY after an HTTP 2xx response so a
	// transient 429/500 on the Bearer retry cannot poison subsequent calls.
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
						if (response.ok) {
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
					const read = await readResponseTextLimited(
						response,
						MAX_ERROR_BODY_BYTES,
					).catch(() => ({ text: "", exceeded: false }));
					const body = read.exceeded ? "[error body exceeded cap]" : read.text;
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

				let rawBody: string;
				try {
					const read = await readResponseTextLimited(response, maxResponseBytes);
					if (read.exceeded) {
						return {
							ok: false,
							status: response.status,
							latencyMs,
							text: "",
							toolCalls: [],
							error: `Response exceeded ${maxResponseBytes} byte limit`,
						};
					}
					rawBody = read.text;
				} catch (error) {
					return {
						ok: false,
						status: response.status,
						latencyMs,
						text: "",
						toolCalls: [],
						error: `Failed to read response: ${sanitizeErrorMessage(error, secrets, 120)}`,
					};
				}

				let json: unknown;
				try {
					json = JSON.parse(rawBody);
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
