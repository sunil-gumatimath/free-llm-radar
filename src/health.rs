use crate::types::{parse_iso_ms, ModelHealthState, ModelProbeSnapshot, ProbeSample};

const SEVEN_DAYS_MS: i64 = 7 * 86_400_000;
const MAX_SAMPLES: usize = 100;

pub fn empty_health_state() -> ModelHealthState {
    ModelHealthState {
        samples: Vec::new(),
        consecutive_failures: 0,
        last_ok_at: None,
        last_probed_at: None,
        last_failed_at: None,
        last_failure_status: None,
        success_rate_7d: None,
        rate_limit_hits_7d: None,
        latency_p50_ms: None,
        latency_p95_ms: None,
    }
}

/// Nearest-rank percentile over a non-empty slice of numbers.
pub fn percentile(values: &[f64], pct: f64) -> Option<u64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rank = ((pct / 100.0) * (sorted.len() as f64)).ceil() as isize;
    let idx = (rank - 1).clamp(0, (sorted.len() as isize) - 1) as usize;
    Some(sorted[idx].round().max(0.0) as u64)
}

fn snapshot_has_status(snapshot: &ModelProbeSnapshot, status: u16) -> bool {
    if status == 429 && snapshot.reasoning_disableable.effort_rate_limited == Some(true) {
        return true;
    }
    let outcomes = [
        Some(&snapshot.chat_text),
        Some(&snapshot.tool_call),
        Some(&snapshot.reasoning_disableable.base),
        Some(&snapshot.json_extraction),
        Some(&snapshot.finance_math),
        snapshot.vision.as_ref(),
    ];
    outcomes
        .into_iter()
        .flatten()
        .any(|o| o.status == Some(status))
}

pub fn build_probe_sample(tool_only: bool, snapshot: &ModelProbeSnapshot) -> ProbeSample {
    let primary = if tool_only {
        &snapshot.tool_call
    } else {
        &snapshot.chat_text
    };
    let sample_ok = primary.ok;
    let rate_limited = snapshot_has_status(snapshot, 429);
    let not_found = primary.status == Some(404) || snapshot.chat_text.status == Some(404);
    let finance_probes = [
        &snapshot.reasoning_disableable.base,
        &snapshot.json_extraction,
        &snapshot.finance_math,
    ];
    let any_finance_failed = finance_probes.iter().any(|o| !o.ok);
    let all_failed_finance_skipped = finance_probes
        .iter()
        .filter(|o| !o.ok)
        .all(|o| o.skipped == Some(true));
    let finance_probes_skipped_429 = if rate_limited
        && snapshot.chat_text.ok
        && any_finance_failed
        && all_failed_finance_skipped
    {
        Some(true)
    } else {
        None
    };

    ProbeSample {
        at: snapshot.last_probed_at.clone(),
        ok: sample_ok,
        latency_ms: primary.latency_ms,
        status: primary.status,
        rate_limited,
        not_found,
        chat_ok: snapshot.chat_text.ok,
        tool_ok: snapshot.tool_call.ok,
        reasoning_disableable_ok: snapshot.reasoning_disableable.base.ok,
        json_ok: snapshot.json_extraction.ok,
        math_ok: snapshot.finance_math.ok,
        vision_ok: snapshot.vision.as_ref().map(|v| v.ok),
        finance_probes_skipped_429,
    }
}

pub fn record_probe_sample(
    tool_only: bool,
    prev_health: Option<&ModelHealthState>,
    snapshot: &ModelProbeSnapshot,
    now_iso: Option<&str>,
) -> ModelHealthState {
    let prev = prev_health.cloned().unwrap_or_else(empty_health_state);
    let sample = build_probe_sample(tool_only, snapshot);
    let ref_iso = now_iso.unwrap_or(&snapshot.last_probed_at);
    let cutoff_ms = parse_iso_ms(ref_iso).map(|ms| ms - SEVEN_DAYS_MS);

    let mut samples = prev.samples;
    samples.push(sample.clone());
    samples.retain(|entry| match (parse_iso_ms(&entry.at), cutoff_ms) {
        (Some(ts), Some(cutoff)) => ts >= cutoff,
        _ => false,
    });
    if samples.len() > MAX_SAMPLES {
        let drop_count = samples.len() - MAX_SAMPLES;
        samples.drain(0..drop_count);
    }

    let ok_count = samples.iter().filter(|e| e.ok).count();
    let success_rate_7d = if samples.is_empty() {
        None
    } else {
        let rate = ((ok_count as f64 / samples.len() as f64) * 10_000.0).round() / 10_000.0;
        Some(rate)
    };
    let rate_limit_hits_7d = Some(samples.iter().filter(|e| e.rate_limited).count() as u64);
    let latencies: Vec<f64> = samples
        .iter()
        .filter_map(|e| {
            if e.ok {
                e.latency_ms.map(|v| v as f64)
            } else {
                None
            }
        })
        .collect();

    let consecutive_failures = if sample.ok {
        0
    } else {
        prev.consecutive_failures.saturating_add(1)
    };

    ModelHealthState {
        samples,
        consecutive_failures,
        last_ok_at: if sample.ok {
            Some(sample.at.clone())
        } else {
            prev.last_ok_at
        },
        last_probed_at: Some(sample.at.clone()),
        last_failed_at: if sample.ok {
            prev.last_failed_at
        } else {
            Some(sample.at.clone())
        },
        last_failure_status: if sample.ok {
            None
        } else {
            sample.status.or(prev.last_failure_status)
        },
        success_rate_7d,
        rate_limit_hits_7d,
        latency_p50_ms: percentile(&latencies, 50.0),
        latency_p95_ms: percentile(&latencies, 95.0),
    }
}
