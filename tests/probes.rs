use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine;
use indexmap::IndexMap;
use serde_json::{json, Value};

use free_llm_radar::http::assert_positive_finite_bytes;
use free_llm_radar::probes::chat::probe_chat_text;
use free_llm_radar::probes::client::{
    chat_completions_url, ChatCompletionMessage, ChatCompletionRequest, ProbeClient,
    ProbeClientOptions, ProbeTransport, TransportRequest, TransportResponse,
};
use free_llm_radar::probes::json_math::{probe_finance_math, probe_json_extraction};
use free_llm_radar::probes::reasoning::probe_reasoning;
use free_llm_radar::probes::runner::{run_live_probes, RunProbesOptions};
use free_llm_radar::probes::tools::probe_tool_call;
use free_llm_radar::probes::vision::{probe_vision, RED_16X16_PNG_DATA_URL};
use free_llm_radar::types::{
    ActiveModelState, AdvertisedCapabilities, FreeSource, ModelHealthState, ModelKind,
    NormalizedCatalogEntry, PrivacyTier, ProviderState, RateLimitScope,
};

struct FnTransport<F>(F);

impl<F> ProbeTransport for FnTransport<F>
where
    F: Fn(TransportRequest) -> TransportResponse + Send + Sync,
{
    fn post<'a>(
        &'a self,
        req: TransportRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<TransportResponse>> + Send + 'a>> {
        let resp = (self.0)(req);
        Box::pin(async move { Ok(resp) })
    }
}

fn mock_json(body: Value, status: u16) -> TransportResponse {
    TransportResponse::Mock {
        status,
        headers: HashMap::from([("Content-Type".to_string(), "application/json".to_string())]),
        body: body.to_string().into_bytes(),
    }
}

fn mock_text(body: &str, status: u16, extra_headers: &[(&str, &str)]) -> TransportResponse {
    let mut headers = HashMap::new();
    for (k, v) in extra_headers {
        headers.insert((*k).to_string(), (*v).to_string());
    }
    TransportResponse::Mock {
        status,
        headers,
        body: body.as_bytes().to_vec(),
    }
}

fn mock_client<F>(api_key: &str, f: F) -> ProbeClient
where
    F: Fn(TransportRequest) -> TransportResponse + Send + Sync + 'static,
{
    let mut opts = ProbeClientOptions::new("https://kilo.test/api/gateway", api_key);
    opts.transport = Some(Arc::new(FnTransport(f)));
    ProbeClient::new(opts).unwrap()
}

fn make_model(id: &str) -> ActiveModelState {
    ActiveModelState {
        id: id.to_string(),
        qualified_id: format!("kilo/{id}"),
        name: None,
        status: "active".to_string(),
        kind: ModelKind::Chat,
        free: true,
        free_source: FreeSource::IsFree,
        privacy_tier: PrivacyTier::Standard,
        tool_only: false,
        context_length: Some(256_000),
        max_output: Some(65_536),
        description: None,
        first_seen_at: "2026-12-18T00:00:00.000Z".to_string(),
        last_seen_at: "2026-12-19T00:00:00.000Z".to_string(),
        advertised: AdvertisedCapabilities {
            tools: true,
            vision: false,
            reasoning: Some(true),
            reasoning_effort: Some(false),
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: vec![
                "tools".to_string(),
                "max_tokens".to_string(),
                "reasoning".to_string(),
            ],
            ..Default::default()
        },
        notes: None,
        tags: vec!["tools".to_string()],
        probes: None,
        health: None,
    }
}

fn make_catalog_entry(id: &str) -> NormalizedCatalogEntry {
    NormalizedCatalogEntry {
        id: id.to_string(),
        qualified_id: format!("kilo/{id}"),
        name: None,
        description: None,
        free: true,
        free_source: FreeSource::IsFree,
        context_length: None,
        max_output: None,
        raw_is_free: Some(true),
        has_zero_token_pricing: true,
        has_non_zero_extra_pricing: false,
        pricing_present: None,
        has_positive_token_pricing: None,
        invalid_is_free: None,
        advertised: AdvertisedCapabilities {
            tools: true,
            vision: false,
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: vec!["tools".to_string(), "max_tokens".to_string()],
            ..Default::default()
        },
    }
}

fn simple_req(model: &str, msg: &str) -> ChatCompletionRequest {
    ChatCompletionRequest {
        model: model.to_string(),
        messages: vec![ChatCompletionMessage {
            role: "user".to_string(),
            content: Some(Value::String(msg.to_string())),
            tool_calls: None,
            tool_call_id: None,
        }],
        max_tokens: 16,
        temperature: None,
        tools: None,
        tool_choice: None,
        response_format: None,
        reasoning: None,
        reasoning_effort: None,
    }
}

#[test]
fn builds_chat_completions_url_with_or_without_v1() {
    assert_eq!(
        chat_completions_url("https://api.kilo.ai/api/gateway"),
        "https://api.kilo.ai/api/gateway/v1/chat/completions"
    );
    assert_eq!(
        chat_completions_url("https://api.kilo.ai/api/gateway/v1/"),
        "https://api.kilo.ai/api/gateway/v1/chat/completions"
    );
}

#[tokio::test]
async fn uses_x_api_key_first_falls_back_to_bearer_and_redacts_errors() {
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let seen_c = Arc::clone(&seen);
    let client = mock_client("kilo-secret-123", move |req| {
        let mut g = seen_c.lock().unwrap();
        g.push((
            req.headers.get("x-api-key").cloned(),
            req.headers.get("Authorization").cloned(),
        ));
        if g.len() == 1 {
            mock_text("bad key", 401, &[])
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        }
    });

    let res = client.chat(&simple_req("vendor/chat:free", "hi")).await;
    assert!(res.ok);
    assert_eq!(res.text, "OK");
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (Some("kilo-secret-123".to_string()), None),
            (None, Some("Bearer kilo-secret-123".to_string())),
        ]
    );

    let fail_client = mock_client("kilo-secret-123", |_| {
        mock_text("leaked kilo-secret-123", 500, &[])
    });
    let fail = fail_client
        .chat(&simple_req("vendor/chat:free", "hi"))
        .await;
    assert!(!fail.ok);
    let err = fail.error.unwrap();
    assert!(err.contains("[REDACTED]"));
    assert!(!err.contains("kilo-secret-123"));
}

#[tokio::test]
async fn chat_text_rejects_empty_content() {
    let client = mock_client("key", |_| {
        mock_json(
            json!({ "choices": [{ "message": { "content": "" }, "finish_reason": "length" }] }),
            200,
        )
    });
    let outcome = probe_chat_text(&client, "m").await;
    assert!(!outcome.ok);
    assert!(outcome.error.unwrap().to_lowercase().contains("empty"));
}

#[tokio::test]
async fn tool_call_validates_name_args_and_round_trip() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let client = mock_client("key", move |_| {
        let n = c.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            mock_json(
                json!({
                    "choices": [{
                        "message": {
                            "content": null,
                            "tool_calls": [{
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "get_weather",
                                    "arguments": r#"{"city":"Tokyo"}"#
                                }
                            }]
                        }
                    }]
                }),
                200,
            )
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "It is 18C and clear in Tokyo." } }] }),
                200,
            )
        }
    });
    let outcome = probe_tool_call(&client, "m", false).await;
    assert!(outcome.ok);
    assert_eq!(outcome.details.unwrap()["roundTripOk"], json!(true));
}

#[tokio::test]
async fn reasoning_checks_enabled_false_and_supported_efforts() {
    let client = mock_client("key", |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if body["reasoning"]["enabled"] == json!(false) {
            return mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            );
        }
        let eff = body["reasoning_effort"].as_str().unwrap_or("");
        if eff == "low" || eff == "high" {
            return mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            );
        }
        mock_text("unsupported effort", 400, &[])
    });
    let outcome = probe_reasoning(&client, "m", true).await;
    assert!(outcome.base.ok);
    assert_eq!(
        outcome.supported_efforts,
        Some(vec!["low".to_string(), "high".to_string()])
    );
}

#[tokio::test]
async fn json_extraction_and_finance_math_score_deterministic_payloads() {
    let client = mock_client("key", |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let prompt = body["messages"][0]["content"].as_str().unwrap();
        let content = if prompt.contains("Trader Joe") {
            "```json\n{\"type\":\"expense\",\"amount\":45.5,\"date\":\"2026-12-10\",\"description\":\"Trader Joe's groceries\"}\n```"
        } else if prompt.contains("Dining spend") {
            r#"{"insights":[{"type":"anomaly","amount":180.25,"category":"Dining"}]}"#
        } else if prompt.contains("savingsRatePct") {
            r#"{"totalExpenses":2400,"netSavings":2600,"savingsRatePct":52}"#
        } else if prompt.contains("remaining") {
            r#"{"remaining":158}"#
        } else {
            r#"{"ratio":2.3,"isAnomaly":true}"#
        };
        mock_json(
            json!({ "choices": [{ "message": { "content": content } }] }),
            200,
        )
    });

    let j = probe_json_extraction(&client, "m").await;
    assert!(j.ok);
    assert_eq!(j.score, Some(1.0));

    let m = probe_finance_math(&client, "m").await;
    assert!(m.ok);
    assert_eq!(m.score, Some(1.0));
}

#[tokio::test]
async fn vision_embeds_valid_16x16_png_checks_color_and_disables_reasoning() {
    let b64 = RED_16X16_PNG_DATA_URL
        .strip_prefix("data:image/png;base64,")
        .unwrap();
    let png = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .unwrap();
    assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 16);
    assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 16);

    let captured = Arc::new(Mutex::new(None::<Value>));
    let cap_c = Arc::clone(&captured);
    let client = mock_client("key", move |req| {
        *cap_c.lock().unwrap() = Some(serde_json::from_str(&req.body).unwrap());
        mock_json(
            json!({ "choices": [{ "message": { "content": "Red" } }] }),
            200,
        )
    });
    let outcome = probe_vision(&client, "m").await;
    assert!(outcome.ok);
    assert_eq!(
        captured.lock().unwrap().as_ref().unwrap()["reasoning"],
        json!({ "enabled": false })
    );
}

#[tokio::test]
async fn runner_enforces_cost_gate_short_circuits_404_skips_fresh_and_runs_tool_only() {
    let mut paid_active = IndexMap::new();
    paid_active.insert(
        "vendor/chat:free".to_string(),
        make_model("vendor/chat:free"),
    );
    let paid_state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: 1,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: paid_active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };
    let noop_client = mock_client("key", |_| panic!("Should never be called!"));
    let mut paid_entry = make_catalog_entry("vendor/chat:free");
    paid_entry.free = false;
    paid_entry.raw_is_free = Some(false);
    let err = run_live_probes(RunProbesOptions {
        client: &noop_client,
        state: &paid_state,
        catalog_by_id: &HashMap::from([("vendor/chat:free".to_string(), paid_entry)]),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(2.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await;
    assert!(err.is_err());

    let mut fresh_model = make_model("vendor/fresh:free");
    fresh_model.health = Some(ModelHealthState {
        samples: vec![],
        consecutive_failures: 0,
        last_ok_at: Some("2026-12-19T00:00:00.000Z".to_string()),
        last_probed_at: Some("2026-12-19T00:00:00.000Z".to_string()),
        last_failed_at: None,
        last_failure_status: None,
        success_rate_7d: Some(1.0),
        rate_limit_hits_7d: Some(0),
        latency_p50_ms: Some(500),
        latency_p95_ms: Some(500),
    });
    let mut tool_only_model = make_model("vendor/toolonly:free");
    tool_only_model.tool_only = true;

    let mut active = IndexMap::new();
    active.insert(
        "vendor/dead:free".to_string(),
        make_model("vendor/dead:free"),
    );
    active.insert("vendor/fresh:free".to_string(), fresh_model);
    active.insert("vendor/toolonly:free".to_string(), tool_only_model);

    let state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: 3,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };

    let called = Arc::new(Mutex::new(Vec::<String>::new()));
    let called_c = Arc::clone(&called);
    let client = mock_client("key", move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let m = body["model"].as_str().unwrap().to_string();
        called_c.lock().unwrap().push(m.clone());
        if m == "vendor/dead:free" {
            return mock_text("not found", 404, &[]);
        }
        if body.get("tools").is_some() {
            return mock_json(
                json!({
                    "choices": [{
                        "message": {
                            "content": null,
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": { "name": "get_weather", "arguments": r#"{"city":"Tokyo"}"# }
                            }]
                        }
                    }]
                }),
                200,
            );
        }
        mock_json(
            json!({ "choices": [{ "message": { "content": "" } }] }),
            200,
        )
    });

    let res = run_live_probes(RunProbesOptions {
        client: &client,
        state: &state,
        catalog_by_id: &HashMap::from([
            (
                "vendor/dead:free".to_string(),
                make_catalog_entry("vendor/dead:free"),
            ),
            (
                "vendor/fresh:free".to_string(),
                make_catalog_entry("vendor/fresh:free"),
            ),
            (
                "vendor/toolonly:free".to_string(),
                make_catalog_entry("vendor/toolonly:free"),
            ),
        ]),
        now_iso: "2026-12-19T02:00:00.000Z",
        concurrency: Some(2.0),
        skip_fresh_hours: 20.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();

    assert_eq!(res.skipped.len(), 1);
    assert_eq!(res.skipped[0].id, "vendor/fresh:free");
    assert_eq!(res.skipped[0].reason, "probed within 20h and healthy");
    assert_eq!(
        res.snapshots["vendor/dead:free"].chat_text.status,
        Some(404)
    );
    assert_eq!(
        res.snapshots["vendor/dead:free"].tool_call.skipped,
        Some(true)
    );
    assert_eq!(
        called
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.as_str() == "vendor/dead:free")
            .count(),
        1
    );
    assert!(!res.snapshots["vendor/toolonly:free"].chat_text.ok);
    assert!(res.snapshots["vendor/toolonly:free"].tool_call.ok);
    assert_eq!(
        res.snapshots["vendor/toolonly:free"]
            .json_extraction
            .skipped,
        Some(true)
    );
}

#[tokio::test]
async fn runner_skips_routers_handles_429_scopes_retry_after_and_budget() {
    let mk_state = |ids: &[&str]| {
        let mut active = IndexMap::new();
        for &id in ids {
            let mut m = make_model(id);
            if id.contains("router") {
                m.kind = ModelKind::Router;
            }
            active.insert(id.to_string(), m);
        }
        ProviderState {
            provider: "kilo".to_string(),
            source: "test".to_string(),
            last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
            last_catalog_count: ids.len() as u64,
            peak_catalog_count: None,
            peak_free_count: None,
            active_models: active,
            revoked: IndexMap::new(),
            profiles: None,
            events: vec![],
        }
    };
    let mk_cat = |ids: &[&str]| -> HashMap<String, NormalizedCatalogEntry> {
        ids.iter()
            .map(|&id| (id.to_string(), make_catalog_entry(id)))
            .collect()
    };

    // 1. Account-wide 429 aborts immediately.
    let abort_ids = ["a/first:free", "b/second:free", "c/router:free"];
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let acct_client = mock_client("test-key", move |_| {
        c.fetch_add(1, Ordering::Relaxed);
        mock_text("insufficient_quota: account limit reached", 429, &[])
    });
    let aborted = run_live_probes(RunProbesOptions {
        client: &acct_client,
        state: &mk_state(&abort_ids),
        catalog_by_id: &mk_cat(&abort_ids),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert!(aborted.aborted);
    assert_eq!(aborted.snapshots.len(), 1);
    assert!(aborted.incomplete_ids.contains("a/first:free"));
    let mut skipped_ids: Vec<String> = aborted.skipped.into_iter().map(|s| s.id).collect();
    skipped_ids.sort();
    assert_eq!(skipped_ids, vec!["b/second:free", "c/router:free"]);

    // 2. Model-specific 429 with Retry-After: 0 retries once and does NOT kill sweep.
    let two_ids = ["a/throttled:free", "b/healthy:free"];
    let seen_by_model = Arc::new(Mutex::new(HashMap::<String, usize>::new()));
    let sbm = Arc::clone(&seen_by_model);
    let model_client = mock_client("test-key", move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let m = body["model"].as_str().unwrap().to_string();
        *sbm.lock().unwrap().entry(m.clone()).or_insert(0) += 1;
        if m == "a/throttled:free" {
            return mock_text(
                "model temporarily rate limited",
                429,
                &[("Retry-After", "0")],
            );
        }
        mock_json(
            json!({ "choices": [{ "message": { "content": "OK" } }] }),
            200,
        )
    });
    let partial = run_live_probes(RunProbesOptions {
        client: &model_client,
        state: &mk_state(&two_ids),
        catalog_by_id: &mk_cat(&two_ids),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert_eq!(seen_by_model.lock().unwrap()["a/throttled:free"], 2);
    assert!(!partial.aborted);
    assert_eq!(
        partial.snapshots["a/throttled:free"].chat_text.status,
        Some(429)
    );
    assert!(!partial.incomplete_ids.contains("a/throttled:free"));
    assert!(partial.snapshots["b/healthy:free"].chat_text.ok);

    // 3. Repeated model-level 429s across 2 distinct models escalate to sweep abort.
    let three_ids = ["a/one:free", "b/two:free", "c/three:free"];
    let multi429 = mock_client("test-key", |_| mock_text("slow down", 429, &[]));
    let escalated = run_live_probes(RunProbesOptions {
        client: &multi429,
        state: &mk_state(&three_ids),
        catalog_by_id: &mk_cat(&three_ids),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert!(escalated.aborted);
    let escalated_skipped: Vec<String> = escalated.skipped.into_iter().map(|s| s.id).collect();
    assert_eq!(escalated_skipped, vec!["c/three:free"]);

    // 4. Budget caps total live requests and marks cut-short snapshot incomplete.
    let budget_calls = Arc::new(AtomicUsize::new(0));
    let bc = Arc::clone(&budget_calls);
    let ok_client = mock_client("test-key", move |_| {
        bc.fetch_add(1, Ordering::Relaxed);
        mock_json(
            json!({ "choices": [{ "message": { "content": "ok" } }] }),
            200,
        )
    });
    let budget_ids = ["a/one:free", "b/two:free"];
    let budgeted = run_live_probes(RunProbesOptions {
        client: &ok_client,
        state: &mk_state(&budget_ids),
        catalog_by_id: &mk_cat(&budget_ids),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: Some(3.0),
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert_eq!(budget_calls.load(Ordering::Relaxed), 3);
    assert!(budgeted.incomplete_ids.contains("a/one:free"));
}

#[tokio::test]
async fn caches_bearer_after_401_retry_and_counts_attempts_against_max_requests() {
    let attempts = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let att_c = Arc::clone(&attempts);
    let client = mock_client("kilo-bearer-key", move |req| {
        att_c.lock().unwrap().push((
            req.headers.get("x-api-key").cloned(),
            req.headers.get("Authorization").cloned(),
        ));
        if req.headers.contains_key("x-api-key") {
            mock_text("invalid scheme", 401, &[])
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        }
    });
    assert!(client.chat(&simple_req("vendor/chat:free", "hi")).await.ok);
    assert!(client.chat(&simple_req("vendor/chat:free", "hi2")).await.ok);
    assert_eq!(
        *attempts.lock().unwrap(),
        vec![
            (Some("kilo-bearer-key".to_string()), None),
            (None, Some("Bearer kilo-bearer-key".to_string())),
            (None, Some("Bearer kilo-bearer-key".to_string())),
        ]
    );

    let http_attempts = Arc::new(AtomicUsize::new(0));
    let ha = Arc::clone(&http_attempts);
    let fresh = mock_client("kilo-bearer-key", move |req| {
        ha.fetch_add(1, Ordering::Relaxed);
        if req.headers.contains_key("x-api-key") {
            mock_text("invalid scheme", 401, &[])
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        }
    });
    let mut active = IndexMap::new();
    active.insert("a/one:free".to_string(), make_model("a/one:free"));
    let state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: 1,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };
    let run = run_live_probes(RunProbesOptions {
        client: &fresh,
        state: &state,
        catalog_by_id: &HashMap::from([(
            "a/one:free".to_string(),
            make_catalog_entry("a/one:free"),
        )]),
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: Some(2.0),
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert_eq!(http_attempts.load(Ordering::Relaxed), 2);
    assert!(run.incomplete_ids.contains("a/one:free"));
}

#[tokio::test]
async fn propagates_abort_status_and_handles_tool_roundtrip_failure() {
    let tool_step = Arc::new(AtomicUsize::new(0));
    let ts = Arc::clone(&tool_step);
    let tool_client = mock_client("k", move |_| {
        let n = ts.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            mock_json(
                json!({
                    "choices": [{
                        "message": {
                            "content": null,
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": { "name": "get_weather", "arguments": r#"{"city":"Tokyo"}"# }
                            }]
                        }
                    }]
                }),
                200,
            )
        } else {
            mock_text("insufficient quota", 429, &[])
        }
    });
    let tool_out = probe_tool_call(&tool_client, "m", false).await;
    assert!(!tool_out.ok);
    assert_eq!(tool_out.abort_status, Some(429));

    let reason_step = Arc::new(AtomicUsize::new(0));
    let rs = Arc::clone(&reason_step);
    let reason_client = mock_client("k", move |_| {
        let n = rs.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        } else {
            mock_text("payment required", 402, &[])
        }
    });
    let reason_out = probe_reasoning(&reason_client, "m", true).await;
    assert_eq!(reason_step.load(Ordering::Relaxed), 2);
    assert_eq!(reason_out.base.abort_status, Some(402));

    let math_step = Arc::new(AtomicUsize::new(0));
    let ms = Arc::clone(&math_step);
    let math_client = mock_client("k", move |_| {
        ms.fetch_add(1, Ordering::Relaxed);
        mock_text("payment required", 402, &[])
    });
    let math_out = probe_finance_math(&math_client, "m").await;
    assert_eq!(math_step.load(Ordering::Relaxed), 1);
    assert_eq!(math_out.abort_status, Some(402));

    // Tool round-trip 500 failure
    let rt_step = Arc::new(AtomicUsize::new(0));
    let rts = Arc::clone(&rt_step);
    let rt_client = mock_client("k", move |_| {
        let n = rts.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            mock_json(
                json!({
                    "choices": [{
                        "message": {
                            "content": null,
                            "tool_calls": [{
                                "id": "c1",
                                "type": "function",
                                "function": { "name": "get_weather", "arguments": r#"{"city":"Tokyo"}"# }
                            }]
                        }
                    }]
                }),
                200,
            )
        } else {
            mock_text("upstream failure", 500, &[])
        }
    });
    let rt_out = probe_tool_call(&rt_client, "m", false).await;
    assert!(!rt_out.ok);
    assert_eq!(rt_out.status, Some(500));
    assert_eq!(rt_out.details.unwrap()["roundTripOk"], json!(false));
}

#[tokio::test]
async fn caps_bytes_avoids_bearer_poisoning_blocks_redirects_preserves_401_429_and_nan_guards() {
    assert_eq!(assert_positive_finite_bytes(0.5, "limit").unwrap(), 1);

    let mut bad1 = ProbeClientOptions::new("https://kilo.test", "k");
    bad1.max_response_bytes = Some(f64::NAN);
    assert!(ProbeClient::new(bad1)
        .err()
        .unwrap()
        .to_string()
        .contains("Invalid maxResponseBytes"));

    let mut bad2 = ProbeClientOptions::new("https://kilo.test", "k");
    bad2.max_response_bytes = Some(0.0);
    assert!(ProbeClient::new(bad2)
        .err()
        .unwrap()
        .to_string()
        .contains("Invalid maxResponseBytes"));

    let mut huge_opts = ProbeClientOptions::new("https://kilo.test", "k");
    huge_opts.max_response_bytes = Some(64.0);
    huge_opts.transport = Some(Arc::new(FnTransport(|_| {
        mock_json(json!({ "pad": "x".repeat(500) }), 200)
    })));
    let huge = ProbeClient::new(huge_opts)
        .unwrap()
        .chat(&simple_req("m", "hi"))
        .await;
    assert!(!huge.ok);
    assert!(huge.error.unwrap().to_lowercase().contains("byte limit"));

    // 500 on Bearer retry must NOT cache Bearer.
    let headers_seen = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let hs = Arc::clone(&headers_seen);
    let flaky = mock_client("k", move |req| {
        let mut g = hs.lock().unwrap();
        g.push((
            req.headers.get("x-api-key").cloned(),
            req.headers.get("Authorization").cloned(),
        ));
        match g.len() {
            1 => mock_text("unauth", 401, &[]),
            2 => mock_text("err", 500, &[]),
            _ => mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            ),
        }
    });
    let _ = flaky.chat(&simple_req("m", "1")).await;
    let _ = flaky.chat(&simple_req("m", "2")).await;
    assert_eq!(
        headers_seen.lock().unwrap()[2],
        (Some("k".to_string()), None)
    );

    // Redirect blocked
    let redir_client = mock_client("secret-k", |_| {
        mock_text("", 307, &[("Location", "http://127.0.0.1:9999/steal")])
    });
    let redir = probe_chat_text(&redir_client, "m").await;
    assert!(!redir.ok);
    assert_eq!(redir.status, Some(307));
    assert_eq!(redir.abort_status, Some(307));
    assert!(redir.error.unwrap().contains("Blocked HTTP 307 redirect"));

    // Guard blocking Bearer retry preserves HTTP 401
    let g401 = Arc::new(AtomicUsize::new(0));
    let g401_c = Arc::clone(&g401);
    let guarded401 = mock_client("secret-k", |_| mock_text("bad scheme", 401, &[]))
        .with_attempt_guard(Arc::new(move || {
            let n = g401_c.fetch_add(1, Ordering::Relaxed) + 1;
            if n > 1 {
                Some("budget exhausted".to_string())
            } else {
                None
            }
        }));
    let res401 = probe_chat_text(&guarded401, "m").await;
    assert_eq!(res401.status, Some(401));
    assert_eq!(res401.abort_status, Some(401));
    assert_eq!(res401.aborted_by_guard, Some(true));

    // Guard blocking Retry-After retry preserves HTTP 429
    let g429 = Arc::new(AtomicUsize::new(0));
    let g429_c = Arc::clone(&g429);
    let mut g429_opts = ProbeClientOptions::new("https://kilo.test", "secret-k");
    g429_opts.prefer_x_api_key = false;
    g429_opts.transport = Some(Arc::new(FnTransport(|_| {
        mock_text("model rate limit", 429, &[("Retry-After", "0")])
    })));
    let guarded429 = ProbeClient::new(g429_opts)
        .unwrap()
        .with_attempt_guard(Arc::new(move || {
            let n = g429_c.fetch_add(1, Ordering::Relaxed) + 1;
            if n > 1 {
                Some("budget exhausted".to_string())
            } else {
                None
            }
        }));
    let res429 = probe_chat_text(&guarded429, "m").await;
    assert_eq!(res429.status, Some(429));
    assert_eq!(res429.rate_limit_scope, Some(RateLimitScope::Model));
    assert_eq!(res429.retry_after_ms, Some(0));
    assert_eq!(res429.aborted_by_guard, Some(true));

    // NaN concurrency falls back to bounded default instead of silent no-op; maxDurationMs=0 blocks.
    let nan_calls = Arc::new(AtomicUsize::new(0));
    let nc = Arc::clone(&nan_calls);
    let nan_client = mock_client("k", move |_| {
        nc.fetch_add(1, Ordering::Relaxed);
        mock_json(
            json!({ "choices": [{ "message": { "content": "OK" } }] }),
            200,
        )
    });
    let mut active = IndexMap::new();
    active.insert("a/one:free".to_string(), make_model("a/one:free"));
    let state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: 1,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };
    let cat = HashMap::from([("a/one:free".to_string(), make_catalog_entry("a/one:free"))]);

    run_live_probes(RunProbesOptions {
        client: &nan_client,
        state: &state,
        catalog_by_id: &cat,
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(2.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: Some(f64::NAN),
        max_duration_ms: Some(0.0),
    })
    .await
    .unwrap();
    assert_eq!(nan_calls.load(Ordering::Relaxed), 0);

    let res = run_live_probes(RunProbesOptions {
        client: &nan_client,
        state: &state,
        catalog_by_id: &cat,
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(f64::NAN),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: Some(10.0),
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert_eq!(res.snapshots.len(), 1);
    assert!(nan_calls.load(Ordering::Relaxed) > 0);
}

#[tokio::test]
async fn reasoning_effort_429_and_404_trigger_short_circuit_escalation_and_health_tracking() {
    use free_llm_radar::health::record_probe_sample;

    let make_effort_model = |id: &str| {
        let mut m = make_model(id);
        m.advertised.tools = false;
        m.advertised.reasoning_effort = Some(true);
        m
    };

    // 1. Model-level 429 during reasoning_effort escalates across 2 models & counts in health.
    let ids = ["a/one:free", "b/two:free", "c/three:free"];
    let mut active = IndexMap::new();
    let mut cat = HashMap::new();
    for &id in &ids {
        active.insert(id.to_string(), make_effort_model(id));
        cat.insert(id.to_string(), make_catalog_entry(id));
    }
    let state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: ids.len() as u64,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };
    let client_429 = mock_client("k", |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if body.get("reasoning_effort").is_some() {
            mock_text("model temporarily throttled", 429, &[])
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        }
    });
    let res = run_live_probes(RunProbesOptions {
        client: &client_429,
        state: &state,
        catalog_by_id: &cat,
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();
    assert!(res.aborted);
    let snap = &res.snapshots["a/one:free"];
    assert!(snap.reasoning_disableable.base.ok);
    assert_eq!(snap.reasoning_disableable.effort_rate_limited, Some(true));
    assert_eq!(snap.json_extraction.skipped, Some(true));
    assert_eq!(snap.finance_math.skipped, Some(true));
    assert_eq!(res.skipped.len(), 1);
    assert_eq!(res.skipped[0].id, "c/three:free");
    let health = record_probe_sample(false, None, snap, Some("2026-12-19T01:00:00.000Z"));
    assert_eq!(health.rate_limit_hits_7d, Some(1));

    // 2. 404 during reasoning_effort short-circuits json/math/vision without hitting them.
    let mut single_active = IndexMap::new();
    let mut m404 = make_effort_model("a/gone:free");
    m404.advertised.vision = true;
    single_active.insert("a/gone:free".to_string(), m404);
    let single_state = ProviderState {
        provider: "kilo".to_string(),
        source: "test".to_string(),
        last_run_at: "2026-12-19T00:00:00.000Z".to_string(),
        last_catalog_count: 1,
        peak_catalog_count: None,
        peak_free_count: None,
        active_models: single_active,
        revoked: IndexMap::new(),
        profiles: None,
        events: vec![],
    };
    let single_cat =
        HashMap::from([("a/gone:free".to_string(), make_catalog_entry("a/gone:free"))]);
    let client_404 = mock_client("k", |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if body.get("reasoning_effort").is_some() {
            mock_text("not found", 404, &[])
        } else {
            mock_json(
                json!({ "choices": [{ "message": { "content": "OK" } }] }),
                200,
            )
        }
    });
    let res404 = run_live_probes(RunProbesOptions {
        client: &client_404,
        state: &single_state,
        catalog_by_id: &single_cat,
        now_iso: "2026-12-19T01:00:00.000Z",
        concurrency: Some(1.0),
        skip_fresh_hours: 0.0,
        only_model_ids: &[],
        max_requests: None,
        max_duration_ms: None,
    })
    .await
    .unwrap();
    let snap404 = &res404.snapshots["a/gone:free"];
    assert_eq!(snap404.reasoning_disableable.effort_not_found, Some(true));
    assert_eq!(snap404.json_extraction.skipped, Some(true));
    assert_eq!(snap404.finance_math.skipped, Some(true));
    assert_eq!(snap404.vision.as_ref().unwrap().skipped, Some(true));
}

#[tokio::test]
async fn probe_client_omits_auth_header_when_api_key_is_empty() {
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let sc = Arc::clone(&seen);
    let client = mock_client("", move |req| {
        sc.lock().unwrap().push((
            req.headers.get("x-api-key").cloned(),
            req.headers.get("Authorization").cloned(),
        ));
        mock_json(
            json!({ "choices": [{ "message": { "content": "OK" } }] }),
            200,
        )
    });
    assert!(client.chat(&simple_req("m", "hi")).await.ok);
    assert_eq!(*seen.lock().unwrap(), vec![(None, None)]);
}
