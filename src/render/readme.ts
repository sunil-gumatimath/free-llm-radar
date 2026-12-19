import { emptyProfiles } from "../profiles";
import { writeTextAtomic } from "../state";
import type { ProbeOutcome, ProviderState } from "../types";

export const README_START_MARKER = "<!-- RADAR:TABLE:START -->";
export const README_END_MARKER = "<!-- RADAR:TABLE:END -->";

function formatTokens(value: number | undefined): string {
	if (value === undefined) return "—";
	if (value >= 1_000_000) {
		const m = value / 1_000_000;
		return `${Number.isInteger(m) ? m : m.toFixed(1)}M`;
	}
	if (value >= 1_000) {
		return `${Math.round(value / 1_000)}K`;
	}
	return String(value);
}

function formatProbe(outcome: ProbeOutcome | undefined): string {
	if (!outcome || outcome.skipped) return "—";
	return outcome.ok ? "ok" : "fail";
}

function formatRate(rate: number | null | undefined): string {
	if (rate === null || rate === undefined) return "—";
	return `${Math.round(rate * 100)}%`;
}

function formatLatency(ms: number | null | undefined): string {
	if (ms === null || ms === undefined) return "—";
	return `${ms}ms`;
}

function escapeCell(value: string): string {
	return value
		.replaceAll("|", "\\|")
		.replace(/[\r\n]+/g, " ")
		.trim();
}

/** CommonMark-safe inline code span that cannot be broken by backticks in IDs. */
function inlineCode(value: string): string {
	const clean = value.replace(/[\r\n]+/g, " ");
	let maxRun = 0;
	for (const match of clean.matchAll(/`+/g)) {
		if (match[0].length > maxRun) maxRun = match[0].length;
	}
	const fence = "`".repeat(maxRun + 1);
	const needsPad = clean.startsWith("`") || clean.endsWith("`");
	return needsPad ? `${fence} ${clean} ${fence}` : `${fence}${clean}${fence}`;
}

function displayProviderName(provider: string): string {
	if (provider === "kilo") return "Kilo";
	if (provider === "openrouter") return "OpenRouter";
	return provider;
}

export function renderReadmeSection(state: ProviderState): string {
	const active = Object.values(state.activeModels).sort((a, b) =>
		a.id.localeCompare(b.id),
	);
	const revoked = Object.values(state.revoked).sort((a, b) => {
		const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
		return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
	});
	const profiles = state.profiles ?? emptyProfiles();
	const label = displayProviderName(state.provider);

	const lines: string[] = [
		`### Active Free Models (${label})`,
		"",
		`Last discovered: **${state.lastRunAt}** | Catalog total: **${state.lastCatalogCount}** | Free active: **${active.length}** | Revoked tombstones: **${revoked.length}**`,
		"",
		"| Model ID | Kind | Privacy | Context | Max Out | Chat | Tools | No-Reason | JSON | Math | 7d OK | p50 | Notes |",
		"| --- | --- | --- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | ---: | ---: | --- |",
	];

	for (const model of active) {
		const notes: string[] = [];
		if (model.toolOnly) notes.push("tool-only");
		if (model.advertised.mayTrainOnYourPrompts) notes.push("may train on prompts");
		if (model.notes) notes.push(model.notes);
		lines.push(
			`| ${inlineCode(escapeCell(model.id))} | ${model.kind} | ${model.privacyTier} | ${formatTokens(model.contextLength)} | ${formatTokens(model.maxOutput)} | ${formatProbe(model.probes?.chatText)} | ${formatProbe(model.probes?.toolCall)} | ${formatProbe(model.probes?.reasoningDisableable)} | ${formatProbe(model.probes?.jsonExtraction)} | ${formatProbe(model.probes?.financeMath)} | ${formatRate(model.health?.successRate7d)} | ${formatLatency(model.health?.latencyP50Ms)} | ${escapeCell(notes.join("; ") || "—")} |`,
		);
	}

	const hasProfiles =
		profiles["coding-agent"].length > 0 ||
		profiles["finance-json"].length > 0 ||
		profiles["fast-chat"].length > 0;
	if (hasProfiles) {
		lines.push("", `#### Probe-Verified Profiles (${label})`, "");
		lines.push(
			`- **coding-agent:** ${profiles["coding-agent"].map((id) => inlineCode(escapeCell(id))).join(", ") || "—"}`,
		);
		lines.push(
			`- **finance-json:** ${profiles["finance-json"].map((id) => inlineCode(escapeCell(id))).join(", ") || "—"}`,
		);
		lines.push(
			`- **fast-chat:** ${profiles["fast-chat"].map((id) => inlineCode(escapeCell(id))).join(", ") || "—"}`,
		);
	}

	if (revoked.length > 0) {
		lines.push(
			"",
			`#### Revoked Tombstones (${label})`,
			"",
			"| Model ID | Reason | Detected | Free Suffix Trap | Note |",
			"| --- | --- | --- | :---: | --- |",
		);
		for (const entry of revoked) {
			lines.push(
				`| ${inlineCode(escapeCell(entry.id))} | ${entry.reason} | ${entry.detectedAt.slice(0, 10)} | ${entry.looksFreeBySuffix ? "yes" : "no"} | ${escapeCell(entry.note ?? "—")} |`,
			);
		}
	}

	return lines.join("\n");
}

export function renderMultiProviderReadmeSection(
	states: readonly ProviderState[],
): string {
	return [...states]
		.sort((a, b) => a.provider.localeCompare(b.provider))
		.map((state) => renderReadmeSection(state))
		.join("\n\n");
}

export function replaceReadmeSection(readmeContent: string, section: string): string {
	const startIdx = readmeContent.indexOf(README_START_MARKER);
	const endIdx = readmeContent.indexOf(README_END_MARKER);
	if (startIdx === -1 || endIdx === -1 || endIdx <= startIdx) {
		throw new Error(
			`README is missing valid ${README_START_MARKER} ... ${README_END_MARKER} markers.`,
		);
	}

	const before = readmeContent.slice(0, startIdx + README_START_MARKER.length);
	const after = readmeContent.slice(endIdx);
	return `${before}\n${section}\n${after}`;
}

export async function updateReadmeTable(
	readmePath: string,
	states: ProviderState | readonly ProviderState[],
): Promise<void> {
	const existing = await Bun.file(readmePath).text();
	const section = Array.isArray(states)
		? renderMultiProviderReadmeSection(states)
		: renderReadmeSection(states as ProviderState);
	const updated = replaceReadmeSection(existing, section);
	await writeTextAtomic(readmePath, updated);
}
