import type { ActiveModelState, NormalizedCatalogEntry, ProviderState } from "./types";

export class CostGateError extends Error {
	constructor(
		public readonly modelId: string,
		public readonly reason: string,
	) {
		super(`Cost gate blocked probe for "${modelId}": ${reason}`);
		this.name = "CostGateError";
	}
}

/**
 * Double-locked cost gate — must pass before ANY live inference probe request.
 *
 * No override flag exists (`--allow-paid-probes` is intentionally absent).
 * Blocks any model that is not confirmed `$0` by the live catalog, carries
 * positive extra fees (e.g. per-request/audio charges), or sits in `revoked`.
 */
export function assertFreeForProbe(
	entry: NormalizedCatalogEntry,
	state?: Pick<ProviderState, "revoked">,
): void {
	if (state?.revoked[entry.id]) {
		throw new CostGateError(
			entry.id,
			`model is in revoked tombstones (${state.revoked[entry.id].reason})`,
		);
	}

	if (!entry.free) {
		throw new CostGateError(entry.id, "catalog marks model as non-free");
	}

	if (entry.freeSource === "isFree" && entry.rawIsFree !== true) {
		throw new CostGateError(entry.id, "authoritative isFree flag is not true");
	}

	// Pricing, when present, must confirm $0 regardless of freeSource:
	// isFree=true does not override positive/incomplete token pricing.
	if (entry.hasPositiveTokenPricing) {
		throw new CostGateError(
			entry.id,
			"catalog pricing includes a positive prompt/completion rate",
		);
	}
	if (entry.pricingPresent && !entry.hasZeroTokenPricing) {
		throw new CostGateError(
			entry.id,
			"pricing present but lacks explicit zero prompt and completion rates",
		);
	}
	if (entry.freeSource === "pricing" && !entry.hasZeroTokenPricing) {
		throw new CostGateError(
			entry.id,
			"pricing fallback lacks explicit zero prompt and completion rates",
		);
	}

	if (entry.hasNonZeroExtraPricing) {
		throw new CostGateError(
			entry.id,
			"catalog pricing includes a positive extra fee (request/image/audio/web_search/reasoning)",
		);
	}
}

export function canProbeModelKind(model: Pick<ActiveModelState, "kind">): {
	eligible: boolean;
	skipReason?: string;
} {
	if (
		model.kind === "moderation" ||
		model.kind === "audio" ||
		model.kind === "image" ||
		model.kind === "router"
	) {
		return {
			eligible: false,
			skipReason: `non-chat kind (${model.kind})`,
		};
	}
	return { eligible: true };
}
