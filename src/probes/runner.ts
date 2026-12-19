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
	/** Hard cap on live inference requests for this provider run. Default 150. */
	maxRequests?: number;
}

export const DEFAULT_MAX_PROBE_REQUESTS = 150;
const ACCOUNT_ABORT_STATUSES = new Set([401, 402, 429]);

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

interface ProbeBudget {
	remaining: number;
	aborted: boolean;
	abortReason?: string;
}

function accountAbortStatus(outcome: ProbeOutcome): number | undefined {
	return !outcome.ok &&
		outcome.status !== undefined &&
		ACCOUNT_ABORT_STATUSES.has(outcome.status)
		? outcome.status
		: undefined;
}

async function probeSingleModel(
	client: ProbeClient,
	model: ActiveModelState,
	nowIso: string,
	budget: ProbeBudget,
): Promise<ModelProbeSnapshot> {
	const chatText = await probeChatText(client, model.id);
	const fatal =
		!chatText.ok &&
		chatText.status !== undefined &&
		FATAL_PROBE_STATUSES.has(chatText.status);

	if (fatal) {
		const abortStatus = accountAbortStatus(chatText);
		if (abortStatus !== undefined) {
			budget.aborted = true;
			budget.abortReason = `provider sweep aborted after HTTP ${abortStatus}`;
		}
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

	const stopReason = (): string | undefined =>
		budget.aborted
			? (budget.abortReason ?? "provider sweep aborted")
			: budget.remaining <= 0
				? "probe request budget exhausted"
				: undefined;
	const noteOutcome = (outcome: ProbeOutcome): void => {
		const abortStatus = accountAbortStatus(outcome);
		if (abortStatus !== undefined) {
			budget.aborted = true;
			budget.abortReason = `provider sweep aborted after HTTP ${abortStatus}`;
		}
	};

	let toolCall: ProbeOutcome;
	if (!model.advertised.tools) {
		toolCall = skippedOutcome("tools not advertised");
	} else if (stopReason()) {
		toolCall = skippedOutcome(stopReason() as string);
	} else {
		toolCall = await probeToolCall(client, model.id, {
			skipRoundTrip: model.toolOnly,
		});
		noteOutcome(toolCall);
	}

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

	const reasoningDisableable = stopReason()
		? skippedOutcome(stopReason() as string)
		: await probeReasoning(client, model.id, {
				checkEfforts: Boolean(model.advertised.reasoningEffort),
			});
	noteOutcome(reasoningDisableable);
	const jsonExtraction = stopReason()
		? skippedOutcome(stopReason() as string)
		: await probeJsonExtraction(client, model.id);
	noteOutcome(jsonExtraction);
	const financeMath = stopReason()
		? skippedOutcome(stopReason() as string)
		: await probeFinanceMath(client, model.id);
	noteOutcome(financeMath);
	const vision = !model.advertised.vision
		? undefined
		: stopReason()
			? skippedOutcome(stopReason() as string)
			: await probeVision(client, model.id);
	if (vision) noteOutcome(vision);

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
		maxRequests = DEFAULT_MAX_PROBE_REQUESTS,
	} = options;
	const budget: ProbeBudget = {
		remaining: Math.max(0, Math.floor(maxRequests)),
		aborted: false,
	};
	const countingClient: ProbeClient = {
		...client,
		chat: async (request) => {
			if (budget.remaining <= 0) {
				return {
					ok: false,
					status: 0,
					latencyMs: 0,
					text: "",
					toolCalls: [],
					error: "probe request budget exhausted",
				};
			}
			budget.remaining -= 1;
			return client.chat(request);
		},
	};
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
			if (budget.aborted || budget.remaining <= 0) {
				skipped.push({
					id: model.id,
					reason: budget.aborted
						? (budget.abortReason ?? "provider sweep aborted")
						: "probe request budget exhausted",
				});
				continue;
			}
			const catalogEntry = catalogById.get(model.id);
			if (!catalogEntry) return;
			// Re-verify right before issuing HTTP requests.
			assertFreeForProbe(catalogEntry, state);
			const snapshot = await probeSingleModel(countingClient, model, nowIso, budget);
			snapshots.set(model.id, snapshot);
		}
	}

	if (queue.length > 0) {
		await Promise.all(Array.from({ length: workerCount }, () => worker()));
	}

	return { snapshots, skipped };
}
