use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use anyhow::Result;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::sanitize_error_message;
use crate::http::{
    assert_positive_finite_bytes, is_redirect_status, parse_retry_after_ms, read_bytes_limited,
    read_response_text_limited, shared_http_client, MAX_ERROR_BODY_BYTES, MAX_PROBE_RESPONSE_BYTES,
};
use crate::types::RateLimitScope;

const MAX_TEXT_CHARS: usize = 16 * 1024;
const MAX_TOOL_CALLS: usize = 16;
const MAX_TOOL_ARGS_BYTES: usize = 16 * 1024;
const DEFAULT_MAX_RETRY_AFTER_WAIT_MS: u64 = 5_000;

pub fn is_stop_status(status: u16) -> bool {
    matches!(status, 401 | 402 | 404 | 429)
}

pub fn is_account_abort_status(status: u16) -> bool {
    matches!(status, 401 | 402 | 429)
}

static ACCOUNT_429_PATTERN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)insufficient[_ ]?quota|quota exceeded|\bcredit(?:s)?\b|\bbilling\b|\baccount\b|api[_ ]?key|daily limit|monthly limit|global rate limit|key limit",
    )
    .unwrap()
});

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolFunctionCall {
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatToolCall {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ChatToolFunctionCall,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatCompletionMessage {
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatCompletionMessage>,
    pub max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<Value>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_choice: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ChatCompletionResult {
    pub ok: bool,
    pub status: u16,
    pub latency_ms: u64,
    pub text: String,
    pub tool_calls: Vec<ChatToolCall>,
    pub finish_reason: Option<String>,
    pub error: Option<String>,
    pub abort_status: Option<u16>,
    pub retry_after_ms: Option<u64>,
    pub rate_limit_scope: Option<RateLimitScope>,
    pub aborted_by_guard: Option<bool>,
}

/// Low-level HTTP transport for `ProbeClient` so tests can inject deterministic mocks
/// while exercising the exact auth-fallback, redirect-block, byte-cap, Retry-After,
/// and guard logic.
pub struct TransportRequest {
    pub url: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    pub timeout_ms: u64,
}

pub enum TransportResponse {
    /// Streaming `reqwest::Response` used in production.
    Reqwest(reqwest::Response),
    /// Buffered mock response used in offline tests.
    Mock {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    },
}

pub trait ProbeTransport: Send + Sync {
    fn post<'a>(
        &'a self,
        req: TransportRequest,
    ) -> Pin<Box<dyn Future<Output = Result<TransportResponse>> + Send + 'a>>;
}

pub struct ReqwestProbeTransport;

impl ReqwestProbeTransport {
    pub fn new() -> Result<Self> {
        let _ = shared_http_client()?;
        Ok(Self)
    }
}

impl ProbeTransport for ReqwestProbeTransport {
    fn post<'a>(
        &'a self,
        req: TransportRequest,
    ) -> Pin<Box<dyn Future<Output = Result<TransportResponse>> + Send + 'a>> {
        Box::pin(async move {
            let client = shared_http_client()?;
            let mut builder = client
                .post(&req.url)
                .timeout(Duration::from_millis(req.timeout_ms))
                .body(req.body);
            for (k, v) in req.headers {
                builder = builder.header(k, v);
            }
            let resp = builder.send().await?;
            Ok(TransportResponse::Reqwest(resp))
        })
    }
}

pub type AttemptGuard = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Clone)]
pub struct ProbeClient {
    pub base_url: String,
    url: String,
    pub api_key: String,
    pub timeout_ms: u64,
    max_response_bytes: usize,
    max_retry_after_wait_ms: u64,
    use_bearer: Arc<AtomicBool>,
    transport: Arc<dyn ProbeTransport>,
    guard: Option<AttemptGuard>,
    deadline: Option<Instant>,
}

pub struct ProbeClientOptions {
    pub base_url: String,
    pub api_key: String,
    pub timeout_ms: u64,
    pub max_response_bytes: Option<f64>,
    pub max_retry_after_wait_ms: Option<u64>,
    pub prefer_x_api_key: bool,
    pub transport: Option<Arc<dyn ProbeTransport>>,
}

impl ProbeClientOptions {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            timeout_ms: 20_000,
            max_response_bytes: None,
            max_retry_after_wait_ms: None,
            prefer_x_api_key: true,
            transport: None,
        }
    }
}

pub fn chat_completions_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    if trimmed.ends_with("/v1") {
        format!("{trimmed}/chat/completions")
    } else {
        format!("{trimmed}/v1/chat/completions")
    }
}

fn classify_rate_limit_scope(body: &str) -> RateLimitScope {
    if ACCOUNT_429_PATTERN.is_match(body) {
        RateLimitScope::Account
    } else {
        RateLimitScope::Model
    }
}

fn extract_text_content(raw: Option<&Value>) -> String {
    let mut text = String::new();
    match raw {
        Some(Value::String(s)) => {
            text = s.trim().to_string();
        }
        Some(Value::Array(arr)) => {
            let mut parts = String::new();
            for part in arr {
                if let Some(obj) = part.as_object() {
                    if obj.get("type").and_then(|v| v.as_str()) == Some("text") {
                        if let Some(t) = obj.get("text").and_then(|v| v.as_str()) {
                            parts.push_str(t);
                        }
                    }
                }
            }
            text = parts.trim().to_string();
        }
        _ => {}
    }
    if text.chars().count() > MAX_TEXT_CHARS {
        text.chars().take(MAX_TEXT_CHARS).collect()
    } else {
        text
    }
}

fn extract_tool_calls(raw: Option<&Value>) -> Vec<ChatToolCall> {
    let Some(Value::Array(arr)) = raw else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    for item in arr {
        if calls.len() >= MAX_TOOL_CALLS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(func) = obj.get("function").and_then(|v| v.as_object()) else {
            continue;
        };
        let Some(name) = func
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(arguments) = func.get("arguments").and_then(|v| v.as_str()) else {
            continue;
        };
        if arguments.len() > MAX_TOOL_ARGS_BYTES {
            continue;
        }
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(128).collect())
            .unwrap_or_else(|| format!("call_{}", calls.len() + 1));
        calls.push(ChatToolCall {
            id,
            kind: "function".to_string(),
            function: ChatToolFunctionCall {
                name: name.chars().take(128).collect(),
                arguments: arguments.to_string(),
            },
        });
    }
    calls
}

impl ProbeClient {
    pub fn new(options: ProbeClientOptions) -> Result<Self> {
        let base_url = options.base_url.trim_end_matches('/').to_string();
        let url = chat_completions_url(&base_url);
        let api_key = options.api_key.trim().to_string();
        let max_response_bytes = assert_positive_finite_bytes(
            options
                .max_response_bytes
                .unwrap_or(MAX_PROBE_RESPONSE_BYTES as f64),
            "maxResponseBytes",
        )?;
        let max_retry_after_wait_ms = options
            .max_retry_after_wait_ms
            .unwrap_or(DEFAULT_MAX_RETRY_AFTER_WAIT_MS);
        let transport: Arc<dyn ProbeTransport> = match options.transport {
            Some(t) => t,
            None => Arc::new(ReqwestProbeTransport::new()?),
        };
        Ok(Self {
            base_url,
            url,
            api_key,
            timeout_ms: options.timeout_ms,
            max_response_bytes,
            max_retry_after_wait_ms,
            use_bearer: Arc::new(AtomicBool::new(!options.prefer_x_api_key)),
            transport,
            guard: None,
            deadline: None,
        })
    }

    pub fn with_attempt_guard(&self, guard: AttemptGuard) -> Self {
        let mut cloned = self.clone();
        cloned.guard = Some(guard);
        cloned
    }

    pub fn with_deadline(&self, deadline: Instant) -> Self {
        let mut cloned = self.clone();
        cloned.deadline = Some(deadline);
        cloned
    }

    async fn send_once(&self, body: &str, use_bearer: bool) -> Result<TransportResponse> {
        let mut headers = HashMap::new();
        headers.insert("Content-Type".to_string(), "application/json".to_string());
        if !self.api_key.is_empty() {
            if use_bearer {
                headers.insert(
                    "Authorization".to_string(),
                    format!("Bearer {}", self.api_key),
                );
            } else {
                headers.insert("x-api-key".to_string(), self.api_key.clone());
            }
        }
        self.transport
            .post(TransportRequest {
                url: self.url.clone(),
                headers,
                body: body.to_string(),
                timeout_ms: self.timeout_ms,
            })
            .await
    }

    pub async fn chat(&self, request: &ChatCompletionRequest) -> ChatCompletionResult {
        let started_at = Instant::now();
        let secrets: Vec<&str> = if self.api_key.is_empty() {
            Vec::new()
        } else {
            vec![self.api_key.as_str()]
        };
        let body_str = match serde_json::to_string(request) {
            Ok(s) => s,
            Err(err) => {
                return ChatCompletionResult {
                    ok: false,
                    status: 0,
                    latency_ms: started_at.elapsed().as_millis() as u64,
                    error: Some(sanitize_error_message(&err.to_string(), &secrets, 180)),
                    ..Default::default()
                };
            }
        };

        let mut retried_rate_limit = false;
        let mut pending_rate_limit: Option<Option<u64>> = None;

        loop {
            if let Some(ref g) = self.guard {
                if let Some(first_block) = g() {
                    let latency_ms = started_at.elapsed().as_millis() as u64;
                    return if let Some(retry_ms) = pending_rate_limit {
                        ChatCompletionResult {
                            ok: false,
                            status: 429,
                            latency_ms,
                            retry_after_ms: retry_ms,
                            rate_limit_scope: Some(RateLimitScope::Model),
                            error: Some(format!("HTTP 429 (retry blocked: {first_block})")),
                            aborted_by_guard: Some(true),
                            ..Default::default()
                        }
                    } else {
                        ChatCompletionResult {
                            ok: false,
                            status: 0,
                            latency_ms,
                            error: Some(first_block),
                            aborted_by_guard: Some(true),
                            ..Default::default()
                        }
                    };
                }
            }

            let used_bearer = self.use_bearer.load(Ordering::Relaxed);
            let mut response = match self.send_once(&body_str, used_bearer).await {
                Ok(r) => r,
                Err(err) => {
                    return ChatCompletionResult {
                        ok: false,
                        status: 0,
                        latency_ms: started_at.elapsed().as_millis() as u64,
                        error: Some(sanitize_error_message(&err.to_string(), &secrets, 180)),
                        ..Default::default()
                    };
                }
            };

            let status = response_status(&response);
            if status == 401 && !self.api_key.is_empty() && !used_bearer {
                drop(response);
                if let Some(ref g) = self.guard {
                    if let Some(retry_block) = g() {
                        return ChatCompletionResult {
                            ok: false,
                            status: 401,
                            abort_status: Some(401),
                            latency_ms: started_at.elapsed().as_millis() as u64,
                            error: Some(format!("HTTP 401 (Bearer retry blocked: {retry_block})")),
                            aborted_by_guard: Some(true),
                            ..Default::default()
                        };
                    }
                }
                response = match self.send_once(&body_str, true).await {
                    Ok(r) => r,
                    Err(err) => {
                        return ChatCompletionResult {
                            ok: false,
                            status: 0,
                            latency_ms: started_at.elapsed().as_millis() as u64,
                            error: Some(sanitize_error_message(&err.to_string(), &secrets, 180)),
                            ..Default::default()
                        };
                    }
                };
                if is_success_status(response_status(&response)) {
                    // Cache Bearer ONLY after HTTP 2xx so transient 429/500 cannot poison cache.
                    self.use_bearer.store(true, Ordering::Relaxed);
                }
            }

            let latency_ms = started_at.elapsed().as_millis() as u64;
            let status = response_status(&response);

            if is_redirect_status(status) {
                return ChatCompletionResult {
                    ok: false,
                    status,
                    abort_status: Some(status),
                    latency_ms,
                    error: Some(format!(
                        "Blocked HTTP {status} redirect to protect credentials"
                    )),
                    ..Default::default()
                };
            }

            if !is_success_status(status) {
                let retry_after_header = response_header(&response, "retry-after");
                let read = read_transport_limited(response, MAX_ERROR_BODY_BYTES).await;
                let body = match read {
                    Ok(r) if r.exceeded => "[error body exceeded cap]".to_string(),
                    Ok(r) => r.text,
                    Err(_) => String::new(),
                };
                let retry_after_ms = if status == 429 {
                    parse_retry_after_ms(retry_after_header.as_deref())
                } else {
                    None
                };
                let rate_limit_scope = if status == 429 {
                    Some(classify_rate_limit_scope(&body))
                } else {
                    None
                };

                if status == 429
                    && rate_limit_scope == Some(RateLimitScope::Model)
                    && !retried_rate_limit
                {
                    if let Some(wait_ms) = retry_after_ms {
                        let within_deadline = self
                            .deadline
                            .map(|d| Instant::now() + Duration::from_millis(wait_ms) < d)
                            .unwrap_or(true);
                        if wait_ms <= self.max_retry_after_wait_ms && within_deadline {
                            retried_rate_limit = true;
                            pending_rate_limit = Some(Some(wait_ms));
                            if wait_ms > 0 {
                                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                            }
                            continue;
                        }
                    }
                }

                let abort_status = if status == 401
                    || status == 402
                    || rate_limit_scope == Some(RateLimitScope::Account)
                {
                    Some(status)
                } else {
                    None
                };

                return ChatCompletionResult {
                    ok: false,
                    status,
                    latency_ms,
                    abort_status,
                    retry_after_ms,
                    rate_limit_scope,
                    error: Some(if body.is_empty() {
                        format!("HTTP {status}")
                    } else {
                        sanitize_error_message(&body, &secrets, 160)
                    }),
                    ..Default::default()
                };
            }

            let raw_body = match read_transport_limited(response, self.max_response_bytes).await {
                Ok(read) if read.exceeded => {
                    return ChatCompletionResult {
                        ok: false,
                        status,
                        latency_ms,
                        error: Some(format!(
                            "Response exceeded {} byte limit",
                            self.max_response_bytes
                        )),
                        ..Default::default()
                    };
                }
                Ok(read) => read.text,
                Err(err) => {
                    return ChatCompletionResult {
                        ok: false,
                        status,
                        latency_ms,
                        error: Some(format!(
                            "Failed to read response: {}",
                            sanitize_error_message(&err.to_string(), &secrets, 120)
                        )),
                        ..Default::default()
                    };
                }
            };

            let json: Value = match serde_json::from_str(&raw_body) {
                Ok(v) => v,
                Err(err) => {
                    return ChatCompletionResult {
                        ok: false,
                        status,
                        latency_ms,
                        error: Some(format!(
                            "Invalid JSON response: {}",
                            sanitize_error_message(&err.to_string(), &secrets, 120)
                        )),
                        ..Default::default()
                    };
                }
            };

            let choice = json
                .get("choices")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.first());
            let message = choice.and_then(|c| c.get("message"));
            let finish_reason = choice
                .and_then(|c| c.get("finish_reason"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());

            return ChatCompletionResult {
                ok: true,
                status,
                latency_ms,
                text: extract_text_content(message.and_then(|m| m.get("content"))),
                tool_calls: extract_tool_calls(message.and_then(|m| m.get("tool_calls"))),
                finish_reason,
                ..Default::default()
            };
        }
    }
}

fn is_success_status(status: u16) -> bool {
    (200..300).contains(&status)
}

fn response_status(resp: &TransportResponse) -> u16 {
    match resp {
        TransportResponse::Reqwest(r) => r.status().as_u16(),
        TransportResponse::Mock { status, .. } => *status,
    }
}

fn response_header(resp: &TransportResponse, name: &str) -> Option<String> {
    match resp {
        TransportResponse::Reqwest(r) => r
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string()),
        TransportResponse::Mock { headers, .. } => headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.clone()),
    }
}

async fn read_transport_limited(
    resp: TransportResponse,
    max_bytes: usize,
) -> Result<crate::http::LimitedRead> {
    match resp {
        TransportResponse::Reqwest(r) => read_response_text_limited(r, max_bytes).await,
        TransportResponse::Mock { body, .. } => read_bytes_limited(&body, max_bytes),
    }
}
