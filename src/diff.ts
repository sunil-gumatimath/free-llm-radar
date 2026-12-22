import { isReservedId, mergeDuplicateEntries } from "./adapters/shared";
import {
	classifyModel,
	deriveTags,
	looksFreeBySuffix,
	PRIVACY_STRICTNESS,
	resolveOverride,
	stripFreeSuffix,
} from "./classify";
import { redactSecrets } from "./config";
import { emptyProfiles } from "./profiles";
import type {
	ActiveModelState,
	ChangeEvent,
	ConsumerDriftEntry,
	ConsumerDriftReport,
	NormalizedCatalog,
	NormalizedCatalogEntry,
	OverridesFile,
	ProviderState,
	TrackedConsumer,
} from "./types";

export interface ReconcileInput {
	catalog: NormalizedCatalog;
	previousState: ProviderState | null;
	overrides: OverridesFile;
	nowIso: string;
	minCatalogRatio?: number;
	minFreeRatio?: number;
	minFreeCount?: number;
	minCumulativeFreeRatio?: number;
	allowFreeCollapse?: boolean;
	unsafeDisableCatalogGuard?: boolean;
	maxEvents?: number;
	/**
	 * Days after which `removed_from_catalog` tombstones are dropped. Paid-flip
	 * and suffix-trap tombstones are never expired (they remain load-bearing for
	 * the cost gate). Default 180.
	 */
	tombstoneRetentionDays?: number;
}

export interface ReconcileResult {
	state: ProviderState;
	newEvents: ChangeEvent[];
}

export interface CatalogGuardOptions {
	minCatalogRatio?: number;
	minFreeRatio?: number;
	minFreeCount?: number;
	minCumulativeFreeRatio?: number;
	allowFreeCollapse?: boolean;
	unsafeDisableCatalogGuard?: boolean;
}

/**
 * Fail-loud guard: refuse empty, truncated, gradually eroding, or wiped-out
 * free-tier catalogs so an upstream outage or pricing bug cannot wipe
 * `state.json` or publish zero free models without explicit opt-in.
 */
export function assertCatalogHealthy(
	catalog: NormalizedCatalog,
	previousState: ProviderState | null,
	minCatalogRatioOrOptions: number | CatalogGuardOptions = 0.5,
): void {
	const options: CatalogGuardOptions =
		typeof minCatalogRatioOrOptions === "number"
			? { minCatalogRatio: minCatalogRatioOrOptions }
			: minCatalogRatioOrOptions;
	const minCatalogRatio = options.minCatalogRatio ?? 0.5;
	const minFreeRatio = options.minFreeRatio ?? 0.5;
	const minFreeCount = options.minFreeCount ?? 1;
	const minCumulativeFreeRatio = options.minCumulativeFreeRatio ?? 0.25;
	const allowFreeCollapse = Boolean(options.allowFreeCollapse);
	const unsafeDisableCatalogGuard = Boolean(options.unsafeDisableCatalogGuard);

	if (unsafeDisableCatalogGuard) {
		return;
	}

	if (catalog.entries.length === 0) {
		throw new Error(
			`Aborting ${catalog.provider} discovery: catalog from ${catalog.source} is empty (0 models).`,
		);
	}

	if (previousState && previousState.lastCatalogCount > 0 && minCatalogRatio > 0) {
		const minExpectedTotal = Math.ceil(previousState.lastCatalogCount * minCatalogRatio);
		if (catalog.entries.length < minExpectedTotal) {
			throw new Error(
				`Aborting ${catalog.provider} discovery: catalog shrank from ${previousState.lastCatalogCount} to ${catalog.entries.length} models (below ${Math.round(minCatalogRatio * 100)}% floor of ${minExpectedTotal}).`,
			);
		}
	}

	if (!allowFreeCollapse) {
		const nextFreeCount = catalog.entries.filter((e) => e.free).length;
		if (nextFreeCount < minFreeCount) {
			throw new Error(
				`Aborting ${catalog.provider} discovery: free model count (${nextFreeCount}) is below absolute floor of ${minFreeCount} (pass --allow-free-collapse to override intentionally).`,
			);
		}
		if (previousState) {
			const prevFreeCount = Object.keys(previousState.activeModels).length;
			if (prevFreeCount > 0) {
				const ratioFloor = Math.ceil(prevFreeCount * minFreeRatio);
				const requiredFree = Math.max(minFreeCount, ratioFloor);
				if (nextFreeCount < requiredFree) {
					throw new Error(
						`Aborting ${catalog.provider} discovery: free model count collapsed from ${prevFreeCount} to ${nextFreeCount} (below floor of ${requiredFree}; pass --allow-free-collapse to override intentionally).`,
					);
				}
			}
			const peakFree = Math.max(previousState.peakFreeCount ?? 0, prevFreeCount);
			if (peakFree > 0 && minCumulativeFreeRatio > 0) {
				const cumulativeFloor = Math.max(
					minFreeCount,
					Math.ceil(peakFree * minCumulativeFreeRatio),
				);
				if (nextFreeCount < cumulativeFloor) {
					throw new Error(
						`Aborting ${catalog.provider} discovery: free model count declined from peak ${peakFree} to ${nextFreeCount} (below cumulative floor of ${cumulativeFloor}; pass --allow-free-collapse to override intentionally).`,
					);
				}
			}
		}
	}
}

/** Deduplicate fail-closed (most-restrictive wins) and drop reserved IDs. */
function dedupeCatalogEntries(
	entries: readonly NormalizedCatalogEntry[],
): NormalizedCatalogEntry[] {
	const map = new Map<string, NormalizedCatalogEntry>();
	for (const entry of entries) {
		if (!entry.id || isReservedId(entry.id)) continue;
		const existing = map.get(entry.id);
		map.set(entry.id, existing ? mergeDuplicateEntries(existing, entry) : entry);
	}
	return [...map.values()];
}

function makeEvent(
	provider: string,
	kind: ChangeEvent["kind"],
	modelId: string,
	detectedAt: string,
	summary: string,
	details?: Record<string, unknown>,
): ChangeEvent {
	return {
		id: `${provider}:${kind}:${modelId}:${detectedAt}`,
		kind,
		provider,
		modelId,
		qualifiedId: `${provider}/${modelId}`,
		detectedAt,
		summary,
		details,
	};
}

function diffCapabilities(
	prev: ActiveModelState,
	next: ActiveModelState,
): Record<string, { from: unknown; to: unknown }> {
	const changes: Record<string, { from: unknown; to: unknown }> = {};
	const pairs: Array<[string, unknown, unknown]> = [
		["kind", prev.kind, next.kind],
		["toolOnly", prev.toolOnly, next.toolOnly],
		["tools", prev.advertised.tools, next.advertised.tools],
		["vision", prev.advertised.vision, next.advertised.vision],
		["contextLength", prev.contextLength, next.contextLength],
		["maxOutput", prev.maxOutput, next.maxOutput],
	];
	for (const [key, from, to] of pairs) {
		if (from !== to) changes[key] = { from, to };
	}
	return changes;
}

function diffPrivacy(
	prev: ActiveModelState,
	next: ActiveModelState,
): Record<string, { from: unknown; to: unknown }> {
	const changes: Record<string, { from: unknown; to: unknown }> = {};
	if (prev.privacyTier !== next.privacyTier) {
		changes.privacyTier = { from: prev.privacyTier, to: next.privacyTier };
	}
	if (prev.advertised.mayTrainOnYourPrompts !== next.advertised.mayTrainOnYourPrompts) {
		changes.mayTrainOnYourPrompts = {
			from: prev.advertised.mayTrainOnYourPrompts,
			to: next.advertised.mayTrainOnYourPrompts,
		};
	}
	return changes;
}

function formatChangeMap(
	changes: Record<string, { from: unknown; to: unknown }>,
): string {
	return Object.entries(changes)
		.map(([k, v]) => `${k}: ${String(v.from)} -> ${String(v.to)}`)
		.join(", ");
}

function toSafeMap<T>(record: Readonly<Record<string, T>> | undefined): Map<string, T> {
	const map = new Map<string, T>();
	if (!record) return map;
	for (const [key, value] of Object.entries(record)) {
		if (!isReservedId(key)) {
			map.set(key, value);
		}
	}
	return map;
}

function mapToNullProtoRecord<T>(map: ReadonlyMap<string, T>): Record<string, T> {
	const out = Object.create(null) as Record<string, T>;
	for (const [key, value] of map) {
		if (!isReservedId(key)) {
			out[key] = value;
		}
	}
	return out;
}

export function reconcileCatalog(input: ReconcileInput): ReconcileResult {
	const {
		catalog: rawCatalog,
		previousState,
		overrides,
		nowIso,
		minCatalogRatio = 0.5,
		minFreeRatio = 0.5,
		minFreeCount = 1,
		minCumulativeFreeRatio = 0.25,
		allowFreeCollapse = false,
		unsafeDisableCatalogGuard = false,
		maxEvents = 200,
		tombstoneRetentionDays = 180,
	} = input;

	const dedupedEntries = dedupeCatalogEntries(rawCatalog.entries);
	const catalog: NormalizedCatalog = {
		...rawCatalog,
		entries: dedupedEntries,
	};

	assertCatalogHealthy(catalog, previousState, {
		minCatalogRatio,
		minFreeRatio,
		minFreeCount,
		minCumulativeFreeRatio,
		allowFreeCollapse,
		unsafeDisableCatalogGuard,
	});

	const provider = catalog.provider;
	const prevActiveMap = toSafeMap(previousState?.activeModels);
	const nextRevokedMap = toSafeMap(previousState?.revoked);

	for (const seed of overrides.seedRevoked) {
		if (isReservedId(seed.id)) continue;
		const seedQualifiedId =
			typeof seed.qualifiedId === "string" && seed.qualifiedId
				? seed.qualifiedId
				: `${provider}/${seed.id}`;
		if (!seedQualifiedId.startsWith(`${provider}/`)) continue;
		if (!nextRevokedMap.has(seed.id) && !prevActiveMap.has(seed.id)) {
			nextRevokedMap.set(seed.id, {
				...seed,
				qualifiedId: `${provider}/${seed.id}`,
				looksFreeBySuffix:
					typeof seed.looksFreeBySuffix === "boolean"
						? seed.looksFreeBySuffix
						: looksFreeBySuffix(seed.id),
			});
		}
	}

	const catalogById = new Map<string, NormalizedCatalogEntry>();
	for (const entry of catalog.entries) {
		catalogById.set(entry.id, entry);
	}

	const nextActiveMap = new Map<string, ActiveModelState>();
	const newEvents: ChangeEvent[] = [];
	const sortedEntries = [...catalog.entries].sort((a, b) => a.id.localeCompare(b.id));

	for (const entry of sortedEntries) {
		if (entry.free) {
			const classified = classifyModel(entry, overrides.models);
			const prev = prevActiveMap.get(entry.id);
			const description = entry.description
				? redactSecrets(entry.description).slice(0, 1024)
				: undefined;
			const active: ActiveModelState = {
				...classified,
				status: "active",
				...(description ? { description } : {}),
				firstSeenAt: prev?.firstSeenAt ?? nowIso,
				lastSeenAt: nowIso,
				...(prev?.probes !== undefined ? { probes: prev.probes } : {}),
				...(prev?.health !== undefined ? { health: prev.health } : {}),
			};
			nextActiveMap.set(entry.id, active);

			if (prev) {
				const capDiff = diffCapabilities(prev, active);
				if (Object.keys(capDiff).length > 0) {
					newEvents.push(
						makeEvent(
							provider,
							"capability_changed",
							entry.id,
							nowIso,
							`Capabilities changed for ${entry.id} (${formatChangeMap(capDiff)})`,
							capDiff,
						),
					);
				}
				const privacyDiff = diffPrivacy(prev, active);
				if (Object.keys(privacyDiff).length > 0) {
					newEvents.push(
						makeEvent(
							provider,
							"privacy_changed",
							entry.id,
							nowIso,
							`Privacy metadata changed for ${entry.id} (${formatChangeMap(privacyDiff)})`,
							privacyDiff,
						),
					);
				}
			} else if (nextRevokedMap.has(entry.id)) {
				const prior = nextRevokedMap.get(entry.id)!;
				nextRevokedMap.delete(entry.id);
				newEvents.push(
					makeEvent(
						provider,
						"reinstated",
						entry.id,
						nowIso,
						`Reinstated to free tier: ${entry.id} (previously ${prior.reason} on ${prior.detectedAt.slice(0, 10)})`,
						{ previousReason: prior.reason, previousDetectedAt: prior.detectedAt },
					),
				);
			} else {
				newEvents.push(
					makeEvent(
						provider,
						"added",
						entry.id,
						nowIso,
						`Added free model: ${entry.id} (${active.kind}, privacy=${active.privacyTier})`,
						{
							kind: active.kind,
							privacyTier: active.privacyTier,
							tools: active.advertised.tools,
							vision: active.advertised.vision,
						},
					),
				);
			}
			continue;
		}

		// Non-free entry: catch both active-to-paid flips and unseen `:free` suffix traps.
		const suffixTrap = looksFreeBySuffix(entry.id);
		if (prevActiveMap.has(entry.id)) {
			nextRevokedMap.set(entry.id, {
				id: entry.id,
				qualifiedId: entry.qualifiedId,
				reason: "flipped_paid",
				detectedAt: nowIso,
				looksFreeBySuffix: suffixTrap,
				note: suffixTrap
					? "Previously free model now marked non-free while keeping free-tier suffix."
					: "Previously free model is now marked non-free in catalog.",
			});
			newEvents.push(
				makeEvent(
					provider,
					"flipped_paid",
					entry.id,
					nowIso,
					`Flipped paid: ${entry.id}${suffixTrap ? " (retains :free/-free suffix)" : ""}`,
					{ looksFreeBySuffix: suffixTrap, freeSource: entry.freeSource },
				),
			);
		} else if (suffixTrap && !nextRevokedMap.has(entry.id)) {
			nextRevokedMap.set(entry.id, {
				id: entry.id,
				qualifiedId: entry.qualifiedId,
				reason: "flipped_paid",
				detectedAt: nowIso,
				looksFreeBySuffix: true,
				note: "Catalog marks model as non-free while ID carries a free-tier suffix.",
			});
			newEvents.push(
				makeEvent(
					provider,
					"flipped_paid",
					entry.id,
					nowIso,
					`Suffix trap detected (paid with free-tier suffix): ${entry.id}`,
					{ looksFreeBySuffix: true, freeSource: entry.freeSource },
				),
			);
		}
	}

	const prevIds = [...prevActiveMap.keys()].sort();
	for (const id of prevIds) {
		if (!catalogById.has(id)) {
			const suffixTrap = looksFreeBySuffix(id);
			const paidCounterpartId = stripFreeSuffix(id);
			const paidCounterpart =
				paidCounterpartId !== id ? catalogById.get(paidCounterpartId) : undefined;
			const note =
				paidCounterpart && !paidCounterpart.free
					? `Removed from free catalog; paid counterpart ${paidCounterpartId} is present.`
					: "Previously free model disappeared from catalog.";
			nextRevokedMap.set(id, {
				id,
				qualifiedId: `${provider}/${id}`,
				reason: "removed_from_catalog",
				detectedAt: nowIso,
				looksFreeBySuffix: suffixTrap,
				note,
			});
			newEvents.push(
				makeEvent(
					provider,
					"removed",
					id,
					nowIso,
					`Removed from catalog: ${id}${paidCounterpart && !paidCounterpart.free ? ` (paid counterpart ${paidCounterpartId} exists)` : ""}`,
					{
						looksFreeBySuffix: suffixTrap,
						paidCounterpartId:
							paidCounterpart && !paidCounterpart.free ? paidCounterpartId : undefined,
					},
				),
			);
		}
	}

	// Expire stale "removed_from_catalog" tombstones so revoked map cannot grow
	// without bound. `flipped_paid` entries persist: they are the only record
	// that keeps a paid model out of the probe path. Re-seeded overrides are
	// re-added every run, so pruning them here is harmless.
	if (tombstoneRetentionDays > 0 && Number.isFinite(tombstoneRetentionDays)) {
		const cutoffMs = Date.parse(nowIso) - tombstoneRetentionDays * 86_400_000;
		if (Number.isFinite(cutoffMs)) {
			for (const [id, entry] of nextRevokedMap) {
				if (entry.reason !== "removed_from_catalog") continue;
				const detectedMs = Date.parse(entry.detectedAt);
				if (Number.isFinite(detectedMs) && detectedMs < cutoffMs) {
					nextRevokedMap.delete(id);
				}
			}
		}
	}

	const mergedEvents = [...newEvents, ...(previousState?.events ?? [])]
		.sort((a, b) => {
			const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
			return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
		})
		.slice(0, maxEvents);

	const prevProfiles = previousState?.profiles ?? emptyProfiles();
	const nextProfiles = {
		"coding-agent": prevProfiles["coding-agent"].filter((id) => nextActiveMap.has(id)),
		"finance-json": prevProfiles["finance-json"].filter((id) => nextActiveMap.has(id)),
		"fast-chat": prevProfiles["fast-chat"].filter((id) => nextActiveMap.has(id)),
	};

	const prevFreeCount = prevActiveMap.size;
	const nextFreeCount = nextActiveMap.size;
	const peakCatalogCount = unsafeDisableCatalogGuard
		? catalog.entries.length
		: Math.max(
				previousState?.peakCatalogCount ?? 0,
				previousState?.lastCatalogCount ?? 0,
				catalog.entries.length,
			);
	const peakFreeCount =
		allowFreeCollapse || unsafeDisableCatalogGuard
			? nextFreeCount
			: Math.max(previousState?.peakFreeCount ?? 0, prevFreeCount, nextFreeCount);

	return {
		state: {
			provider,
			source: catalog.source,
			lastRunAt: nowIso,
			lastCatalogCount: catalog.entries.length,
			peakCatalogCount,
			peakFreeCount,
			activeModels: mapToNullProtoRecord(nextActiveMap),
			revoked: mapToNullProtoRecord(nextRevokedMap),
			profiles: nextProfiles,
			events: mergedEvents,
		},
		newEvents,
	};
}

/**
 * Reclassify persisted active models in-place (used by `radar:build` so stale
 * privacy tiers/kinds/tags from older code are never re-published unchanged).
 *
 * Uses persisted `description` when available and never downgrades privacyTier
 * restrictiveness or clears an ungrounded `toolOnly` flag when description is absent.
 */
export function reclassifyProviderState(
	state: ProviderState,
	overrides: OverridesFile,
): { state: ProviderState; changed: number } {
	const nextActive = new Map<string, ActiveModelState>();
	let changed = 0;

	for (const [id, model] of Object.entries(state.activeModels)) {
		if (isReservedId(id)) continue;
		const override = resolveOverride(model, overrides.models);
		const reclassified = classifyModel(
			{
				id: model.id,
				qualifiedId: model.qualifiedId,
				name: model.name,
				description: model.description,
				free: model.free,
				freeSource: model.freeSource,
				contextLength: model.contextLength,
				maxOutput: model.maxOutput,
				advertised: model.advertised,
				hasZeroTokenPricing: model.free,
				hasNonZeroExtraPricing: false,
			},
			overrides.models,
		);
		const privacyTier =
			PRIVACY_STRICTNESS[model.privacyTier] > PRIVACY_STRICTNESS[reclassified.privacyTier]
				? model.privacyTier
				: reclassified.privacyTier;
		const toolOnly =
			model.toolOnly && !model.description && override?.toolOnly !== false
				? true
				: reclassified.toolOnly;
		const tags =
			privacyTier !== reclassified.privacyTier || toolOnly !== reclassified.toolOnly
				? deriveTags(
						{ advertised: reclassified.advertised },
						reclassified.kind,
						privacyTier,
						toolOnly,
						override,
					)
				: reclassified.tags;
		const tagsChanged = JSON.stringify(tags) !== JSON.stringify(model.tags);
		if (
			reclassified.kind !== model.kind ||
			privacyTier !== model.privacyTier ||
			toolOnly !== model.toolOnly ||
			reclassified.notes !== model.notes ||
			tagsChanged
		) {
			changed += 1;
		}
		nextActive.set(id, {
			...model,
			kind: reclassified.kind,
			privacyTier,
			toolOnly,
			advertised: {
				...reclassified.advertised,
				toolOnlyHint: toolOnly || undefined,
			},
			notes: reclassified.notes,
			tags,
		});
	}

	return {
		state: {
			...state,
			activeModels: mapToNullProtoRecord(nextActive),
		},
		changed,
	};
}

export function computeConsumerDrift(
	consumers: readonly TrackedConsumer[],
	state: ProviderState,
	catalogById?: ReadonlyMap<string, NormalizedCatalogEntry>,
): ConsumerDriftReport[] {
	const activeMap = toSafeMap(state.activeModels);
	const revokedMap = toSafeMap(state.revoked);
	const reports: ConsumerDriftReport[] = [];

	for (const consumer of consumers) {
		if (consumer.provider !== state.provider) continue;

		const consumerSet = new Set(consumer.models);
		const stillFree: string[] = [];
		const flippedPaid: ConsumerDriftEntry[] = [];
		const missingFromCatalog: ConsumerDriftEntry[] = [];
		const flaggedNonIdeal: ConsumerDriftEntry[] = [];

		for (const id of consumer.models) {
			const active = activeMap.get(id);
			const revoked = revokedMap.get(id);
			const rawEntry = catalogById?.get(id);
			const bareId = stripFreeSuffix(id);
			const paidCounterpart =
				bareId !== id && catalogById ? catalogById.get(bareId) : undefined;
			const hasPaidCounterpart = Boolean(paidCounterpart && !paidCounterpart.free);

			if (active) {
				stillFree.push(id);
				const reasons: string[] = [];
				if (active.kind !== "chat") reasons.push(`kind=${active.kind}`);
				if (active.toolOnly) reasons.push("tool-only");
				if (consumer.requireStandardPrivacy && active.privacyTier !== "standard") {
					reasons.push(`privacy=${active.privacyTier}`);
				}
				if (reasons.length > 0) {
					flaggedNonIdeal.push({
						id,
						note: reasons.join(", "),
					});
				}
				continue;
			}

			if ((rawEntry && !rawEntry.free) || revoked?.reason === "flipped_paid") {
				flippedPaid.push({
					id,
					note:
						revoked?.note ??
						(hasPaidCounterpart
							? `No longer free; paid counterpart ${bareId} is in catalog.`
							: "Present in catalog as non-free."),
					paidCounterpartId: hasPaidCounterpart ? bareId : undefined,
				});
				continue;
			}

			missingFromCatalog.push({
				id,
				note: hasPaidCounterpart
					? `Missing from catalog; paid counterpart ${bareId} is present (non-free).`
					: (revoked?.note ?? "Not present in live catalog."),
				paidCounterpartId: hasPaidCounterpart ? bareId : undefined,
			});
		}

		const newFreeInCatalog = [...activeMap.values()]
			.filter((model) => {
				if (consumerSet.has(model.id)) return false;
				if (model.kind !== "chat" || model.toolOnly) return false;
				if (consumer.requireStandardPrivacy && model.privacyTier !== "standard") {
					return false;
				}
				return true;
			})
			.map((model) => model.id)
			.sort();

		const defaultModelStatus: ConsumerDriftReport["defaultModelStatus"] =
			flippedPaid.some((e) => e.id === consumer.defaultModel)
				? "flipped_paid"
				: missingFromCatalog.some((e) => e.id === consumer.defaultModel)
					? "missing"
					: flaggedNonIdeal.some((e) => e.id === consumer.defaultModel)
						? "flagged"
						: "ok";

		reports.push({
			name: consumer.name,
			verifiedAt: consumer.verifiedAt,
			source: consumer.source,
			defaultModel: consumer.defaultModel,
			defaultModelStatus,
			stillFree,
			flippedPaid,
			missingFromCatalog,
			flaggedNonIdeal,
			newFreeInCatalog,
		});
	}

	return reports;
}
