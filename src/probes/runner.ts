import { assertFreeForProbe, canProbeModelKind } from "../cost-gate";
import type {
	ActiveModelState,
	ModelProbeSnapshot,
	NormalizedCatalogEntry,
	ProbeOutcome,
	ProviderState,
} from "../types";
import { probeChatText } from "./chat";
import type { ProbeClient } from "./client";
import { probeFinanceMath, probeJsonExtraction } from "./json-math";
import { probeReasoning } from "./reasoning";
import { probeToolCall } from "./tools";
import { probeVision } from "./vision";

export interface RunProbesOptions {
	client: ProbeClient;
	state: ProviderState;
	catalogById: ReadonlyMap<string, NormalizedCatalogEntry>;
	nowIso: string;
	concurrency?: number;
	skipFreshHours?: number;
	onlyModelIds?: readonly string[];
}

export interface ProbeRunResult {
	snapshots: Map<string, ModelProbeSnapshot>;
	skipped: Array<{ id: string; reason: string }>;
}

const FATAL_PROBE_STATUSES = new Set([401, 402, 404, 429]);

function skippedOutcome(reason: string): ProbeOutcome {
	return { ok: false, skipped: true, skipReason: reason };
}

function isFreshHealthyModel(
	model: ActiveModelState,
	skipFreshHours: number,
	nowMs: number,
): boolean {
	if (skipFreshHours <= 0) return false;
	const lastProbedAt = model.health?.lastProbedAt ?? model.probes?.lastProbedAt;
	if (!lastProbedAt) return false;
	if ((model.health?.consecutiveFailures ?? 0) > 0) return false;
	const probedMs = Date.parse(lastProbedAt);
	if (!Number.isFinite(probedMs)) return false;
	return nowMs - probedMs < skipFreshHours * 3_600_000;
}

async function probeSingleModel(
	client: ProbeClient,
	model: ActiveModelState,
	nowIso: string,
): Promise<ModelProbeSnapshot> {
	const chatText = await probeChatText(client, model.id);
	const fatal =
		!chatText.ok &&
		chatText.status !== undefined &&
		FATAL_PROBE_STATUSES.has(chatText.status);

	if (fatal) {
		const reason = `short-circuited after chat HTTP ${chatText.status}`;
		return {
			lastProbedAt: nowIso,
			chatText,
			toolCall: skippedOutcome(reason),
			reasoningDisableable: skippedOutcome(reason),
			jsonExtraction: skippedOutcome(reason),
			financeMath: skippedOutcome(reason),
			...(model.advertised.vision ? { vision: skippedOutcome(reason) } : {}),
		};
	}

	const toolCall = model.advertised.tools
		? await probeToolCall(client, model.id, { skipRoundTrip: model.toolOnly })
		: skippedOutcome("tools not advertised");

	if (model.toolOnly) {
		const reason = "tool-only model";
		return {
			lastProbedAt: nowIso,
			chatText,
			toolCall,
			reasoningDisableable: skippedOutcome(reason),
			jsonExtraction: skippedOutcome(reason),
			financeMath: skippedOutcome(reason),
			...(model.advertised.vision ? { vision: skippedOutcome(reason) } : {}),
		};
	}

	const reasoningDisableable = await probeReasoning(client, model.id, {
		checkEfforts: Boolean(model.advertised.reasoningEffort),
	});
	const jsonExtraction = await probeJsonExtraction(client, model.id);
	const financeMath = await probeFinanceMath(client, model.id);
	const vision = model.advertised.vision
		? await probeVision(client, model.id)
		: undefined;

	return {
		lastProbedAt: nowIso,
		chatText,
		toolCall,
		reasoningDisableable,
		jsonExtraction,
		financeMath,
		...(vision ? { vision } : {}),
	};
}

export async function runLiveProbes(options: RunProbesOptions): Promise<ProbeRunResult> {
	const {
		client,
		state,
		catalogById,
		nowIso,
		concurrency = 2,
		skipFreshHours = 0,
		onlyModelIds,
	} = options;
	const filterSet =
		onlyModelIds && onlyModelIds.length > 0 ? new Set(onlyModelIds) : null;
	const nowMs = Date.parse(nowIso);

	const snapshots = new Map<string, ModelProbeSnapshot>();
	const skipped: Array<{ id: string; reason: string }> = [];
	const queue: ActiveModelState[] = [];

	const activeSorted = Object.values(state.activeModels).sort((a, b) =>
		a.id.localeCompare(b.id),
	);

	for (const model of activeSorted) {
		if (filterSet && !filterSet.has(model.id)) continue;

		const kindCheck = canProbeModelKind(model);
		if (!kindCheck.eligible) {
			skipped.push({ id: model.id, reason: kindCheck.skipReason ?? "ineligible kind" });
			continue;
		}

		const catalogEntry = catalogById.get(model.id);
		if (!catalogEntry) {
			skipped.push({ id: model.id, reason: "absent from live catalog" });
			continue;
		}

		// Double-locked cost gate — throws CostGateError if anything violates $0 guarantee.
		assertFreeForProbe(catalogEntry, state);

		if (isFreshHealthyModel(model, skipFreshHours, nowMs)) {
			skipped.push({
				id: model.id,
				reason: `probed within ${skipFreshHours}h and healthy`,
			});
			continue;
		}

		queue.push(model);
	}

	const workerCount = Math.max(
		1,
		Math.min(4, Math.floor(concurrency), queue.length || 1),
	);
	let nextIndex = 0;

	async function worker(): Promise<void> {
		while (true) {
			const idx = nextIndex++;
			if (idx >= queue.length) return;
			const model = queue[idx];
			const catalogEntry = catalogById.get(model.id);
			if (!catalogEntry) return;
			// Re-verify right before issuing HTTP requests.
			assertFreeForProbe(catalogEntry, state);
			const snapshot = await probeSingleModel(client, model, nowIso);
			snapshots.set(model.id, snapshot);
		}
	}

	if (queue.length > 0) {
		await Promise.all(Array.from({ length: workerCount }, () => worker()));
	}

	return { snapshots, skipped };
}
