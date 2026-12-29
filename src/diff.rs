use std::collections::{HashMap, HashSet};

use anyhow::{bail, Result};
use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::adapters::shared::{is_reserved_id, merge_duplicate_entries};
use crate::classify::{
    classify_model, derive_tags, looks_free_by_suffix, resolve_override, strip_free_suffix,
};
use crate::config::redact_secrets;
use crate::profiles::empty_profiles;
use crate::types::{
    locale_cmp, parse_iso_ms, ActiveModelState, ChangeEvent, ChangeEventKind, ConsumerDriftEntry,
    ConsumerDriftReport, DefaultModelStatus, ModelKind, NormalizedCatalog, NormalizedCatalogEntry,
    OverridesFile, PrivacyTier, ProviderProfiles, ProviderState, RevokedEntry, RevokedReason,
    TrackedConsumer,
};

#[derive(Debug, Clone)]
pub struct CatalogGuardOptions {
    pub min_catalog_ratio: f64,
    pub min_free_ratio: f64,
    pub min_free_count: usize,
    pub min_cumulative_free_ratio: f64,
    pub allow_free_collapse: bool,
    pub unsafe_disable_catalog_guard: bool,
}

impl Default for CatalogGuardOptions {
    fn default() -> Self {
        Self {
            min_catalog_ratio: 0.5,
            min_free_ratio: 0.5,
            min_free_count: 1,
            min_cumulative_free_ratio: 0.25,
            allow_free_collapse: false,
            unsafe_disable_catalog_guard: false,
        }
    }
}

pub struct ReconcileInput<'a> {
    pub catalog: &'a NormalizedCatalog,
    pub previous_state: Option<&'a ProviderState>,
    pub overrides: &'a OverridesFile,
    pub now_iso: &'a str,
    pub guard: CatalogGuardOptions,
    pub max_events: usize,
    pub tombstone_retention_days: u64,
}

#[derive(Debug)]
pub struct ReconcileResult {
    pub state: ProviderState,
    pub new_events: Vec<ChangeEvent>,
}

/// Fail-loud guard: refuse empty, truncated, gradually eroding, or wiped-out
/// free-tier catalogs so an upstream outage or pricing bug cannot wipe
/// `state.json` or publish zero free models without explicit opt-in.
pub fn assert_catalog_healthy(
    catalog: &NormalizedCatalog,
    previous_state: Option<&ProviderState>,
    options: &CatalogGuardOptions,
) -> Result<()> {
    if options.unsafe_disable_catalog_guard {
        return Ok(());
    }

    if catalog.entries.is_empty() {
        bail!(
            "Aborting {} discovery: catalog from {} is empty (0 models).",
            catalog.provider,
            catalog.source
        );
    }

    if let Some(prev) = previous_state {
        if prev.last_catalog_count > 0 && options.min_catalog_ratio > 0.0 {
            let min_expected_total =
                ((prev.last_catalog_count as f64) * options.min_catalog_ratio).ceil() as usize;
            if catalog.entries.len() < min_expected_total {
                bail!(
                    "Aborting {} discovery: catalog shrank from {} to {} models (below {}% floor of {}).",
                    catalog.provider,
                    prev.last_catalog_count,
                    catalog.entries.len(),
                    (options.min_catalog_ratio * 100.0).round() as u64,
                    min_expected_total
                );
            }
        }
    }

    if !options.allow_free_collapse {
        let next_free_count = catalog.entries.iter().filter(|e| e.free).count();
        if next_free_count < options.min_free_count {
            bail!(
                "Aborting {} discovery: free model count ({}) is below absolute floor of {} (pass --allow-free-collapse to override intentionally).",
                catalog.provider,
                next_free_count,
                options.min_free_count
            );
        }
        if let Some(prev) = previous_state {
            let prev_free_count = prev.active_models.len();
            if prev_free_count > 0 {
                let ratio_floor =
                    ((prev_free_count as f64) * options.min_free_ratio).ceil() as usize;
                let required_free = options.min_free_count.max(ratio_floor);
                if next_free_count < required_free {
                    bail!(
                        "Aborting {} discovery: free model count collapsed from {} to {} (below floor of {}; pass --allow-free-collapse to override intentionally).",
                        catalog.provider,
                        prev_free_count,
                        next_free_count,
                        required_free
                    );
                }
            }
            let peak_free = (prev.peak_free_count.unwrap_or(0) as usize).max(prev_free_count);
            if peak_free > 0 && options.min_cumulative_free_ratio > 0.0 {
                let cumulative_floor = options
                    .min_free_count
                    .max(((peak_free as f64) * options.min_cumulative_free_ratio).ceil() as usize);
                if next_free_count < cumulative_floor {
                    bail!(
                        "Aborting {} discovery: free model count declined from peak {} to {} (below cumulative floor of {}; pass --allow-free-collapse to override intentionally).",
                        catalog.provider,
                        peak_free,
                        next_free_count,
                        cumulative_floor
                    );
                }
            }
        }
    }

    Ok(())
}

fn dedupe_catalog_entries(entries: &[NormalizedCatalogEntry]) -> Vec<NormalizedCatalogEntry> {
    let mut map: IndexMap<String, NormalizedCatalogEntry> = IndexMap::new();
    for entry in entries {
        if entry.id.is_empty() || is_reserved_id(&entry.id) {
            continue;
        }
        if let Some(existing) = map.get(&entry.id) {
            let merged = merge_duplicate_entries(existing, entry);
            map.insert(entry.id.clone(), merged);
        } else {
            map.insert(entry.id.clone(), entry.clone());
        }
    }
    map.into_values().collect()
}

fn make_event(
    provider: &str,
    kind: ChangeEventKind,
    model_id: &str,
    detected_at: &str,
    summary: String,
    details: Option<IndexMap<String, Value>>,
) -> ChangeEvent {
    ChangeEvent {
        id: format!("{provider}:{kind}:{model_id}:{detected_at}"),
        kind,
        provider: provider.to_string(),
        model_id: model_id.to_string(),
        qualified_id: format!("{provider}/{model_id}"),
        detected_at: detected_at.to_string(),
        summary,
        details,
    }
}

fn value_display_js(v: &Value) -> String {
    match v {
        Value::Null => "undefined".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn format_change_map(changes: &IndexMap<String, Value>) -> String {
    changes
        .iter()
        .map(|(k, v)| {
            let from = v
                .get("from")
                .map(value_display_js)
                .unwrap_or_else(|| "undefined".to_string());
            let to = v
                .get("to")
                .map(value_display_js)
                .unwrap_or_else(|| "undefined".to_string());
            format!("{k}: {from} -> {to}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn diff_capabilities(prev: &ActiveModelState, next: &ActiveModelState) -> IndexMap<String, Value> {
    let mut changes = IndexMap::new();
    if prev.kind != next.kind {
        changes.insert(
            "kind".to_string(),
            json!({ "from": prev.kind, "to": next.kind }),
        );
    }
    if prev.tool_only != next.tool_only {
        changes.insert(
            "toolOnly".to_string(),
            json!({ "from": prev.tool_only, "to": next.tool_only }),
        );
    }
    if prev.advertised.tools != next.advertised.tools {
        changes.insert(
            "tools".to_string(),
            json!({ "from": prev.advertised.tools, "to": next.advertised.tools }),
        );
    }
    if prev.advertised.vision != next.advertised.vision {
        changes.insert(
            "vision".to_string(),
            json!({ "from": prev.advertised.vision, "to": next.advertised.vision }),
        );
    }
    if prev.context_length != next.context_length {
        let mut obj = serde_json::Map::new();
        if let Some(v) = prev.context_length {
            obj.insert("from".to_string(), json!(v));
        }
        if let Some(v) = next.context_length {
            obj.insert("to".to_string(), json!(v));
        }
        changes.insert("contextLength".to_string(), Value::Object(obj));
    }
    if prev.max_output != next.max_output {
        let mut obj = serde_json::Map::new();
        if let Some(v) = prev.max_output {
            obj.insert("from".to_string(), json!(v));
        }
        if let Some(v) = next.max_output {
            obj.insert("to".to_string(), json!(v));
        }
        changes.insert("maxOutput".to_string(), Value::Object(obj));
    }
    changes
}

fn diff_privacy(prev: &ActiveModelState, next: &ActiveModelState) -> IndexMap<String, Value> {
    let mut changes = IndexMap::new();
    if prev.privacy_tier != next.privacy_tier {
        changes.insert(
            "privacyTier".to_string(),
            json!({ "from": prev.privacy_tier, "to": next.privacy_tier }),
        );
    }
    if prev.advertised.may_train_on_your_prompts != next.advertised.may_train_on_your_prompts {
        let mut obj = serde_json::Map::new();
        if let Some(v) = prev.advertised.may_train_on_your_prompts {
            obj.insert("from".to_string(), json!(v));
        }
        if let Some(v) = next.advertised.may_train_on_your_prompts {
            obj.insert("to".to_string(), json!(v));
        }
        changes.insert("mayTrainOnYourPrompts".to_string(), Value::Object(obj));
    }
    changes
}

pub fn reconcile_catalog(input: ReconcileInput<'_>) -> Result<ReconcileResult> {
    let deduped_entries = dedupe_catalog_entries(&input.catalog.entries);
    let catalog = NormalizedCatalog {
        provider: input.catalog.provider,
        source: input.catalog.source.clone(),
        entries: deduped_entries,
    };

    assert_catalog_healthy(&catalog, input.previous_state, &input.guard)?;

    let provider = catalog.provider.as_str();
    let provider_prefix = format!("{provider}/");

    let mut prev_active_map: IndexMap<String, ActiveModelState> = IndexMap::new();
    if let Some(prev) = input.previous_state {
        for (k, v) in &prev.active_models {
            if !is_reserved_id(k) {
                prev_active_map.insert(k.clone(), v.clone());
            }
        }
    }

    let mut next_revoked_map: IndexMap<String, RevokedEntry> = IndexMap::new();
    if let Some(prev) = input.previous_state {
        for (k, v) in &prev.revoked {
            if !is_reserved_id(k) {
                next_revoked_map.insert(k.clone(), v.clone());
            }
        }
    }

    for seed in &input.overrides.seed_revoked {
        if is_reserved_id(&seed.id) {
            continue;
        }
        let seed_qualified_id = match seed.qualified_id.as_deref() {
            Some(q) if !q.is_empty() => q.to_string(),
            _ => format!("{provider}/{}", seed.id),
        };
        if !seed_qualified_id.starts_with(&provider_prefix) {
            continue;
        }
        if !next_revoked_map.contains_key(&seed.id) && !prev_active_map.contains_key(&seed.id) {
            next_revoked_map.insert(
                seed.id.clone(),
                RevokedEntry {
                    id: seed.id.clone(),
                    qualified_id: format!("{provider}/{}", seed.id),
                    reason: seed.reason,
                    detected_at: seed.detected_at.clone(),
                    looks_free_by_suffix: seed
                        .looks_free_by_suffix
                        .unwrap_or_else(|| looks_free_by_suffix(&seed.id)),
                    note: seed.note.clone(),
                },
            );
        }
    }

    let catalog_by_id: HashMap<&str, &NormalizedCatalogEntry> =
        catalog.entries.iter().map(|e| (e.id.as_str(), e)).collect();

    let mut next_active_map: IndexMap<String, ActiveModelState> = IndexMap::new();
    let mut new_events: Vec<ChangeEvent> = Vec::new();
    let mut sorted_entries: Vec<&NormalizedCatalogEntry> = catalog.entries.iter().collect();
    sorted_entries.sort_by(|a, b| locale_cmp(&a.id, &b.id));

    for entry in sorted_entries {
        if entry.free {
            let classified = classify_model(entry, &input.overrides.models);
            let prev = prev_active_map.get(&entry.id);
            let description = entry.description.as_deref().map(|d| {
                redact_secrets(d, &[])
                    .chars()
                    .take(1024)
                    .collect::<String>()
            });
            let active = ActiveModelState {
                id: classified.id,
                qualified_id: classified.qualified_id,
                name: classified.name,
                kind: classified.kind,
                free: classified.free,
                free_source: classified.free_source,
                privacy_tier: classified.privacy_tier,
                tool_only: classified.tool_only,
                context_length: classified.context_length,
                max_output: classified.max_output,
                advertised: classified.advertised,
                notes: classified.notes,
                tags: classified.tags,
                status: "active".to_string(),
                description,
                first_seen_at: prev
                    .map(|p| p.first_seen_at.clone())
                    .unwrap_or_else(|| input.now_iso.to_string()),
                last_seen_at: input.now_iso.to_string(),
                probes: prev.and_then(|p| p.probes.clone()),
                health: prev.and_then(|p| p.health.clone()),
            };

            if let Some(prev) = prev {
                let cap_diff = diff_capabilities(prev, &active);
                if !cap_diff.is_empty() {
                    let summary = format!(
                        "Capabilities changed for {} ({})",
                        entry.id,
                        format_change_map(&cap_diff)
                    );
                    new_events.push(make_event(
                        provider,
                        ChangeEventKind::CapabilityChanged,
                        &entry.id,
                        input.now_iso,
                        summary,
                        Some(cap_diff),
                    ));
                }
                let privacy_diff = diff_privacy(prev, &active);
                if !privacy_diff.is_empty() {
                    let summary = format!(
                        "Privacy metadata changed for {} ({})",
                        entry.id,
                        format_change_map(&privacy_diff)
                    );
                    new_events.push(make_event(
                        provider,
                        ChangeEventKind::PrivacyChanged,
                        &entry.id,
                        input.now_iso,
                        summary,
                        Some(privacy_diff),
                    ));
                }
            } else if let Some(prior) = next_revoked_map.shift_remove(&entry.id) {
                let date_part: String = prior.detected_at.chars().take(10).collect();
                let mut details = IndexMap::new();
                details.insert("previousReason".to_string(), json!(prior.reason));
                details.insert("previousDetectedAt".to_string(), json!(prior.detected_at));
                new_events.push(make_event(
                    provider,
                    ChangeEventKind::Reinstated,
                    &entry.id,
                    input.now_iso,
                    format!(
                        "Reinstated to free tier: {} (previously {} on {})",
                        entry.id, prior.reason, date_part
                    ),
                    Some(details),
                ));
            } else {
                let mut details = IndexMap::new();
                details.insert("kind".to_string(), json!(active.kind));
                details.insert("privacyTier".to_string(), json!(active.privacy_tier));
                details.insert("tools".to_string(), json!(active.advertised.tools));
                details.insert("vision".to_string(), json!(active.advertised.vision));
                new_events.push(make_event(
                    provider,
                    ChangeEventKind::Added,
                    &entry.id,
                    input.now_iso,
                    format!(
                        "Added free model: {} ({}, privacy={})",
                        entry.id, active.kind, active.privacy_tier
                    ),
                    Some(details),
                ));
            }

            next_active_map.insert(entry.id.clone(), active);
            continue;
        }

        // Non-free entry: catch both active-to-paid flips and unseen `:free` suffix traps.
        let suffix_trap = looks_free_by_suffix(&entry.id);
        if prev_active_map.contains_key(&entry.id) {
            next_revoked_map.insert(
                entry.id.clone(),
                RevokedEntry {
                    id: entry.id.clone(),
                    qualified_id: entry.qualified_id.clone(),
                    reason: RevokedReason::FlippedPaid,
                    detected_at: input.now_iso.to_string(),
                    looks_free_by_suffix: suffix_trap,
                    note: Some(if suffix_trap {
                        "Previously free model now marked non-free while keeping free-tier suffix."
                            .to_string()
                    } else {
                        "Previously free model is now marked non-free in catalog.".to_string()
                    }),
                },
            );
            let mut details = IndexMap::new();
            details.insert("looksFreeBySuffix".to_string(), json!(suffix_trap));
            details.insert("freeSource".to_string(), json!(entry.free_source));
            new_events.push(make_event(
                provider,
                ChangeEventKind::FlippedPaid,
                &entry.id,
                input.now_iso,
                format!(
                    "Flipped paid: {}{}",
                    entry.id,
                    if suffix_trap {
                        " (retains :free/-free suffix)"
                    } else {
                        ""
                    }
                ),
                Some(details),
            ));
        } else if suffix_trap && !next_revoked_map.contains_key(&entry.id) {
            next_revoked_map.insert(
                entry.id.clone(),
                RevokedEntry {
                    id: entry.id.clone(),
                    qualified_id: entry.qualified_id.clone(),
                    reason: RevokedReason::FlippedPaid,
                    detected_at: input.now_iso.to_string(),
                    looks_free_by_suffix: true,
                    note: Some(
                        "Catalog marks model as non-free while ID carries a free-tier suffix."
                            .to_string(),
                    ),
                },
            );
            let mut details = IndexMap::new();
            details.insert("looksFreeBySuffix".to_string(), json!(true));
            details.insert("freeSource".to_string(), json!(entry.free_source));
            new_events.push(make_event(
                provider,
                ChangeEventKind::FlippedPaid,
                &entry.id,
                input.now_iso,
                format!(
                    "Suffix trap detected (paid with free-tier suffix): {}",
                    entry.id
                ),
                Some(details),
            ));
        }
    }

    let mut prev_ids: Vec<String> = prev_active_map.keys().cloned().collect();
    prev_ids.sort();
    for id in prev_ids {
        if !catalog_by_id.contains_key(id.as_str()) {
            let suffix_trap = looks_free_by_suffix(&id);
            let paid_counterpart_id = strip_free_suffix(&id);
            let paid_counterpart = if paid_counterpart_id != id {
                catalog_by_id.get(paid_counterpart_id.as_str()).copied()
            } else {
                None
            };
            let has_paid_counterpart = paid_counterpart.map(|p| !p.free).unwrap_or(false);
            let note = if has_paid_counterpart {
                format!(
                    "Removed from free catalog; paid counterpart {paid_counterpart_id} is present."
                )
            } else {
                "Previously free model disappeared from catalog.".to_string()
            };
            next_revoked_map.insert(
                id.clone(),
                RevokedEntry {
                    id: id.clone(),
                    qualified_id: format!("{provider}/{id}"),
                    reason: RevokedReason::RemovedFromCatalog,
                    detected_at: input.now_iso.to_string(),
                    looks_free_by_suffix: suffix_trap,
                    note: Some(note),
                },
            );
            let mut details = IndexMap::new();
            details.insert("looksFreeBySuffix".to_string(), json!(suffix_trap));
            if has_paid_counterpart {
                details.insert("paidCounterpartId".to_string(), json!(paid_counterpart_id));
            }
            new_events.push(make_event(
                provider,
                ChangeEventKind::Removed,
                &id,
                input.now_iso,
                format!(
                    "Removed from catalog: {id}{}",
                    if has_paid_counterpart {
                        format!(" (paid counterpart {paid_counterpart_id} exists)")
                    } else {
                        String::new()
                    }
                ),
                Some(details),
            ));
        }
    }

    // Expire stale "removed_from_catalog" tombstones only; `flipped_paid` persists.
    if input.tombstone_retention_days > 0 {
        if let Some(now_ms) = parse_iso_ms(input.now_iso) {
            let cutoff_ms = now_ms - (input.tombstone_retention_days as i64) * 86_400_000;
            next_revoked_map.retain(|_, entry| {
                if entry.reason != RevokedReason::RemovedFromCatalog {
                    return true;
                }
                match parse_iso_ms(&entry.detected_at) {
                    Some(detected_ms) => detected_ms >= cutoff_ms,
                    None => true,
                }
            });
        }
    }

    let mut merged_events = new_events.clone();
    if let Some(prev) = input.previous_state {
        merged_events.extend(prev.events.iter().cloned());
    }
    merged_events.sort_by(|a, b| {
        locale_cmp(&b.detected_at, &a.detected_at).then_with(|| locale_cmp(&a.id, &b.id))
    });
    merged_events.truncate(input.max_events);

    let prev_profiles = input
        .previous_state
        .and_then(|p| p.profiles.clone())
        .unwrap_or_else(empty_profiles);
    let next_profiles = ProviderProfiles {
        coding_agent: prev_profiles
            .coding_agent
            .into_iter()
            .filter(|id| next_active_map.contains_key(id))
            .collect(),
        finance_json: prev_profiles
            .finance_json
            .into_iter()
            .filter(|id| next_active_map.contains_key(id))
            .collect(),
        fast_chat: prev_profiles
            .fast_chat
            .into_iter()
            .filter(|id| next_active_map.contains_key(id))
            .collect(),
    };

    let prev_free_count = prev_active_map.len() as u64;
    let next_free_count = next_active_map.len() as u64;
    let catalog_len = catalog.entries.len() as u64;

    let peak_catalog_count = if input.guard.unsafe_disable_catalog_guard {
        catalog_len
    } else {
        input
            .previous_state
            .and_then(|p| p.peak_catalog_count)
            .unwrap_or(0)
            .max(
                input
                    .previous_state
                    .map(|p| p.last_catalog_count)
                    .unwrap_or(0),
            )
            .max(catalog_len)
    };
    let peak_free_count =
        if input.guard.allow_free_collapse || input.guard.unsafe_disable_catalog_guard {
            next_free_count
        } else {
            input
                .previous_state
                .and_then(|p| p.peak_free_count)
                .unwrap_or(0)
                .max(prev_free_count)
                .max(next_free_count)
        };

    Ok(ReconcileResult {
        state: ProviderState {
            provider: provider.to_string(),
            source: catalog.source,
            last_run_at: input.now_iso.to_string(),
            last_catalog_count: catalog_len,
            peak_catalog_count: Some(peak_catalog_count),
            peak_free_count: Some(peak_free_count),
            active_models: next_active_map,
            revoked: next_revoked_map,
            profiles: Some(next_profiles),
            events: merged_events,
        },
        new_events,
    })
}

/// Reclassify persisted active models in-place (used by `build` so stale
/// privacy tiers/kinds/tags from older code are never re-published unchanged).
pub fn reclassify_provider_state(
    state: &ProviderState,
    overrides: &OverridesFile,
) -> (ProviderState, usize) {
    let mut next_active: IndexMap<String, ActiveModelState> = IndexMap::new();
    let mut changed = 0usize;

    for (id, model) in &state.active_models {
        if is_reserved_id(id) {
            continue;
        }
        let override_entry = resolve_override(&model.id, &model.qualified_id, &overrides.models);
        let synthetic = NormalizedCatalogEntry {
            id: model.id.clone(),
            qualified_id: model.qualified_id.clone(),
            name: model.name.clone(),
            description: model.description.clone(),
            free: model.free,
            free_source: model.free_source,
            context_length: model.context_length,
            max_output: model.max_output,
            advertised: model.advertised.clone(),
            raw_is_free: None,
            has_zero_token_pricing: model.free,
            has_non_zero_extra_pricing: false,
            pricing_present: None,
            has_positive_token_pricing: None,
            invalid_is_free: None,
        };
        let reclassified = classify_model(&synthetic, &overrides.models);
        let privacy_tier =
            if model.privacy_tier.strictness() > reclassified.privacy_tier.strictness() {
                model.privacy_tier
            } else {
                reclassified.privacy_tier
            };
        let tool_only = if model.tool_only
            && model.description.is_none()
            && override_entry.and_then(|o| o.tool_only) != Some(false)
        {
            true
        } else {
            reclassified.tool_only
        };
        let tags =
            if privacy_tier != reclassified.privacy_tier || tool_only != reclassified.tool_only {
                derive_tags(
                    &reclassified.advertised,
                    reclassified.kind,
                    privacy_tier,
                    tool_only,
                    override_entry,
                )
            } else {
                reclassified.tags
            };

        if reclassified.kind != model.kind
            || privacy_tier != model.privacy_tier
            || tool_only != model.tool_only
            || reclassified.notes != model.notes
            || tags != model.tags
        {
            changed += 1;
        }

        let mut next_model = model.clone();
        next_model.kind = reclassified.kind;
        next_model.privacy_tier = privacy_tier;
        next_model.tool_only = tool_only;
        next_model.advertised = reclassified.advertised;
        next_model.advertised.tool_only_hint = if tool_only { Some(true) } else { None };
        next_model.notes = reclassified.notes;
        next_model.tags = tags;
        next_active.insert(id.clone(), next_model);
    }

    let mut next_state = state.clone();
    next_state.active_models = next_active;
    (next_state, changed)
}

pub fn compute_consumer_drift(
    consumers: &[TrackedConsumer],
    state: &ProviderState,
    catalog_by_id: Option<&HashMap<String, NormalizedCatalogEntry>>,
) -> Vec<ConsumerDriftReport> {
    let mut reports = Vec::new();

    for consumer in consumers {
        if consumer.provider != state.provider {
            continue;
        }

        let consumer_set: HashSet<&str> = consumer.models.iter().map(|s| s.as_str()).collect();
        let mut still_free = Vec::new();
        let mut flipped_paid = Vec::new();
        let mut missing_from_catalog = Vec::new();
        let mut flagged_non_ideal = Vec::new();

        for id in &consumer.models {
            let active = if is_reserved_id(id) {
                None
            } else {
                state.active_models.get(id)
            };
            let revoked = if is_reserved_id(id) {
                None
            } else {
                state.revoked.get(id)
            };
            let raw_entry = catalog_by_id.and_then(|m| m.get(id));
            let bare_id = strip_free_suffix(id);
            let paid_counterpart = if bare_id != *id {
                catalog_by_id.and_then(|m| m.get(&bare_id))
            } else {
                None
            };
            let has_paid_counterpart = paid_counterpart.map(|p| !p.free).unwrap_or(false);

            if let Some(active) = active {
                still_free.push(id.clone());
                let mut reasons = Vec::new();
                if active.kind != ModelKind::Chat {
                    reasons.push(format!("kind={}", active.kind));
                }
                if active.tool_only {
                    reasons.push("tool-only".to_string());
                }
                if consumer.require_standard_privacy && active.privacy_tier != PrivacyTier::Standard
                {
                    reasons.push(format!("privacy={}", active.privacy_tier));
                }
                if !reasons.is_empty() {
                    flagged_non_ideal.push(ConsumerDriftEntry {
                        id: id.clone(),
                        note: reasons.join(", "),
                        paid_counterpart_id: None,
                    });
                }
                continue;
            }

            if raw_entry.map(|r| !r.free).unwrap_or(false)
                || revoked
                    .map(|r| r.reason == RevokedReason::FlippedPaid)
                    .unwrap_or(false)
            {
                let note = revoked.and_then(|r| r.note.clone()).unwrap_or_else(|| {
                    if has_paid_counterpart {
                        format!("No longer free; paid counterpart {bare_id} is in catalog.")
                    } else {
                        "Present in catalog as non-free.".to_string()
                    }
                });
                flipped_paid.push(ConsumerDriftEntry {
                    id: id.clone(),
                    note,
                    paid_counterpart_id: if has_paid_counterpart {
                        Some(bare_id)
                    } else {
                        None
                    },
                });
                continue;
            }

            let note = if has_paid_counterpart {
                format!("Missing from catalog; paid counterpart {bare_id} is present (non-free).")
            } else {
                revoked
                    .and_then(|r| r.note.clone())
                    .unwrap_or_else(|| "Not present in live catalog.".to_string())
            };
            missing_from_catalog.push(ConsumerDriftEntry {
                id: id.clone(),
                note,
                paid_counterpart_id: if has_paid_counterpart {
                    Some(bare_id)
                } else {
                    None
                },
            });
        }

        let mut new_free_in_catalog: Vec<String> = state
            .active_models
            .values()
            .filter(|model| {
                if is_reserved_id(&model.id) || consumer_set.contains(model.id.as_str()) {
                    return false;
                }
                if model.kind != ModelKind::Chat || model.tool_only {
                    return false;
                }
                if consumer.require_standard_privacy && model.privacy_tier != PrivacyTier::Standard
                {
                    return false;
                }
                true
            })
            .map(|m| m.id.clone())
            .collect();
        new_free_in_catalog.sort();

        let default_model_status = if flipped_paid.iter().any(|e| e.id == consumer.default_model) {
            DefaultModelStatus::FlippedPaid
        } else if missing_from_catalog
            .iter()
            .any(|e| e.id == consumer.default_model)
        {
            DefaultModelStatus::Missing
        } else if flagged_non_ideal
            .iter()
            .any(|e| e.id == consumer.default_model)
        {
            DefaultModelStatus::Flagged
        } else {
            DefaultModelStatus::Ok
        };

        reports.push(ConsumerDriftReport {
            name: consumer.name.clone(),
            verified_at: consumer.verified_at.clone(),
            source: consumer.source.clone(),
            default_model: consumer.default_model.clone(),
            default_model_status,
            still_free,
            flipped_paid,
            missing_from_catalog,
            flagged_non_ideal,
            new_free_in_catalog,
        });
    }

    reports
}
