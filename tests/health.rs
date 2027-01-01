use free_llm_radar::health::{percentile, record_probe_sample};
use free_llm_radar::types::{ModelProbeSnapshot, ProbeOutcome, ReasoningProbeOutcome};

fn make_snapshot(
    at: &str,
    chat_ok: bool,
    chat_latency_ms: u64,
    chat_status: u16,
    tool_ok: bool,
    tool_latency_ms: u64,
    math_status: u16,
) -> ModelProbeSnapshot {
    ModelProbeSnapshot {
        last_probed_at: at.to_string(),
        chat_text: ProbeOutcome {
            ok: chat_ok,
            latency_ms: Some(chat_latency_ms),
            status: Some(chat_status),
            ..Default::default()
        },
        tool_call: ProbeOutcome {
            ok: tool_ok,
            latency_ms: Some(tool_latency_ms),
            status: Some(200),
            ..Default::default()
        },
        reasoning_disableable: ReasoningProbeOutcome {
            base: ProbeOutcome {
                ok: true,
                latency_ms: Some(400),
                status: Some(200),
                ..Default::default()
            },
            supported_efforts: None,
            ..Default::default()
        },
        json_extraction: ProbeOutcome {
            ok: true,
            score: Some(1.0),
            latency_ms: Some(700),
            status: Some(200),
            ..Default::default()
        },
        finance_math: ProbeOutcome {
            ok: math_status != 429,
            score: Some(if math_status == 429 { 0.0 } else { 1.0 }),
            latency_ms: Some(800),
            status: Some(math_status),
            ..Default::default()
        },
        vision: None,
    }
}

#[test]
fn computes_nearest_rank_percentiles() {
    assert_eq!(percentile(&[], 50.0), None);
    assert_eq!(
        percentile(&[100.0, 200.0, 300.0, 400.0, 500.0], 50.0),
        Some(300)
    );
    assert_eq!(
        percentile(&[100.0, 200.0, 300.0, 400.0, 500.0], 95.0),
        Some(500)
    );
}

#[test]
fn tracks_rolling_7d_uptime_latency_429_count_and_prunes_old_samples() {
    let h = record_probe_sample(
        false,
        None,
        &make_snapshot("2026-12-01T00:00:00.000Z", false, 500, 500, true, 600, 200),
        None,
    );
    let h = record_probe_sample(
        false,
        Some(&h),
        &make_snapshot("2026-12-15T00:00:00.000Z", true, 200, 200, true, 600, 200),
        None,
    );
    let h = record_probe_sample(
        false,
        Some(&h),
        &make_snapshot("2026-12-16T00:00:00.000Z", true, 800, 200, true, 600, 429),
        None,
    );
    let h = record_probe_sample(
        false,
        Some(&h),
        &make_snapshot("2026-12-17T00:00:00.000Z", false, 500, 404, true, 600, 200),
        None,
    );

    assert_eq!(h.samples.len(), 3);
    assert!((h.success_rate_7d.unwrap() - 0.6667).abs() < 1e-4);
    assert_eq!(h.rate_limit_hits_7d, Some(1));
    assert_eq!(h.latency_p50_ms, Some(200));
    assert_eq!(h.latency_p95_ms, Some(800));
    assert_eq!(h.consecutive_failures, 1);
    assert_eq!(h.last_failure_status, Some(404));
    assert_eq!(h.last_ok_at.as_deref(), Some("2026-12-16T00:00:00.000Z"));

    let h = record_probe_sample(
        false,
        Some(&h),
        &make_snapshot("2026-12-18T00:00:00.000Z", true, 300, 200, true, 600, 200),
        None,
    );
    assert_eq!(h.consecutive_failures, 0);
    assert_eq!(h.last_failure_status, None);
}

#[test]
fn uses_tool_call_outcome_for_tool_only_models() {
    let h = record_probe_sample(
        true,
        None,
        &make_snapshot("2026-12-19T00:00:00.000Z", false, 500, 200, true, 350, 200),
        None,
    );
    assert_eq!(h.success_rate_7d, Some(1.0));
    assert_eq!(h.latency_p50_ms, Some(350));
    assert_eq!(h.consecutive_failures, 0);
}

#[test]
fn marks_tool_only_chat_404_as_not_found_even_when_tool_probe_skipped() {
    let mut snapshot = make_snapshot("2026-12-19T00:00:00.000Z", false, 500, 404, false, 600, 200);
    snapshot.tool_call = ProbeOutcome {
        ok: false,
        skipped: Some(true),
        skip_reason: Some("short-circuited after chat HTTP 404".to_string()),
        ..Default::default()
    };
    let h = record_probe_sample(true, None, &snapshot, None);
    assert!(h.samples[0].not_found);
    assert_eq!(h.last_failure_status, None);
}
