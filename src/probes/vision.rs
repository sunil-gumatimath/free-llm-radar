use std::io::Write;
use std::sync::LazyLock;

use base64::Engine;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde_json::json;

use crate::config::sanitize_error_message;
use crate::probes::client::{ChatCompletionMessage, ChatCompletionRequest, ProbeClient};
use crate::types::ProbeOutcome;

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}

fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + data.len());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn create_solid_png_data_url(size: u32, r: u8, g: u8, b: u8) -> String {
    let signature: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&size.to_be_bytes());
    ihdr[4..8].copy_from_slice(&size.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // RGB
    ihdr[10] = 0;
    ihdr[11] = 0;
    ihdr[12] = 0;

    let row_stride = 1 + (size as usize) * 3;
    let mut raw = vec![0u8; (size as usize) * row_stride];
    for y in 0..(size as usize) {
        let row_offset = y * row_stride;
        raw[row_offset] = 0; // filter: None
        for x in 0..(size as usize) {
            let px = row_offset + 1 + x * 3;
            raw[px] = r;
            raw[px + 1] = g;
            raw[px + 2] = b;
        }
    }

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).expect("zlib write");
    let compressed = encoder.finish().expect("zlib finish");

    let mut png = Vec::new();
    png.extend_from_slice(&signature);
    png.extend_from_slice(&png_chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&png_chunk(b"IDAT", &compressed));
    png.extend_from_slice(&png_chunk(b"IEND", &[]));

    let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
    format!("data:image/png;base64,{encoded}")
}

pub static RED_16X16_PNG_DATA_URL: LazyLock<String> =
    LazyLock::new(|| create_solid_png_data_url(16, 255, 0, 0));

pub async fn probe_vision(client: &ProbeClient, model_id: &str) -> ProbeOutcome {
    let result = client
        .chat(&ChatCompletionRequest {
            model: model_id.to_string(),
            messages: vec![ChatCompletionMessage {
                role: "user".to_string(),
                content: Some(json!([
                    {
                        "type": "text",
                        "text": "What is the dominant color in this image? Reply with one word."
                    },
                    {
                        "type": "image_url",
                        "image_url": { "url": RED_16X16_PNG_DATA_URL.as_str() }
                    }
                ])),
                tool_calls: None,
                tool_call_id: None,
            }],
            max_tokens: 64,
            reasoning: Some(json!({ "enabled": false })),
            temperature: Some(0.0),
            tools: None,
            tool_choice: None,
            response_format: None,
            reasoning_effort: None,
        })
        .await;

    let secrets: Vec<&str> = if client.api_key.is_empty() {
        Vec::new()
    } else {
        vec![client.api_key.as_str()]
    };

    if !result.ok {
        let abort_status = result
            .abort_status
            .or(if matches!(result.status, 401 | 402) {
                Some(result.status)
            } else {
                None
            });
        return ProbeOutcome {
            ok: false,
            status: Some(result.status),
            abort_status,
            retry_after_ms: result.retry_after_ms,
            rate_limit_scope: result.rate_limit_scope,
            aborted_by_guard: result.aborted_by_guard,
            latency_ms: Some(result.latency_ms),
            error: result.error,
            ..Default::default()
        };
    }

    let ok = result.text.to_lowercase().contains("red");
    ProbeOutcome {
        ok,
        status: Some(result.status),
        latency_ms: Some(result.latency_ms),
        error: if ok {
            None
        } else {
            Some(format!(
                r#"Expected "red", got "{}"."#,
                sanitize_error_message(&result.text, &secrets, 40)
            ))
        },
        ..Default::default()
    }
}
