pub mod kilo;
pub mod openrouter;
pub mod shared;

use std::future::Future;
use std::pin::Pin;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::types::NormalizedCatalog;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderName {
    Kilo,
    Openrouter,
}

impl ProviderName {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderName::Kilo => "kilo",
            ProviderName::Openrouter => "openrouter",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_lowercase().as_str() {
            "kilo" => Some(ProviderName::Kilo),
            "openrouter" => Some(ProviderName::Openrouter),
            _ => None,
        }
    }
}

impl std::fmt::Display for ProviderName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub struct AdapterFetchOptions<'a> {
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub timeout_ms: u64,
}

pub trait ProviderAdapter: Send + Sync {
    fn name(&self) -> ProviderName;
    fn default_base_url(&self) -> &'static str;
    fn base_url_env(&self) -> &'static str;
    fn api_key_env(&self) -> &'static str;
    fn prefer_x_api_key_on_chat(&self) -> bool;
    fn normalize_catalog(&self, json: &Value, source: &str) -> Result<NormalizedCatalog>;
    fn fetch_catalog<'a>(
        &'a self,
        options: AdapterFetchOptions<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<NormalizedCatalog>> + Send + 'a>>;
}

pub fn get_adapter(name: ProviderName) -> &'static dyn ProviderAdapter {
    match name {
        ProviderName::Kilo => &kilo::KILO_ADAPTER,
        ProviderName::Openrouter => &openrouter::OPENROUTER_ADAPTER,
    }
}
