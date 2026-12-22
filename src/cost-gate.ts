import { isReservedId } from "./adapters/shared";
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
 * non-zero or unparseable extra fees, uses a reserved ID, or sits in `revoked`.
 */
export function assertFreeForProbe(
	entry: NormalizedCatalogEntry,
	state?: Pick<ProviderState, "revoked">,
): void {
	if (isReservedId(entry.id)) {
		throw new CostGateError(entry.id, "reserved model ID is forbidden");
	}

	if (state?.revoked && Object.hasOwn(state.revoked, entry.id)) {
		throw new CostGateError(
			entry.id,
			`model is in revoked tombstones (${state.revoked[entry.id].reason})`,
		);
	}

	if (entry.invalidIsFree) {
		throw new CostGateError(entry.id, "catalog isFree field is not a strict boolean");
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
			"catalog pricing includes a non-zero or unparseable extra fee",
		);
	}
}

/** Allowlist only `"chat"` — unknown/corrupt kinds fail closed. */
export function canProbeModelKind(model: Pick<ActiveModelState, "kind">): {
	eligible: boolean;
	skipReason?: string;
} {
	if (model.kind !== "chat") {
		return {
			eligible: false,
			skipReason: `non-chat kind (${String(model.kind)})`,
		};
	}
	return { eligible: true };
}
