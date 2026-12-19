import { classifyModel, looksFreeBySuffix, stripFreeSuffix } from "./classify";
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
	RevokedEntry,
	TrackedConsumer,
} from "./types";

export interface ReconcileInput {
	catalog: NormalizedCatalog;
	previousState: ProviderState | null;
	overrides: OverridesFile;
	nowIso: string;
	minCatalogRatio?: number;
	maxEvents?: number;
}

export interface ReconcileResult {
	state: ProviderState;
	newEvents: ChangeEvent[];
}

/**
 * Fail-loud guard: refuse empty or suspiciously truncated catalogs so a
 * partial upstream outage can never wipe `state.json` or retire healthy models.
 */
export function assertCatalogHealthy(
	catalog: NormalizedCatalog,
	previousState: ProviderState | null,
	minCatalogRatio = 0.5,
): void {
	if (catalog.entries.length === 0) {
		throw new Error(
			`Aborting ${catalog.provider} discovery: catalog from ${catalog.source} is empty (0 models).`,
		);
	}

	if (previousState && previousState.lastCatalogCount > 0) {
		const minExpected = Math.ceil(previousState.lastCatalogCount * minCatalogRatio);
		if (catalog.entries.length < minExpected) {
			throw new Error(
				`Aborting ${catalog.provider} discovery: catalog shrank from ${previousState.lastCatalogCount} to ${catalog.entries.length} models (below ${Math.round(minCatalogRatio * 100)}% floor of ${minExpected}).`,
			);
		}
	}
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

export function reconcileCatalog(input: ReconcileInput): ReconcileResult {
	const {
		catalog,
		previousState,
		overrides,
		nowIso,
		minCatalogRatio = 0.5,
		maxEvents = 200,
	} = input;

	assertCatalogHealthy(catalog, previousState, minCatalogRatio);

	const provider = catalog.provider;
	const prevActive = previousState?.activeModels ?? {};
	const nextRevoked: Record<string, RevokedEntry> = {
		...(previousState?.revoked ?? {}),
	};

	for (const seed of overrides.seedRevoked) {
		const seedMatchesProvider =
			!seed.qualifiedId || seed.qualifiedId.startsWith(`${provider}/`);
		if (!seedMatchesProvider) continue;
		if (!nextRevoked[seed.id] && !prevActive[seed.id]) {
			nextRevoked[seed.id] = {
				...seed,
				looksFreeBySuffix: seed.looksFreeBySuffix || looksFreeBySuffix(seed.id),
			};
		}
	}

	const catalogById = new Map<string, NormalizedCatalogEntry>();
	for (const entry of catalog.entries) {
		catalogById.set(entry.id, entry);
	}

	const nextActive: Record<string, ActiveModelState> = {};
	const newEvents: ChangeEvent[] = [];
	const sortedEntries = [...catalog.entries].sort((a, b) => a.id.localeCompare(b.id));

	for (const entry of sortedEntries) {
		if (entry.free) {
			const classified = classifyModel(entry, overrides.models);
			const prev = prevActive[entry.id];
			const active: ActiveModelState = {
				...classified,
				status: "active",
				firstSeenAt: prev?.firstSeenAt ?? nowIso,
				lastSeenAt: nowIso,
				...(prev?.probes !== undefined ? { probes: prev.probes } : {}),
				...(prev?.health !== undefined ? { health: prev.health } : {}),
			};
			nextActive[entry.id] = active;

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
			} else if (nextRevoked[entry.id]) {
				const prior = nextRevoked[entry.id];
				delete nextRevoked[entry.id];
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
		if (prevActive[entry.id]) {
			nextRevoked[entry.id] = {
				id: entry.id,
				qualifiedId: entry.qualifiedId,
				reason: "flipped_paid",
				detectedAt: nowIso,
				looksFreeBySuffix: suffixTrap,
				note: suffixTrap
					? "Previously free model now marked non-free while keeping free-tier suffix."
					: "Previously free model is now marked non-free in catalog.",
			};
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
		} else if (suffixTrap && !nextRevoked[entry.id]) {
			nextRevoked[entry.id] = {
				id: entry.id,
				qualifiedId: entry.qualifiedId,
				reason: "flipped_paid",
				detectedAt: nowIso,
				looksFreeBySuffix: true,
				note: "Catalog marks model as non-free while ID carries a free-tier suffix.",
			};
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

	const prevIds = Object.keys(prevActive).sort();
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
			nextRevoked[id] = {
				id,
				qualifiedId: `${provider}/${id}`,
				reason: "removed_from_catalog",
				detectedAt: nowIso,
				looksFreeBySuffix: suffixTrap,
				note,
			};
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

	const mergedEvents = [...newEvents, ...(previousState?.events ?? [])]
		.sort((a, b) => {
			const dateCmp = b.detectedAt.localeCompare(a.detectedAt);
			return dateCmp !== 0 ? dateCmp : a.id.localeCompare(b.id);
		})
		.slice(0, maxEvents);

	const prevProfiles = previousState?.profiles ?? emptyProfiles();
	const nextProfiles = {
		"coding-agent": prevProfiles["coding-agent"].filter((id) => Boolean(nextActive[id])),
		"finance-json": prevProfiles["finance-json"].filter((id) => Boolean(nextActive[id])),
		"fast-chat": prevProfiles["fast-chat"].filter((id) => Boolean(nextActive[id])),
	};

	return {
		state: {
			provider,
			source: catalog.source,
			lastRunAt: nowIso,
			lastCatalogCount: catalog.entries.length,
			activeModels: nextActive,
			revoked: nextRevoked,
			profiles: nextProfiles,
			events: mergedEvents,
		},
		newEvents,
	};
}

export function computeConsumerDrift(
	consumers: readonly TrackedConsumer[],
	state: ProviderState,
	catalogById?: ReadonlyMap<string, NormalizedCatalogEntry>,
): ConsumerDriftReport[] {
	const reports: ConsumerDriftReport[] = [];

	for (const consumer of consumers) {
		if (consumer.provider !== state.provider) continue;

		const consumerSet = new Set(consumer.models);
		const stillFree: string[] = [];
		const flippedPaid: ConsumerDriftEntry[] = [];
		const missingFromCatalog: ConsumerDriftEntry[] = [];
		const flaggedNonIdeal: ConsumerDriftEntry[] = [];

		for (const id of consumer.models) {
			const active = state.activeModels[id];
			const revoked = state.revoked[id];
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

		const newFreeInCatalog = Object.values(state.activeModels)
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
