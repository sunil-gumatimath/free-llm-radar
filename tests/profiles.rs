use indexmap::IndexMap;

use free_llm_radar::classify::classify_model;
use free_llm_radar::health::record_probe_sample;
use free_llm_radar::profiles::{compute_profiles, ComputeProfilesOptions};
use free_llm_radar::types::{
    ActiveModelState, AdvertisedCapabilities, FreeSource, ModelKind, ModelProbeSnapshot,
    NormalizedCatalogEntry, PrivacyTier, ProbeOutcome, ReasoningProbeOutcome, RevokedEntry,
    RevokedReason,
};

struct ModelOpts<'a> {
    privacy_tier: PrivacyTier,
    kind: ModelKind,
    tool_only: bool,
    context_length: u64,
    max_output: u64,
    chat_ok: bool,
    chat_status: u16,
    tool_ok: bool,
    no_reason_ok: bool,
    json_ok: bool,
    math_ok: bool,
    latency_ms: u64,
    previous: Option<&'a ActiveModelState>,
    at: &'a str,
}

impl Default for ModelOpts<'_> {
    fn default() -> Self {
        Self {
            privacy_tier: PrivacyTier::Standard,
            kind: ModelKind::Chat,
            tool_only: false,
            context_length: 256_000,
            max_output: 65_536,
            chat_ok: true,
            chat_status: 200,
            tool_ok: true,
            no_reason_ok: true,
            json_ok: true,
            math_ok: true,
            latency_ms: 500,
            previous: None,
            at: "2026-12-19T00:00:00.000Z",
        }
    }
}

fn make_probed_model(id: &str, opts: ModelOpts<'_>) -> ActiveModelState {
    let snapshot = ModelProbeSnapshot {
        last_probed_at: opts.at.to_string(),
        chat_text: ProbeOutcome {
            ok: opts.chat_ok,
            status: Some(opts.chat_status),
            latency_ms: Some(opts.latency_ms),
            ..Default::default()
        },
        tool_call: ProbeOutcome {
            ok: opts.tool_ok,
            status: Some(200),
            latency_ms: Some(500),
            ..Default::default()
        },
        reasoning_disableable: ReasoningProbeOutcome {
            base: ProbeOutcome {
                ok: opts.no_reason_ok,
                status: Some(200),
                latency_ms: Some(500),
                ..Default::default()
            },
            supported_efforts: None,
            ..Default::default()
        },
        json_extraction: ProbeOutcome {
            ok: opts.json_ok,
            score: Some(1.0),
            status: Some(200),
            ..Default::default()
        },
        finance_math: ProbeOutcome {
            ok: opts.math_ok,
            score: Some(1.0),
            status: Some(200),
            ..Default::default()
        },
        vision: None,
    };
    let health = record_probe_sample(
        opts.tool_only,
        opts.previous.and_then(|p| p.health.as_ref()),
        &snapshot,
        Some(opts.at),
    );
    ActiveModelState {
        id: id.to_string(),
        qualified_id: format!("kilo/{id}"),
        name: None,
        status: "active".to_string(),
        kind: opts.kind,
        free: true,
        free_source: FreeSource::IsFree,
        privacy_tier: opts.privacy_tier,
        tool_only: opts.tool_only,
        context_length: Some(opts.context_length),
        max_output: Some(opts.max_output),
        description: None,
        first_seen_at: "2026-12-18T00:00:00.000Z".to_string(),
        last_seen_at: opts.at.to_string(),
        advertised: AdvertisedCapabilities {
            tools: true,
            vision: false,
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: vec!["tools".to_string(), "max_tokens".to_string()],
            ..Default::default()
        },
        notes: None,
        tags: vec![],
        probes: Some(snapshot),
        health: Some(health),
    }
}

#[test]
fn enforces_coding_agent_finance_json_and_fast_chat_policies_with_stealth_opt_in() {
    let good = make_probed_model(
        "good/standard:free",
        ModelOpts {
            max_output: 131_072,
            latency_ms: 700,
            ..Default::default()
        },
    );
    let fast = make_probed_model(
        "fast/compact:free",
        ModelOpts {
            max_output: 8_192,
            math_ok: false,
            latency_ms: 200,
            ..Default::default()
        },
    );
    let stealth = make_probed_model(
        "stealth/glyph-cluster",
        ModelOpts {
            privacy_tier: PrivacyTier::Stealth,
            max_output: 256_000,
            latency_ms: 400,
            ..Default::default()
        },
    );
    let tool_only = make_probed_model(
        "scaledown/toolcall:free",
        ModelOpts {
            tool_only: true,
            ..Default::default()
        },
    );
    let router = make_probed_model(
        "openrouter/free",
        ModelOpts {
            kind: ModelKind::Router,
            privacy_tier: PrivacyTier::Router,
            ..Default::default()
        },
    );

    let mut active = IndexMap::new();
    for m in [good, fast, stealth, tool_only, router] {
        active.insert(m.id.clone(), m);
    }
    let revoked = IndexMap::new();

    let profiles = compute_profiles(
        &active,
        &revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(profiles.coding_agent, vec!["good/standard:free"]);
    assert_eq!(profiles.finance_json, vec!["good/standard:free"]);
    assert_eq!(
        profiles.fast_chat,
        vec!["fast/compact:free", "good/standard:free"]
    );

    let with_stealth = compute_profiles(
        &active,
        &revoked,
        None,
        &ComputeProfilesOptions {
            allow_stealth_in_coding: true,
            now_iso: Some("2026-12-19T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(
        with_stealth.coding_agent,
        vec!["stealth/glyph-cluster", "good/standard:free"]
    );
    assert_eq!(with_stealth.finance_json, vec!["good/standard:free"]);
}

#[test]
fn flap_resistance_keeps_on_1_failure_demotes_on_2_drops_on_404_or_revoked() {
    let empty_revoked = IndexMap::new();
    let t1 = make_probed_model(
        "vendor/model:free",
        ModelOpts {
            at: "2026-12-17T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut m1 = IndexMap::new();
    m1.insert(t1.id.clone(), t1.clone());
    let initial = compute_profiles(
        &m1,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-17T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(initial.finance_json, vec!["vendor/model:free"]);

    let t2 = make_probed_model(
        "vendor/model:free",
        ModelOpts {
            previous: Some(&t1),
            math_ok: false,
            at: "2026-12-18T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut m2 = IndexMap::new();
    m2.insert(t2.id.clone(), t2.clone());
    let after_one_fail = compute_profiles(
        &m2,
        &empty_revoked,
        Some(&initial),
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-18T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(after_one_fail.finance_json, vec!["vendor/model:free"]);

    let t3 = make_probed_model(
        "vendor/model:free",
        ModelOpts {
            previous: Some(&t2),
            math_ok: false,
            at: "2026-12-19T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut m3 = IndexMap::new();
    m3.insert(t3.id.clone(), t3);
    let after_two_fails = compute_profiles(
        &m3,
        &empty_revoked,
        Some(&after_one_fail),
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert!(after_two_fails.finance_json.is_empty());

    let t404 = make_probed_model(
        "vendor/model:free",
        ModelOpts {
            previous: Some(&t1),
            chat_ok: false,
            chat_status: 404,
            at: "2026-12-18T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut m404 = IndexMap::new();
    m404.insert(t404.id.clone(), t404);
    let after_404 = compute_profiles(
        &m404,
        &empty_revoked,
        Some(&initial),
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-18T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert!(after_404.coding_agent.is_empty());
    assert!(after_404.finance_json.is_empty());
    assert!(after_404.fast_chat.is_empty());

    let mut revoked = IndexMap::new();
    revoked.insert(
        t1.id.clone(),
        RevokedEntry {
            id: t1.id.clone(),
            qualified_id: t1.qualified_id.clone(),
            reason: RevokedReason::FlippedPaid,
            detected_at: "2026-12-17T06:00:00.000Z".to_string(),
            looks_free_by_suffix: true,
            note: None,
        },
    );
    let after_revoked = compute_profiles(
        &m1,
        &revoked,
        Some(&initial),
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-17T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert!(after_revoked.coding_agent.is_empty());
}

#[test]
fn expires_stale_probes_fails_closed_on_invalid_now_and_routes_train_on_prompts() {
    let stale = make_probed_model(
        "stale/model:free",
        ModelOpts {
            at: "2026-12-15T00:00:00.000Z",
            ..Default::default()
        },
    );

    let classified_train = classify_model(
        &NormalizedCatalogEntry {
            id: "trains/model:free".to_string(),
            qualified_id: "kilo/trains/model:free".to_string(),
            name: None,
            description: None,
            free: true,
            free_source: FreeSource::IsFree,
            context_length: Some(256_000),
            max_output: Some(65_536),
            has_zero_token_pricing: true,
            has_non_zero_extra_pricing: false,
            raw_is_free: Some(true),
            pricing_present: None,
            has_positive_token_pricing: None,
            invalid_is_free: None,
            advertised: AdvertisedCapabilities {
                tools: true,
                vision: false,
                input_modalities: vec!["text".to_string()],
                output_modalities: vec!["text".to_string()],
                may_train_on_your_prompts: Some(true),
                supported_parameters: vec!["tools".to_string(), "max_tokens".to_string()],
                ..Default::default()
            },
        },
        &IndexMap::new(),
    );
    assert_eq!(classified_train.privacy_tier, PrivacyTier::LoggedUpstream);
    let mut trains = make_probed_model("trains/model:free", ModelOpts::default());
    trains.privacy_tier = classified_train.privacy_tier;
    trains.advertised = classified_train.advertised;

    let classified_stealth = classify_model(
        &NormalizedCatalogEntry {
            id: "stealth/glyph-cluster".to_string(),
            qualified_id: "kilo/stealth/glyph-cluster".to_string(),
            name: None,
            description: None,
            free: true,
            free_source: FreeSource::IsFree,
            context_length: Some(256_000),
            max_output: Some(256_000),
            has_zero_token_pricing: true,
            has_non_zero_extra_pricing: false,
            raw_is_free: Some(true),
            pricing_present: None,
            has_positive_token_pricing: None,
            invalid_is_free: None,
            advertised: AdvertisedCapabilities {
                tools: true,
                vision: false,
                input_modalities: vec!["text".to_string()],
                output_modalities: vec!["text".to_string()],
                may_train_on_your_prompts: Some(true),
                supported_parameters: vec!["tools".to_string(), "max_tokens".to_string()],
                ..Default::default()
            },
        },
        &IndexMap::new(),
    );
    let mut stealth_train = make_probed_model(
        "stealth/glyph-cluster",
        ModelOpts {
            max_output: 256_000,
            ..Default::default()
        },
    );
    stealth_train.privacy_tier = classified_stealth.privacy_tier;
    stealth_train.advertised = classified_stealth.advertised;

    let mut active = IndexMap::new();
    active.insert(stale.id.clone(), stale);
    active.insert(trains.id.clone(), trains.clone());
    active.insert(stealth_train.id.clone(), stealth_train.clone());
    let empty_revoked = IndexMap::new();

    let default_profiles = compute_profiles(
        &active,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T00:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert!(default_profiles.coding_agent.is_empty());
    assert!(default_profiles.finance_json.is_empty());
    assert_eq!(default_profiles.fast_chat, vec!["trains/model:free"]);

    let mut opt_active = IndexMap::new();
    opt_active.insert(trains.id.clone(), trains.clone());
    opt_active.insert(stealth_train.id.clone(), stealth_train);
    let opt_in = compute_profiles(
        &opt_active,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T00:00:00.000Z".to_string()),
            allow_train_on_prompts_in_coding: true,
            allow_stealth_in_coding: true,
            ..Default::default()
        },
    );
    assert_eq!(
        opt_in.coding_agent,
        vec!["stealth/glyph-cluster", "trains/model:free"]
    );
    assert!(opt_in.finance_json.is_empty());

    let mut invalid_active = IndexMap::new();
    invalid_active.insert(trains.id.clone(), trains);
    let invalid_now = compute_profiles(
        &invalid_active,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("not-a-date".to_string()),
            ..Default::default()
        },
    );
    assert!(invalid_now.coding_agent.is_empty());
    assert!(invalid_now.finance_json.is_empty());
    assert!(invalid_now.fast_chat.is_empty());

    let future = make_probed_model(
        "future/model:free",
        ModelOpts {
            at: "2027-01-01T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut future_active = IndexMap::new();
    future_active.insert(future.id.clone(), future);
    let future_profiles = compute_profiles(
        &future_active,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T00:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert!(future_profiles.coding_agent.is_empty());
    assert!(future_profiles.finance_json.is_empty());
    assert!(future_profiles.fast_chat.is_empty());
}

#[test]
fn transient_429_skipping_finance_probes_does_not_demote_finance_json() {
    let empty_revoked = IndexMap::new();
    let t1 = make_probed_model(
        "vendor/model:free",
        ModelOpts {
            at: "2026-12-17T00:00:00.000Z",
            ..Default::default()
        },
    );
    let mut m1 = IndexMap::new();
    m1.insert(t1.id.clone(), t1.clone());
    let initial = compute_profiles(
        &m1,
        &empty_revoked,
        None,
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-17T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(initial.finance_json, vec!["vendor/model:free"]);

    let make_429_skipped = |prev: &ActiveModelState, at: &str| {
        let skipped = ProbeOutcome {
            ok: false,
            skipped: Some(true),
            skip_reason: Some("short-circuited after model HTTP 429".to_string()),
            ..Default::default()
        };
        let snap = ModelProbeSnapshot {
            last_probed_at: at.to_string(),
            chat_text: ProbeOutcome {
                ok: true,
                status: Some(200),
                latency_ms: Some(300),
                ..Default::default()
            },
            tool_call: ProbeOutcome {
                ok: false,
                status: Some(429),
                latency_ms: Some(200),
                ..Default::default()
            },
            reasoning_disableable: ReasoningProbeOutcome {
                base: skipped.clone(),
                supported_efforts: None,
                ..Default::default()
            },
            json_extraction: skipped.clone(),
            finance_math: skipped,
            vision: None,
        };
        let mut next = prev.clone();
        next.health = Some(record_probe_sample(
            false,
            prev.health.as_ref(),
            &snap,
            Some(at),
        ));
        next.probes = Some(snap);
        next
    };

    let t2 = make_429_skipped(&t1, "2026-12-18T00:00:00.000Z");
    let t3 = make_429_skipped(&t2, "2026-12-19T00:00:00.000Z");
    let mut m3 = IndexMap::new();
    m3.insert(t3.id.clone(), t3);
    let after_two_429_skips = compute_profiles(
        &m3,
        &empty_revoked,
        Some(&initial),
        &ComputeProfilesOptions {
            now_iso: Some("2026-12-19T12:00:00.000Z".to_string()),
            ..Default::default()
        },
    );
    assert_eq!(after_two_429_skips.finance_json, vec!["vendor/model:free"]);
}
