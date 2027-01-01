use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::bail;
use indexmap::IndexMap;

use crate::cost_gate::{assert_free_for_probe, can_probe_model_kind, CostGateError};
use crate::http::is_redirect_status;
use crate::probes::chat::probe_chat_text;
use crate::probes::client::ProbeClient;
use crate::probes::json_math::{probe_finance_math, probe_json_extraction};
use crate::probes::reasoning::probe_reasoning;
use crate::probes::tools::probe_tool_call;
use crate::probes::vision::probe_vision;
use crate::types::{
    locale_cmp, parse_iso_ms, ActiveModelState, ModelProbeSnapshot, NormalizedCatalogEntry,
    ProbeOutcome, ProviderState, RateLimitScope, ReasoningProbeOutcome,
};

pub const DEFAULT_MAX_PROBE_REQUESTS: usize = 150;
pub const DEFAULT_MAX_PROBE_DURATION_MS: u64 = 300_000;
const MODEL_429_ESCALATION_THRESHOLD: usize = 2;

pub struct RunProbesOptions<'a> {
    pub client: &'a ProbeClient,
    pub state: &'a ProviderState,
    pub catalog_by_id: &'a HashMap<String, NormalizedCatalogEntry>,
    pub now_iso: &'a str,
    pub concurrency: Option<f64>,
    pub skip_fresh_hours: f64,
    pub only_model_ids: &'a [String],
    pub max_requests: Option<f64>,
    pub max_duration_ms: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SkippedProbe {
    pub id: String,
    pub reason: String,
}

#[derive(Debug)]
pub struct ProbeRunResult {
    pub snapshots: IndexMap<String, ModelProbeSnapshot>,
    pub skipped: Vec<SkippedProbe>,
    pub incomplete_ids: HashSet<String>,
    pub aborted: bool,
    pub abort_reason: Option<String>,
}

fn is_fatal_probe_status(status: u16) -> bool {
    matches!(status, 401 | 402 | 404 | 429) || is_redirect_status(status)
}

fn skipped_outcome(reason: &str) -> ProbeOutcome {
    ProbeOutcome {
        ok: false,
        skipped: Some(true),
        skip_reason: Some(reason.to_string()),
        ..Default::default()
    }
}

fn skipped_reasoning_outcome(reason: &str) -> ReasoningProbeOutcome {
    ReasoningProbeOutcome {
        base: skipped_outcome(reason),
        supported_efforts: None,
        effort_rate_limited: None,
        effort_not_found: None,
    }
}

fn is_fresh_healthy_model(model: &ActiveModelState, skip_fresh_hours: f64, now_ms: i64) -> bool {
    if !skip_fresh_hours.is_finite() || skip_fresh_hours <= 0.0 {
        return false;
    }
    let last_probed_at = model
        .health
        .as_ref()
        .and_then(|h| h.last_probed_at.as_deref())
        .or_else(|| model.probes.as_ref().map(|p| p.last_probed_at.as_str()));
    let Some(last_probed_at) = last_probed_at else {
        return false;
    };
    if model
        .health
        .as_ref()
        .map(|h| h.consecutive_failures)
        .unwrap_or(0)
        > 0
    {
        return false;
    }
    let Some(probed_ms) = parse_iso_ms(last_probed_at) else {
        return false;
    };
    if probed_ms > now_ms + 5 * 60_000 {
        return false;
    }
    ((now_ms - probed_ms) as f64) < skip_fresh_hours * 3_600_000.0
}

fn resolve_finite_non_neg_usize(value: Option<f64>, fallback: usize) -> usize {
    match value {
        Some(v) if v.is_finite() => v.floor().max(0.0) as usize,
        _ => fallback,
    }
}

fn resolve_finite_non_neg_u64(value: Option<f64>, fallback: u64) -> u64 {
    match value {
        Some(v) if v.is_finite() => v.floor().max(0.0) as u64,
        _ => fallback,
    }
}

struct ProbeBudget {
    remaining: usize,
    deadline: Instant,
    aborted: bool,
    abort_reason: Option<String>,
    model_429_ids: HashSet<String>,
}

impl ProbeBudget {
    fn stop_reason(&self) -> Option<String> {
        if self.aborted {
            return Some(
                self.abort_reason
                    .clone()
                    .unwrap_or_else(|| "provider sweep aborted".to_string()),
            );
        }
        if Instant::now() >= self.deadline {
            return Some("provider sweep deadline exceeded".to_string());
        }
        if self.remaining == 0 {
            return Some("probe request budget exhausted".to_string());
        }
        None
    }

    fn resolve_abort_reason(&mut self, outcome: &ProbeOutcome, model_id: &str) -> Option<String> {
        if let Some(abort_status) = outcome.abort_status {
            if is_redirect_status(abort_status) {
                return Some(format!(
                    "provider sweep aborted after blocked HTTP {abort_status} redirect"
                ));
            }
            return Some(format!("provider sweep aborted after HTTP {abort_status}"));
        }
        if !outcome.ok {
            if let Some(status) = outcome.status {
                if matches!(status, 401 | 402) || is_redirect_status(status) {
                    return Some(format!("provider sweep aborted after HTTP {status}"));
                }
                if status == 429 {
                    if outcome.rate_limit_scope == Some(RateLimitScope::Account) {
                        return Some(
                            "provider sweep aborted after account-wide HTTP 429".to_string(),
                        );
                    }
                    self.model_429_ids.insert(model_id.to_string());
                    if self.model_429_ids.len() >= MODEL_429_ESCALATION_THRESHOLD {
                        return Some(format!(
                            "provider sweep aborted after HTTP 429 across {} models",
                            self.model_429_ids.len()
                        ));
                    }
                }
            }
        }
        None
    }
}

struct SingleProbeOutcome {
    snapshot: Option<ModelProbeSnapshot>,
    incomplete: bool,
    skip_reason: Option<String>,
}

async fn probe_single_model(
    client: &ProbeClient,
    model: &ActiveModelState,
    now_iso: &str,
    budget: &Arc<Mutex<ProbeBudget>>,
    guard_blocked: &Arc<AtomicBool>,
) -> SingleProbeOutcome {
    let mut incomplete = false;
    let stop_reason = || budget.lock().unwrap().stop_reason();

    if let Some(initial_stop) = stop_reason() {
        return SingleProbeOutcome {
            snapshot: None,
            incomplete: true,
            skip_reason: Some(initial_stop),
        };
    }

    let note_outcome = |outcome: &ProbeOutcome, incomplete: &mut bool| -> bool {
        {
            let mut b = budget.lock().unwrap();
            if let Some(abort_reason) = b.resolve_abort_reason(outcome, &model.id) {
                b.aborted = true;
                b.abort_reason = Some(abort_reason);
                *incomplete = true;
            }
        }
        if outcome.skipped == Some(true)
            || outcome.aborted_by_guard == Some(true)
            || guard_blocked.load(Ordering::Relaxed)
        {
            *incomplete = true;
        }
        !outcome.ok
            && outcome.status == Some(429)
            && outcome.rate_limit_scope != Some(RateLimitScope::Account)
    };

    let chat_text = probe_chat_text(client, &model.id).await;
    if guard_blocked.load(Ordering::Relaxed) && chat_text.status.unwrap_or(0) == 0 {
        return SingleProbeOutcome {
            snapshot: None,
            incomplete: true,
            skip_reason: stop_reason(),
        };
    }

    let fatal = !chat_text.ok && chat_text.status.map(is_fatal_probe_status).unwrap_or(false);

    if fatal {
        {
            let mut b = budget.lock().unwrap();
            if let Some(abort_reason) = b.resolve_abort_reason(&chat_text, &model.id) {
                b.aborted = true;
                b.abort_reason = Some(abort_reason);
                incomplete = true;
            }
        }
        if chat_text.aborted_by_guard == Some(true) {
            incomplete = true;
        }
        let reason = format!(
            "short-circuited after chat HTTP {}",
            chat_text.status.unwrap_or(0)
        );
        return SingleProbeOutcome {
            incomplete,
            skip_reason: None,
            snapshot: Some(ModelProbeSnapshot {
                last_probed_at: now_iso.to_string(),
                chat_text,
                tool_call: skipped_outcome(&reason),
                reasoning_disableable: skipped_reasoning_outcome(&reason),
                json_extraction: skipped_outcome(&reason),
                finance_math: skipped_outcome(&reason),
                vision: if model.advertised.vision {
                    Some(skipped_outcome(&reason))
                } else {
                    None
                },
            }),
        };
    }

    let mut model_rate_limited = false;
    let tool_call = if !model.advertised.tools {
        skipped_outcome("tools not advertised")
    } else if let Some(stopped) = stop_reason() {
        incomplete = true;
        skipped_outcome(&stopped)
    } else {
        let tc = probe_tool_call(client, &model.id, model.tool_only).await;
        if note_outcome(&tc, &mut incomplete) {
            model_rate_limited = true;
        }
        tc
    };

    if model.tool_only {
        let reason = "tool-only model";
        return SingleProbeOutcome {
            incomplete,
            skip_reason: None,
            snapshot: Some(ModelProbeSnapshot {
                last_probed_at: now_iso.to_string(),
                chat_text,
                tool_call,
                reasoning_disableable: skipped_reasoning_outcome(reason),
                json_extraction: skipped_outcome(reason),
                finance_math: skipped_outcome(reason),
                vision: if model.advertised.vision {
                    Some(skipped_outcome(reason))
                } else {
                    None
                },
            }),
        };
    }

    let mut model_not_found = false;
    let reasoning_disableable = if model_rate_limited {
        skipped_reasoning_outcome("short-circuited after model HTTP 429")
    } else if let Some(stopped) = stop_reason() {
        incomplete = true;
        skipped_reasoning_outcome(&stopped)
    } else {
        let out = probe_reasoning(
            client,
            &model.id,
            model.advertised.reasoning_effort == Some(true),
        )
        .await;
        if note_outcome(&out.base, &mut incomplete) {
            model_rate_limited = true;
        }
        if out.effort_rate_limited == Some(true)
            && out.base.rate_limit_scope != Some(RateLimitScope::Account)
        {
            let mut b = budget.lock().unwrap();
            b.model_429_ids.insert(model.id.clone());
            if b.model_429_ids.len() >= MODEL_429_ESCALATION_THRESHOLD {
                b.aborted = true;
                b.abort_reason = Some(format!(
                    "provider sweep aborted after HTTP 429 across {} models",
                    b.model_429_ids.len()
                ));
                incomplete = true;
            }
            model_rate_limited = true;
        }
        if out.effort_not_found == Some(true) {
            model_not_found = true;
        }
        out
    };

    let secondary_skip_reason = if model_rate_limited {
        Some("short-circuited after model HTTP 429")
    } else if model_not_found {
        Some("short-circuited after reasoning_effort HTTP 404")
    } else {
        None
    };

    let json_extraction = if let Some(reason) = secondary_skip_reason {
        skipped_outcome(reason)
    } else if let Some(stopped) = stop_reason() {
        incomplete = true;
        skipped_outcome(&stopped)
    } else {
        let out = probe_json_extraction(client, &model.id).await;
        if note_outcome(&out, &mut incomplete) {
            model_rate_limited = true;
        }
        out
    };

    let finance_math = if model_rate_limited {
        skipped_outcome("short-circuited after model HTTP 429")
    } else if model_not_found {
        skipped_outcome("short-circuited after reasoning_effort HTTP 404")
    } else if let Some(stopped) = stop_reason() {
        incomplete = true;
        skipped_outcome(&stopped)
    } else {
        let out = probe_finance_math(client, &model.id).await;
        if note_outcome(&out, &mut incomplete) {
            model_rate_limited = true;
        }
        out
    };

    let vision = if !model.advertised.vision {
        None
    } else if model_rate_limited {
        Some(skipped_outcome("short-circuited after model HTTP 429"))
    } else if model_not_found {
        Some(skipped_outcome(
            "short-circuited after reasoning_effort HTTP 404",
        ))
    } else if let Some(stopped) = stop_reason() {
        incomplete = true;
        Some(skipped_outcome(&stopped))
    } else {
        let out = probe_vision(client, &model.id).await;
        let _ = note_outcome(&out, &mut incomplete);
        Some(out)
    };

    SingleProbeOutcome {
        incomplete,
        skip_reason: None,
        snapshot: Some(ModelProbeSnapshot {
            last_probed_at: now_iso.to_string(),
            chat_text,
            tool_call,
            reasoning_disableable,
            json_extraction,
            finance_math,
            vision,
        }),
    }
}

pub async fn run_live_probes(options: RunProbesOptions<'_>) -> anyhow::Result<ProbeRunResult> {
    let safe_max_requests =
        resolve_finite_non_neg_usize(options.max_requests, DEFAULT_MAX_PROBE_REQUESTS);
    let safe_max_duration_ms =
        resolve_finite_non_neg_u64(options.max_duration_ms, DEFAULT_MAX_PROBE_DURATION_MS);

    let deadline = Instant::now() + Duration::from_millis(safe_max_duration_ms);
    let budget = Arc::new(Mutex::new(ProbeBudget {
        remaining: safe_max_requests,
        deadline,
        aborted: false,
        abort_reason: None,
        model_429_ids: HashSet::new(),
    }));

    let filter_set: Option<HashSet<&str>> = if options.only_model_ids.is_empty() {
        None
    } else {
        Some(options.only_model_ids.iter().map(|s| s.as_str()).collect())
    };
    let now_ms = parse_iso_ms(options.now_iso).unwrap_or(0);

    let snapshots = Arc::new(Mutex::new(IndexMap::<String, ModelProbeSnapshot>::new()));
    let skipped = Arc::new(Mutex::new(Vec::<SkippedProbe>::new()));
    let incomplete_ids = Arc::new(Mutex::new(HashSet::<String>::new()));
    let mut queue: Vec<ActiveModelState> = Vec::new();

    let mut active_sorted: Vec<&ActiveModelState> = options.state.active_models.values().collect();
    active_sorted.sort_by(|a, b| locale_cmp(&a.id, &b.id));

    for model in active_sorted {
        if let Some(ref fs) = filter_set {
            if !fs.contains(model.id.as_str()) {
                continue;
            }
        }
        let kind_check = can_probe_model_kind(model.kind);
        if !kind_check.eligible {
            skipped.lock().unwrap().push(SkippedProbe {
                id: model.id.clone(),
                reason: kind_check
                    .skip_reason
                    .unwrap_or_else(|| "ineligible kind".to_string()),
            });
            continue;
        }
        let Some(catalog_entry) = options.catalog_by_id.get(&model.id) else {
            skipped.lock().unwrap().push(SkippedProbe {
                id: model.id.clone(),
                reason: "absent from live catalog".to_string(),
            });
            continue;
        };

        assert_free_for_probe(catalog_entry, Some(&options.state.revoked))?;

        if is_fresh_healthy_model(model, options.skip_fresh_hours, now_ms) {
            let hours_str = if options.skip_fresh_hours.fract() == 0.0 {
                format!("{}", options.skip_fresh_hours as u64)
            } else {
                format!("{}", options.skip_fresh_hours)
            };
            skipped.lock().unwrap().push(SkippedProbe {
                id: model.id.clone(),
                reason: format!("probed within {hours_str}h and healthy"),
            });
            continue;
        }

        queue.push(model.clone());
    }

    let safe_concurrency = resolve_finite_non_neg_usize(options.concurrency, 2).clamp(1, 4);
    let worker_count = safe_concurrency.min(queue.len().max(1)).max(1);
    let queue = Arc::new(queue);
    let next_index = Arc::new(AtomicUsize::new(0));
    let revoked_snapshot = Arc::new(options.state.revoked.clone());
    let catalog_snapshot = Arc::new(options.catalog_by_id.clone());
    let now_iso_owned = Arc::new(options.now_iso.to_string());

    if !queue.is_empty() {
        let mut handles = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let queue = Arc::clone(&queue);
            let next_index = Arc::clone(&next_index);
            let budget = Arc::clone(&budget);
            let snapshots = Arc::clone(&snapshots);
            let skipped = Arc::clone(&skipped);
            let incomplete_ids = Arc::clone(&incomplete_ids);
            let revoked_snapshot = Arc::clone(&revoked_snapshot);
            let catalog_snapshot = Arc::clone(&catalog_snapshot);
            let now_iso = Arc::clone(&now_iso_owned);
            let base_client = options.client.clone();

            handles.push(tokio::spawn(async move {
                loop {
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    if idx >= queue.len() {
                        return Ok::<(), CostGateError>(());
                    }
                    let model = &queue[idx];
                    if let Some(reason) = budget.lock().unwrap().stop_reason() {
                        skipped.lock().unwrap().push(SkippedProbe {
                            id: model.id.clone(),
                            reason,
                        });
                        continue;
                    }
                    let Some(catalog_entry) = catalog_snapshot.get(&model.id) else {
                        skipped.lock().unwrap().push(SkippedProbe {
                            id: model.id.clone(),
                            reason: "absent from live catalog".to_string(),
                        });
                        continue;
                    };
                    assert_free_for_probe(catalog_entry, Some(&revoked_snapshot))?;

                    let guard_blocked = Arc::new(AtomicBool::new(false));
                    let guard_budget = Arc::clone(&budget);
                    let guard_flag = Arc::clone(&guard_blocked);
                    let guarded_client = base_client
                        .with_attempt_guard(Arc::new(move || {
                            let mut b = guard_budget.lock().unwrap();
                            if let Some(reason) = b.stop_reason() {
                                guard_flag.store(true, Ordering::Relaxed);
                                return Some(reason);
                            }
                            b.remaining -= 1;
                            None
                        }))
                        .with_deadline(deadline);

                    let result = probe_single_model(
                        &guarded_client,
                        model,
                        &now_iso,
                        &budget,
                        &guard_blocked,
                    )
                    .await;
                    let Some(snap) = result.snapshot else {
                        skipped.lock().unwrap().push(SkippedProbe {
                            id: model.id.clone(),
                            reason: result
                                .skip_reason
                                .unwrap_or_else(|| "probe skipped by guard".to_string()),
                        });
                        continue;
                    };
                    snapshots.lock().unwrap().insert(model.id.clone(), snap);
                    if result.incomplete {
                        incomplete_ids.lock().unwrap().insert(model.id.clone());
                    }
                }
            }));
        }

        for h in handles {
            match h.await {
                Ok(res) => res?,
                Err(join_err) => bail!("Probe worker task failed: {join_err}"),
            }
        }
    }

    let b = budget.lock().unwrap();
    Ok(ProbeRunResult {
        snapshots: Arc::try_unwrap(snapshots).unwrap().into_inner().unwrap(),
        skipped: Arc::try_unwrap(skipped).unwrap().into_inner().unwrap(),
        incomplete_ids: Arc::try_unwrap(incomplete_ids)
            .unwrap()
            .into_inner()
            .unwrap(),
        aborted: b.aborted,
        abort_reason: b.abort_reason.clone(),
    })
}
