use std::future::Future;
use std::pin::Pin;

use anyhow::Result;
use serde_json::Value;

use crate::adapters::shared::{
    fetch_catalog_json, inspect_pricing, normalize_openai_catalog, FetchCatalogOptions,
    FreeResolution,
};
use crate::adapters::{AdapterFetchOptions, ProviderAdapter, ProviderName};
use crate::types::{FreeSource, NormalizedCatalog};

pub const OPENROUTER_DEFAULT_BASE_URL: &str = "https://openrouter.ai/api/v1";

/// OpenRouter normally exposes no `isFree` boolean on `/api/v1/models`, so
/// pricing is authoritative (`prompt === 0`, `completion === 0`, and no non-zero
/// or unparseable extra fees). If an explicit `isFree` field IS present and is
/// `false` or non-boolean, fail closed (`free: false`).
pub fn resolve_openrouter_free_status(raw: &serde_json::Map<String, Value>) -> FreeResolution {
    let pricing = inspect_pricing(raw.get("pricing"));
    let has_zero_token_pricing = pricing.has_zero_token_pricing;
    let has_non_zero_extra_pricing = pricing.has_non_zero_extra_pricing;

    let is_free_val = raw.get("isFree").filter(|v| !v.is_null());
    let invalid_is_free = matches!(is_free_val, Some(v) if !v.is_boolean());
    let explicitly_not_free = matches!(is_free_val, Some(Value::Bool(false))) || invalid_is_free;

    FreeResolution {
        free: !explicitly_not_free && has_zero_token_pricing && !has_non_zero_extra_pricing,
        free_source: FreeSource::Pricing,
        has_zero_token_pricing,
        has_non_zero_extra_pricing,
        pricing_present: pricing.pricing_present,
        has_positive_token_pricing: pricing.has_positive_token_pricing,
        invalid_is_free,
    }
}

pub fn normalize_openrouter_catalog(json: &Value, source: &str) -> Result<NormalizedCatalog> {
    normalize_openai_catalog(
        ProviderName::Openrouter,
        json,
        source,
        resolve_openrouter_free_status,
    )
}

pub async fn fetch_openrouter_catalog(
    options: AdapterFetchOptions<'_>,
) -> Result<NormalizedCatalog> {
    let base_url = options.base_url.trim_end_matches('/');
    let url = format!("{base_url}/models");
    let json = fetch_catalog_json(FetchCatalogOptions {
        provider_label: "OpenRouter",
        url: &url,
        api_key: options.api_key,
        timeout_ms: options.timeout_ms,
        max_bytes: None,
        allow_x_api_key_fallback: false,
    })
    .await?;
    normalize_openrouter_catalog(&json, &url)
}

pub struct OpenRouterAdapter;

pub static OPENROUTER_ADAPTER: OpenRouterAdapter = OpenRouterAdapter;

impl ProviderAdapter for OpenRouterAdapter {
    fn name(&self) -> ProviderName {
        ProviderName::Openrouter
    }

    fn default_base_url(&self) -> &'static str {
        OPENROUTER_DEFAULT_BASE_URL
    }

    fn base_url_env(&self) -> &'static str {
        "OPENROUTER_BASE_URL"
    }

    fn api_key_env(&self) -> &'static str {
        "OPENROUTER_API_KEY"
    }

    fn prefer_x_api_key_on_chat(&self) -> bool {
        false
    }

    fn normalize_catalog(&self, json: &Value, source: &str) -> Result<NormalizedCatalog> {
        normalize_openrouter_catalog(json, source)
    }

    fn fetch_catalog<'a>(
        &'a self,
        options: AdapterFetchOptions<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<NormalizedCatalog>> + Send + 'a>> {
        Box::pin(fetch_openrouter_catalog(options))
    }
}
