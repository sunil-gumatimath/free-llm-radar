import { deflateSync } from "node:zlib";
import { sanitizeErrorMessage } from "../config";
import type { ProbeOutcome } from "../types";
import type { ProbeClient } from "./client";

function crc32(data: Uint8Array): number {
	let crc = 0xffffffff;
	for (const byte of data) {
		crc ^= byte;
		for (let i = 0; i < 8; i++) {
			crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
		}
	}
	return (crc ^ 0xffffffff) >>> 0;
}

function pngChunk(type: string, data: Uint8Array): Buffer {
	const typeBytes = Buffer.from(type, "ascii");
	const len = Buffer.alloc(4);
	len.writeUInt32BE(data.length, 0);
	const crcInput = Buffer.concat([typeBytes, data]);
	const crcBuf = Buffer.alloc(4);
	crcBuf.writeUInt32BE(crc32(crcInput), 0);
	return Buffer.concat([len, crcInput, crcBuf]);
}

function createSolidPngDataUrl(size: number, r: number, g: number, b: number): string {
	const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
	const ihdr = Buffer.alloc(13);
	ihdr.writeUInt32BE(size, 0);
	ihdr.writeUInt32BE(size, 4);
	ihdr[8] = 8; // bit depth
	ihdr[9] = 2; // RGB
	ihdr[10] = 0;
	ihdr[11] = 0;
	ihdr[12] = 0;

	const rowStride = 1 + size * 3;
	const raw = Buffer.alloc(size * rowStride);
	for (let y = 0; y < size; y++) {
		const rowOffset = y * rowStride;
		raw[rowOffset] = 0; // filter: None
		for (let x = 0; x < size; x++) {
			const px = rowOffset + 1 + x * 3;
			raw[px] = r;
			raw[px + 1] = g;
			raw[px + 2] = b;
		}
	}

	const png = Buffer.concat([
		signature,
		pngChunk("IHDR", ihdr),
		pngChunk("IDAT", deflateSync(raw)),
		pngChunk("IEND", Buffer.alloc(0)),
	]);
	return `data:image/png;base64,${png.toString("base64")}`;
}

export const RED_16X16_PNG_DATA_URL = createSolidPngDataUrl(16, 255, 0, 0);

export async function probeVision(
	client: ProbeClient,
	modelId: string,
): Promise<ProbeOutcome> {
	const result = await client.chat({
		model: modelId,
		messages: [
			{
				role: "user",
				content: [
					{
						type: "text",
						text: "What is the dominant color in this image? Reply with one word.",
					},
					{
						type: "image_url",
						image_url: { url: RED_16X16_PNG_DATA_URL },
					},
				],
			},
		],
		max_tokens: 64,
		reasoning: { enabled: false },
		temperature: 0,
	});

	const secrets = client.apiKey ? [client.apiKey] : [];
	if (!result.ok) {
		return {
			ok: false,
			status: result.status,
			abortStatus:
				result.abortStatus ??
				(result.status === 401 || result.status === 402 ? result.status : undefined),
			...(result.retryAfterMs !== undefined ? { retryAfterMs: result.retryAfterMs } : {}),
			...(result.rateLimitScope ? { rateLimitScope: result.rateLimitScope } : {}),
			abortedByGuard: result.abortedByGuard,
			latencyMs: result.latencyMs,
			error: result.error,
		};
	}

	const ok = result.text.toLowerCase().includes("red");
	return {
		ok,
		status: result.status,
		latencyMs: result.latencyMs,
		...(ok
			? {}
			: {
					error: `Expected "red", got "${sanitizeErrorMessage(result.text, secrets, 40)}".`,
				}),
	};
}
