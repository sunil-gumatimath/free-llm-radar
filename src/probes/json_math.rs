use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Instant;

use regex::Regex;
use serde_json::{json, Map, Value};

use crate::probes::client::{ChatCompletionMessage, ChatCompletionRequest, ProbeClient};
use crate::types::ProbeOutcome;

static FENCE_START_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^```(?:json)?\s*").unwrap());
static FENCE_END_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*```$").unwrap());
static CURRENCY_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[₹$€£¥%]\s*").unwrap());
static THOUSANDS_COMMA_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r",(\d{3})\b").unwrap());

fn is_stop_status(status: u16) -> bool {
    matches!(status, 401 | 402 | 404 | 429)
}

fn is_account_abort_status(status: u16) -> bool {
    matches!(status, 401 | 402 | 429)
}

fn parse_json_object(raw: &str) -> Option<Map<String, Value>> {
    let trimmed = raw.trim();
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
        return Some(obj);
    }
    let no_start = FENCE_START_RE.replace(trimmed, "");
    let unfenced = FENCE_END_RE.replace(&no_start, "");
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(unfenced.trim()) {
        return Some(obj);
    }
    None
}

fn as_finite_number(value: Option<&Value>) -> Option<f64> {
    let v = value?;
    match v {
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
            let no_prefix = CURRENCY_PREFIX_RE.replace(trimmed, "");
            let no_pct = no_prefix.trim_end_matches('%');
            // Strip thousands separators like 1,234 -> 1234 repeatedly.
            let mut cleaned = no_pct.to_string();
            loop {
                let next = THOUSANDS_COMMA_RE.replace_all(&cleaned, "$1").into_owned();
                if next == cleaned {
                    break;
                }
                cleaned = next;
            }
            if cleaned.is_empty() {
                return None;
            }
            let parsed: f64 = cleaned.parse().ok()?;
            if parsed.is_finite() {
                Some(parsed)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn approx_equal(actual: Option<f64>, expected: f64, tolerance: f64) -> bool {
    actual
        .map(|a| (a - expected).abs() <= tolerance)
        .unwrap_or(false)
}

struct JsonCase {
    name: &'static str,
    prompt: &'static str,
    check: fn(&Map<String, Value>) -> bool,
}

async fn run_json_cases(client: &ProbeClient, model_id: &str, cases: &[JsonCase]) -> ProbeOutcome {
    let started_at = Instant::now();
    let mut passed = 0usize;
    let mut last_status = 200u16;
    let mut abort_status: Option<u16> = None;
    let mut retry_after_ms: Option<u64> = None;
    let mut rate_limit_scope = None;
    let mut aborted_by_guard: Option<bool> = None;
    let mut last_error: Option<String> = None;
    let mut results = Map::new();

    for tc in cases {
        let res = client
            .chat(&ChatCompletionRequest {
                model: model_id.to_string(),
                messages: vec![ChatCompletionMessage {
                    role: "user".to_string(),
                    content: Some(Value::String(tc.prompt.to_string())),
                    tool_calls: None,
                    tool_call_id: None,
                }],
                response_format: Some(json!({ "type": "json_object" })),
                reasoning: Some(json!({ "enabled": false })),
                max_tokens: 256,
                temperature: Some(0.0),
                tools: None,
                tool_choice: None,
                reasoning_effort: None,
            })
            .await;
        last_status = res.status;
        if !res.ok {
            last_error = res.error;
            results.insert(tc.name.to_string(), Value::Bool(false));
            if res.retry_after_ms.is_some() {
                retry_after_ms = res.retry_after_ms;
            }
            if res.rate_limit_scope.is_some() {
                rate_limit_scope = res.rate_limit_scope;
            }
            if res.aborted_by_guard == Some(true) {
                aborted_by_guard = Some(true);
                if res.abort_status.is_some() {
                    abort_status = res.abort_status;
                }
                break;
            }
            if res.abort_status.is_some() || is_account_abort_status(res.status) {
                abort_status = res.abort_status.or(if matches!(res.status, 401 | 402) {
                    Some(res.status)
                } else {
                    None
                });
                break;
            }
            if is_stop_status(res.status) {
                break;
            }
            continue;
        }
        let ok = parse_json_object(&res.text)
            .map(|obj| (tc.check)(&obj))
            .unwrap_or(false);
        results.insert(tc.name.to_string(), Value::Bool(ok));
        if ok {
            passed += 1;
        }
    }

    let score = (passed as f64) / (cases.len() as f64);
    let mut details = BTreeMap::new();
    details.insert("passed".to_string(), json!(passed));
    details.insert("total".to_string(), json!(cases.len()));
    details.insert("results".to_string(), Value::Object(results));

    ProbeOutcome {
        ok: score == 1.0,
        score: Some(score),
        status: Some(last_status),
        abort_status,
        retry_after_ms,
        rate_limit_scope,
        aborted_by_guard,
        latency_ms: Some(started_at.elapsed().as_millis() as u64),
        error: if passed < cases.len() {
            last_error
        } else {
            None
        },
        details: Some(details),
        ..Default::default()
    }
}

pub async fn probe_json_extraction(client: &ProbeClient, model_id: &str) -> ProbeOutcome {
    const CASES: [JsonCase; 2] = [
        JsonCase {
            name: "transaction_parse",
            prompt: r#"Extract this expense as strict JSON only (no markdown): "Spent $45.50 at Trader Joe's on 2026-12-10 for groceries". Required keys: type ("expense"), amount (number), date (YYYY-MM-DD), description (string)."#,
            check: |obj| {
                obj.get("type").and_then(|v| v.as_str()) == Some("expense")
                    && approx_equal(as_finite_number(obj.get("amount")), 45.5, 0.01)
                    && obj.get("date").and_then(|v| v.as_str()) == Some("2026-12-10")
                    && obj
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
            },
        },
        JsonCase {
            name: "insight_json",
            prompt: r#"Return strict JSON only (no markdown) matching {"insights":[{"type":"anomaly","amount":number,"category":string}]} for: Dining spend was $180.25, far above usual $60 average."#,
            check: |obj| {
                let Some(first) = obj
                    .get("insights")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|v| v.as_object())
                else {
                    return false;
                };
                first.get("type").and_then(|v| v.as_str()) == Some("anomaly")
                    && approx_equal(as_finite_number(first.get("amount")), 180.25, 0.01)
                    && first
                        .get("category")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_lowercase().contains("dining"))
                        .unwrap_or(false)
            },
        },
    ];
    run_json_cases(client, model_id, &CASES).await
}

pub async fn probe_finance_math(client: &ProbeClient, model_id: &str) -> ProbeOutcome {
    const CASES: [JsonCase; 3] = [
        JsonCase {
            name: "net_savings_rate",
            prompt: r#"Income is 5000. Expenses are 1250, 730.50, and 419.50. Return strict JSON only: {"totalExpenses": number, "netSavings": number, "savingsRatePct": number}."#,
            check: |obj| {
                approx_equal(as_finite_number(obj.get("totalExpenses")), 2400.0, 0.05)
                    && approx_equal(as_finite_number(obj.get("netSavings")), 2600.0, 0.05)
                    && approx_equal(as_finite_number(obj.get("savingsRatePct")), 52.0, 0.2)
            },
        },
        JsonCase {
            name: "budget_remaining",
            prompt: r#"Monthly budget is 600. Recorded spends are 142.35, 89.65, and 210.00. Return strict JSON only: {"remaining": number}."#,
            check: |obj| approx_equal(as_finite_number(obj.get("remaining")), 158.0, 0.05),
        },
        JsonCase {
            name: "anomaly_ratio",
            prompt: r#"Baseline expenses are 40, 50, and 60 (compute the mean). A new expense is 115. Anomaly threshold is ratio > 1.8. Return strict JSON only: {"ratio": number, "isAnomaly": boolean}."#,
            check: |obj| {
                approx_equal(as_finite_number(obj.get("ratio")), 2.3, 0.05)
                    && obj.get("isAnomaly").and_then(|v| v.as_bool()) == Some(true)
            },
        },
    ];
    run_json_cases(client, model_id, &CASES).await
}
