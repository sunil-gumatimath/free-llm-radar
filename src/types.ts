import type { ProviderName } from "./adapters/types";

export type ModelKind =
	| "chat"
	| "moderation"
	| "audio"
	| "image"
	| "embedding"
	| "video"
	| "router"
	| "unknown";

export type PrivacyTier = "standard" | "router" | "stealth" | "logged-upstream";

export type RevokedReason = "flipped_paid" | "removed_from_catalog";

export type FreeSource = "isFree" | "pricing";

export type ProfileName = "coding-agent" | "finance-json" | "fast-chat";

export type ChangeEventKind =
	| "added"
	| "removed"
	| "flipped_paid"
	| "reinstated"
	| "capability_changed"
	| "privacy_changed";

export interface KiloPricingRaw {
	prompt?: string | number | null;
	completion?: string | number | null;
	request?: string | number | null;
	image?: string | number | null;
	audio?: string | number | null;
	web_search?: string | number | null;
	internal_reasoning?: string | number | null;
	input_cache_read?: string | number | null;
	input_cache_write?: string | number | null;
	[key: string]: unknown;
}

export interface KiloCatalogModelRaw {
	id?: unknown;
	name?: unknown;
	description?: unknown;
	isFree?: unknown;
	mayTrainOnYourPrompts?: unknown;
	context_length?: unknown;
	max_completion_tokens?: unknown;
	supported_parameters?: unknown;
	pricing?: KiloPricingRaw | null;
	autoRouting?: { models?: unknown } | null;
	architecture?: {
		modality?: unknown;
		input_modalities?: unknown;
		output_modalities?: unknown;
		tokenizer?: unknown;
	} | null;
	top_provider?: {
		context_length?: unknown;
		max_completion_tokens?: unknown;
	} | null;
	[key: string]: unknown;
}

export interface AdvertisedCapabilities {
	tools: boolean;
	vision: boolean;
	reasoning?: boolean;
	reasoningEffort?: boolean;
	structuredOutputs?: boolean;
	responseFormat?: boolean;
	toolOnlyHint?: boolean;
	inputModalities: string[];
	outputModalities: string[];
	tokenizer?: string;
	mayTrainOnYourPrompts?: boolean;
	autoRoutingModels?: string[];
	supportedParameters: string[];
}

export interface NormalizedCatalogEntry {
	id: string;
	qualifiedId: string;
	name?: string;
	description?: string;
	free: boolean;
	freeSource: FreeSource;
	contextLength?: number;
	maxOutput?: number;
	advertised: AdvertisedCapabilities;
	rawIsFree?: boolean;
	hasZeroTokenPricing: boolean;
	hasNonZeroExtraPricing: boolean;
	pricingPresent?: boolean;
	hasPositiveTokenPricing?: boolean;
	invalidIsFree?: boolean;
}

export interface NormalizedCatalog {
	provider: ProviderName;
	source: string;
	entries: NormalizedCatalogEntry[];
}

export interface ModelOverride {
	kind?: ModelKind;
	privacyTier?: PrivacyTier;
	toolOnly?: boolean;
	notes?: string;
	tags?: string[];
}

export interface RevokedEntry {
	id: string;
	qualifiedId: string;
	reason: RevokedReason;
	detectedAt: string;
	looksFreeBySuffix: boolean;
	note?: string;
}

export interface OverridesFile {
	schemaVersion: 1;
	models: Record<string, ModelOverride>;
	seedRevoked: RevokedEntry[];
}

export interface ProbeOutcome {
	ok: boolean;
	latencyMs?: number;
	status?: number;
	abortStatus?: number;
	retryAfterMs?: number;
	rateLimitScope?: "account" | "model";
	abortedByGuard?: boolean;
	error?: string;
	score?: number;
	skipped?: boolean;
	skipReason?: string;
	details?: Record<string, unknown>;
}

export interface ReasoningProbeOutcome extends ProbeOutcome {
	supportedEfforts?: string[];
}

export interface ModelProbeSnapshot {
	lastProbedAt: string;
	chatText: ProbeOutcome;
	toolCall: ProbeOutcome;
	reasoningDisableable: ReasoningProbeOutcome;
	jsonExtraction: ProbeOutcome;
	financeMath: ProbeOutcome;
	vision?: ProbeOutcome;
}

export interface ProbeSample {
	at: string;
	ok: boolean;
	latencyMs?: number;
	status?: number;
	rateLimited: boolean;
	notFound: boolean;
	chatOk: boolean;
	toolOk: boolean;
	reasoningDisableableOk: boolean;
	jsonOk: boolean;
	mathOk: boolean;
	visionOk?: boolean;
}

export interface ModelHealthState {
	samples: ProbeSample[];
	consecutiveFailures: number;
	lastOkAt: string | null;
	lastProbedAt: string | null;
	lastFailedAt: string | null;
	lastFailureStatus: number | null;
	successRate7d: number | null;
	rateLimitHits7d: number | null;
	latencyP50Ms: number | null;
	latencyP95Ms: number | null;
}

export interface ClassifiedModel {
	id: string;
	qualifiedId: string;
	name?: string;
	kind: ModelKind;
	free: boolean;
	freeSource: FreeSource;
	privacyTier: PrivacyTier;
	toolOnly: boolean;
	contextLength?: number;
	maxOutput?: number;
	advertised: AdvertisedCapabilities;
	notes?: string;
	tags: string[];
}

export interface ActiveModelState extends ClassifiedModel {
	status: "active";
	description?: string;
	firstSeenAt: string;
	lastSeenAt: string;
	probes?: ModelProbeSnapshot | null;
	health?: ModelHealthState;
}

export interface ChangeEvent {
	id: string;
	kind: ChangeEventKind;
	provider: string;
	modelId: string;
	qualifiedId: string;
	detectedAt: string;
	summary: string;
	details?: Record<string, unknown>;
}

export interface ProviderProfiles {
	"coding-agent": string[];
	"finance-json": string[];
	"fast-chat": string[];
}

export interface ProviderState {
	provider: string;
	source: string;
	lastRunAt: string;
	lastCatalogCount: number;
	peakCatalogCount?: number;
	peakFreeCount?: number;
	activeModels: Record<string, ActiveModelState>;
	revoked: Record<string, RevokedEntry>;
	profiles?: ProviderProfiles;
	events: ChangeEvent[];
}

export interface RadarState {
	schemaVersion: 1;
	providers: Record<string, ProviderState>;
}

export interface HistorySnapshot {
	schemaVersion: 1;
	date: string;
	capturedAt: string;
	provider: string;
	source: string;
	catalogCount: number;
	freeIds: string[];
	revokedIds: string[];
	events: ChangeEvent[];
}

export interface PublishedHealth {
	firstSeenAt: string;
	lastSeenAt: string;
	lastProbedAt: string | null;
	successRate7d: number | null;
	rateLimitHits7d: number | null;
	latencyP50Ms: number | null;
	latencyP95Ms: number | null;
	consecutiveFailures: number;
	lastOkAt: string | null;
}

export interface PublishedModel {
	id: string;
	qualifiedId: string;
	name?: string;
	status: "active";
	kind: ModelKind;
	free: true;
	freeSource: FreeSource;
	privacyTier: PrivacyTier;
	toolOnly: boolean;
	contextLength?: number;
	maxOutput?: number;
	advertised: AdvertisedCapabilities;
	probes: ModelProbeSnapshot | null;
	health: PublishedHealth;
	notes?: string;
	tags: string[];
}

export interface ProviderOutput {
	schemaVersion: 1;
	provider: string;
	generatedAt: string;
	source: string;
	catalogCount: number;
	models: PublishedModel[];
	revoked: RevokedEntry[];
	profiles: ProviderProfiles;
}

export interface ProfileOutput {
	schemaVersion: 1;
	provider: string;
	profile: ProfileName;
	generatedAt: string;
	source: string;
	models: string[];
	entries: PublishedModel[];
}

export interface PublishedModelWithProvider extends PublishedModel {
	provider: string;
	profiles: ProfileName[];
}

export interface AllProvidersOutput {
	schemaVersion: 1;
	generatedAt: string;
	oldestProviderAt?: string;
	staleProviders?: string[];
	summary: {
		providerCount: number;
		activeFreeCount: number;
		uniqueFreeCount?: number;
		revokedCount: number;
		probeVerifiedCount: number;
	};
	providers: Record<string, ProviderOutput>;
	models: PublishedModelWithProvider[];
	revoked: Array<RevokedEntry & { provider: string }>;
	events: ChangeEvent[];
}

export interface BadgeEndpoint {
	schemaVersion: 1;
	label: string;
	message: string;
	color: string;
}

export interface TrackedConsumer {
	name: string;
	provider: string;
	verifiedAt: string;
	source: string;
	defaultModel: string;
	requireStandardPrivacy: boolean;
	models: string[];
}

export interface TrackedConsumersFile {
	schemaVersion: 1;
	consumers: TrackedConsumer[];
}

export interface ConsumerDriftEntry {
	id: string;
	note: string;
	paidCounterpartId?: string;
}

export interface ConsumerDriftReport {
	name: string;
	verifiedAt: string;
	source: string;
	defaultModel: string;
	defaultModelStatus: "ok" | "flipped_paid" | "missing" | "flagged";
	stillFree: string[];
	flippedPaid: ConsumerDriftEntry[];
	missingFromCatalog: ConsumerDriftEntry[];
	flaggedNonIdeal: ConsumerDriftEntry[];
	newFreeInCatalog: string[];
}
