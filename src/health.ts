import type {
	ActiveModelState,
	ModelHealthState,
	ModelProbeSnapshot,
	ProbeSample,
} from "./types";

const SEVEN_DAYS_MS = 7 * 86_400_000;
const MAX_SAMPLES = 100;

export function emptyHealthState(): ModelHealthState {
	return {
		samples: [],
		consecutiveFailures: 0,
		lastOkAt: null,
		lastProbedAt: null,
		lastFailedAt: null,
		lastFailureStatus: null,
		successRate7d: null,
		rateLimitHits7d: null,
		latencyP50Ms: null,
		latencyP95Ms: null,
	};
}

/** Nearest-rank percentile over a non-empty array of numbers. */
export function percentile(values: readonly number[], pct: number): number | null {
	if (values.length === 0) return null;
	const sorted = [...values].sort((a, b) => a - b);
	const rank = Math.ceil((pct / 100) * sorted.length);
	const idx = Math.max(0, Math.min(sorted.length - 1, rank - 1));
	return Math.round(sorted[idx]);
}

function snapshotHasStatus(snapshot: ModelProbeSnapshot, status: number): boolean {
	const outcomes = [
		snapshot.chatText,
		snapshot.toolCall,
		snapshot.reasoningDisableable,
		snapshot.jsonExtraction,
		snapshot.financeMath,
		snapshot.vision,
	];
	return outcomes.some((outcome) => outcome !== undefined && outcome.status === status);
}

export function buildProbeSample(
	model: Pick<ActiveModelState, "toolOnly">,
	snapshot: ModelProbeSnapshot,
): ProbeSample {
	const primary = model.toolOnly ? snapshot.toolCall : snapshot.chatText;
	const sampleOk = primary.ok;
	const rateLimited = snapshotHasStatus(snapshot, 429);
	const notFound = primary.status === 404 || snapshot.chatText.status === 404;

	return {
		at: snapshot.lastProbedAt,
		ok: sampleOk,
		...(primary.latencyMs !== undefined ? { latencyMs: primary.latencyMs } : {}),
		...(primary.status !== undefined ? { status: primary.status } : {}),
		rateLimited,
		notFound,
		chatOk: snapshot.chatText.ok,
		toolOk: snapshot.toolCall.ok,
		reasoningDisableableOk: snapshot.reasoningDisableable.ok,
		jsonOk: snapshot.jsonExtraction.ok,
		mathOk: snapshot.financeMath.ok,
		...(snapshot.vision !== undefined ? { visionOk: snapshot.vision.ok } : {}),
	};
}

export function recordProbeSample(
	model: Pick<ActiveModelState, "toolOnly" | "health">,
	snapshot: ModelProbeSnapshot,
	nowIso = snapshot.lastProbedAt,
): ModelHealthState {
	const prev = model.health ?? emptyHealthState();
	const sample = buildProbeSample(model, snapshot);
	const nowMs = Date.parse(nowIso);
	const cutoffMs = nowMs - SEVEN_DAYS_MS;

	const samples = [...prev.samples, sample]
		.filter((entry) => {
			const ts = Date.parse(entry.at);
			return Number.isFinite(ts) && ts >= cutoffMs;
		})
		.slice(-MAX_SAMPLES);

	const okCount = samples.filter((entry) => entry.ok).length;
	const successRate7d =
		samples.length > 0 ? Math.round((okCount / samples.length) * 10_000) / 10_000 : null;
	const rateLimitHits7d = samples.filter((entry) => entry.rateLimited).length;
	const latencies = samples
		.filter((entry) => entry.ok && typeof entry.latencyMs === "number")
		.map((entry) => entry.latencyMs as number);

	const consecutiveFailures = sample.ok ? 0 : prev.consecutiveFailures + 1;

	return {
		samples,
		consecutiveFailures,
		lastOkAt: sample.ok ? sample.at : prev.lastOkAt,
		lastProbedAt: sample.at,
		lastFailedAt: sample.ok ? prev.lastFailedAt : sample.at,
		lastFailureStatus: sample.ok ? null : (sample.status ?? prev.lastFailureStatus),
		successRate7d,
		rateLimitHits7d,
		latencyP50Ms: percentile(latencies, 50),
		latencyP95Ms: percentile(latencies, 95),
	};
}
