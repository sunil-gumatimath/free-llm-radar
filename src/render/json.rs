use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{bail, Result};
use indexmap::IndexMap;
use regex::Regex;

use crate::config::strip_url_sensitive_parts;
use crate::profiles::{compute_profiles, ComputeProfilesOptions, PROFILE_NAMES};
use crate::state::{assert_safe_provider_name, write_json_atomic};
use crate::types::{
    locale_cmp, parse_iso_ms, ActiveModelState, AllProvidersOutput, AllProvidersSummary,
    ChangeEvent, ProfileName, ProfileOutput, ProviderOutput, ProviderState, PublishedHealth,
    PublishedModel, PublishedModelWithProvider, RevokedEntry, RevokedEntryWithProvider,
};
use crate::validate::{
    assert_valid, validate_all_providers_output, validate_profile_output, validate_provider_output,
};

static HTTP_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").unwrap());

#[derive(Debug, Clone, Default)]
pub struct BuildOutputOptions {
    pub now_iso: Option<String>,
    pub max_provider_age_hours: Option<f64>,
    pub allow_stealth_in_coding: bool,
    pub allow_train_on_prompts_in_coding: bool,
}

fn sanitize_source(source: &str) -> String {
    if HTTP_SCHEME_RE.is_match(source) {
        strip_url_sensitive_parts(source)
    } else {
        source.to_string()
    }
}

fn to_published_model(
    model: &ActiveModelState,
    profile_tags: &[ProfileName],
) -> Result<PublishedModel> {
    if !model.free {
        bail!(
            r#"Refusing to publish non-free model "{}" as free: true."#,
            model.qualified_id
        );
    }
    let mut merged_tags: BTreeSet<String> = model.tags.iter().cloned().collect();
    for p in profile_tags {
        merged_tags.insert(p.as_str().to_string());
    }
    let last_probed_at = model
        .health
        .as_ref()
        .and_then(|h| h.last_probed_at.clone())
        .or_else(|| model.probes.as_ref().map(|p| p.last_probed_at.clone()));

    Ok(PublishedModel {
        id: model.id.clone(),
        qualified_id: model.qualified_id.clone(),
        name: model.name.clone(),
        status: "active".to_string(),
        kind: model.kind,
        free: true,
        free_source: model.free_source,
        privacy_tier: model.privacy_tier,
        tool_only: model.tool_only,
        context_length: model.context_length,
        max_output: model.max_output,
        advertised: model.advertised.clone(),
        probes: model.probes.clone(),
        health: PublishedHealth {
            first_seen_at: model.first_seen_at.clone(),
            last_seen_at: model.last_seen_at.clone(),
            last_probed_at,
            success_rate_7d: model.health.as_ref().and_then(|h| h.success_rate_7d),
            rate_limit_hits_7d: model.health.as_ref().and_then(|h| h.rate_limit_hits_7d),
            latency_p50_ms: model.health.as_ref().and_then(|h| h.latency_p50_ms),
            latency_p95_ms: model.health.as_ref().and_then(|h| h.latency_p95_ms),
            consecutive_failures: model
                .health
                .as_ref()
                .map(|h| h.consecutive_failures)
                .unwrap_or(0),
            last_ok_at: model.health.as_ref().and_then(|h| h.last_ok_at.clone()),
        },
        notes: model.notes.clone(),
        tags: merged_tags.into_iter().collect(),
    })
}

pub fn build_provider_output(
    state: &ProviderState,
    options: &BuildOutputOptions,
) -> Result<ProviderOutput> {
    assert_safe_provider_name(&state.provider)?;
    let profiles = compute_profiles(
        &state.active_models,
        &state.revoked,
        state.profiles.as_ref(),
        &ComputeProfilesOptions {
            allow_stealth_in_coding: options.allow_stealth_in_coding,
            allow_train_on_prompts_in_coding: options.allow_train_on_prompts_in_coding,
            now_iso: Some(
                options
                    .now_iso
                    .clone()
                    .unwrap_or_else(|| state.last_run_at.clone()),
            ),
            max_probe_age_hours: None,
        },
    );

    let mut models_by_profile_tag: HashMap<&str, Vec<ProfileName>> = HashMap::new();
    for profile in PROFILE_NAMES {
        for id in profiles.get(profile) {
            models_by_profile_tag
                .entry(id.as_str())
                .or_default()
                .push(profile);
        }
    }

    let mut active_sorted: Vec<&ActiveModelState> = state.active_models.values().collect();
    active_sorted.sort_by(|a, b| locale_cmp(&a.id, &b.id));
    let mut models = Vec::with_capacity(active_sorted.len());
    for model in active_sorted {
        let p_tags = models_by_profile_tag
            .get(model.id.as_str())
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        models.push(to_published_model(model, p_tags)?);
    }

    let mut revoked: Vec<RevokedEntry> = state.revoked.values().cloned().collect();
    revoked.sort_by(|a, b| {
        locale_cmp(&b.detected_at, &a.detected_at).then_with(|| locale_cmp(&a.id, &b.id))
    });

    Ok(ProviderOutput {
        schema_version: 1,
        provider: state.provider.clone(),
        generated_at: state.last_run_at.clone(),
        source: sanitize_source(&state.source),
        catalog_count: state.last_catalog_count,
        models,
        revoked,
        profiles,
    })
}

pub fn build_all_providers_output(
    states: &[ProviderState],
    options: &BuildOutputOptions,
) -> Result<AllProvidersOutput> {
    let mut sorted_states: Vec<&ProviderState> = states.iter().collect();
    sorted_states.sort_by(|a, b| locale_cmp(&a.provider, &b.provider));

    let mut providers: IndexMap<String, ProviderOutput> = IndexMap::new();
    let mut models: Vec<PublishedModelWithProvider> = Vec::new();
    let mut revoked: Vec<RevokedEntryWithProvider> = Vec::new();
    let mut events: Vec<ChangeEvent> = Vec::new();
    let mut stale_providers: Vec<String> = Vec::new();

    let ref_now_ms = options.now_iso.as_deref().and_then(parse_iso_ms);
    let max_age_ms = ((options.max_provider_age_hours.unwrap_or(48.0)) * 3_600_000.0) as i64;

    let mut newest_at = "1970-01-01T00:00:00.000Z".to_string();
    let mut oldest_at = sorted_states
        .first()
        .map(|s| s.last_run_at.clone())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string());

    for state in &sorted_states {
        assert_safe_provider_name(&state.provider)?;
        if state.last_run_at > newest_at {
            newest_at = state.last_run_at.clone();
        }
        if state.last_run_at < oldest_at {
            oldest_at = state.last_run_at.clone();
        }
        if let Some(now_ms) = ref_now_ms {
            let stale = match parse_iso_ms(&state.last_run_at) {
                Some(ts) => now_ms - ts > max_age_ms,
                None => true,
            };
            if stale {
                stale_providers.push(state.provider.clone());
            }
        }

        let output = build_provider_output(state, options)?;

        let mut profile_map: HashMap<&str, Vec<ProfileName>> = HashMap::new();
        for profile in PROFILE_NAMES {
            for id in output.profiles.get(profile) {
                profile_map.entry(id.as_str()).or_default().push(profile);
            }
        }

        for model in &output.models {
            let mut m_profiles = profile_map
                .get(model.id.as_str())
                .cloned()
                .unwrap_or_default();
            m_profiles.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            models.push(PublishedModelWithProvider {
                model: model.clone(),
                provider: state.provider.clone(),
                profiles: m_profiles,
            });
        }
        for entry in &output.revoked {
            revoked.push(RevokedEntryWithProvider {
                entry: entry.clone(),
                provider: state.provider.clone(),
            });
        }
        events.extend(state.events.iter().cloned());
        providers.insert(state.provider.clone(), output);
    }

    models.sort_by(|a, b| {
        locale_cmp(&a.provider, &b.provider).then_with(|| locale_cmp(&a.model.id, &b.model.id))
    });
    revoked.sort_by(|a, b| {
        locale_cmp(&b.entry.detected_at, &a.entry.detected_at)
            .then_with(|| locale_cmp(&a.provider, &b.provider))
            .then_with(|| locale_cmp(&a.entry.id, &b.entry.id))
    });
    events.sort_by(|a, b| {
        locale_cmp(&b.detected_at, &a.detected_at).then_with(|| locale_cmp(&a.id, &b.id))
    });
    events.truncate(100);

    let probe_verified_count = models.iter().filter(|m| m.model.probes.is_some()).count();
    let unique_free_count = models
        .iter()
        .map(|m| m.model.id.as_str())
        .collect::<HashSet<_>>()
        .len();
    let generated_at = if !sorted_states.is_empty() {
        oldest_at
    } else {
        newest_at
    };

    Ok(AllProvidersOutput {
        schema_version: 1,
        generated_at: generated_at.clone(),
        oldest_provider_at: Some(generated_at),
        stale_providers: Some(stale_providers),
        summary: AllProvidersSummary {
            provider_count: sorted_states.len(),
            active_free_count: models.len(),
            unique_free_count: Some(unique_free_count),
            revoked_count: revoked.len(),
            probe_verified_count,
        },
        providers,
        models,
        revoked,
        events,
    })
}

pub struct EmittedProviderJson {
    pub provider_path: PathBuf,
    pub profile_paths: Vec<PathBuf>,
}

pub fn emit_provider_json(
    public_dir: &Path,
    state: &ProviderState,
    emit_profiles: bool,
    options: &BuildOutputOptions,
) -> Result<EmittedProviderJson> {
    assert_safe_provider_name(&state.provider)?;
    let output = build_provider_output(state, options)?;
    let output_val = serde_json::to_value(&output)?;
    assert_valid(
        &validate_provider_output(&output_val, "$"),
        &format!("v1/{}.json", state.provider),
    )?;
    let provider_path = public_dir
        .join("v1")
        .join(format!("{}.json", state.provider));
    write_json_atomic(&provider_path, &output)?;

    let mut profile_paths = Vec::new();
    if emit_profiles {
        let by_id: HashMap<&str, &PublishedModel> =
            output.models.iter().map(|m| (m.id.as_str(), m)).collect();
        for profile in PROFILE_NAMES {
            let ids = output.profiles.get(profile).to_vec();
            let entries: Vec<PublishedModel> = ids
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|m| (*m).clone()))
                .collect();
            let profile_output = ProfileOutput {
                schema_version: 1,
                provider: state.provider.clone(),
                profile,
                generated_at: state.last_run_at.clone(),
                source: sanitize_source(&state.source),
                models: ids,
                entries,
            };
            let profile_val = serde_json::to_value(&profile_output)?;
            assert_valid(
                &validate_profile_output(&profile_val, "$"),
                &format!("v1/profiles/{}.json", profile.as_str()),
            )?;
            let profile_path = public_dir
                .join("v1")
                .join("profiles")
                .join(format!("{}.json", profile.as_str()));
            write_json_atomic(&profile_path, &profile_output)?;
            profile_paths.push(profile_path);
        }
    }

    Ok(EmittedProviderJson {
        provider_path,
        profile_paths,
    })
}

pub fn emit_all_providers_json(
    public_dir: &Path,
    states: &[ProviderState],
    options: &BuildOutputOptions,
) -> Result<(PathBuf, AllProvidersOutput)> {
    let output = build_all_providers_output(states, options)?;
    let output_val = serde_json::to_value(&output)?;
    assert_valid(
        &validate_all_providers_output(&output_val, "$"),
        "v1/all.json",
    )?;
    let all_path = public_dir.join("v1").join("all.json");
    write_json_atomic(&all_path, &output)?;
    Ok((all_path, output))
}
