export const MAX_ERROR_BODY_BYTES = 16 * 1024;
export const MAX_CATALOG_BYTES = 16 * 1024 * 1024;
export const MAX_PROBE_RESPONSE_BYTES = 256 * 1024;
export const MAX_RETRY_AFTER_MS = 30_000;

export function assertPositiveFiniteBytes(value: number, label: string): number {
	if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) {
		throw new Error(`Invalid ${label}: expected positive finite byte limit.`);
	}
	return Math.max(1, Math.floor(value));
}

export function isRedirectStatus(status: number): boolean {
	return status >= 300 && status < 400;
}

export async function readResponseTextLimited(
	response: Response,
	maxBytes: number,
): Promise<{ text: string; exceeded: boolean }> {
	const limit = assertPositiveFiniteBytes(maxBytes, "maxBytes");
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
			if (total > limit) {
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

export function parseRetryAfterMs(header: string | null): number | undefined {
	if (!header) return undefined;
	const trimmed = header.trim();
	if (!trimmed) return undefined;
	if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
		const seconds = Number(trimmed);
		if (!Number.isFinite(seconds) || seconds < 0) return undefined;
		return Math.min(MAX_RETRY_AFTER_MS, Math.round(seconds * 1000));
	}
	const dateMs = Date.parse(trimmed);
	if (Number.isFinite(dateMs)) {
		const delta = dateMs - Date.now();
		return delta <= 0 ? 0 : Math.min(MAX_RETRY_AFTER_MS, Math.round(delta));
	}
	return undefined;
}
