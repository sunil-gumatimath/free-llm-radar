use std::cmp::Ordering;
use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::adapters::ProviderName;

/// Serialize an `f64` matching JavaScript `JSON.stringify` formatting:
/// whole numbers like `1.0` or `0.0` serialize as `1` or `0` instead of `1.0`/`0.0`.
pub fn serialize_js_number<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if value.is_finite()
        && value.fract() == 0.0
        && *value >= (i64::MIN as f64)
        && *value <= (i64::MAX as f64)
    {
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

pub fn serialize_opt_js_number<S>(value: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match value {
        Some(v) => serialize_js_number(v, serializer),
        None => serializer.serialize_none(),
    }
}

/// Parse an ISO-8601 timestamp (full RFC 3339 or `YYYY-MM-DD` date) to Unix ms.
pub fn parse_iso_ms(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp_millis());
    }
    if trimmed.len() == 10 {
        if let Ok(date) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
            return date
                .and_hms_opt(0, 0, 0)
                .map(|dt| dt.and_utc().timestamp_millis());
        }
    }
    None
}

/// Format current UTC time matching JS `new Date().toISOString()` (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn now_iso_utc() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Format an ISO timestamp as an RFC 2822 GMT string matching JS `Date.prototype.toUTCString()`.
pub fn format_utc_http_date(iso: &str) -> String {
    if let Some(ms) = parse_iso_ms(iso) {
        if let Some(dt) = DateTime::from_timestamp_millis(ms) {
            return dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string();
        }
    }
    "Invalid Date".to_string()
}

/// Approximate UCA/ICU en-US `String.prototype.localeCompare` ordering for ASCII
/// identifiers (punctuation/symbols before digits before case-insensitive letters,
/// lowercase before uppercase on tie). Matches JS `localeCompare` ordering of
/// model IDs like `~recursive/flint-latest:free` < `kilo-auto/free` and
/// `nemotron-3-nano` < `nemotron-3.5-lightning`.
pub fn locale_cmp(a: &str, b: &str) -> Ordering {
    fn primary_key(c: char) -> (u8, u32) {
        match c {
            // Whitespace & control
            c if c.is_control() || c.is_whitespace() => (0, c as u32),
            // UCA punctuation/symbol order relevant to model IDs
            '_' => (1, 1),
            '-' => (1, 2),
            ',' => (1, 3),
            ';' => (1, 4),
            ':' => (1, 5),
            '!' => (1, 6),
            '?' => (1, 7),
            '.' => (1, 8),
            '\'' => (1, 9),
            '"' => (1, 10),
            '(' => (1, 11),
            ')' => (1, 12),
            '[' => (1, 13),
            ']' => (1, 14),
            '{' => (1, 15),
            '}' => (1, 16),
            '@' => (1, 17),
            '*' => (1, 18),
            '/' => (1, 19),
            '\\' => (1, 20),
            '&' => (1, 21),
            '#' => (1, 22),
            '%' => (1, 23),
            '`' => (1, 24),
            '^' => (1, 25),
            '+' => (1, 26),
            '<' => (1, 27),
            '=' => (1, 28),
            '>' => (1, 29),
            '|' => (1, 30),
            '~' => (1, 31),
            '$' => (1, 32),
            '0'..='9' => (2, (c as u32) - ('0' as u32)),
            'a'..='z' => (3, (c as u32) - ('a' as u32)),
            'A'..='Z' => (3, (c as u32) - ('A' as u32)),
            _ => (4, c.to_lowercase().next().unwrap_or(c) as u32),
        }
    }

    let mut iter_a = a.chars();
    let mut iter_b = b.chars();
    loop {
        match (iter_a.next(), iter_b.next()) {
            (Some(ca), Some(cb)) => {
                let ord = primary_key(ca).cmp(&primary_key(cb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => break,
        }
    }
    // Secondary tie-breaker: lowercase before uppercase (matches en-US localeCompare)
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            let la = ca.is_uppercase();
            let lb = cb.is_uppercase();
            if la != lb {
                return la.cmp(&lb);
            }
            return ca.cmp(&cb);
        }
    }
    Ordering::Equal
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelKind {
    Chat,
    Moderation,
    Audio,
    Image,
    Embedding,
    Video,
    Router,
    Unknown,
}

impl ModelKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelKind::Chat => "chat",
            ModelKind::Moderation => "moderation",
            ModelKind::Audio => "audio",
            ModelKind::Image => "image",
            ModelKind::Embedding => "embedding",
            ModelKind::Video => "video",
            ModelKind::Router => "router",
            ModelKind::Unknown => "unknown",
        }
    }
}

impl std::fmt::Display for ModelKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PrivacyTier {
    #[serde(rename = "standard")]
    Standard,
    #[serde(rename = "router")]
    Router,
    #[serde(rename = "stealth")]
    Stealth,
    #[serde(rename = "logged-upstream")]
    LoggedUpstream,
}

impl PrivacyTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            PrivacyTier::Standard => "standard",
            PrivacyTier::Router => "router",
            PrivacyTier::Stealth => "stealth",
            PrivacyTier::LoggedUpstream => "logged-upstream",
        }
    }

    pub fn strictness(&self) -> u8 {
        match self {
            PrivacyTier::Standard => 0,
            PrivacyTier::Router => 1,
            PrivacyTier::LoggedUpstream => 2,
            PrivacyTier::Stealth => 3,
        }
    }
}

impl std::fmt::Display for PrivacyTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RevokedReason {
    #[serde(rename = "flipped_paid")]
    FlippedPaid,
    #[serde(rename = "removed_from_catalog")]
    RemovedFromCatalog,
}

impl RevokedReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            RevokedReason::FlippedPaid => "flipped_paid",
            RevokedReason::RemovedFromCatalog => "removed_from_catalog",
        }
    }
}

impl std::fmt::Display for RevokedReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FreeSource {
    #[serde(rename = "isFree")]
    IsFree,
    #[serde(rename = "pricing")]
    Pricing,
}

impl FreeSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            FreeSource::IsFree => "isFree",
            FreeSource::Pricing => "pricing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ProfileName {
    #[serde(rename = "coding-agent")]
    CodingAgent,
    #[serde(rename = "finance-json")]
    FinanceJson,
    #[serde(rename = "fast-chat")]
    FastChat,
}

impl ProfileName {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProfileName::CodingAgent => "coding-agent",
            ProfileName::FinanceJson => "finance-json",
            ProfileName::FastChat => "fast-chat",
        }
    }
}

impl std::fmt::Display for ProfileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChangeEventKind {
    #[serde(rename = "added")]
    Added,
    #[serde(rename = "removed")]
    Removed,
    #[serde(rename = "flipped_paid")]
    FlippedPaid,
    #[serde(rename = "reinstated")]
    Reinstated,
    #[serde(rename = "capability_changed")]
    CapabilityChanged,
    #[serde(rename = "privacy_changed")]
    PrivacyChanged,
}

impl ChangeEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChangeEventKind::Added => "added",
            ChangeEventKind::Removed => "removed",
            ChangeEventKind::FlippedPaid => "flipped_paid",
            ChangeEventKind::Reinstated => "reinstated",
            ChangeEventKind::CapabilityChanged => "capability_changed",
            ChangeEventKind::PrivacyChanged => "privacy_changed",
        }
    }
}

impl std::fmt::Display for ChangeEventKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AdvertisedCapabilities {
    pub tools: bool,
    pub vision: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_outputs: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<bool>,
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokenizer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub may_train_on_your_prompts: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_routing_models: Option<Vec<String>>,
    pub supported_parameters: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_only_hint: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedCatalogEntry {
    pub id: String,
    pub qualified_id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub free: bool,
    pub free_source: FreeSource,
    pub context_length: Option<u64>,
    pub max_output: Option<u64>,
    pub advertised: AdvertisedCapabilities,
    pub raw_is_free: Option<bool>,
    pub has_zero_token_pricing: bool,
    pub has_non_zero_extra_pricing: bool,
    pub pricing_present: Option<bool>,
    pub has_positive_token_pricing: Option<bool>,
    pub invalid_is_free: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedCatalog {
    pub provider: ProviderName,
    pub source: String,
    pub entries: Vec<NormalizedCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ModelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ModelKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy_tier: Option<PrivacyTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokedEntry {
    pub id: String,
    pub qualified_id: String,
    pub reason: RevokedReason,
    pub detected_at: String,
    pub looks_free_by_suffix: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedRevokedEntry {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub qualified_id: Option<String>,
    pub reason: RevokedReason,
    pub detected_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub looks_free_by_suffix: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverridesFile {
    pub schema_version: u32,
    #[serde(default)]
    pub models: IndexMap<String, ModelOverride>,
    #[serde(default)]
    pub seed_revoked: Vec<SeedRevokedEntry>,
}

impl Default for OverridesFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            models: IndexMap::new(),
            seed_revoked: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RateLimitScope {
    Account,
    Model,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProbeOutcome {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub abort_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limit_scope: Option<RateLimitScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aborted_by_guard: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_opt_js_number",
        default
    )]
    pub score: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningProbeOutcome {
    #[serde(flatten)]
    pub base: ProbeOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_efforts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort_rate_limited: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort_not_found: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbeSnapshot {
    pub last_probed_at: String,
    pub chat_text: ProbeOutcome,
    pub tool_call: ProbeOutcome,
    pub reasoning_disableable: ReasoningProbeOutcome,
    pub json_extraction: ProbeOutcome,
    pub finance_math: ProbeOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<ProbeOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeSample {
    pub at: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    pub rate_limited: bool,
    pub not_found: bool,
    pub chat_ok: bool,
    pub tool_ok: bool,
    pub reasoning_disableable_ok: bool,
    pub json_ok: bool,
    pub math_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision_ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub finance_probes_skipped_429: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelHealthState {
    pub samples: Vec<ProbeSample>,
    pub consecutive_failures: u64,
    pub last_ok_at: Option<String>,
    pub last_probed_at: Option<String>,
    pub last_failed_at: Option<String>,
    pub last_failure_status: Option<u16>,
    #[serde(serialize_with = "serialize_opt_js_number", default)]
    pub success_rate_7d: Option<f64>,
    pub rate_limit_hits_7d: Option<u64>,
    pub latency_p50_ms: Option<u64>,
    pub latency_p95_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedModel {
    pub id: String,
    pub qualified_id: String,
    pub name: Option<String>,
    pub kind: ModelKind,
    pub free: bool,
    pub free_source: FreeSource,
    pub privacy_tier: PrivacyTier,
    pub tool_only: bool,
    pub context_length: Option<u64>,
    pub max_output: Option<u64>,
    pub advertised: AdvertisedCapabilities,
    pub notes: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveModelState {
    pub id: String,
    pub qualified_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub kind: ModelKind,
    pub free: bool,
    pub free_source: FreeSource,
    pub privacy_tier: PrivacyTier,
    pub tool_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    pub advertised: AdvertisedCapabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub first_seen_at: String,
    pub last_seen_at: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub probes: Option<ModelProbeSnapshot>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub health: Option<ModelHealthState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEvent {
    pub id: String,
    pub kind: ChangeEventKind,
    pub provider: String,
    pub model_id: String,
    pub qualified_id: String,
    pub detected_at: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<IndexMap<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProviderProfiles {
    #[serde(rename = "coding-agent")]
    pub coding_agent: Vec<String>,
    #[serde(rename = "finance-json")]
    pub finance_json: Vec<String>,
    #[serde(rename = "fast-chat")]
    pub fast_chat: Vec<String>,
}

impl ProviderProfiles {
    pub fn get(&self, profile: ProfileName) -> &[String] {
        match profile {
            ProfileName::CodingAgent => &self.coding_agent,
            ProfileName::FinanceJson => &self.finance_json,
            ProfileName::FastChat => &self.fast_chat,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderState {
    pub provider: String,
    pub source: String,
    pub last_run_at: String,
    pub last_catalog_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_catalog_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peak_free_count: Option<u64>,
    pub active_models: IndexMap<String, ActiveModelState>,
    pub revoked: IndexMap<String, RevokedEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profiles: Option<ProviderProfiles>,
    pub events: Vec<ChangeEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RadarState {
    pub schema_version: u32,
    pub providers: IndexMap<String, ProviderState>,
}

impl Default for RadarState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            providers: IndexMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySnapshot {
    pub schema_version: u32,
    pub date: String,
    pub captured_at: String,
    pub provider: String,
    pub source: String,
    pub catalog_count: u64,
    pub free_ids: Vec<String>,
    pub revoked_ids: Vec<String>,
    pub events: Vec<ChangeEvent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedHealth {
    pub first_seen_at: String,
    pub last_seen_at: String,
    pub last_probed_at: Option<String>,
    #[serde(serialize_with = "serialize_opt_js_number", default)]
    pub success_rate_7d: Option<f64>,
    pub rate_limit_hits_7d: Option<u64>,
    pub latency_p50_ms: Option<u64>,
    pub latency_p95_ms: Option<u64>,
    pub consecutive_failures: u64,
    pub last_ok_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedModel {
    pub id: String,
    pub qualified_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub status: String,
    pub kind: ModelKind,
    pub free: bool,
    pub free_source: FreeSource,
    pub privacy_tier: PrivacyTier,
    pub tool_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    pub advertised: AdvertisedCapabilities,
    pub probes: Option<ModelProbeSnapshot>,
    pub health: PublishedHealth,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderOutput {
    pub schema_version: u32,
    pub provider: String,
    pub generated_at: String,
    pub source: String,
    pub catalog_count: u64,
    pub models: Vec<PublishedModel>,
    pub revoked: Vec<RevokedEntry>,
    pub profiles: ProviderProfiles,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileOutput {
    pub schema_version: u32,
    pub provider: String,
    pub profile: ProfileName,
    pub generated_at: String,
    pub source: String,
    pub models: Vec<String>,
    pub entries: Vec<PublishedModel>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublishedModelWithProvider {
    #[serde(flatten)]
    pub model: PublishedModel,
    pub provider: String,
    pub profiles: Vec<ProfileName>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokedEntryWithProvider {
    #[serde(flatten)]
    pub entry: RevokedEntry,
    pub provider: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllProvidersSummary {
    pub provider_count: usize,
    pub active_free_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unique_free_count: Option<usize>,
    pub revoked_count: usize,
    pub probe_verified_count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllProvidersOutput {
    pub schema_version: u32,
    pub generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oldest_provider_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_providers: Option<Vec<String>>,
    pub summary: AllProvidersSummary,
    pub providers: IndexMap<String, ProviderOutput>,
    pub models: Vec<PublishedModelWithProvider>,
    pub revoked: Vec<RevokedEntryWithProvider>,
    pub events: Vec<ChangeEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BadgeEndpoint {
    pub schema_version: u32,
    pub label: String,
    pub message: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedConsumer {
    pub name: String,
    pub provider: String,
    pub verified_at: String,
    pub source: String,
    pub default_model: String,
    pub require_standard_privacy: bool,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedConsumersFile {
    pub schema_version: u32,
    pub consumers: Vec<TrackedConsumer>,
}

impl Default for TrackedConsumersFile {
    fn default() -> Self {
        Self {
            schema_version: 1,
            consumers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerDriftEntry {
    pub id: String,
    pub note: String,
    pub paid_counterpart_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultModelStatus {
    Ok,
    FlippedPaid,
    Missing,
    Flagged,
}

impl DefaultModelStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DefaultModelStatus::Ok => "ok",
            DefaultModelStatus::FlippedPaid => "flipped_paid",
            DefaultModelStatus::Missing => "missing",
            DefaultModelStatus::Flagged => "flagged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsumerDriftReport {
    pub name: String,
    pub verified_at: String,
    pub source: String,
    pub default_model: String,
    pub default_model_status: DefaultModelStatus,
    pub still_free: Vec<String>,
    pub flipped_paid: Vec<ConsumerDriftEntry>,
    pub missing_from_catalog: Vec<ConsumerDriftEntry>,
    pub flagged_non_ideal: Vec<ConsumerDriftEntry>,
    pub new_free_in_catalog: Vec<String>,
}
