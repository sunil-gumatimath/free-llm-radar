use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use free_llm_radar::adapters::kilo::{
    fetch_kilo_catalog, normalize_kilo_catalog, resolve_kilo_free_status,
};
use free_llm_radar::adapters::shared::{fetch_catalog_json, FetchCatalogOptions};
use free_llm_radar::adapters::AdapterFetchOptions;
use free_llm_radar::types::FreeSource;

fn baseline_fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap()
}

fn obj(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().unwrap().clone()
}

async fn spawn_mock_http<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(String) -> String + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handler = Arc::new(handler);
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let resp = h(req);
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

#[test]
fn prefers_authoritative_is_free_over_zero_pricing() {
    let result = resolve_kilo_free_status(&obj(json!({
        "id": "recursive/flint-v1.1",
        "isFree": false,
        "pricing": { "prompt": "0", "completion": "0" }
    })));
    assert!(!result.free);
    assert_eq!(result.free_source, FreeSource::IsFree);
    assert!(result.has_zero_token_pricing);
}

#[test]
fn rejects_zero_token_pricing_with_positive_per_request_fee() {
    let result = resolve_kilo_free_status(&obj(json!({
        "id": "google/lyria-3-pro-preview",
        "pricing": { "prompt": "0", "completion": "0", "request": "0.08" }
    })));
    assert!(!result.free);
    assert_eq!(result.free_source, FreeSource::Pricing);
    assert!(result.has_non_zero_extra_pricing);
}

#[test]
fn accepts_zero_pricing_fallback_when_is_free_omitted() {
    let result = resolve_kilo_free_status(&obj(json!({
        "id": "example/free-chat",
        "pricing": { "prompt": "0", "completion": "0", "request": "0" }
    })));
    assert!(result.free);
    assert_eq!(result.free_source, FreeSource::Pricing);
}

#[test]
fn flags_positive_sentinel_unparseable_and_malformed_pricing() {
    for pricing in [
        json!({ "prompt": "0", "completion": "0", "input_cache_read": "0.001" }),
        json!({ "prompt": "0", "completion": "0", "some_future_fee": "1" }),
        json!({ "prompt": "0", "completion": "0", "request": "-1" }),
        json!({ "prompt": "0", "completion": "0", "request": "variable" }),
    ] {
        let res = resolve_kilo_free_status(&obj(json!({
            "id": "example/x",
            "isFree": true,
            "pricing": pricing
        })));
        assert!(res.has_non_zero_extra_pricing);
        assert!(!res.free);
    }

    let paid = resolve_kilo_free_status(&obj(json!({
        "id": "example/y",
        "isFree": true,
        "pricing": { "prompt": "0.001", "completion": "0" }
    })));
    assert!(paid.has_positive_token_pricing);
    assert!(paid.pricing_present);
    assert!(!paid.free);

    let array_pricing = resolve_kilo_free_status(&obj(json!({
        "id": "example/z",
        "isFree": true,
        "pricing": []
    })));
    assert!(array_pricing.pricing_present);
    assert!(!array_pricing.has_zero_token_pricing);
    assert!(!array_pricing.free);
}

#[test]
fn fails_closed_on_non_bool_is_free_may_train_reserved_ids_and_duplicates() {
    let non_bool = resolve_kilo_free_status(&obj(json!({
        "id": "example/str-false",
        "isFree": "false",
        "pricing": { "prompt": "0", "completion": "0" }
    })));
    assert!(!non_bool.free);
    assert!(non_bool.invalid_is_free);

    let catalog = normalize_kilo_catalog(
        &json!({
            "data": [
                { "id": "constructor", "isFree": true, "pricing": { "prompt": "0", "completion": "0" } },
                { "id": "dup/model:free", "isFree": true, "mayTrainOnYourPrompts": "true", "pricing": { "prompt": "0", "completion": "0" } },
                { "id": "dup/model:free", "isFree": false, "pricing": { "prompt": "0", "completion": "0" } }
            ]
        }),
        "https://kilo.test/models?secret=abc",
    )
    .unwrap();
    assert_eq!(catalog.source, "https://kilo.test/models");
    assert_eq!(catalog.entries.len(), 1);
    assert_eq!(catalog.entries[0].id, "dup/model:free");
    assert!(!catalog.entries[0].free);
    assert_eq!(
        catalog.entries[0].advertised.may_train_on_your_prompts,
        Some(true)
    );
}

#[test]
fn never_trusts_free_suffix_when_is_free_and_pricing_absent() {
    let res = resolve_kilo_free_status(&obj(json!({ "id": "example/trap:free" })));
    assert!(!res.free);
}

#[test]
fn normalizes_data_object_and_bare_array_payloads() {
    let fixture = baseline_fixture();
    let from_obj = normalize_kilo_catalog(&fixture, "https://kilo.test/models").unwrap();
    assert_eq!(from_obj.entries.len(), 10);

    let super_vl = from_obj
        .entries
        .iter()
        .find(|e| e.id == "nvidia/nemotron-3.5-super-vl:free")
        .unwrap();
    assert!(super_vl.advertised.tools);
    assert!(super_vl.advertised.vision);
    assert_eq!(super_vl.context_length, Some(1_000_000));
    assert_eq!(super_vl.max_output, Some(131_072));
    assert_eq!(super_vl.advertised.may_train_on_your_prompts, Some(true));

    let from_arr =
        normalize_kilo_catalog(fixture.get("data").unwrap(), "https://kilo.test/models").unwrap();
    assert_eq!(from_arr.entries.len(), 10);
}

#[test]
fn throws_on_unexpected_catalog_payload_shape() {
    let err = normalize_kilo_catalog(&json!({ "models": [] }), "https://kilo.test/models")
        .unwrap_err()
        .to_string();
    assert!(err
        .to_lowercase()
        .contains("unexpected kilo catalog payload"));
}

#[tokio::test]
async fn falls_back_from_bearer_to_x_api_key_on_401_and_redacts_errors() {
    let seen = Arc::new(Mutex::new(Vec::<(Option<String>, Option<String>)>::new()));
    let seen_clone = Arc::clone(&seen);
    let body_json = include_str!("fixtures/kilo-catalog-baseline.json").to_string();

    let (base_url, handle) = spawn_mock_http(move |req| {
        let mut auth = None;
        let mut xkey = None;
        for line in req.lines() {
            let lower = line.to_lowercase();
            if lower.starts_with("authorization:") {
                auth = Some(line.split_once(':').unwrap().1.trim().to_string());
            } else if lower.starts_with("x-api-key:") {
                xkey = Some(line.split_once(':').unwrap().1.trim().to_string());
            }
        }
        let mut guard = seen_clone.lock().unwrap();
        guard.push((auth, xkey));
        if guard.len() == 1 {
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 13\r\nConnection: close\r\n\r\ninvalid token".to_string()
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_json.len(),
                body_json
            )
        }
    })
    .await;

    let catalog = fetch_kilo_catalog(AdapterFetchOptions {
        base_url: &base_url,
        api_key: "secret-key-999",
        timeout_ms: 5_000,
    })
    .await
    .unwrap();
    assert_eq!(catalog.entries.len(), 10);
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            (Some("Bearer secret-key-999".to_string()), None),
            (None, Some("secret-key-999".to_string())),
        ]
    );
    handle.abort();

    let (fail_url, fail_handle) = spawn_mock_http(|_| {
        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 23\r\nConnection: close\r\n\r\nrejected secret-key-999".to_string()
    })
    .await;
    let err = fetch_kilo_catalog(AdapterFetchOptions {
        base_url: &fail_url,
        api_key: "secret-key-999",
        timeout_ms: 5_000,
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("[REDACTED]"), "{err}");
    assert!(!err.contains("secret-key-999"), "{err}");
    fail_handle.abort();
}

#[tokio::test]
async fn blocks_redirects_caps_bytes_parses_modality_and_merges_duplicates() {
    let (redir_url, redir_handle) = spawn_mock_http(|_| {
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://169.254.169.254/latest/meta-data\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    })
    .await;
    let err = fetch_catalog_json(FetchCatalogOptions {
        provider_label: "Kilo",
        url: &format!("{redir_url}/models"),
        api_key: "secret-key-999",
        timeout_ms: 5_000,
        max_bytes: None,
        allow_x_api_key_fallback: true,
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("Blocked HTTP 307 redirect"), "{err}");
    redir_handle.abort();

    let big_body = json!({ "data": "x".repeat(500) }).to_string();
    let (big_url, big_handle) = spawn_mock_http(move |_| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            big_body.len(),
            big_body
        )
    })
    .await;
    let err = fetch_catalog_json(FetchCatalogOptions {
        provider_label: "Kilo",
        url: &format!("{big_url}/models"),
        api_key: "",
        timeout_ms: 5_000,
        max_bytes: Some(64.0),
        allow_x_api_key_fallback: false,
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.to_lowercase().contains("byte limit"), "{err}");
    big_handle.abort();

    let err = fetch_catalog_json(FetchCatalogOptions {
        provider_label: "Kilo",
        url: "http://127.0.0.1:9/models",
        api_key: "",
        timeout_ms: 5_000,
        max_bytes: Some(f64::NAN),
        allow_x_api_key_fallback: false,
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("Invalid maxBytes"), "{err}");

    let merged = normalize_kilo_catalog(
        &json!({
            "data": [
                {
                    "id": "dup/mixed:free",
                    "isFree": true,
                    "pricing": { "prompt": "0", "completion": "0" },
                    "architecture": { "modality": "text->TEXT+IMAGE", "output_modalities": ["text"] }
                },
                {
                    "id": "dup/mixed:free",
                    "isFree": true,
                    "mayTrainOnYourPrompts": true,
                    "pricing": { "prompt": "0", "completion": "0" },
                    "architecture": { "output_modalities": ["EMBEDDING"] }
                }
            ]
        }),
        "https://kilo.test/models",
    )
    .unwrap();
    assert_eq!(merged.entries.len(), 1);
    assert_eq!(
        merged.entries[0].advertised.output_modalities,
        vec!["embedding", "image", "text"]
    );
    assert_eq!(
        merged.entries[0].advertised.may_train_on_your_prompts,
        Some(true)
    );

    let tool_mismatch = normalize_kilo_catalog(
        &json!({
            "data": [
                {
                    "id": "dup/tools:free",
                    "isFree": true,
                    "pricing": { "prompt": "0", "completion": "0" },
                    "supported_parameters": ["tools", "tool_choice", "functions", "max_tokens"]
                },
                {
                    "id": "dup/tools:free",
                    "isFree": true,
                    "pricing": { "prompt": "0", "completion": "0" },
                    "supported_parameters": ["max_tokens"]
                }
            ]
        }),
        "https://kilo.test/models",
    )
    .unwrap();
    assert!(!tool_mismatch.entries[0].advertised.tools);
    assert_eq!(
        tool_mismatch.entries[0].advertised.supported_parameters,
        vec!["max_tokens"]
    );
}
