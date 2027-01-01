use std::sync::LazyLock;

use anyhow::{bail, Result};
use chrono::{DateTime, Utc};
use regex::Regex;

pub const MAX_ERROR_BODY_BYTES: usize = 16 * 1024;
pub const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_PROBE_RESPONSE_BYTES: usize = 256 * 1024;
pub const MAX_RETRY_AFTER_MS: u64 = 30_000;

static SECONDS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+)?$").expect("valid regex"));
static SHARED_HTTP_CLIENT: LazyLock<std::result::Result<reqwest::Client, String>> =
    LazyLock::new(|| {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| err.to_string())
    });

/// Return a shared redirect-blocking HTTP client; callers apply per-request timeouts.
pub fn shared_http_client() -> Result<&'static reqwest::Client> {
    match &*SHARED_HTTP_CLIENT {
        Ok(client) => Ok(client),
        Err(msg) => bail!("Failed to initialize HTTP client: {msg}"),
    }
}

pub fn assert_positive_finite_bytes(value: f64, label: &str) -> Result<usize> {
    if !value.is_finite() || value <= 0.0 {
        bail!("Invalid {label}: expected positive finite byte limit.");
    }
    let floored = value.floor();
    let clamped = if floored < 1.0 { 1.0 } else { floored };
    Ok(clamped as usize)
}

pub fn is_redirect_status(status: u16) -> bool {
    (300..400).contains(&status)
}

pub struct LimitedRead {
    pub text: String,
    pub exceeded: bool,
}

pub fn read_bytes_limited(bytes: &[u8], max_bytes: usize) -> Result<LimitedRead> {
    let limit = assert_positive_finite_bytes(max_bytes as f64, "maxBytes")?;
    if bytes.len() > limit {
        return Ok(LimitedRead {
            text: String::new(),
            exceeded: true,
        });
    }
    Ok(LimitedRead {
        text: String::from_utf8_lossy(bytes).into_owned(),
        exceeded: false,
    })
}

pub async fn read_response_text_limited(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<LimitedRead> {
    let limit = assert_positive_finite_bytes(max_bytes as f64, "maxBytes")?;
    let mut buf = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > limit {
            return Ok(LimitedRead {
                text: String::new(),
                exceeded: true,
            });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(LimitedRead {
        text: String::from_utf8_lossy(&buf).into_owned(),
        exceeded: false,
    })
}

pub fn parse_retry_after_ms(header: Option<&str>) -> Option<u64> {
    let trimmed = header?.trim();
    if trimmed.is_empty() {
        return None;
    }
    if SECONDS_RE.is_match(trimmed) {
        let seconds: f64 = trimmed.parse().ok()?;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let ms = (seconds * 1000.0).round() as u64;
        return Some(ms.min(MAX_RETRY_AFTER_MS));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        let delta = dt.timestamp_millis() - Utc::now().timestamp_millis();
        return Some(if delta <= 0 {
            0
        } else {
            (delta as u64).min(MAX_RETRY_AFTER_MS)
        });
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        let delta = dt.timestamp_millis() - Utc::now().timestamp_millis();
        return Some(if delta <= 0 {
            0
        } else {
            (delta as u64).min(MAX_RETRY_AFTER_MS)
        });
    }
    None
}
