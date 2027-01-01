use serde_json::{json, Value};

use crate::probes::client::{
    is_account_abort_status, is_stop_status, ChatCompletionMessage, ChatCompletionRequest,
    ProbeClient,
};
use crate::types::{ProbeOutcome, RateLimitScope, ReasoningProbeOutcome};

const EFFORT_CANDIDATES: [&str; 3] = ["no_think", "low", "high"];

pub async fn probe_reasoning(
    client: &ProbeClient,
    model_id: &str,
    check_efforts: bool,
) -> ReasoningProbeOutcome {
    let disabled = client
        .chat(&ChatCompletionRequest {
            model: model_id.to_string(),
            messages: vec![ChatCompletionMessage {
                role: "user".to_string(),
                content: Some(Value::String("Reply with exactly OK.".to_string())),
                tool_calls: None,
                tool_call_id: None,
            }],
            reasoning: Some(json!({ "enabled": false })),
            max_tokens: 128,
            temperature: Some(0.0),
            tools: None,
            tool_choice: None,
            response_format: None,
            reasoning_effort: None,
        })
        .await;

    let ok = disabled.ok && !disabled.text.is_empty();
    let mut abort_status = disabled
        .abort_status
        .or(if matches!(disabled.status, 401 | 402) {
            Some(disabled.status)
        } else {
            None
        });
    let mut aborted_by_guard = disabled.aborted_by_guard;
    let mut retry_after_ms = disabled.retry_after_ms;
    let mut rate_limit_scope = disabled.rate_limit_scope;

    let mut outcome = ReasoningProbeOutcome {
        base: ProbeOutcome {
            ok,
            status: Some(disabled.status),
            abort_status,
            retry_after_ms,
            rate_limit_scope,
            aborted_by_guard,
            latency_ms: Some(disabled.latency_ms),
            error: if ok {
                None
            } else if disabled.ok {
                Some("Empty text content with reasoning: { enabled: false }.".to_string())
            } else {
                disabled.error
            },
            ..Default::default()
        },
        supported_efforts: None,
        effort_rate_limited: None,
        effort_not_found: None,
    };

    if check_efforts
        && disabled.aborted_by_guard != Some(true)
        && disabled.abort_status.is_none()
        && !is_stop_status(disabled.status)
    {
        let mut supported_efforts = Vec::new();
        let mut effort_rate_limited = None;
        let mut effort_not_found = None;
        for effort in EFFORT_CANDIDATES {
            let res = client
                .chat(&ChatCompletionRequest {
                    model: model_id.to_string(),
                    messages: vec![ChatCompletionMessage {
                        role: "user".to_string(),
                        content: Some(Value::String("Reply with OK.".to_string())),
                        tool_calls: None,
                        tool_call_id: None,
                    }],
                    reasoning_effort: Some(effort.to_string()),
                    max_tokens: 64,
                    temperature: Some(0.0),
                    tools: None,
                    tool_choice: None,
                    response_format: None,
                    reasoning: None,
                })
                .await;
            if res.ok && !res.text.is_empty() {
                supported_efforts.push(effort.to_string());
            }
            if res.retry_after_ms.is_some() {
                retry_after_ms = res.retry_after_ms;
            }
            if res.rate_limit_scope.is_some() {
                rate_limit_scope = res.rate_limit_scope;
            }
            if res.status == 429 && res.rate_limit_scope != Some(RateLimitScope::Account) {
                effort_rate_limited = Some(true);
            }
            if res.status == 404 {
                effort_not_found = Some(true);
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
            if res.status == 404 {
                break;
            }
        }
        outcome.supported_efforts = Some(supported_efforts);
        outcome.effort_rate_limited = effort_rate_limited;
        outcome.effort_not_found = effort_not_found;
        outcome.base.abort_status = abort_status;
        outcome.base.aborted_by_guard = aborted_by_guard;
        outcome.base.retry_after_ms = retry_after_ms;
        outcome.base.rate_limit_scope = rate_limit_scope;
    }

    outcome
}
