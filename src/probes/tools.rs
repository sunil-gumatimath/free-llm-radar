use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::config::sanitize_error_message;
use crate::probes::client::{
    is_account_abort_status, ChatCompletionMessage, ChatCompletionRequest, ProbeClient,
};
use crate::types::ProbeOutcome;

fn weather_tool() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "get_weather",
            "description": "Get the current weather for a city.",
            "parameters": {
                "type": "object",
                "properties": {
                    "city": { "type": "string", "description": "City name" }
                },
                "required": ["city"]
            }
        }
    })
}

pub async fn probe_tool_call(
    client: &ProbeClient,
    model_id: &str,
    skip_round_trip: bool,
) -> ProbeOutcome {
    let secrets: Vec<&str> = if client.api_key.is_empty() {
        Vec::new()
    } else {
        vec![client.api_key.as_str()]
    };

    let first = client
        .chat(&ChatCompletionRequest {
            model: model_id.to_string(),
            messages: vec![ChatCompletionMessage {
                role: "user".to_string(),
                content: Some(Value::String(
                    "Call the get_weather tool for Tokyo.".to_string(),
                )),
                tool_calls: None,
                tool_call_id: None,
            }],
            tools: Some(vec![weather_tool()]),
            tool_choice: Some(Value::String("auto".to_string())),
            max_tokens: 128,
            temperature: Some(0.0),
            response_format: None,
            reasoning: Some(json!({ "enabled": false })),
            reasoning_effort: None,
        })
        .await;

    if !first.ok {
        let abort_status = first.abort_status.or(if matches!(first.status, 401 | 402) {
            Some(first.status)
        } else {
            None
        });
        return ProbeOutcome {
            ok: false,
            status: Some(first.status),
            abort_status,
            retry_after_ms: first.retry_after_ms,
            rate_limit_scope: first.rate_limit_scope,
            aborted_by_guard: first.aborted_by_guard,
            latency_ms: Some(first.latency_ms),
            error: first.error,
            ..Default::default()
        };
    }

    let Some(call) = first
        .tool_calls
        .iter()
        .find(|c| c.function.name == "get_weather")
        .cloned()
    else {
        return ProbeOutcome {
            ok: false,
            status: Some(first.status),
            latency_ms: Some(first.latency_ms),
            error: Some("Model did not emit a get_weather tool call.".to_string()),
            ..Default::default()
        };
    };

    let parsed_city = match serde_json::from_str::<Value>(&call.function.arguments) {
        Ok(val) => val
            .get("city")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        Err(_) => {
            return ProbeOutcome {
                ok: false,
                status: Some(first.status),
                latency_ms: Some(first.latency_ms),
                error: Some("Tool call arguments were not valid JSON.".to_string()),
                ..Default::default()
            };
        }
    };

    if !parsed_city.to_lowercase().contains("tokyo") {
        return ProbeOutcome {
            ok: false,
            status: Some(first.status),
            latency_ms: Some(first.latency_ms),
            error: Some(format!(
                r#"Unexpected city argument "{}"."#,
                sanitize_error_message(&parsed_city, &secrets, 40)
            )),
            ..Default::default()
        };
    }

    if skip_round_trip {
        let mut details = BTreeMap::new();
        details.insert("roundTripSkipped".to_string(), Value::Bool(true));
        return ProbeOutcome {
            ok: true,
            status: Some(first.status),
            latency_ms: Some(first.latency_ms),
            details: Some(details),
            ..Default::default()
        };
    }

    let second = client
        .chat(&ChatCompletionRequest {
            model: model_id.to_string(),
            messages: vec![
                ChatCompletionMessage {
                    role: "user".to_string(),
                    content: Some(Value::String(
                        "Call the get_weather tool for Tokyo.".to_string(),
                    )),
                    tool_calls: None,
                    tool_call_id: None,
                },
                ChatCompletionMessage {
                    role: "assistant".to_string(),
                    content: Some(Value::Null),
                    tool_calls: Some(vec![call.clone()]),
                    tool_call_id: None,
                },
                ChatCompletionMessage {
                    role: "tool".to_string(),
                    content: Some(Value::String(
                        r#"{"tempC":18,"condition":"clear"}"#.to_string(),
                    )),
                    tool_calls: None,
                    tool_call_id: Some(call.id),
                },
            ],
            tools: Some(vec![weather_tool()]),
            tool_choice: None,
            max_tokens: 128,
            temperature: Some(0.0),
            response_format: None,
            reasoning: Some(json!({ "enabled": false })),
            reasoning_effort: None,
        })
        .await;

    if second.aborted_by_guard == Some(true)
        || second.abort_status.is_some()
        || is_account_abort_status(second.status)
    {
        let abort_status = second
            .abort_status
            .or(if matches!(second.status, 401 | 402) {
                Some(second.status)
            } else {
                None
            });
        return ProbeOutcome {
            ok: false,
            status: Some(second.status),
            abort_status,
            retry_after_ms: second.retry_after_ms,
            rate_limit_scope: second.rate_limit_scope,
            aborted_by_guard: second.aborted_by_guard,
            latency_ms: Some(first.latency_ms.saturating_add(second.latency_ms)),
            error: Some(
                second.error.unwrap_or_else(|| {
                    format!("Tool round-trip aborted (HTTP {}).", second.status)
                }),
            ),
            ..Default::default()
        };
    }

    let round_trip_ok = second.ok && !second.text.is_empty();
    let mut details = BTreeMap::new();
    details.insert("roundTripOk".to_string(), Value::Bool(round_trip_ok));
    details.insert("roundTripStatus".to_string(), json!(second.status));
    details.insert("roundTripLatencyMs".to_string(), json!(second.latency_ms));

    if !round_trip_ok {
        let error = match second.error {
            Some(e) => sanitize_error_message(&e, &secrets, 160),
            None if second.ok => "Tool round-trip returned empty assistant text.".to_string(),
            None => format!("Tool round-trip failed with HTTP {}.", second.status),
        };
        return ProbeOutcome {
            ok: false,
            status: Some(second.status),
            abort_status: second.abort_status,
            retry_after_ms: second.retry_after_ms,
            rate_limit_scope: second.rate_limit_scope,
            aborted_by_guard: second.aborted_by_guard,
            latency_ms: Some(first.latency_ms.saturating_add(second.latency_ms)),
            error: Some(error),
            details: Some(details),
            ..Default::default()
        };
    }

    ProbeOutcome {
        ok: true,
        status: Some(first.status),
        latency_ms: Some(first.latency_ms),
        details: Some(details),
        ..Default::default()
    }
}
