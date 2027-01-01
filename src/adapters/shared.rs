use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{bail, Result};
use indexmap::IndexMap;
use serde_json::Value;

use crate::adapters::ProviderName;
use crate::config::{sanitize_error_message, strip_url_sensitive_parts};
use crate::http::{
    assert_positive_finite_bytes, is_redirect_status, read_response_text_limited,
    shared_http_client, MAX_CATALOG_BYTES, MAX_ERROR_BODY_BYTES,
};
use crate::types::{AdvertisedCapabilities, FreeSource, NormalizedCatalog, NormalizedCatalogEntry};

static RESERVED_MODEL_IDS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    HashSet::from([
        "__proto__",
        "constructor",
        "prototype",
        "toString",
        "valueOf",
        "hasOwnProperty",
    ])
});

pub fn is_reserved_id(id: &str) -> bool {
    RESERVED_MODEL_IDS.contains(id)
}

pub fn parse_finite_number(value: Option<&Value>) -> Option<f64> {
    let val = value?;
    match val {
        Value::Null => None,
        Value::Number(n) => {
            let f = n.as_f64()?;
            if f.is_finite() {
                Some(f)
            } else {
                None
            }
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            let parsed: f64 = trimmed.parse().ok()?;
            if parsed.is_finite() {
                Some(parsed)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn price_is_zero(value: Option<&Value>) -> bool {
    matches!(parse_finite_number(value), Some(n) if n == 0.0)
}

pub fn price_is_positive(value: Option<&Value>) -> bool {
    matches!(parse_finite_number(value), Some(n) if n > 0.0)
}

pub fn to_string_array(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => None,
        })
        .collect()
}

pub fn positive_int(value: Option<&Value>) -> Option<u64> {
    let n = parse_finite_number(value)?;
    if n <= 0.0 {
        return None;
    }
    Some(n.floor() as u64)
}

fn extra_pricing_disallowed(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) if s.is_empty() => false,
        _ => !price_is_zero(Some(value)),
    }
}

pub fn parse_may_train_disclosure(value: Option<&Value>) -> Option<bool> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::Bool(false)) => Some(false),
        Some(_) => Some(true),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreeResolution {
    pub free: bool,
    pub free_source: FreeSource,
    pub has_zero_token_pricing: bool,
    pub has_non_zero_extra_pricing: bool,
    pub pricing_present: bool,
    pub has_positive_token_pricing: bool,
    pub invalid_is_free: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PricingInspection {
    pub has_zero_token_pricing: bool,
    pub has_non_zero_extra_pricing: bool,
    pub pricing_present: bool,
    pub has_positive_token_pricing: bool,
}

pub fn inspect_pricing(pricing: Option<&Value>) -> PricingInspection {
    let pricing_present = matches!(pricing, Some(v) if !v.is_null());
    let obj = pricing.and_then(|v| v.as_object());
    let has_zero_token_pricing = obj
        .map(|m| price_is_zero(m.get("prompt")) && price_is_zero(m.get("completion")))
        .unwrap_or(false);
    let has_positive_token_pricing = obj
        .map(|m| price_is_positive(m.get("prompt")) || price_is_positive(m.get("completion")))
        .unwrap_or(false);
    let has_non_zero_extra_pricing = obj
        .map(|m| {
            m.iter()
                .any(|(k, v)| k != "prompt" && k != "completion" && extra_pricing_disallowed(v))
        })
        .unwrap_or(false);

    PricingInspection {
        pricing_present,
        has_zero_token_pricing,
        has_positive_token_pricing,
        has_non_zero_extra_pricing,
    }
}

fn is_truthy_json(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n
            .as_f64()
            .map(|f| f != 0.0 && f.is_finite())
            .unwrap_or(false),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => true,
    }
}

pub fn extract_advertised_capabilities(
    raw: &serde_json::Map<String, Value>,
) -> AdvertisedCapabilities {
    let mut params = to_string_array(raw.get("supported_parameters"));
    params.sort();
    let param_set: HashSet<&str> = params.iter().map(|s| s.as_str()).collect();

    let arch = raw.get("architecture").and_then(|v| v.as_object());
    let input_modalities: Vec<String> =
        to_string_array(arch.and_then(|a| a.get("input_modalities")))
            .into_iter()
            .map(|m| m.trim().to_lowercase())
            .collect();

    let mut output_modalities: Vec<String> = Vec::new();
    let mut seen_out: HashSet<String> = HashSet::new();
    for m in to_string_array(arch.and_then(|a| a.get("output_modalities"))) {
        let norm = m.trim().to_lowercase();
        if seen_out.insert(norm.clone()) {
            output_modalities.push(norm);
        }
    }
    if let Some(Value::String(modality)) = arch.and_then(|a| a.get("modality")) {
        let parts: Vec<&str> = modality.split("->").collect();
        if parts.len() == 2 {
            for mod_str in parts[1].split(['+', ',']) {
                let norm = mod_str.trim().to_lowercase();
                if !norm.is_empty() && seen_out.insert(norm.clone()) {
                    output_modalities.push(norm);
                }
            }
        }
    }

    let auto_routing_models = to_string_array(
        raw.get("autoRouting")
            .and_then(|v| v.as_object())
            .and_then(|a| a.get("models")),
    );
    let tokenizer = arch
        .and_then(|a| a.get("tokenizer"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    let vision = input_modalities.iter().any(|m| m == "image");
    let tools = param_set.contains("tools")
        || param_set.contains("tool_choice")
        || param_set.contains("functions");
    let reasoning = param_set.contains("reasoning")
        || param_set.contains("include_reasoning")
        || is_truthy_json(raw.get("reasoning"));

    AdvertisedCapabilities {
        tools,
        vision,
        reasoning: Some(reasoning),
        reasoning_effort: Some(param_set.contains("reasoning_effort")),
        structured_outputs: Some(param_set.contains("structured_outputs")),
        response_format: Some(param_set.contains("response_format")),
        tool_only_hint: None,
        input_modalities,
        output_modalities,
        tokenizer,
        may_train_on_your_prompts: parse_may_train_disclosure(raw.get("mayTrainOnYourPrompts")),
        auto_routing_models: if auto_routing_models.is_empty() {
            None
        } else {
            Some(auto_routing_models)
        },
        supported_parameters: params,
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn merge_descriptions(a: Option<&str>, b: Option<&str>) -> Option<String> {
    match (a, b) {
        (None, None) => None,
        (None, Some(b)) => Some(b.to_string()),
        (Some(a), None) => Some(a.to_string()),
        (Some(a), Some(b)) if a == b => Some(a.to_string()),
        (Some(a), Some(b)) => Some(truncate_chars(&format!("{a}\n{b}"), 1024)),
    }
}

/// Merge duplicate catalog entries fail-closed (most-restrictive wins):
/// non-free overrides free, training disclosures persist, modalities union so
/// non-chat outputs are never dropped, and tokenizer="Router" persists.
pub fn merge_duplicate_entries(
    existing: &NormalizedCatalogEntry,
    candidate: &NormalizedCatalogEntry,
) -> NormalizedCatalogEntry {
    let base = if existing.free && !candidate.free {
        candidate
    } else {
        existing
    };

    let merged_in: Vec<String> = existing
        .advertised
        .input_modalities
        .iter()
        .chain(candidate.advertised.input_modalities.iter())
        .map(|m| m.to_lowercase())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let merged_out: Vec<String> = existing
        .advertised
        .output_modalities
        .iter()
        .chain(candidate.advertised.output_modalities.iter())
        .map(|m| m.to_lowercase())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut merged_auto_routing: Vec<String> = Vec::new();
    let mut seen_auto: HashSet<String> = HashSet::new();
    for item in existing
        .advertised
        .auto_routing_models
        .iter()
        .flatten()
        .chain(candidate.advertised.auto_routing_models.iter().flatten())
    {
        if seen_auto.insert(item.clone()) {
            merged_auto_routing.push(item.clone());
        }
    }

    let may_train_on_your_prompts = if existing.advertised.may_train_on_your_prompts == Some(true)
        || candidate.advertised.may_train_on_your_prompts == Some(true)
    {
        Some(true)
    } else if existing.advertised.may_train_on_your_prompts == Some(false)
        && candidate.advertised.may_train_on_your_prompts == Some(false)
    {
        Some(false)
    } else {
        None
    };

    let is_router_tok = |t: &Option<String>| {
        t.as_deref()
            .map(|s| s.eq_ignore_ascii_case("router"))
            .unwrap_or(false)
    };
    let tokenizer = if is_router_tok(&existing.advertised.tokenizer)
        || is_router_tok(&candidate.advertised.tokenizer)
    {
        Some("Router".to_string())
    } else {
        base.advertised
            .tokenizer
            .clone()
            .or_else(|| existing.advertised.tokenizer.clone())
            .or_else(|| candidate.advertised.tokenizer.clone())
    };

    let context_length = match (existing.context_length, candidate.context_length) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => base
            .context_length
            .or(existing.context_length)
            .or(candidate.context_length),
    };
    let max_output = match (existing.max_output, candidate.max_output) {
        (Some(a), Some(b)) => Some(a.min(b)),
        _ => base
            .max_output
            .or(existing.max_output)
            .or(candidate.max_output),
    };

    let both_pricing_present =
        existing.pricing_present == Some(true) && candidate.pricing_present == Some(true);

    let invalid_is_free =
        existing.invalid_is_free.unwrap_or(false) || candidate.invalid_is_free.unwrap_or(false);

    let mut out = base.clone();
    out.description = merge_descriptions(
        existing.description.as_deref(),
        candidate.description.as_deref(),
    );
    out.context_length = context_length;
    out.max_output = max_output;
    out.free = existing.free && candidate.free;
    out.has_zero_token_pricing =
        both_pricing_present && existing.has_zero_token_pricing && candidate.has_zero_token_pricing;
    out.has_non_zero_extra_pricing =
        existing.has_non_zero_extra_pricing || candidate.has_non_zero_extra_pricing;
    out.pricing_present = if both_pricing_present {
        Some(true)
    } else {
        None
    };
    out.has_positive_token_pricing = Some(
        existing.has_positive_token_pricing.unwrap_or(false)
            || candidate.has_positive_token_pricing.unwrap_or(false),
    );
    out.invalid_is_free = if invalid_is_free { Some(true) } else { None };
    out.advertised.tools = existing.advertised.tools && candidate.advertised.tools;
    if !out.advertised.tools {
        out.advertised
            .supported_parameters
            .retain(|p| p != "tools" && p != "tool_choice" && p != "functions");
    }
    out.advertised.vision = existing.advertised.vision || candidate.advertised.vision;
    out.advertised.reasoning = Some(
        existing.advertised.reasoning.unwrap_or(false)
            || candidate.advertised.reasoning.unwrap_or(false),
    );
    out.advertised.reasoning_effort = Some(
        existing.advertised.reasoning_effort.unwrap_or(false)
            || candidate.advertised.reasoning_effort.unwrap_or(false),
    );
    out.advertised.structured_outputs = Some(
        existing.advertised.structured_outputs.unwrap_or(false)
            || candidate.advertised.structured_outputs.unwrap_or(false),
    );
    out.advertised.response_format = Some(
        existing.advertised.response_format.unwrap_or(false)
            || candidate.advertised.response_format.unwrap_or(false),
    );
    out.advertised.input_modalities = merged_in;
    out.advertised.output_modalities = merged_out;
    out.advertised.tokenizer = tokenizer;
    out.advertised.may_train_on_your_prompts = may_train_on_your_prompts;
    out.advertised.auto_routing_models = if merged_auto_routing.is_empty() {
        None
    } else {
        Some(merged_auto_routing)
    };
    out
}

pub fn normalize_openai_catalog<F>(
    provider: ProviderName,
    json: &Value,
    source: &str,
    resolve_free: F,
) -> Result<NormalizedCatalog>
where
    F: Fn(&serde_json::Map<String, Value>) -> FreeResolution,
{
    let raw_list = match json {
        Value::Array(arr) => Some(arr.as_slice()),
        Value::Object(obj) => obj
            .get("data")
            .and_then(|v| v.as_array())
            .map(|v| v.as_slice()),
        _ => None,
    };

    let clean_source = if source.starts_with("http") {
        strip_url_sensitive_parts(source)
    } else {
        source.to_string()
    };

    let Some(raw_list) = raw_list else {
        bail!(
            "Unexpected {provider} catalog payload from {clean_source}: expected array or {{ data: [] }}."
        );
    };

    let mut by_id: IndexMap<String, NormalizedCatalogEntry> = IndexMap::new();
    for item in raw_list {
        let Some(raw) = item.as_object() else {
            continue;
        };
        let Some(id_raw) = raw.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let id = id_raw.trim().to_string();
        if id.is_empty() || is_reserved_id(&id) {
            continue;
        }

        let free_info = resolve_free(raw);
        let top_provider = raw.get("top_provider").and_then(|v| v.as_object());
        let context_length = positive_int(raw.get("context_length"))
            .or_else(|| positive_int(top_provider.and_then(|t| t.get("context_length"))));
        let max_output = positive_int(top_provider.and_then(|t| t.get("max_completion_tokens")))
            .or_else(|| positive_int(raw.get("max_completion_tokens")));

        let name = raw
            .get("name")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let description = raw
            .get("description")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 1024));

        let candidate = NormalizedCatalogEntry {
            id: id.clone(),
            qualified_id: format!("{provider}/{id}"),
            name,
            description,
            free: free_info.free,
            free_source: free_info.free_source,
            context_length,
            max_output,
            advertised: extract_advertised_capabilities(raw),
            raw_is_free: raw.get("isFree").and_then(|v| v.as_bool()),
            has_zero_token_pricing: free_info.has_zero_token_pricing,
            has_non_zero_extra_pricing: free_info.has_non_zero_extra_pricing,
            pricing_present: Some(free_info.pricing_present),
            has_positive_token_pricing: Some(free_info.has_positive_token_pricing),
            invalid_is_free: if free_info.invalid_is_free {
                Some(true)
            } else {
                None
            },
        };

        if let Some(existing) = by_id.get(&id) {
            let merged = merge_duplicate_entries(existing, &candidate);
            by_id.insert(id, merged);
        } else {
            by_id.insert(id, candidate);
        }
    }

    Ok(NormalizedCatalog {
        provider,
        source: clean_source,
        entries: by_id.into_values().collect(),
    })
}

pub struct FetchCatalogOptions<'a> {
    pub provider_label: &'a str,
    pub url: &'a str,
    pub api_key: &'a str,
    pub timeout_ms: u64,
    pub max_bytes: Option<f64>,
    pub allow_x_api_key_fallback: bool,
}

pub async fn fetch_catalog_json(options: FetchCatalogOptions<'_>) -> Result<Value> {
    let max_bytes = assert_positive_finite_bytes(
        options.max_bytes.unwrap_or(MAX_CATALOG_BYTES as f64),
        "maxBytes",
    )?;
    let api_key = options.api_key.trim();
    let secrets: Vec<&str> = if api_key.is_empty() {
        Vec::new()
    } else {
        vec![api_key]
    };
    let safe_url = strip_url_sensitive_parts(options.url);

    let client = shared_http_client()?;

    let send = |use_x_api_key: bool| {
        let mut req = client
            .get(options.url)
            .timeout(Duration::from_millis(options.timeout_ms))
            .header("Accept", "application/json");
        if !api_key.is_empty() {
            if use_x_api_key {
                req = req.header("x-api-key", api_key);
            } else {
                req = req.header("Authorization", format!("Bearer {api_key}"));
            }
        }
        req.send()
    };

    let mut response = match send(false).await {
        Ok(r) => r,
        Err(err) => {
            bail!(
                "Failed to fetch {} catalog ({safe_url}): {}",
                options.provider_label,
                sanitize_error_message(&err.to_string(), &secrets, 240)
            );
        }
    };

    if response.status().as_u16() == 401 && !api_key.is_empty() && options.allow_x_api_key_fallback
    {
        drop(response);
        response = match send(true).await {
            Ok(r) => r,
            Err(err) => {
                bail!(
                    "Failed to fetch {} catalog ({safe_url}): {}",
                    options.provider_label,
                    sanitize_error_message(&err.to_string(), &secrets, 240)
                );
            }
        };
    }

    let status = response.status().as_u16();
    if is_redirect_status(status) {
        bail!(
            "Blocked HTTP {status} redirect from {} catalog ({safe_url}) to protect credentials.",
            options.provider_label
        );
    }

    if !response.status().is_success() {
        let read = read_response_text_limited(response, MAX_ERROR_BODY_BYTES).await;
        let body = match read {
            Ok(r) if r.exceeded => "[error body exceeded cap]".to_string(),
            Ok(r) => r.text,
            Err(_) => String::new(),
        };
        let snippet = if body.is_empty() {
            String::new()
        } else {
            format!(" — {}", sanitize_error_message(&body, &secrets, 160))
        };
        bail!(
            "HTTP {status} from {} catalog ({safe_url}){snippet}",
            options.provider_label
        );
    }

    let read = read_response_text_limited(response, max_bytes).await?;
    if read.exceeded {
        bail!(
            "{} catalog ({safe_url}) exceeded {max_bytes} byte limit.",
            options.provider_label
        );
    }

    match serde_json::from_str::<Value>(&read.text) {
        Ok(val) => Ok(val),
        Err(err) => {
            bail!(
                "Invalid JSON from {} catalog ({safe_url}): {}",
                options.provider_label,
                sanitize_error_message(&err.to_string(), &secrets, 240)
            );
        }
    }
}
