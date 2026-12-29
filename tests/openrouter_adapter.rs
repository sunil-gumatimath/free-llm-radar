use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use free_llm_radar::adapters::openrouter::{
    fetch_openrouter_catalog, normalize_openrouter_catalog, resolve_openrouter_free_status,
};
use free_llm_radar::adapters::{AdapterFetchOptions, ProviderName};
use free_llm_radar::types::FreeSource;

fn obj(v: Value) -> serde_json::Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn marks_zero_prompt_completion_no_extra_fees_as_free() {
    let res = resolve_openrouter_free_status(&obj(json!({
        "id": "prime-intellect/intellect-4:free",
        "pricing": { "prompt": "0", "completion": "0" }
    })));
    assert!(res.free);
    assert_eq!(res.free_source, FreeSource::Pricing);
}

#[test]
fn rejects_zero_token_models_with_positive_per_request_fee() {
    let res = resolve_openrouter_free_status(&obj(json!({
        "id": "google/lyria-4",
        "pricing": { "prompt": "0", "completion": "0", "request": "0.1" }
    })));
    assert!(!res.free);
    assert!(res.has_non_zero_extra_pricing);
}

#[test]
fn respects_explicit_is_free_false() {
    let res = resolve_openrouter_free_status(&obj(json!({
        "id": "example/paid:free",
        "isFree": false,
        "pricing": { "prompt": "0", "completion": "0" }
    })));
    assert!(!res.free);
}

#[test]
fn never_trusts_free_suffix_when_pricing_missing_or_nonzero() {
    assert!(!resolve_openrouter_free_status(&obj(json!({ "id": "foo/bar:free" }))).free);
    assert!(
        !resolve_openrouter_free_status(&obj(json!({
            "id": "foo/bar:free",
            "pricing": { "prompt": "0.0001", "completion": "0" }
        })))
        .free
    );
}

#[test]
fn normalizes_openrouter_payload_with_qualified_ids() {
    let catalog = normalize_openrouter_catalog(
        &json!({
            "data": [
                {
                    "id": "nvidia/nemotron-3.5-super-vl:free",
                    "name": "Nemotron Super VL",
                    "context_length": 1_000_000,
                    "top_provider": { "max_completion_tokens": 131_072 },
                    "pricing": { "prompt": "0", "completion": "0" },
                    "architecture": {
                        "input_modalities": ["text", "image"],
                        "output_modalities": ["text"]
                    },
                    "supported_parameters": ["tools", "max_tokens"]
                },
                {
                    "id": "google/lyria-3-pro-preview",
                    "pricing": { "prompt": "0", "completion": "0", "request": "0.08" }
                }
            ]
        }),
        "https://openrouter.ai/api/v1/models",
    )
    .unwrap();
    assert_eq!(catalog.provider, ProviderName::Openrouter);
    assert_eq!(
        catalog.entries[0].qualified_id,
        "openrouter/nvidia/nemotron-3.5-super-vl:free"
    );
    assert!(catalog.entries[0].free);
    assert!(!catalog.entries[1].free);
}

#[tokio::test]
async fn sends_bearer_header_and_redacts_secrets_on_error() {
    let auth_headers = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let ah = Arc::clone(&auth_headers);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ok_handle = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let auth = req
                .lines()
                .find(|l| l.to_lowercase().starts_with("authorization:"))
                .map(|l| l.split_once(':').unwrap().1.trim().to_string());
            ah.lock().unwrap().push(auth);
            let body = r#"{"data":[]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    fetch_openrouter_catalog(AdapterFetchOptions {
        base_url: &format!("http://127.0.0.1:{}", addr.port()),
        api_key: "or-secret-777",
        timeout_ms: 5_000,
    })
    .await
    .unwrap();
    assert_eq!(
        *auth_headers.lock().unwrap(),
        vec![Some("Bearer or-secret-777".to_string())]
    );
    ok_handle.abort();

    let fail_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fail_addr = fail_listener.local_addr().unwrap();
    let fail_handle = tokio::spawn(async move {
        if let Ok((mut sock, _)) = fail_listener.accept().await {
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let body = "denied or-secret-777";
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let err = fetch_openrouter_catalog(AdapterFetchOptions {
        base_url: &format!("http://127.0.0.1:{}", fail_addr.port()),
        api_key: "or-secret-777",
        timeout_ms: 5_000,
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("[REDACTED]"), "{err}");
    assert!(!err.contains("or-secret-777"), "{err}");
    fail_handle.abort();
}
