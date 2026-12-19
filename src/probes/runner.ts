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
	/** Hard cap on live HTTP inference requests for this provider run. Default 150. */
	maxRequests?: number;
}

export const DEFAULT_MAX_PROBE_REQUESTS = 150;
const ACCOUNT_ABORT_STATUSES = new Set([401, 402, 429]);

export interface ProbeRunResult {
	snapshots: Map<string, ModelProbeSnapshot>;
	skipped: Array<{ id: string; reason: string }>;
	/**
	 * Models whose snapshot was cut short by sweep abort, budget exhaustion, or
	 * an account-level HTTP 401/402/429 error — callers should avoid overwriting
	 * a complete prior snapshot or penalizing 7d health/profiles for them.
	 */
	incompleteIds: Set<string>;
	aborted: boolean;
	abortReason?: string;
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
	guardState: { blocked: boolean },
): Promise<{
	snapshot: ModelProbeSnapshot | null;
	incomplete: boolean;
	skipReason?: string;
}> {
	let incomplete = false;
	const stopReason = (): string | undefined =>
		budget.aborted
			? (budget.abortReason ?? "provider sweep aborted")
			: budget.remaining <= 0
				? "probe request budget exhausted"
				: undefined;

	const initialStop = stopReason();
	if (initialStop) {
		return { snapshot: null, incomplete: true, skipReason: initialStop };
	}

	const noteOutcome = (outcome: ProbeOutcome): void => {
		const abortStatus = accountAbortStatus(outcome);
		if (abortStatus !== undefined) {
			budget.aborted = true;
			budget.abortReason = `provider sweep aborted after HTTP ${abortStatus}`;
			incomplete = true;
		}
		if (outcome.skipped || guardState.blocked) {
			incomplete = true;
		}
	};

	const chatText = await probeChatText(client, model.id);
	if (guardState.blocked) {
		return { snapshot: null, incomplete: true, skipReason: stopReason() };
	}

	const fatal =
		!chatText.ok &&
		chatText.status !== undefined &&
		FATAL_PROBE_STATUSES.has(chatText.status);

	if (fatal) {
		const abortStatus = accountAbortStatus(chatText);
		if (abortStatus !== undefined) {
			budget.aborted = true;
			budget.abortReason = `provider sweep aborted after HTTP ${abortStatus}`;
			incomplete = true;
		}
		const reason = `short-circuited after chat HTTP ${chatText.status}`;
		return {
			incomplete,
			snapshot: {
				lastProbedAt: nowIso,
				chatText,
				toolCall: skippedOutcome(reason),
				reasoningDisableable: skippedOutcome(reason),
				jsonExtraction: skippedOutcome(reason),
				financeMath: skippedOutcome(reason),
				...(model.advertised.vision ? { vision: skippedOutcome(reason) } : {}),
			},
		};
	}

	let toolCall: ProbeOutcome;
	if (!model.advertised.tools) {
		toolCall = skippedOutcome("tools not advertised");
	} else {
		const stopped = stopReason();
		if (stopped) {
			toolCall = skippedOutcome(stopped);
			incomplete = true;
		} else {
			toolCall = await probeToolCall(client, model.id, {
				skipRoundTrip: model.toolOnly,
			});
			noteOutcome(toolCall);
		}
	}

	if (model.toolOnly) {
		const reason = "tool-only model";
		return {
			incomplete,
			snapshot: {
				lastProbedAt: nowIso,
				chatText,
				toolCall,
				reasoningDisableable: skippedOutcome(reason),
				jsonExtraction: skippedOutcome(reason),
				financeMath: skippedOutcome(reason),
				...(model.advertised.vision ? { vision: skippedOutcome(reason) } : {}),
			},
		};
	}

	const runStep = async <T extends ProbeOutcome>(fn: () => Promise<T>): Promise<T> => {
		const stopped = stopReason();
		if (stopped) {
			incomplete = true;
			return skippedOutcome(stopped) as T;
		}
		const outcome = await fn();
		noteOutcome(outcome);
		return outcome;
	};

	const reasoningDisableable = await runStep(() =>
		probeReasoning(client, model.id, {
			checkEfforts: Boolean(model.advertised.reasoningEffort),
		}),
	);
	const jsonExtraction = await runStep(() => probeJsonExtraction(client, model.id));
	const financeMath = await runStep(() => probeFinanceMath(client, model.id));
	const vision = !model.advertised.vision
		? undefined
		: await runStep(() => probeVision(client, model.id));

	return {
		incomplete,
		snapshot: {
			lastProbedAt: nowIso,
			chatText,
			toolCall,
			reasoningDisableable,
			jsonExtraction,
			financeMath,
			...(vision ? { vision } : {}),
		},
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
	const makeModelClient = (guardState: { blocked: boolean }): ProbeClient => {
		const modelGuard = (): string | undefined => {
			if (budget.aborted) {
				guardState.blocked = true;
				return budget.abortReason ?? "provider sweep aborted";
			}
			if (budget.remaining <= 0) {
				guardState.blocked = true;
				return "probe request budget exhausted";
			}
			budget.remaining -= 1;
			return undefined;
		};
		// Prefer per-HTTP-attempt guarding (counts auth retries too); fall back to
		// outer chat() wrapping for custom mock ProbeClient implementations.
		return client.withAttemptGuard
			? client.withAttemptGuard(modelGuard)
			: {
					...client,
					chat: async (request) => {
						const blocked = modelGuard();
						if (blocked) {
							return {
								ok: false,
								status: 0,
								latencyMs: 0,
								text: "",
								toolCalls: [],
								error: blocked,
								abortedByGuard: true,
							};
						}
						return client.chat(request);
					},
				};
	};

	const filterSet =
		onlyModelIds && onlyModelIds.length > 0 ? new Set(onlyModelIds) : null;
	const nowMs = Date.parse(nowIso);

	const snapshots = new Map<string, ModelProbeSnapshot>();
	const skipped: Array<{ id: string; reason: string }> = [];
	const incompleteIds = new Set<string>();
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
			const guardState = { blocked: false };
			const result = await probeSingleModel(
				makeModelClient(guardState),
				model,
				nowIso,
				budget,
				guardState,
			);
			if (!result.snapshot) {
				skipped.push({
					id: model.id,
					reason: result.skipReason ?? "probe skipped by guard",
				});
				continue;
			}
			snapshots.set(model.id, result.snapshot);
			if (result.incomplete) {
				incompleteIds.add(model.id);
			}
		}
	}

	if (queue.length > 0) {
		await Promise.all(Array.from({ length: workerCount }, () => worker()));
	}

	return {
		snapshots,
		skipped,
		incompleteIds,
		aborted: budget.aborted,
		abortReason: budget.abortReason,
	};
}
