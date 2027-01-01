use std::cmp::Ordering;
use std::collections::HashSet;

use chrono::Utc;
use indexmap::IndexMap;

use crate::types::{
    locale_cmp, parse_iso_ms, ActiveModelState, ModelKind, PrivacyTier, ProbeSample, ProfileName,
    ProviderProfiles, RevokedEntry,
};

pub const DEFAULT_MAX_PROBE_AGE_HOURS: f64 = 48.0;

pub const PROFILE_NAMES: [ProfileName; 3] = [
    ProfileName::CodingAgent,
    ProfileName::FinanceJson,
    ProfileName::FastChat,
];

#[derive(Debug, Clone, Default)]
pub struct ComputeProfilesOptions {
    pub allow_stealth_in_coding: bool,
    pub allow_train_on_prompts_in_coding: bool,
    pub now_iso: Option<String>,
    pub max_probe_age_hours: Option<f64>,
}

pub fn empty_profiles() -> ProviderProfiles {
    ProviderProfiles {
        coding_agent: Vec::new(),
        finance_json: Vec::new(),
        fast_chat: Vec::new(),
    }
}

fn meets_static_policy(
    model: &ActiveModelState,
    profile: ProfileName,
    options: &ComputeProfilesOptions,
) -> bool {
    if model.kind != ModelKind::Chat || model.tool_only {
        return false;
    }
    let trains_on_prompts = model.advertised.may_train_on_your_prompts == Some(true);

    match profile {
        ProfileName::CodingAgent => {
            if trains_on_prompts && !options.allow_train_on_prompts_in_coding {
                return false;
            }
            let privacy_ok = model.privacy_tier == PrivacyTier::Standard
                || (options.allow_stealth_in_coding && model.privacy_tier == PrivacyTier::Stealth)
                || (options.allow_train_on_prompts_in_coding
                    && model.privacy_tier == PrivacyTier::LoggedUpstream
                    && trains_on_prompts);
            if !privacy_ok {
                return false;
            }
            if model.context_length.unwrap_or(0) < 128_000 {
                return false;
            }
            if model.max_output.unwrap_or(0) < 32_768 {
                return false;
            }
            true
        }
        ProfileName::FinanceJson => {
            model.privacy_tier == PrivacyTier::Standard && !trains_on_prompts
        }
        ProfileName::FastChat => {
            model.privacy_tier == PrivacyTier::Standard
                || (model.privacy_tier == PrivacyTier::LoggedUpstream && trains_on_prompts)
        }
    }
}

fn sample_passes_profile(sample: &ProbeSample, profile: ProfileName) -> bool {
    match profile {
        ProfileName::CodingAgent => sample.chat_ok && sample.tool_ok,
        ProfileName::FinanceJson => {
            sample.chat_ok && sample.reasoning_disableable_ok && sample.json_ok && sample.math_ok
        }
        ProfileName::FastChat => sample.chat_ok,
    }
}

fn current_probe_passes_profile(model: &ActiveModelState, profile: ProfileName) -> bool {
    let Some(probes) = model.probes.as_ref() else {
        return false;
    };
    match profile {
        ProfileName::CodingAgent => probes.chat_text.ok && probes.tool_call.ok,
        ProfileName::FinanceJson => {
            probes.chat_text.ok
                && probes.reasoning_disableable.base.ok
                && probes.json_extraction.ok
                && probes.finance_math.ok
        }
        ProfileName::FastChat => probes.chat_text.ok,
    }
}

/// Flap-resistant profile eligibility:
/// - Immediate exclusion if removed/revoked, static policy violated, or HTTP 404.
/// - Otherwise, if already in the profile, tolerate 1 failing probe cycle and
///   demote only on 2 consecutive failing samples.
fn qualifies_for_profile(
    model: &ActiveModelState,
    profile: ProfileName,
    previously_included: &HashSet<&str>,
    options: &ComputeProfilesOptions,
    now_ms: Option<i64>,
) -> bool {
    if !meets_static_policy(model, profile, options) {
        return false;
    }
    let Some(probes) = model.probes.as_ref() else {
        return false;
    };
    let Some(now_ms) = now_ms else {
        return false;
    };
    let Some(probed_ms) = parse_iso_ms(&probes.last_probed_at) else {
        return false;
    };
    let max_age_hours = options
        .max_probe_age_hours
        .unwrap_or(DEFAULT_MAX_PROBE_AGE_HOURS);
    let max_age_ms = (max_age_hours * 3_600_000.0) as i64;
    let max_future_skew_ms = 5 * 60_000;
    if probed_ms > now_ms + max_future_skew_ms || now_ms - probed_ms > max_age_ms {
        return false;
    }
    if model.health.as_ref().and_then(|h| h.last_failure_status) == Some(404) {
        return false;
    }

    if current_probe_passes_profile(model, profile) {
        return true;
    }

    if !previously_included.contains(model.id.as_str()) {
        return false;
    }

    let samples = model
        .health
        .as_ref()
        .map(|h| h.samples.as_slice())
        .unwrap_or(&[]);
    let Some(latest) = samples.last() else {
        return false;
    };
    if latest.not_found {
        return false;
    }
    if samples.len() < 2 {
        return true;
    }
    let prev = &samples[samples.len() - 2];
    if profile == ProfileName::FinanceJson
        && (latest.finance_probes_skipped_429 == Some(true)
            || prev.finance_probes_skipped_429 == Some(true))
    {
        return true;
    }
    let failed_last_two =
        !sample_passes_profile(latest, profile) && !sample_passes_profile(prev, profile);
    !failed_last_two
}

fn compare_coding_agent(a: &&ActiveModelState, b: &&ActiveModelState) -> Ordering {
    let sr_a = a
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(-1.0);
    let sr_b = b
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(-1.0);
    sr_b.total_cmp(&sr_a)
        .then_with(|| b.max_output.unwrap_or(0).cmp(&a.max_output.unwrap_or(0)))
        .then_with(|| {
            b.context_length
                .unwrap_or(0)
                .cmp(&a.context_length.unwrap_or(0))
        })
        .then_with(|| {
            let lat_a = a
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            let lat_b = b
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            lat_a.cmp(&lat_b)
        })
        .then_with(|| locale_cmp(&a.id, &b.id))
}

fn compare_finance_json(a: &&ActiveModelState, b: &&ActiveModelState) -> Ordering {
    let sr_a = a
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(-1.0);
    let sr_b = b
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(-1.0);
    sr_b.total_cmp(&sr_a)
        .then_with(|| {
            let lat_a = a
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            let lat_b = b
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            lat_a.cmp(&lat_b)
        })
        .then_with(|| locale_cmp(&a.id, &b.id))
}

fn compare_fast_chat(a: &&ActiveModelState, b: &&ActiveModelState) -> Ordering {
    let a_healthy = if a
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(0.0)
        >= 0.8
    {
        1u8
    } else {
        0u8
    };
    let b_healthy = if b
        .health
        .as_ref()
        .and_then(|h| h.success_rate_7d)
        .unwrap_or(0.0)
        >= 0.8
    {
        1u8
    } else {
        0u8
    };
    b_healthy
        .cmp(&a_healthy)
        .then_with(|| {
            let lat_a = a
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            let lat_b = b
                .health
                .as_ref()
                .and_then(|h| h.latency_p50_ms)
                .unwrap_or(u64::MAX);
            lat_a.cmp(&lat_b)
        })
        .then_with(|| {
            let sr_a = a
                .health
                .as_ref()
                .and_then(|h| h.success_rate_7d)
                .unwrap_or(-1.0);
            let sr_b = b
                .health
                .as_ref()
                .and_then(|h| h.success_rate_7d)
                .unwrap_or(-1.0);
            sr_b.total_cmp(&sr_a)
        })
        .then_with(|| locale_cmp(&a.id, &b.id))
}

pub fn compute_profiles(
    active_models: &IndexMap<String, ActiveModelState>,
    revoked: &IndexMap<String, RevokedEntry>,
    prev_profiles: Option<&ProviderProfiles>,
    options: &ComputeProfilesOptions,
) -> ProviderProfiles {
    let active: Vec<&ActiveModelState> = active_models
        .values()
        .filter(|m| !revoked.contains_key(&m.id))
        .collect();
    let fallback_profiles = empty_profiles();
    let prev = prev_profiles.unwrap_or(&fallback_profiles);
    let now_ms = match options.now_iso.as_deref() {
        Some(iso) => parse_iso_ms(iso),
        None => Some(Utc::now().timestamp_millis()),
    };

    let build = |profile: ProfileName,
                 cmp: fn(&&ActiveModelState, &&ActiveModelState) -> Ordering|
     -> Vec<String> {
        let prev_set: HashSet<&str> = prev.get(profile).iter().map(|s| s.as_str()).collect();
        let mut eligible: Vec<&ActiveModelState> = active
            .iter()
            .copied()
            .filter(|m| qualifies_for_profile(m, profile, &prev_set, options, now_ms))
            .collect();
        eligible.sort_by(cmp);
        eligible.into_iter().map(|m| m.id.clone()).collect()
    };

    ProviderProfiles {
        coding_agent: build(ProfileName::CodingAgent, compare_coding_agent),
        finance_json: build(ProfileName::FinanceJson, compare_finance_json),
        fast_chat: build(ProfileName::FastChat, compare_fast_chat),
    }
}
