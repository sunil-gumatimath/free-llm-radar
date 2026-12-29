use std::collections::BTreeMap;

use serde_json::{json, Value};

use crate::probes::client::{ChatCompletionMessage, ChatCompletionRequest, ProbeClient};
use crate::types::ProbeOutcome;

pub async fn probe_chat_text(client: &ProbeClient, model_id: &str) -> ProbeOutcome {
    let result = client
        .chat(&ChatCompletionRequest {
            model: model_id.to_string(),
            messages: vec![ChatCompletionMessage {
                role: "user".to_string(),
                content: Some(Value::String(
                    "Reply with exactly the word OK and nothing else.".to_string(),
                )),
                tool_calls: None,
                tool_call_id: None,
            }],
            max_tokens: 64,
            temperature: Some(0.0),
            tools: None,
            tool_choice: None,
            response_format: None,
            reasoning: Some(json!({ "enabled": false })),
            reasoning_effort: None,
        })
        .await;

    if !result.ok {
        return ProbeOutcome {
            ok: false,
            status: Some(result.status),
            abort_status: result.abort_status,
            retry_after_ms: result.retry_after_ms,
            rate_limit_scope: result.rate_limit_scope,
            aborted_by_guard: result.aborted_by_guard,
            latency_ms: Some(result.latency_ms),
            error: result.error,
            ..Default::default()
        };
    }

    if result.text.is_empty() {
        let mut details = BTreeMap::new();
        if let Some(fr) = result.finish_reason {
            details.insert("finishReason".to_string(), Value::String(fr));
        }
        return ProbeOutcome {
            ok: false,
            status: Some(result.status),
            latency_ms: Some(result.latency_ms),
            error: Some(
                "Empty assistant text content (reasoning burn or tool-only response).".to_string(),
            ),
            details: Some(details),
            ..Default::default()
        };
    }

    let mut details = BTreeMap::new();
    details.insert(
        "exactOk".to_string(),
        Value::Bool(result.text.trim().eq_ignore_ascii_case("OK")),
    );
    if let Some(fr) = result.finish_reason {
        details.insert("finishReason".to_string(), Value::String(fr));
    }

    ProbeOutcome {
        ok: true,
        status: Some(result.status),
        latency_ms: Some(result.latency_ms),
        details: Some(details),
        ..Default::default()
    }
}
