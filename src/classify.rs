use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;

use crate::types::{
    AdvertisedCapabilities, ClassifiedModel, ModelKind, ModelOverride, NormalizedCatalogEntry,
    PrivacyTier,
};

static MODERATION_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)content[-_ ]?safety|safeguard|llama-guard|moderation").unwrap()
});
static AUDIO_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\blyria\b|\btts\b|\bwhisper\b|text-to-speech").unwrap());
static EMBEDDING_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)embed(?:ding|dings)?|rerank(?:er)?").unwrap());
static VIDEO_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)video[-_ ]?gen|text[-_ ]?to[-_ ]?video|image[-_ ]?to[-_ ]?video|img2vid|\b(?:sora|veo\d*|kling|wan\d|t2v|i2v)\b",
    )
    .unwrap()
});
static ROUTER_ID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(?:^|/|[-_])(?:auto|router)(?::|-|_|$)").unwrap());
static TOOL_ONLY_DESCRIPTION_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)never generates text|only returns? the tool|constrained to the tools|constrained decoding model",
    )
    .unwrap()
});
static LOGGED_UPSTREAM_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)not suitable for production or sensitive data|prompts may be logged by the upstream",
    )
    .unwrap()
});
static STEALTH_DESCRIPTION_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\banonymous\b.*\b(model|reasoning)\b").unwrap());
static FREE_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(:free|-free)$").unwrap());

pub fn looks_free_by_suffix(id: &str) -> bool {
    let lower = id.to_lowercase();
    lower.ends_with(":free") || lower.ends_with("-free")
}

pub fn strip_free_suffix(id: &str) -> String {
    FREE_SUFFIX_RE.replace(id, "").into_owned()
}

/// Look up an override, preferring the provider-qualified key (`"{provider}/{id}"`)
/// over bare `id` so per-provider overrides never leak across providers.
pub fn resolve_override<'a>(
    id: &str,
    qualified_id: &str,
    overrides: &'a IndexMap<String, ModelOverride>,
) -> Option<&'a ModelOverride> {
    overrides.get(qualified_id).or_else(|| overrides.get(id))
}

pub fn classify_kind(
    entry: &NormalizedCatalogEntry,
    override_entry: Option<&ModelOverride>,
) -> ModelKind {
    if let Some(kind) = override_entry.and_then(|o| o.kind) {
        return kind;
    }

    let id_lower = entry.id.to_lowercase();
    let out_mods: Vec<String> = entry
        .advertised
        .output_modalities
        .iter()
        .map(|m| m.trim().to_lowercase())
        .collect();
    let tokenizer = entry
        .advertised
        .tokenizer
        .as_deref()
        .map(|s| s.to_lowercase());

    if id_lower.starts_with("kilo-auto/")
        || id_lower == "openrouter/free"
        || id_lower.starts_with('~')
        || tokenizer.as_deref() == Some("router")
        || ROUTER_ID_PATTERN.is_match(&id_lower)
        || entry
            .advertised
            .auto_routing_models
            .as_ref()
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    {
        return ModelKind::Router;
    }

    if MODERATION_PATTERN.is_match(&entry.id) {
        return ModelKind::Moderation;
    }

    // Any non-text output modality classifies away from chat (even mixed modalities).
    if EMBEDDING_PATTERN.is_match(&entry.id)
        || out_mods
            .iter()
            .any(|m| m == "embedding" || m == "embeddings" || m == "vector")
    {
        return ModelKind::Embedding;
    }

    if VIDEO_PATTERN.is_match(&entry.id) || out_mods.iter().any(|m| m == "video") {
        return ModelKind::Video;
    }

    if AUDIO_PATTERN.is_match(&entry.id)
        || out_mods
            .iter()
            .any(|m| m == "audio" || m == "speech" || m == "music")
    {
        return ModelKind::Audio;
    }

    if out_mods.iter().any(|m| m == "image") {
        return ModelKind::Image;
    }

    if out_mods.iter().any(|m| m != "text") {
        return ModelKind::Unknown;
    }

    ModelKind::Chat
}

pub fn classify_privacy_tier(
    entry: &NormalizedCatalogEntry,
    kind: ModelKind,
    override_entry: Option<&ModelOverride>,
) -> PrivacyTier {
    let id_lower = entry.id.to_lowercase();
    let description = entry.description.as_deref().unwrap_or("");
    let trains_on_prompts = entry.advertised.may_train_on_your_prompts == Some(true);

    if let Some(tier) = override_entry.and_then(|o| o.privacy_tier) {
        // Never allow an override to mask explicit training disclosure as
        // "standard" or "router".
        if trains_on_prompts && matches!(tier, PrivacyTier::Standard | PrivacyTier::Router) {
            return PrivacyTier::LoggedUpstream;
        }
        return tier;
    }

    if id_lower.starts_with("stealth/") || STEALTH_DESCRIPTION_PATTERN.is_match(description) {
        return PrivacyTier::Stealth;
    }

    if trains_on_prompts
        || id_lower.starts_with("kilo-auto/")
        || LOGGED_UPSTREAM_PATTERN.is_match(description)
    {
        return PrivacyTier::LoggedUpstream;
    }

    if kind == ModelKind::Router {
        return PrivacyTier::Router;
    }

    PrivacyTier::Standard
}

pub fn detect_tool_only(
    entry: &NormalizedCatalogEntry,
    override_entry: Option<&ModelOverride>,
) -> bool {
    if let Some(tool_only) = override_entry.and_then(|o| o.tool_only) {
        return tool_only;
    }

    if let Some(desc) = entry.description.as_deref() {
        if TOOL_ONLY_DESCRIPTION_PATTERN.is_match(desc) {
            return true;
        }
    }

    let params: HashSet<&str> = entry
        .advertised
        .supported_parameters
        .iter()
        .map(|s| s.as_str())
        .collect();
    let has_tools = params.contains("tools") || params.contains("tool_choice");
    let has_text_generation_controls = params.contains("max_tokens")
        || params.contains("max_completion_tokens")
        || params.contains("temperature")
        || params.contains("top_p")
        || params.contains("stop");

    has_tools && !params.is_empty() && !has_text_generation_controls
}

pub fn derive_tags(
    advertised: &AdvertisedCapabilities,
    kind: ModelKind,
    privacy_tier: PrivacyTier,
    tool_only: bool,
    override_entry: Option<&ModelOverride>,
) -> Vec<String> {
    let mut tags: BTreeSet<String> = BTreeSet::new();
    if let Some(ov_tags) = override_entry.and_then(|o| o.tags.as_ref()) {
        for t in ov_tags {
            tags.insert(t.clone());
        }
    }
    if kind != ModelKind::Chat {
        tags.insert(kind.as_str().to_string());
    }
    if privacy_tier != PrivacyTier::Standard {
        tags.insert(privacy_tier.as_str().to_string());
    }
    if tool_only {
        tags.insert("tool-only".to_string());
    }
    if advertised.tools {
        tags.insert("tools".to_string());
    }
    if advertised.vision {
        tags.insert("vision".to_string());
    }
    if advertised.reasoning == Some(true) {
        tags.insert("reasoning".to_string());
    }
    if advertised.structured_outputs == Some(true) || advertised.response_format == Some(true) {
        tags.insert("structured-outputs".to_string());
    }
    tags.into_iter().collect()
}

pub fn classify_model(
    entry: &NormalizedCatalogEntry,
    overrides: &IndexMap<String, ModelOverride>,
) -> ClassifiedModel {
    let override_entry = resolve_override(&entry.id, &entry.qualified_id, overrides);
    let kind = classify_kind(entry, override_entry);
    let privacy_tier = classify_privacy_tier(entry, kind, override_entry);
    let tool_only = detect_tool_only(entry, override_entry);
    let tags = derive_tags(
        &entry.advertised,
        kind,
        privacy_tier,
        tool_only,
        override_entry,
    );

    let mut advertised = entry.advertised.clone();
    advertised.tool_only_hint = if tool_only { Some(true) } else { None };

    ClassifiedModel {
        id: entry.id.clone(),
        qualified_id: entry.qualified_id.clone(),
        name: entry.name.clone(),
        kind,
        free: entry.free,
        free_source: entry.free_source,
        privacy_tier,
        tool_only,
        context_length: entry.context_length,
        max_output: entry.max_output,
        advertised,
        notes: override_entry.and_then(|o| o.notes.clone()),
        tags,
    }
}
