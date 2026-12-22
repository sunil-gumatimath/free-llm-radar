import { join } from "node:path";
import { writeTextAtomic } from "../state";
import type { ChangeEvent, ProviderState } from "../types";

export function escapeXml(value: string): string {
	// Strip XML 1.0 illegal control characters before entity escaping.
	// biome-ignore lint/suspicious/noControlCharactersInRegex: XML 1.0 sanitization
	const cleaned = value.replace(/[\x00-\x08\x0B\x0C\x0E-\x1F\uFFFE\uFFFF]/g, "");
	return cleaned
		.replaceAll("&", "&amp;")
		.replaceAll("<", "&lt;")
		.replaceAll(">", "&gt;")
		.replaceAll('"', "&quot;")
		.replaceAll("'", "&apos;");
}

function eventTitle(event: ChangeEvent): string {
	switch (event.kind) {
		case "added":
			return `[ADDED] ${event.qualifiedId}`;
		case "reinstated":
			return `[REINSTATED] ${event.qualifiedId}`;
		case "flipped_paid":
			return `[FLIPPED PAID] ${event.qualifiedId}`;
		case "removed":
			return `[REMOVED] ${event.qualifiedId}`;
		case "capability_changed":
			return `[CAPABILITY] ${event.qualifiedId}`;
		case "privacy_changed":
			return `[PRIVACY] ${event.qualifiedId}`;
	}
}

export interface RenderRssOptions {
	siteUrl: string;
	title?: string;
	description?: string;
	maxItems?: number;
}

export function renderEventsRssFeed(
	events: readonly ChangeEvent[],
	lastBuildIso: string,
	options: RenderRssOptions,
): string {
	const siteUrl = options.siteUrl.replace(/\/+$/, "");
	const feedUrl = `${siteUrl}/feed.xml`;
	const title = options.title ?? "free-llm-radar — Free LLM Catalog Changelog";
	const description =
		options.description ??
		"Automated discovery changelog for free LLM models, revocations, capability drift, and privacy changes.";
	const maxItems = options.maxItems ?? 50;
	const lastBuildDate = new Date(lastBuildIso).toUTCString();

	const sortedEvents = [...events].sort((a, b) => {
		const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
		return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
	});

	const items = sortedEvents.slice(0, maxItems).map((event) => {
		const pubDate = new Date(event.detectedAt).toUTCString();
		const link = `${siteUrl}/v1/${encodeURIComponent(event.provider)}.json`;
		return [
			"\t\t<item>",
			`\t\t\t<title>${escapeXml(eventTitle(event))}</title>`,
			`\t\t\t<link>${escapeXml(link)}</link>`,
			`\t\t\t<guid isPermaLink="false">${escapeXml(event.id)}</guid>`,
			`\t\t\t<pubDate>${escapeXml(pubDate)}</pubDate>`,
			`\t\t\t<category>${escapeXml(event.kind)}</category>`,
			`\t\t\t<description>${escapeXml(event.summary)}</description>`,
			"\t\t</item>",
		].join("\n");
	});

	const lines = [
		'<?xml version="1.0" encoding="UTF-8"?>',
		'<rss version="2.0" xmlns:atom="http://www.w3.org/2005/Atom">',
		"\t<channel>",
		`\t\t<title>${escapeXml(title)}</title>`,
		`\t\t<link>${escapeXml(siteUrl)}</link>`,
		`\t\t<description>${escapeXml(description)}</description>`,
		`\t\t<lastBuildDate>${escapeXml(lastBuildDate)}</lastBuildDate>`,
		`\t\t<atom:link href="${escapeXml(feedUrl)}" rel="self" type="application/rss+xml" />`,
		...items,
		"\t</channel>",
		"</rss>",
		"",
	];
	return lines.join("\n");
}

export function renderRssFeed(state: ProviderState, options: RenderRssOptions): string {
	return renderEventsRssFeed(state.events, state.lastRunAt, options);
}

export async function emitRssFeed(
	publicDir: string,
	states: ProviderState | readonly ProviderState[],
	options: RenderRssOptions,
): Promise<string> {
	const list = Array.isArray(states) ? states : [states];
	const allEvents = list.flatMap((s) => s.events);
	let latestIso = list[0]?.lastRunAt ?? new Date().toISOString();
	for (const s of list) {
		if (s.lastRunAt > latestIso) latestIso = s.lastRunAt;
	}
	const filePath = join(publicDir, "feed.xml");
	await writeTextAtomic(filePath, renderEventsRssFeed(allEvents, latestIso, options));
	return filePath;
}
