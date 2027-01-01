use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{bail, Result};
use regex::Regex;
use serde_json::{Map, Value};

use crate::adapters::shared::is_reserved_id;
use crate::config::validate_service_url;
use crate::profiles::PROFILE_NAMES;
use crate::state::{assert_safe_provider_name, read_json_value};
use crate::types::{parse_iso_ms, AllProvidersOutput, ProfileOutput, ProviderOutput};

static HTTP_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").unwrap());
static SCHEME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").unwrap());
static FIXTURE_SCHEME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^fixture://").unwrap());

pub(crate) const VALID_KINDS: &[&str] = &[
    "chat",
    "moderation",
    "audio",
    "image",
    "embedding",
    "video",
    "router",
    "unknown",
];
pub(crate) const VALID_PRIVACY: &[&str] = &["standard", "router", "stealth", "logged-upstream"];
pub(crate) const VALID_FREE_SOURCES: &[&str] = &["isFree", "pricing"];
pub(crate) const VALID_REVOKED_REASONS: &[&str] = &["flipped_paid", "removed_from_catalog"];
pub(crate) const VALID_EVENT_KINDS: &[&str] = &[
    "added",
    "removed",
    "flipped_paid",
    "reinstated",
    "capability_changed",
    "privacy_changed",
];
pub(crate) const VALID_PROFILES: &[&str] = &["coding-agent", "finance-json", "fast-chat"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationResult {
    pub ok: bool,
    pub errors: Vec<String>,
}

fn is_non_empty_string(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
}

pub(crate) fn is_iso_date(value: Option<&Value>) -> bool {
    value
        .and_then(|v| v.as_str())
        .and_then(parse_iso_ms)
        .is_some()
}

pub(crate) fn is_string_array(value: Option<&Value>) -> bool {
    value
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().all(|v| v.is_string()))
        .unwrap_or(false)
}

pub(crate) fn is_finite_non_neg(value: Option<&Value>) -> bool {
    value
        .and_then(|v| v.as_f64())
        .map(|f| f.is_finite() && f >= 0.0)
        .unwrap_or(false)
}

pub(crate) fn is_safe_source_string(source: &str) -> bool {
    if source.trim().is_empty() {
        return false;
    }
    if HTTP_SCHEME_RE.is_match(source) {
        return validate_service_url(source, "source").is_ok();
    }
    if SCHEME_RE.is_match(source) && !FIXTURE_SCHEME_RE.is_match(source) {
        return false;
    }
    true
}

fn validate_source_field(value: Option<&Value>, path: &str, errors: &mut Vec<String>) {
    let Some(s) = is_non_empty_string(value) else {
        errors.push(format!("{path}: expected non-empty string"));
        return;
    };
    if HTTP_SCHEME_RE.is_match(s) {
        if let Err(err) = validate_service_url(s, path) {
            errors.push(format!("{path}: {err}"));
        }
        return;
    }
    if !is_safe_source_string(s) {
        errors.push(format!(r#"{path}: unsafe source scheme "{s}""#));
    }
}

pub(crate) fn validate_probe_outcome(value: Option<&Value>, path: &str, errors: &mut Vec<String>) {
    let Some(obj) = value.and_then(|v| v.as_object()) else {
        errors.push(format!("{path}: expected object"));
        return;
    };
    if !matches!(obj.get("ok"), Some(Value::Bool(_))) {
        errors.push(format!("{path}.ok: expected boolean"));
    }
    if let Some(lat) = obj.get("latencyMs") {
        if !is_finite_non_neg(Some(lat)) {
            errors.push(format!(
                "{path}.latencyMs: expected non-negative finite number"
            ));
        }
    }
    if let Some(score) = obj.get("score") {
        let valid = score
            .as_f64()
            .map(|f| f.is_finite() && (0.0..=1.0).contains(&f))
            .unwrap_or(false);
        if !valid {
            errors.push(format!("{path}.score: expected number in [0, 1]"));
        }
    }
}

fn validate_published_model(
    value: &Value,
    path: &str,
    errors: &mut Vec<String>,
    expected_provider: Option<&str>,
) -> (Option<String>, bool) {
    let Some(obj) = value.as_object() else {
        errors.push(format!("{path}: expected object"));
        return (None, false);
    };
    let id = is_non_empty_string(obj.get("id")).map(|s| s.to_string());
    match id.as_deref() {
        None => errors.push(format!("{path}.id: expected non-empty string")),
        Some(i) if is_reserved_id(i) => {
            errors.push(format!(r#"{path}.id: reserved ID "{i}" is forbidden"#));
        }
        _ => {}
    }
    match is_non_empty_string(obj.get("qualifiedId")) {
        None => errors.push(format!("{path}.qualifiedId: expected non-empty string")),
        Some(q) => {
            if let (Some(prov), Some(ref i)) = (expected_provider, &id) {
                let expected = format!("{prov}/{i}");
                if q != expected {
                    errors.push(format!(
                        r#"{path}.qualifiedId: expected "{expected}", got "{q}""#
                    ));
                }
            }
        }
    }
    if obj.get("status").and_then(|v| v.as_str()) != Some("active") {
        errors.push(format!(r#"{path}.status: expected "active""#));
    }
    if let Some(v) = obj.get("name") {
        if !v.is_string() {
            errors.push(format!("{path}.name: expected string"));
        }
    }
    if let Some(v) = obj.get("notes") {
        if !v.is_string() {
            errors.push(format!("{path}.notes: expected string"));
        }
    }
    if !obj
        .get("kind")
        .and_then(|v| v.as_str())
        .map(|k| VALID_KINDS.contains(&k))
        .unwrap_or(false)
    {
        errors.push(format!(
            r#"{path}.kind: invalid value "{}""#,
            obj.get("kind")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "undefined".to_string())
        ));
    }
    if obj.get("free").and_then(|v| v.as_bool()) != Some(true) {
        errors.push(format!("{path}.free: expected true"));
    }
    if !obj
        .get("freeSource")
        .and_then(|v| v.as_str())
        .map(|f| VALID_FREE_SOURCES.contains(&f))
        .unwrap_or(false)
    {
        errors.push(format!(
            r#"{path}.freeSource: invalid value "{}""#,
            obj.get("freeSource")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "undefined".to_string())
        ));
    }
    match obj.get("privacyTier").and_then(|v| v.as_str()) {
        Some(p) if VALID_PRIVACY.contains(&p) => {
            if let Some(adv) = obj.get("advertised").and_then(|v| v.as_object()) {
                if adv.get("mayTrainOnYourPrompts").and_then(|v| v.as_bool()) == Some(true)
                    && (p == "standard" || p == "router")
                {
                    errors.push(format!(
                        r#"{path}.privacyTier: "{p}" contradicts advertised.mayTrainOnYourPrompts=true"#
                    ));
                }
            }
        }
        _ => {
            errors.push(format!(
                r#"{path}.privacyTier: invalid value "{}""#,
                obj.get("privacyTier")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "undefined".to_string())
            ));
        }
    }
    if !matches!(obj.get("toolOnly"), Some(Value::Bool(_))) {
        errors.push(format!("{path}.toolOnly: expected boolean"));
    }

    match obj.get("advertised").and_then(|v| v.as_object()) {
        None => errors.push(format!("{path}.advertised: expected object")),
        Some(adv) => {
            if !matches!(adv.get("tools"), Some(Value::Bool(_))) {
                errors.push(format!("{path}.advertised.tools: expected boolean"));
            }
            if !matches!(adv.get("vision"), Some(Value::Bool(_))) {
                errors.push(format!("{path}.advertised.vision: expected boolean"));
            }
            if !is_string_array(adv.get("inputModalities")) {
                errors.push(format!(
                    "{path}.advertised.inputModalities: expected string[]"
                ));
            }
            if !is_string_array(adv.get("outputModalities")) {
                errors.push(format!(
                    "{path}.advertised.outputModalities: expected string[]"
                ));
            }
            if !is_string_array(adv.get("supportedParameters")) {
                errors.push(format!(
                    "{path}.advertised.supportedParameters: expected string[]"
                ));
            }
            for key in [
                "reasoning",
                "reasoningEffort",
                "structuredOutputs",
                "responseFormat",
                "toolOnlyHint",
                "mayTrainOnYourPrompts",
            ] {
                if let Some(v) = adv.get(key) {
                    if !v.is_boolean() {
                        errors.push(format!("{path}.advertised.{key}: expected boolean"));
                    }
                }
            }
            if let Some(v) = adv.get("tokenizer") {
                if !v.is_string() {
                    errors.push(format!("{path}.advertised.tokenizer: expected string"));
                }
            }
            if let Some(v) = adv.get("autoRoutingModels") {
                if !is_string_array(Some(v)) {
                    errors.push(format!(
                        "{path}.advertised.autoRoutingModels: expected string[]"
                    ));
                }
            }
        }
    }

    let has_probes = matches!(obj.get("probes"), Some(v) if !v.is_null());
    if has_probes {
        match obj.get("probes").and_then(|v| v.as_object()) {
            None => errors.push(format!("{path}.probes: expected object or null")),
            Some(probes) => {
                if !is_iso_date(probes.get("lastProbedAt")) {
                    errors.push(format!("{path}.probes.lastProbedAt: expected ISO date"));
                }
                for key in [
                    "chatText",
                    "toolCall",
                    "reasoningDisableable",
                    "jsonExtraction",
                    "financeMath",
                ] {
                    validate_probe_outcome(
                        probes.get(key),
                        &format!("{path}.probes.{key}"),
                        errors,
                    );
                }
                if let Some(vision) = probes.get("vision") {
                    validate_probe_outcome(Some(vision), &format!("{path}.probes.vision"), errors);
                }
            }
        }
    }

    match obj.get("health").and_then(|v| v.as_object()) {
        None => errors.push(format!("{path}.health: expected object")),
        Some(health) => {
            if !is_iso_date(health.get("firstSeenAt")) {
                errors.push(format!("{path}.health.firstSeenAt: expected ISO date"));
            }
            if !is_iso_date(health.get("lastSeenAt")) {
                errors.push(format!("{path}.health.lastSeenAt: expected ISO date"));
            }
            if let Some(v) = health.get("lastProbedAt") {
                if !v.is_null() && !is_iso_date(Some(v)) {
                    errors.push(format!(
                        "{path}.health.lastProbedAt: expected ISO date or null"
                    ));
                }
            } else {
                errors.push(format!(
                    "{path}.health.lastProbedAt: expected ISO date or null"
                ));
            }
            if let Some(v) = health.get("lastOkAt") {
                if !v.is_null() && !is_iso_date(Some(v)) {
                    errors.push(format!("{path}.health.lastOkAt: expected ISO date or null"));
                }
            } else {
                errors.push(format!("{path}.health.lastOkAt: expected ISO date or null"));
            }
            if !is_finite_non_neg(health.get("consecutiveFailures")) {
                errors.push(format!(
                    "{path}.health.consecutiveFailures: expected non-negative number"
                ));
            }
            match health.get("successRate7d") {
                Some(Value::Null) => {}
                Some(v) => {
                    let ok = v
                        .as_f64()
                        .map(|f| f.is_finite() && (0.0..=1.0).contains(&f))
                        .unwrap_or(false);
                    if !ok {
                        errors.push(format!(
                            "{path}.health.successRate7d: expected number in [0, 1] or null"
                        ));
                    }
                }
                None => errors.push(format!(
                    "{path}.health.successRate7d: expected number in [0, 1] or null"
                )),
            }
            match health.get("rateLimitHits7d") {
                Some(Value::Null) => {}
                Some(v) if is_finite_non_neg(Some(v)) => {}
                _ => errors.push(format!(
                    "{path}.health.rateLimitHits7d: expected non-negative finite number or null"
                )),
            }
            let p50 = health.get("latencyP50Ms");
            let p95 = health.get("latencyP95Ms");
            match p50 {
                Some(Value::Null) => {}
                Some(v) if is_finite_non_neg(Some(v)) => {}
                _ => errors.push(format!(
                    "{path}.health.latencyP50Ms: expected non-negative finite number or null"
                )),
            }
            match p95 {
                Some(Value::Null) => {}
                Some(v) if is_finite_non_neg(Some(v)) => {}
                _ => errors.push(format!(
                    "{path}.health.latencyP95Ms: expected non-negative finite number or null"
                )),
            }
            if let (Some(a), Some(b)) = (p50.and_then(|v| v.as_f64()), p95.and_then(|v| v.as_f64()))
            {
                if b < a {
                    errors.push(format!(
                        "{path}.health.latencyP95Ms: must be >= latencyP50Ms"
                    ));
                }
            }
        }
    }

    if !is_string_array(obj.get("tags")) {
        errors.push(format!("{path}.tags: expected string[]"));
    }

    (id, has_probes)
}

fn validate_revoked_entry(
    value: &Value,
    path: &str,
    errors: &mut Vec<String>,
    expected_provider: Option<&str>,
) -> Option<String> {
    let Some(obj) = value.as_object() else {
        errors.push(format!("{path}: expected object"));
        return None;
    };
    let id = is_non_empty_string(obj.get("id")).map(|s| s.to_string());
    match id.as_deref() {
        None => errors.push(format!("{path}.id: expected non-empty string")),
        Some(i) if is_reserved_id(i) => {
            errors.push(format!(r#"{path}.id: reserved ID "{i}" is forbidden"#));
        }
        _ => {}
    }
    match is_non_empty_string(obj.get("qualifiedId")) {
        None => errors.push(format!("{path}.qualifiedId: expected non-empty string")),
        Some(q) => {
            if let (Some(prov), Some(ref i)) = (expected_provider, &id) {
                let expected = format!("{prov}/{i}");
                if q != expected {
                    errors.push(format!(
                        r#"{path}.qualifiedId: expected "{expected}", got "{q}""#
                    ));
                }
            }
        }
    }
    if !obj
        .get("reason")
        .and_then(|v| v.as_str())
        .map(|r| VALID_REVOKED_REASONS.contains(&r))
        .unwrap_or(false)
    {
        errors.push(format!(
            r#"{path}.reason: invalid value "{}""#,
            obj.get("reason")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "undefined".to_string())
        ));
    }
    if !is_iso_date(obj.get("detectedAt")) {
        errors.push(format!("{path}.detectedAt: expected ISO date"));
    }
    if !matches!(obj.get("looksFreeBySuffix"), Some(Value::Bool(_))) {
        errors.push(format!("{path}.looksFreeBySuffix: expected boolean"));
    }
    if let Some(v) = obj.get("note") {
        if !v.is_string() {
            errors.push(format!("{path}.note: expected string"));
        }
    }
    id
}

fn validate_change_event(value: &Value, path: &str, errors: &mut Vec<String>) {
    let Some(obj) = value.as_object() else {
        errors.push(format!("{path}: expected object"));
        return;
    };
    if is_non_empty_string(obj.get("id")).is_none() {
        errors.push(format!("{path}.id: expected non-empty string"));
    }
    if !obj
        .get("kind")
        .and_then(|v| v.as_str())
        .map(|k| VALID_EVENT_KINDS.contains(&k))
        .unwrap_or(false)
    {
        errors.push(format!(
            r#"{path}.kind: invalid value "{}""#,
            obj.get("kind")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "undefined".to_string())
        ));
    }
    if is_non_empty_string(obj.get("provider")).is_none() {
        errors.push(format!("{path}.provider: expected non-empty string"));
    }
    if is_non_empty_string(obj.get("modelId")).is_none() {
        errors.push(format!("{path}.modelId: expected non-empty string"));
    }
    if is_non_empty_string(obj.get("qualifiedId")).is_none() {
        errors.push(format!("{path}.qualifiedId: expected non-empty string"));
    }
    if !is_iso_date(obj.get("detectedAt")) {
        errors.push(format!("{path}.detectedAt: expected ISO date"));
    }
    if is_non_empty_string(obj.get("summary")).is_none() {
        errors.push(format!("{path}.summary: expected non-empty string"));
    }
}

pub fn validate_provider_output(data: &Value, prefix: &str) -> ValidationResult {
    let mut errors = Vec::new();
    let Some(obj) = data.as_object() else {
        return ValidationResult {
            ok: false,
            errors: vec![format!("{prefix}: expected object")],
        };
    };

    if obj.get("schemaVersion").and_then(|v| v.as_u64()) != Some(1) {
        errors.push(format!("{prefix}.schemaVersion: expected 1"));
    }
    let mut provider_name: Option<String> = None;
    match is_non_empty_string(obj.get("provider")) {
        None => errors.push(format!("{prefix}.provider: expected non-empty string")),
        Some(p) => match assert_safe_provider_name(p) {
            Ok(()) => provider_name = Some(p.to_string()),
            Err(err) => errors.push(format!("{prefix}.provider: {err}")),
        },
    }
    if !is_iso_date(obj.get("generatedAt")) {
        errors.push(format!("{prefix}.generatedAt: expected ISO date"));
    }
    validate_source_field(obj.get("source"), &format!("{prefix}.source"), &mut errors);
    let catalog_ok = obj
        .get("catalogCount")
        .and_then(|v| v.as_f64())
        .map(|f| f.is_finite() && f > 0.0)
        .unwrap_or(false);
    if !catalog_ok {
        errors.push(format!("{prefix}.catalogCount: expected positive number"));
    }

    let mut active_ids = HashSet::new();
    match obj.get("models").and_then(|v| v.as_array()) {
        None => errors.push(format!("{prefix}.models: expected array")),
        Some(arr) => {
            if arr.is_empty() {
                errors.push(format!("{prefix}.models: must not be empty"));
            }
            for (i, m) in arr.iter().enumerate() {
                let (id, _) = validate_published_model(
                    m,
                    &format!("{prefix}.models[{i}]"),
                    &mut errors,
                    provider_name.as_deref(),
                );
                if let Some(id) = id {
                    if !active_ids.insert(id.clone()) {
                        errors.push(format!(
                            r#"{prefix}.models[{i}].id: duplicate model ID "{id}""#
                        ));
                    }
                }
            }
        }
    }

    let mut revoked_ids = HashSet::new();
    match obj.get("revoked").and_then(|v| v.as_array()) {
        None => errors.push(format!("{prefix}.revoked: expected array")),
        Some(arr) => {
            for (i, r) in arr.iter().enumerate() {
                if let Some(id) = validate_revoked_entry(
                    r,
                    &format!("{prefix}.revoked[{i}]"),
                    &mut errors,
                    provider_name.as_deref(),
                ) {
                    if !revoked_ids.insert(id.clone()) {
                        errors.push(format!(
                            r#"{prefix}.revoked[{i}].id: duplicate revoked ID "{id}""#
                        ));
                    }
                    if active_ids.contains(&id) {
                        errors.push(format!(
                            r#"{prefix}.revoked[{i}].id: "{id}" is both active and revoked"#
                        ));
                    }
                }
            }
        }
    }

    match obj.get("profiles").and_then(|v| v.as_object()) {
        None => errors.push(format!("{prefix}.profiles: expected object")),
        Some(profiles) => {
            for profile in VALID_PROFILES {
                let list_val = profiles.get(*profile);
                if !is_string_array(list_val) {
                    errors.push(format!("{prefix}.profiles.{profile}: expected string[]"));
                } else {
                    let mut seen = HashSet::new();
                    for item in list_val.unwrap().as_array().unwrap() {
                        let id = item.as_str().unwrap();
                        if !seen.insert(id) {
                            errors.push(format!(
                                r#"{prefix}.profiles.{profile}: duplicate ID "{id}""#
                            ));
                        }
                        if !active_ids.contains(id) {
                            errors.push(format!(
                                r#"{prefix}.profiles.{profile}: "{id}" is not in active models"#
                            ));
                        }
                    }
                }
            }
        }
    }

    ValidationResult {
        ok: errors.is_empty(),
        errors,
    }
}

pub fn validate_profile_output(data: &Value, prefix: &str) -> ValidationResult {
    let mut errors = Vec::new();
    let Some(obj) = data.as_object() else {
        return ValidationResult {
            ok: false,
            errors: vec![format!("{prefix}: expected object")],
        };
    };

    if obj.get("schemaVersion").and_then(|v| v.as_u64()) != Some(1) {
        errors.push(format!("{prefix}.schemaVersion: expected 1"));
    }
    let mut provider_name: Option<String> = None;
    match is_non_empty_string(obj.get("provider")) {
        None => errors.push(format!("{prefix}.provider: expected non-empty string")),
        Some(p) => match assert_safe_provider_name(p) {
            Ok(()) => provider_name = Some(p.to_string()),
            Err(err) => errors.push(format!("{prefix}.provider: {err}")),
        },
    }
    if !obj
        .get("profile")
        .and_then(|v| v.as_str())
        .map(|p| VALID_PROFILES.contains(&p))
        .unwrap_or(false)
    {
        errors.push(format!(
            r#"{prefix}.profile: invalid value "{}""#,
            obj.get("profile")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "undefined".to_string())
        ));
    }
    if !is_iso_date(obj.get("generatedAt")) {
        errors.push(format!("{prefix}.generatedAt: expected ISO date"));
    }
    validate_source_field(obj.get("source"), &format!("{prefix}.source"), &mut errors);

    let models_ok = is_string_array(obj.get("models"));
    if !models_ok {
        errors.push(format!("{prefix}.models: expected string[]"));
    } else {
        let mut seen = HashSet::new();
        for item in obj.get("models").unwrap().as_array().unwrap() {
            let id = item.as_str().unwrap();
            if !seen.insert(id) {
                errors.push(format!(r#"{prefix}.models: duplicate ID "{id}""#));
            }
        }
    }

    let mut entry_ids = Vec::new();
    let mut seen_entry_ids = HashSet::new();
    match obj.get("entries").and_then(|v| v.as_array()) {
        None => errors.push(format!("{prefix}.entries: expected array")),
        Some(arr) => {
            for (i, entry) in arr.iter().enumerate() {
                let (id, _) = validate_published_model(
                    entry,
                    &format!("{prefix}.entries[{i}]"),
                    &mut errors,
                    provider_name.as_deref(),
                );
                if let Some(id) = id {
                    if !seen_entry_ids.insert(id.clone()) {
                        errors.push(format!(r#"{prefix}.entries[{i}].id: duplicate ID "{id}""#));
                    }
                    entry_ids.push(id);
                }
            }
        }
    }

    if models_ok && obj.get("entries").and_then(|v| v.as_array()).is_some() {
        let model_ids: Vec<&str> = obj
            .get("models")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        let matches_order = model_ids.len() == entry_ids.len()
            && model_ids
                .iter()
                .zip(entry_ids.iter())
                .all(|(a, b)| *a == b.as_str());
        if !matches_order {
            errors.push(format!("{prefix}.models: does not match entries ID order"));
        }
    }

    ValidationResult {
        ok: errors.is_empty(),
        errors,
    }
}

pub fn validate_all_providers_output(data: &Value, prefix: &str) -> ValidationResult {
    let mut errors = Vec::new();
    let Some(obj) = data.as_object() else {
        return ValidationResult {
            ok: false,
            errors: vec![format!("{prefix}: expected object")],
        };
    };

    if obj.get("schemaVersion").and_then(|v| v.as_u64()) != Some(1) {
        errors.push(format!("{prefix}.schemaVersion: expected 1"));
    }
    if !is_iso_date(obj.get("generatedAt")) {
        errors.push(format!("{prefix}.generatedAt: expected ISO date"));
    }
    if let Some(v) = obj.get("oldestProviderAt") {
        if !is_iso_date(Some(v)) {
            errors.push(format!("{prefix}.oldestProviderAt: expected ISO date"));
        }
    }
    if let Some(v) = obj.get("staleProviders") {
        if !is_string_array(Some(v)) {
            errors.push(format!("{prefix}.staleProviders: expected string[]"));
        }
    }

    let providers_obj = obj.get("providers").and_then(|v| v.as_object());
    let mut provider_names = HashSet::new();
    let mut provider_count_actual = 0usize;
    match providers_obj {
        None => errors.push(format!("{prefix}.providers: expected object")),
        Some(p_map) => {
            provider_count_actual = p_map.len();
            for (name, provider_data) in p_map {
                provider_names.insert(name.clone());
                let res =
                    validate_provider_output(provider_data, &format!("{prefix}.providers.{name}"));
                errors.extend(res.errors);
                if provider_data
                    .as_object()
                    .and_then(|po| po.get("provider"))
                    .and_then(|v| v.as_str())
                    != Some(name.as_str())
                {
                    errors.push(format!("{prefix}.providers.{name}.provider: key mismatch"));
                }
            }
        }
    }

    let mut active_count_actual = 0usize;
    let mut probe_verified_actual = 0usize;
    let mut unique_ids = HashSet::new();
    let mut qualified_seen = HashSet::new();
    let models_arr = obj.get("models").and_then(|v| v.as_array());
    match models_arr {
        None => errors.push(format!("{prefix}.models: expected array")),
        Some(arr) => {
            active_count_actual = arr.len();
            for (i, model) in arr.iter().enumerate() {
                let prov = model
                    .as_object()
                    .and_then(|m| is_non_empty_string(m.get("provider")));
                let (id, has_probes) = validate_published_model(
                    model,
                    &format!("{prefix}.models[{i}]"),
                    &mut errors,
                    prov,
                );
                if prov.is_none() {
                    errors.push(format!(
                        "{prefix}.models[{i}].provider: expected non-empty string"
                    ));
                }
                if let (Some(id), Some(prov)) = (id, prov) {
                    unique_ids.insert(id.clone());
                    let q = format!("{prov}/{id}");
                    if !qualified_seen.insert(q.clone()) {
                        errors.push(format!(
                            r#"{prefix}.models[{i}]: duplicate qualifiedId "{q}""#
                        ));
                    }
                }
                if has_probes {
                    probe_verified_actual += 1;
                }
            }
        }
    }

    let mut revoked_count_actual = 0usize;
    let revoked_arr = obj.get("revoked").and_then(|v| v.as_array());
    match revoked_arr {
        None => errors.push(format!("{prefix}.revoked: expected array")),
        Some(arr) => {
            revoked_count_actual = arr.len();
            for (i, r) in arr.iter().enumerate() {
                let prov = r
                    .as_object()
                    .and_then(|m| is_non_empty_string(m.get("provider")));
                validate_revoked_entry(r, &format!("{prefix}.revoked[{i}]"), &mut errors, prov);
            }
        }
    }

    match obj.get("summary").and_then(|v| v.as_object()) {
        None => errors.push(format!("{prefix}.summary: expected object")),
        Some(summary) => {
            if provider_count_actual == 0 {
                errors.push(format!(
                    "{prefix}.providers: must contain at least one provider"
                ));
            }
            if summary.get("providerCount").and_then(|v| v.as_u64())
                != Some(provider_count_actual as u64)
            {
                errors.push(format!(
                    "{prefix}.summary.providerCount: expected {provider_count_actual}, got {}",
                    summary
                        .get("providerCount")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "undefined".to_string())
                ));
            }
            if summary.get("activeFreeCount").and_then(|v| v.as_u64())
                != Some(active_count_actual as u64)
            {
                errors.push(format!(
                    "{prefix}.summary.activeFreeCount: expected {active_count_actual}, got {}",
                    summary
                        .get("activeFreeCount")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "undefined".to_string())
                ));
            }
            if let Some(uf) = summary.get("uniqueFreeCount") {
                if uf.as_u64() != Some(unique_ids.len() as u64) {
                    errors.push(format!(
                        "{prefix}.summary.uniqueFreeCount: expected {}, got {uf}",
                        unique_ids.len()
                    ));
                }
            }
            if summary.get("revokedCount").and_then(|v| v.as_u64())
                != Some(revoked_count_actual as u64)
            {
                errors.push(format!(
                    "{prefix}.summary.revokedCount: expected {revoked_count_actual}, got {}",
                    summary
                        .get("revokedCount")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "undefined".to_string())
                ));
            }
            if summary.get("probeVerifiedCount").and_then(|v| v.as_u64())
                != Some(probe_verified_actual as u64)
            {
                errors.push(format!(
                    "{prefix}.summary.probeVerifiedCount: expected {probe_verified_actual}, got {}",
                    summary
                        .get("probeVerifiedCount")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "undefined".to_string())
                ));
            }
        }
    }

    if let (Some(p_map), Some(m_arr)) = (providers_obj, models_arr) {
        let mut expected_qualified = HashSet::new();
        let mut expected_models: HashMap<String, Value> = HashMap::new();
        for (name, p_data) in p_map {
            let Some(po) = p_data.as_object() else {
                continue;
            };
            let Some(p_models) = po.get("models").and_then(|v| v.as_array()) else {
                continue;
            };
            let profiles = po.get("profiles").and_then(|v| v.as_object());
            for model in p_models {
                let Some(mo) = model.as_object() else {
                    continue;
                };
                let Some(model_id) = is_non_empty_string(mo.get("id")) else {
                    continue;
                };
                let q = format!("{name}/{model_id}");
                expected_qualified.insert(q.clone());

                let mut profile_names: Vec<Value> = VALID_PROFILES
                    .iter()
                    .filter(|profile| {
                        profiles
                            .and_then(|pm| pm.get(**profile))
                            .and_then(|v| v.as_array())
                            .map(|arr| arr.iter().any(|x| x.as_str() == Some(model_id)))
                            .unwrap_or(false)
                    })
                    .map(|p| Value::String((*p).to_string()))
                    .collect();
                profile_names.sort_by(|a, b| a.as_str().cmp(&b.as_str()));

                let mut flattened: Map<String, Value> = mo.clone();
                flattened.insert("provider".to_string(), Value::String(name.clone()));
                flattened.insert("profiles".to_string(), Value::Array(profile_names));
                expected_models.insert(q, Value::Object(flattened));
            }
        }
        if expected_qualified != qualified_seen {
            errors.push(format!(
                "{prefix}.models: does not match flattened providers[*].models set"
            ));
        }
        for (i, model) in m_arr.iter().enumerate() {
            let Some(mo) = model.as_object() else {
                continue;
            };
            let (Some(prov), Some(id)) = (
                is_non_empty_string(mo.get("provider")),
                is_non_empty_string(mo.get("id")),
            ) else {
                continue;
            };
            let key = format!("{prov}/{id}");
            if expected_models.get(&key) != Some(model) {
                errors.push(format!(
                    "{prefix}.models[{i}]: does not match flattened provider model"
                ));
            }
        }
    }

    if let (Some(p_map), Some(r_arr)) = (providers_obj, revoked_arr) {
        let mut expected_revoked = HashSet::new();
        let mut expected_revoked_entries: HashMap<String, Value> = HashMap::new();
        for (name, p_data) in p_map {
            let Some(po) = p_data.as_object() else {
                continue;
            };
            let Some(p_rev) = po.get("revoked").and_then(|v| v.as_array()) else {
                continue;
            };
            for entry in p_rev {
                let Some(eo) = entry.as_object() else {
                    continue;
                };
                let Some(id) = is_non_empty_string(eo.get("id")) else {
                    continue;
                };
                let q = format!("{name}/{id}");
                expected_revoked.insert(q.clone());
                let mut flat = eo.clone();
                flat.insert("provider".to_string(), Value::String(name.clone()));
                expected_revoked_entries.insert(q, Value::Object(flat));
            }
        }
        let mut actual_revoked = HashSet::new();
        for r in r_arr {
            if let Some(ro) = r.as_object() {
                if let (Some(prov), Some(id)) = (
                    is_non_empty_string(ro.get("provider")),
                    is_non_empty_string(ro.get("id")),
                ) {
                    actual_revoked.insert(format!("{prov}/{id}"));
                }
            }
        }
        if expected_revoked != actual_revoked {
            errors.push(format!(
                "{prefix}.revoked: does not match flattened providers[*].revoked set"
            ));
        }
        for (i, entry) in r_arr.iter().enumerate() {
            let Some(eo) = entry.as_object() else {
                continue;
            };
            let (Some(prov), Some(id)) = (
                is_non_empty_string(eo.get("provider")),
                is_non_empty_string(eo.get("id")),
            ) else {
                continue;
            };
            let key = format!("{prov}/{id}");
            if expected_revoked_entries.get(&key) != Some(entry) {
                errors.push(format!(
                    "{prefix}.revoked[{i}]: does not match flattened provider entry"
                ));
            }
        }
    }

    match obj.get("events").and_then(|v| v.as_array()) {
        None => errors.push(format!("{prefix}.events: expected array")),
        Some(arr) => {
            for (i, ev) in arr.iter().enumerate() {
                validate_change_event(ev, &format!("{prefix}.events[{i}]"), &mut errors);
                if let Some(eo) = ev.as_object() {
                    if let (Some(prov), Some(mid), Some(qid)) = (
                        is_non_empty_string(eo.get("provider")),
                        is_non_empty_string(eo.get("modelId")),
                        is_non_empty_string(eo.get("qualifiedId")),
                    ) {
                        if !provider_names.contains(prov) {
                            errors.push(format!("{prefix}.events[{i}].provider: unknown provider"));
                        } else if qid != format!("{prov}/{mid}") {
                            errors.push(format!(
                                "{prefix}.events[{i}].qualifiedId: expected provider/modelId"
                            ));
                        }
                    }
                }
            }
        }
    }

    ValidationResult {
        ok: errors.is_empty(),
        errors,
    }
}

pub fn assert_valid(result: &ValidationResult, label: &str) -> Result<()> {
    if !result.ok {
        let preview: Vec<&str> = result.errors.iter().take(8).map(|s| s.as_str()).collect();
        bail!(
            "Schema validation failed for {label}: {}",
            preview.join("; ")
        );
    }
    Ok(())
}

pub fn validate_published_outputs(public_dir: &Path) -> Result<usize> {
    let v1_dir = public_dir.join("v1");
    let entries: Vec<String> = fs::read_dir(&v1_dir)
        .map_err(|err| anyhow::anyhow!("Failed to read {}: {err}", v1_dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();

    let mut json_files: Vec<String> = entries
        .iter()
        .filter(|f| f.ends_with(".json"))
        .cloned()
        .collect();
    json_files.sort();

    if json_files.is_empty() {
        bail!("No JSON artifacts found under {}.", v1_dir.display());
    }
    if !json_files.iter().any(|f| f == "all.json") {
        bail!("Missing required v1/all.json under {}.", v1_dir.display());
    }

    let mut checked = 0usize;
    let mut provider_outputs: HashMap<String, (ProviderOutput, Value)> = HashMap::new();
    let mut all_output: Option<(AllProvidersOutput, Value)> = None;

    for file in &json_files {
        let full_path = v1_dir.join(file);
        let json = read_json_value(&full_path)?
            .ok_or_else(|| anyhow::anyhow!("Missing JSON file {}", full_path.display()))?;
        if file == "all.json" {
            assert_valid(
                &validate_all_providers_output(&json, "$"),
                &format!("v1/{file}"),
            )?;
            let parsed: AllProvidersOutput = serde_json::from_value(json.clone())?;
            all_output = Some((parsed, json));
        } else {
            assert_valid(&validate_provider_output(&json, "$"), &format!("v1/{file}"))?;
            let parsed: ProviderOutput = serde_json::from_value(json.clone())?;
            let expected_name = file.strip_suffix(".json").unwrap_or(file);
            if parsed.provider != expected_name {
                bail!(
                    r#"Provider mismatch in v1/{file}: expected "{expected_name}", got "{}"."#,
                    parsed.provider
                );
            }
            provider_outputs.insert(parsed.provider.clone(), (parsed, json));
        }
        checked += 1;
    }

    let Some((all_parsed, all_val)) = all_output else {
        bail!(
            "No provider JSON artifacts found under {}.",
            v1_dir.display()
        );
    };
    if provider_outputs.is_empty() {
        bail!(
            "No provider JSON artifacts found under {}.",
            v1_dir.display()
        );
    }

    let mut all_provider_names: Vec<String> = all_parsed.providers.keys().cloned().collect();
    all_provider_names.sort();
    let mut file_provider_names: Vec<String> = provider_outputs.keys().cloned().collect();
    file_provider_names.sort();
    if all_provider_names != file_provider_names {
        bail!(
            "Cross-file mismatch: v1/ provider files [{}] do not match all.json.providers [{}].",
            file_provider_names.join(", "),
            all_provider_names.join(", ")
        );
    }
    let all_providers_map = all_val
        .get("providers")
        .and_then(|v| v.as_object())
        .unwrap();
    for (name, (_, p_val)) in &provider_outputs {
        if all_providers_map.get(name) != Some(p_val) {
            bail!("Cross-file mismatch: v1/{name}.json does not match all.json.providers.{name}.");
        }
    }

    let profiles_dir = v1_dir.join("profiles");
    let profile_dir_exists = entries.iter().any(|e| e == "profiles") && profiles_dir.is_dir();
    let mut profile_files: Vec<String> = Vec::new();
    if profile_dir_exists {
        profile_files = fs::read_dir(&profiles_dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|f| f.ends_with(".json"))
            .collect();
        for profile in PROFILE_NAMES {
            let expected = format!("{}.json", profile.as_str());
            if !profile_files.iter().any(|f| f == &expected) {
                bail!("Missing required profile artifact v1/profiles/{expected}.");
            }
        }
    }
    profile_files.sort();

    for file in &profile_files {
        let full_path = profiles_dir.join(file);
        let json = read_json_value(&full_path)?
            .ok_or_else(|| anyhow::anyhow!("Missing profile file {}", full_path.display()))?;
        assert_valid(
            &validate_profile_output(&json, "$"),
            &format!("v1/profiles/{file}"),
        )?;
        let parsed: ProfileOutput = serde_json::from_value(json.clone())?;
        let expected_profile = file.strip_suffix(".json").unwrap_or(file);
        if parsed.profile.as_str() != expected_profile {
            bail!(
                r#"Profile mismatch in v1/profiles/{file}: expected "{expected_profile}", got "{}"."#,
                parsed.profile
            );
        }
        let Some((owner, owner_val)) = provider_outputs.get(&parsed.provider) else {
            bail!(
                r#"Cross-file mismatch: v1/profiles/{file} references missing provider "{}"."#,
                parsed.provider
            );
        };
        if parsed.generated_at != owner.generated_at
            || parsed.source != owner.source
            || parsed.models != owner.profiles.get(parsed.profile)
        {
            bail!(
                "Cross-file mismatch: v1/profiles/{file} does not match v1/{}.json.",
                parsed.provider
            );
        }
        let owner_models_by_id: HashMap<&str, &Value> = owner_val
            .get("models")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(|id| (id, m)))
            .collect();
        for entry_val in json.get("entries").and_then(|v| v.as_array()).unwrap() {
            let entry_id = entry_val.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if owner_models_by_id.get(entry_id) != Some(&entry_val) {
                bail!(
                    r#"Cross-file mismatch: v1/profiles/{file} entry "{entry_id}" differs from v1/{}.json."#,
                    parsed.provider
                );
            }
        }
        checked += 1;
    }

    println!(
        "Validated {checked} JSON artifacts under {}.",
        v1_dir.display()
    );
    Ok(checked)
}
