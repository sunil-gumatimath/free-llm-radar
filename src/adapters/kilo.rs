use std::future::Future;
use std::pin::Pin;

use anyhow::Result;
use serde_json::Value;

use crate::adapters::shared::{
    fetch_catalog_json, inspect_pricing, normalize_openai_catalog, FetchCatalogOptions,
    FreeResolution,
};
use crate::adapters::{AdapterFetchOptions, ProviderAdapter, ProviderName};
use crate::types::{FreeSource, NormalizedCatalog, NormalizedCatalogEntry};

pub const KILO_DEFAULT_BASE_URL: &str = "https://api.kilo.ai/api/gateway";

/// Resolve free-tier status from a Kilo catalog entry.
///
/// - Non-boolean defined `isFree` (e.g. `"false"`, `0`) fails closed (`free: false`).
/// - `isFree: true` still requires pricing (when present) to confirm exact $0
///   prompt/completion with no non-zero or unparseable extra fees.
/// - Pricing fallback applies ONLY when `isFree` is omitted/null.
/// - Model ID suffixes (`:free` / `-free`) are never trusted.
pub fn resolve_kilo_free_status(raw: &serde_json::Map<String, Value>) -> FreeResolution {
    let pricing = inspect_pricing(raw.get("pricing"));
    let has_zero_token_pricing = pricing.has_zero_token_pricing;
    let has_non_zero_extra_pricing = pricing.has_non_zero_extra_pricing;

    if let Some(is_free_val) = raw.get("isFree").filter(|v| !v.is_null()) {
        let Some(is_free_bool) = is_free_val.as_bool() else {
            return FreeResolution {
                free: false,
                free_source: FreeSource::IsFree,
                has_zero_token_pricing,
                has_non_zero_extra_pricing,
                pricing_present: pricing.pricing_present,
                has_positive_token_pricing: pricing.has_positive_token_pricing,
                invalid_is_free: true,
            };
        };
        let pricing_contradicts_free = pricing.pricing_present
            && (!has_zero_token_pricing
                || has_non_zero_extra_pricing
                || pricing.has_positive_token_pricing);
        return FreeResolution {
            free: is_free_bool && !pricing_contradicts_free,
            free_source: FreeSource::IsFree,
            has_zero_token_pricing,
            has_non_zero_extra_pricing,
            pricing_present: pricing.pricing_present,
            has_positive_token_pricing: pricing.has_positive_token_pricing,
            invalid_is_free: false,
        };
    }

    FreeResolution {
        free: has_zero_token_pricing && !has_non_zero_extra_pricing,
        free_source: FreeSource::Pricing,
        has_zero_token_pricing,
        has_non_zero_extra_pricing,
        pricing_present: pricing.pricing_present,
        has_positive_token_pricing: pricing.has_positive_token_pricing,
        invalid_is_free: false,
    }
}

pub fn normalize_kilo_model(raw: &Value) -> Option<NormalizedCatalogEntry> {
    let arr = Value::Array(vec![raw.clone()]);
    normalize_kilo_catalog(&arr, "inline")
        .ok()
        .and_then(|c| c.entries.into_iter().next())
}

pub fn normalize_kilo_catalog(json: &Value, source: &str) -> Result<NormalizedCatalog> {
    normalize_openai_catalog(ProviderName::Kilo, json, source, resolve_kilo_free_status)
}

pub async fn fetch_kilo_catalog(options: AdapterFetchOptions<'_>) -> Result<NormalizedCatalog> {
    let base_url = options.base_url.trim_end_matches('/');
    let url = format!("{base_url}/models");
    let json = fetch_catalog_json(FetchCatalogOptions {
        provider_label: "Kilo",
        url: &url,
        api_key: options.api_key,
        timeout_ms: options.timeout_ms,
        max_bytes: None,
        allow_x_api_key_fallback: true,
    })
    .await?;
    normalize_kilo_catalog(&json, &url)
}

pub struct KiloAdapter;

pub static KILO_ADAPTER: KiloAdapter = KiloAdapter;

impl ProviderAdapter for KiloAdapter {
    fn name(&self) -> ProviderName {
        ProviderName::Kilo
    }

    fn default_base_url(&self) -> &'static str {
        KILO_DEFAULT_BASE_URL
    }

    fn base_url_env(&self) -> &'static str {
        "KILO_BASE_URL"
    }

    fn api_key_env(&self) -> &'static str {
        "KILO_API_KEY"
    }

    fn prefer_x_api_key_on_chat(&self) -> bool {
        true
    }

    fn normalize_catalog(&self, json: &Value, source: &str) -> Result<NormalizedCatalog> {
        normalize_kilo_catalog(json, source)
    }

    fn fetch_catalog<'a>(
        &'a self,
        options: AdapterFetchOptions<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<NormalizedCatalog>> + Send + 'a>> {
        Box::pin(fetch_kilo_catalog(options))
    }
}
