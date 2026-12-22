import { join } from "node:path";
import { assertSafeProviderName, writeJsonAtomic, writeTextAtomic } from "../state";
import type { AllProvidersOutput, BadgeEndpoint } from "../types";
import { escapeXml } from "./rss";

function approxTextWidth(text: string): number {
	return Math.max(40, Math.round(text.length * 6.8 + 14));
}

export function renderBadgeSvg(
	label: string,
	message: string,
	color = "#10b981",
): string {
	const leftWidth = approxTextWidth(label);
	const rightWidth = approxTextWidth(message);
	const totalWidth = leftWidth + rightWidth;
	const leftX = (leftWidth / 2).toFixed(1);
	const rightX = (leftWidth + rightWidth / 2).toFixed(1);
	const fullTitle = `${label}: ${message}`;

	return [
		`<svg xmlns="http://www.w3.org/2000/svg" width="${totalWidth}" height="20" role="img" aria-label="${escapeXml(fullTitle)}">`,
		`\t<title>${escapeXml(fullTitle)}</title>`,
		`\t<clipPath id="r"><rect width="${totalWidth}" height="20" rx="4" fill="#fff"/></clipPath>`,
		'\t<g clip-path="url(#r)">',
		`\t\t<rect width="${leftWidth}" height="20" fill="#1f2937"/>`,
		`\t\t<rect x="${leftWidth}" width="${rightWidth}" height="20" fill="${escapeXml(color)}"/>`,
		"\t</g>",
		'\t<g fill="#fff" text-anchor="middle" font-family="Verdana,Geneva,DejaVu Sans,sans-serif" font-size="11">',
		`\t\t<text x="${leftX}" y="14">${escapeXml(label)}</text>`,
		`\t\t<text x="${rightX}" y="14" font-weight="600">${escapeXml(message)}</text>`,
		"\t</g>",
		"</svg>",
		"",
	].join("\n");
}

export function buildBadgeEndpoint(label: string, freeCount: number): BadgeEndpoint {
	return {
		schemaVersion: 1,
		label,
		message: `${freeCount} free`,
		color: freeCount > 0 ? "brightgreen" : "red",
	};
}

export async function emitBadges(
	publicDir: string,
	allOutput: AllProvidersOutput,
): Promise<string[]> {
	const paths: string[] = [];
	// Use deduplicated unique model count across providers to avoid double-counting.
	const uniqueFree =
		allOutput.summary.uniqueFreeCount ?? new Set(allOutput.models.map((m) => m.id)).size;
	const color = uniqueFree > 0 ? "#10b981" : "#ef4444";

	const mainSvgPath = join(publicDir, "badge.svg");
	await writeTextAtomic(
		mainSvgPath,
		renderBadgeSvg("free-llm-radar", `${uniqueFree} free`, color),
	);
	paths.push(mainSvgPath);

	const endpointPath = join(publicDir, "badge.json");
	await writeJsonAtomic(endpointPath, buildBadgeEndpoint("free-llm-radar", uniqueFree));
	paths.push(endpointPath);

	for (const [provider, data] of Object.entries(allOutput.providers)) {
		assertSafeProviderName(provider);
		const count = data.models.length;
		const pPath = join(publicDir, `badge-${provider}.svg`);
		await writeTextAtomic(
			pPath,
			renderBadgeSvg(
				`${provider} free`,
				`${count} models`,
				count > 0 ? "#10b981" : "#ef4444",
			),
		);
		paths.push(pPath);
	}

	return paths;
}
