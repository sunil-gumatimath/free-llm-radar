use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde_json::{json, Value};

use free_llm_radar::adapters::kilo::normalize_kilo_catalog;
use free_llm_radar::adapters::ProviderName;
use free_llm_radar::diff::{
    assert_catalog_healthy, compute_consumer_drift, reclassify_provider_state, reconcile_catalog,
    CatalogGuardOptions, ReconcileInput,
};
use free_llm_radar::state::{validate_overrides_value, validate_state_struct};
use free_llm_radar::types::{
    AdvertisedCapabilities, DefaultModelStatus, FreeSource, ModelKind, NormalizedCatalog,
    NormalizedCatalogEntry, OverridesFile, PrivacyTier, RadarState, RevokedEntry, RevokedReason,
    SeedRevokedEntry, TrackedConsumer,
};

fn baseline_fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap()
}

fn next_fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/kilo-catalog-next.json")).unwrap()
}

#[test]
fn aborts_on_empty_catalog() {
    let empty = NormalizedCatalog {
        provider: ProviderName::Kilo,
        source: "test".to_string(),
        entries: vec![],
    };
    let err = assert_catalog_healthy(&empty, None, &CatalogGuardOptions::default())
        .unwrap_err()
        .to_string();
    assert!(err.to_lowercase().contains("empty"), "{err}");
}

#[test]
fn aborts_when_catalog_shrinks_below_min_catalog_ratio() {
    let baseline = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let overrides = OverridesFile::default();
    let first = reconcile_catalog(ReconcileInput {
        catalog: &baseline,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-18T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();

    let truncated = NormalizedCatalog {
        provider: ProviderName::Kilo,
        source: "fixture://truncated".to_string(),
        entries: baseline.entries[..4].to_vec(),
    };
    let err = reconcile_catalog(ReconcileInput {
        catalog: &truncated,
        previous_state: Some(&first.state),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap_err()
    .to_string();
    assert!(err.contains("shrank from 10 to 4"), "{err}");
}

#[test]
fn tracks_suffix_traps_flips_removals_additions_capability_and_privacy_drift() {
    let baseline = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let overrides = OverridesFile::default();
    let first = reconcile_catalog(ReconcileInput {
        catalog: &baseline,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-18T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();

    let inkling = &first.state.revoked["thinkingmachines/inkling-2-small:free"];
    assert_eq!(inkling.reason, RevokedReason::FlippedPaid);
    assert!(inkling.looks_free_by_suffix);
    assert!(!first
        .state
        .active_models
        .contains_key("google/lyria-3-pro-preview"));
    assert!(!first
        .state
        .active_models
        .contains_key("recursive/flint-v1.1"));
    assert!(!first.state.revoked.contains_key("recursive/flint-v1.1"));

    let next = normalize_kilo_catalog(&next_fixture(), "fixture://next").unwrap();
    let second = reconcile_catalog(ReconcileInput {
        catalog: &next,
        previous_state: Some(&first.state),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();

    let ernie = &second.state.revoked["baidu/ernie-5.5-flash-preview:free"];
    assert_eq!(ernie.reason, RevokedReason::FlippedPaid);
    assert!(ernie.looks_free_by_suffix);

    let ling = &second.state.revoked["inclusionai/ling-3.2-flash:free"];
    assert_eq!(ling.reason, RevokedReason::RemovedFromCatalog);
    assert!(ling.looks_free_by_suffix);

    assert_eq!(
        second.state.revoked["thinkingmachines/inkling-2-small:free"].detected_at,
        "2026-12-18T00:00:00.000Z"
    );
    assert_eq!(
        second.state.active_models["nvidia/nemotron-3.5-super-vl:free"].first_seen_at,
        "2026-12-18T00:00:00.000Z"
    );
    assert_eq!(
        second.state.active_models["~recursive/flint-latest:free"].kind,
        ModelKind::Router
    );
    assert!(second
        .state
        .active_models
        .contains_key("prime-intellect/intellect-4:free"));

    let kinds: HashSet<String> = second
        .new_events
        .iter()
        .map(|e| format!("{}:{}", e.kind, e.model_id))
        .collect();
    assert!(kinds.contains("flipped_paid:baidu/ernie-5.5-flash-preview:free"));
    assert!(kinds.contains("removed:inclusionai/ling-3.2-flash:free"));
    assert!(kinds.contains("added:prime-intellect/intellect-4:free"));
    assert!(kinds.contains("capability_changed:nvidia/nemotron-3.5-super-vl:free"));
    assert!(kinds.contains("privacy_changed:nvidia/nemotron-3.5-super-vl:free"));
}

#[test]
fn reinstates_previously_revoked_seeded_model_when_it_returns_as_free() {
    let catalog = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let overrides = OverridesFile {
        schema_version: 1,
        models: Default::default(),
        seed_revoked: vec![SeedRevokedEntry {
            id: "baidu/ernie-5.5-flash-preview:free".to_string(),
            qualified_id: Some("kilo/baidu/ernie-5.5-flash-preview:free".to_string()),
            reason: RevokedReason::FlippedPaid,
            detected_at: "2026-12-15T00:00:00.000Z".to_string(),
            looks_free_by_suffix: Some(true),
            note: None,
        }],
    };
    let result = reconcile_catalog(ReconcileInput {
        catalog: &catalog,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();

    assert!(result
        .state
        .active_models
        .contains_key("baidu/ernie-5.5-flash-preview:free"));
    assert!(!result
        .state
        .revoked
        .contains_key("baidu/ernie-5.5-flash-preview:free"));
    assert!(result.new_events.iter().any(|e| {
        e.kind.as_str() == "reinstated" && e.model_id == "baidu/ernie-5.5-flash-preview:free"
    }));
}

#[test]
fn computes_consumer_drift_with_paid_counterpart_hints_and_privacy_flags() {
    let next = normalize_kilo_catalog(&next_fixture(), "fixture://next").unwrap();
    let overrides = OverridesFile::default();
    let res = reconcile_catalog(ReconcileInput {
        catalog: &next,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();
    let catalog_by_id: HashMap<String, NormalizedCatalogEntry> = next
        .entries
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect();
    let consumers = vec![TrackedConsumer {
        name: "finance-app".to_string(),
        provider: "kilo".to_string(),
        verified_at: "2026-12-15".to_string(),
        source: "test".to_string(),
        default_model: "baidu/ernie-5.5-flash-preview:free".to_string(),
        require_standard_privacy: true,
        models: vec![
            "baidu/ernie-5.5-flash-preview:free".to_string(),
            "inclusionai/ling-3.2-flash:free".to_string(),
            "nvidia/nemotron-3.5-content-safety:free".to_string(),
            "stealth/glyph-cluster".to_string(),
            "nvidia/nemotron-3.5-super-vl:free".to_string(),
        ],
    }];

    let reports = compute_consumer_drift(&consumers, &res.state, Some(&catalog_by_id));
    let report = &reports[0];
    assert_eq!(report.default_model_status, DefaultModelStatus::FlippedPaid);
    assert_eq!(
        report.flipped_paid[0].id,
        "baidu/ernie-5.5-flash-preview:free"
    );
    assert_eq!(
        report.flipped_paid[0].paid_counterpart_id.as_deref(),
        Some("baidu/ernie-5.5-flash-preview")
    );
    let missing_ids: Vec<&str> = report
        .missing_from_catalog
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(missing_ids, vec!["inclusionai/ling-3.2-flash:free"]);
    let mut flagged: Vec<&str> = report
        .flagged_non_ideal
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    flagged.sort();
    assert_eq!(
        flagged,
        vec![
            "nvidia/nemotron-3.5-content-safety:free",
            "stealth/glyph-cluster"
        ]
    );
    assert_eq!(
        report.new_free_in_catalog,
        vec!["prime-intellect/intellect-4:free"]
    );
}

#[test]
fn blocks_free_tier_wipe_unless_overridden() {
    let baseline = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let overrides = OverridesFile::default();
    let first = reconcile_catalog(ReconcileInput {
        catalog: &baseline,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-18T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();

    let mut wiped = baseline.clone();
    for e in &mut wiped.entries {
        e.free = false;
    }
    let err = reconcile_catalog(ReconcileInput {
        catalog: &wiped,
        previous_state: Some(&first.state),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap_err()
    .to_string();
    assert!(err.to_lowercase().contains("below absolute floor"), "{err}");

    let allowed = reconcile_catalog(ReconcileInput {
        catalog: &wiped,
        previous_state: Some(&first.state),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions {
            allow_free_collapse: true,
            ..Default::default()
        },
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();
    assert!(allowed.state.active_models.is_empty());
}

#[test]
fn ignores_reserved_ids_and_dedupes_free_first_duplicates_fail_closed() {
    let baseline = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let base_free = baseline.entries.iter().find(|e| e.free).unwrap().clone();
    let mk = |id: &str, free: bool| {
        let mut e = base_free.clone();
        e.id = id.to_string();
        e.qualified_id = format!("kilo/{id}");
        e.free = free;
        e
    };
    let catalog = NormalizedCatalog {
        provider: ProviderName::Kilo,
        source: "fixture://bad".to_string(),
        entries: vec![
            mk("constructor", true),
            mk("__proto__", true),
            mk("vendor/legit:free", true),
            mk("dup/model:free", true),
            mk("dup/model:free", false),
        ],
    };
    let res = reconcile_catalog(ReconcileInput {
        catalog: &catalog,
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();
    let keys: Vec<&str> = res.state.active_models.keys().map(|s| s.as_str()).collect();
    assert_eq!(keys, vec!["vendor/legit:free"]);
    assert!(res.state.revoked.contains_key("dup/model:free"));
    assert!(!res.state.active_models.contains_key("constructor"));
    assert!(!res.state.active_models.contains_key("__proto__"));
}

#[test]
fn reclassify_updates_stale_privacy_and_never_downgrades() {
    let baseline = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline").unwrap();
    let overrides = OverridesFile::default();
    let mut state = reconcile_catalog(ReconcileInput {
        catalog: &baseline,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    let id = "nvidia/nemotron-3.5-super-vl:free";
    state.active_models.get_mut(id).unwrap().privacy_tier = PrivacyTier::Standard;
    let (reclassified, changed) = reclassify_provider_state(&state, &overrides);
    assert_eq!(changed, 1);
    assert_eq!(
        reclassified.active_models[id].privacy_tier,
        PrivacyTier::LoggedUpstream
    );

    let desc_catalog = normalize_kilo_catalog(
        &json!({
            "data": [
                {
                    "id": "vendor/desc-logged:free",
                    "isFree": true,
                    "description": "Prompts may be logged by the upstream provider.",
                    "pricing": { "prompt": "0", "completion": "0" }
                },
                {
                    "id": "vendor/desc-tool:free",
                    "isFree": true,
                    "description": "Constrained decoding model — never generates text.",
                    "pricing": { "prompt": "0", "completion": "0" }
                }
            ]
        }),
        "fixture://desc",
    )
    .unwrap();
    let mut desc_state = reconcile_catalog(ReconcileInput {
        catalog: &desc_catalog,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    assert!(desc_state.active_models["vendor/desc-logged:free"]
        .description
        .as_deref()
        .unwrap()
        .contains("logged"));
    desc_state
        .active_models
        .get_mut("vendor/desc-logged:free")
        .unwrap()
        .description = None;
    desc_state
        .active_models
        .get_mut("vendor/desc-tool:free")
        .unwrap()
        .description = None;
    let (rebuilt, _) = reclassify_provider_state(&desc_state, &overrides);
    assert_eq!(
        rebuilt.active_models["vendor/desc-logged:free"].privacy_tier,
        PrivacyTier::LoggedUpstream
    );
    assert!(rebuilt.active_models["vendor/desc-logged:free"]
        .tags
        .contains(&"logged-upstream".to_string()));
    assert!(rebuilt.active_models["vendor/desc-tool:free"].tool_only);
    assert!(rebuilt.active_models["vendor/desc-tool:free"]
        .tags
        .contains(&"tool-only".to_string()));
}

#[test]
fn arms_absolute_free_floor_rearms_after_collapse_and_blocks_cumulative_halving() {
    let mk_catalog = |free_count: usize, paid_count: usize| {
        let mut entries = Vec::new();
        for i in 0..free_count {
            entries.push(NormalizedCatalogEntry {
                id: format!("vendor/free-{i}:free"),
                qualified_id: format!("kilo/vendor/free-{i}:free"),
                name: None,
                description: None,
                free: true,
                free_source: FreeSource::IsFree,
                context_length: None,
                max_output: None,
                raw_is_free: Some(true),
                has_zero_token_pricing: true,
                has_non_zero_extra_pricing: false,
                pricing_present: None,
                has_positive_token_pricing: None,
                invalid_is_free: None,
                advertised: AdvertisedCapabilities {
                    input_modalities: vec!["text".to_string()],
                    output_modalities: vec!["text".to_string()],
                    ..Default::default()
                },
            });
        }
        for i in 0..paid_count {
            entries.push(NormalizedCatalogEntry {
                id: format!("vendor/paid-{i}"),
                qualified_id: format!("kilo/vendor/paid-{i}"),
                name: None,
                description: None,
                free: false,
                free_source: FreeSource::IsFree,
                context_length: None,
                max_output: None,
                raw_is_free: Some(false),
                has_zero_token_pricing: false,
                has_non_zero_extra_pricing: false,
                pricing_present: None,
                has_positive_token_pricing: None,
                invalid_is_free: None,
                advertised: AdvertisedCapabilities {
                    input_modalities: vec!["text".to_string()],
                    output_modalities: vec!["text".to_string()],
                    ..Default::default()
                },
            });
        }
        NormalizedCatalog {
            provider: ProviderName::Kilo,
            source: "fixture://guard".to_string(),
            entries,
        }
    };
    let overrides = OverridesFile::default();

    let err = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(0, 5),
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-18T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap_err()
    .to_string();
    assert!(err.to_lowercase().contains("absolute floor"), "{err}");

    let s100 = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(100, 10),
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-12-16T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    assert_eq!(s100.peak_free_count, Some(100));

    let s50 = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(50, 60),
        previous_state: Some(&s100),
        overrides: &overrides,
        now_iso: "2026-12-17T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    assert_eq!(s50.peak_free_count, Some(100));

    let s25 = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(25, 85),
        previous_state: Some(&s50),
        overrides: &overrides,
        now_iso: "2026-12-18T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;

    let err = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(24, 86),
        previous_state: Some(&s25),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap_err()
    .to_string();
    assert!(err.to_lowercase().contains("cumulative floor"), "{err}");

    let collapsed = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(0, 110),
        previous_state: Some(&s25),
        overrides: &overrides,
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions {
            allow_free_collapse: true,
            ..Default::default()
        },
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    assert_eq!(collapsed.peak_free_count, Some(0));

    let err = reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(0, 110),
        previous_state: Some(&collapsed),
        overrides: &overrides,
        now_iso: "2026-12-20T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap_err()
    .to_string();
    assert!(err.to_lowercase().contains("absolute floor"), "{err}");

    assert!(reconcile_catalog(ReconcileInput {
        catalog: &mk_catalog(0, 5),
        previous_state: Some(&s100),
        overrides: &overrides,
        now_iso: "2026-12-20T00:00:00.000Z",
        guard: CatalogGuardOptions {
            unsafe_disable_catalog_guard: true,
            ..Default::default()
        },
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .is_ok());
}

#[test]
fn dedupe_merges_modalities_and_training_and_normalizes_seeds_and_rejects_overlap() {
    let base = normalize_kilo_catalog(&baseline_fixture(), "fixture://baseline")
        .unwrap()
        .entries
        .into_iter()
        .find(|e| e.free)
        .unwrap();
    let mut e1 = base.clone();
    e1.id = "dup/mixed:free".to_string();
    e1.qualified_id = "kilo/dup/mixed:free".to_string();
    e1.advertised.may_train_on_your_prompts = Some(false);
    e1.advertised.output_modalities = vec!["text".to_string()];

    let mut e2 = base;
    e2.id = "dup/mixed:free".to_string();
    e2.qualified_id = "kilo/dup/mixed:free".to_string();
    e2.advertised.may_train_on_your_prompts = Some(true);
    e2.advertised.output_modalities = vec!["embedding".to_string()];

    let res = reconcile_catalog(ReconcileInput {
        catalog: &NormalizedCatalog {
            provider: ProviderName::Kilo,
            source: "fixture://dup".to_string(),
            entries: vec![e1, e2],
        },
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap();
    let m = &res.state.active_models["dup/mixed:free"];
    assert_eq!(m.kind, ModelKind::Embedding);
    assert_eq!(m.privacy_tier, PrivacyTier::LoggedUpstream);
    assert_eq!(m.advertised.may_train_on_your_prompts, Some(true));

    let overrides = validate_overrides_value(
        &json!({
            "schemaVersion": 1,
            "models": {},
            "seedRevoked": [
                {
                    "id": "vendor/removed:free",
                    "reason": "flipped_paid",
                    "detectedAt": "2026-01-01T00:00:00.000Z"
                }
            ]
        }),
        Path::new("data"),
    )
    .unwrap();
    let simple = normalize_kilo_catalog(
        &json!({
            "data": [{
                "id": "vendor/chat:free",
                "isFree": true,
                "pricing": { "prompt": "0", "completion": "0" },
                "architecture": { "input_modalities": ["text"], "output_modalities": ["text"] },
                "supported_parameters": ["max_tokens"]
            }]
        }),
        "https://kilo.test/models",
    )
    .unwrap();
    let mut seeded = reconcile_catalog(ReconcileInput {
        catalog: &simple,
        previous_state: None,
        overrides: &overrides,
        now_iso: "2026-01-02T00:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    assert_eq!(
        seeded.revoked["vendor/removed:free"].qualified_id,
        "kilo/vendor/removed:free"
    );
    assert!(seeded.revoked["vendor/removed:free"].looks_free_by_suffix);
    let mut radar_state = RadarState::default();
    radar_state
        .providers
        .insert("kilo".to_string(), seeded.clone());
    assert!(validate_state_struct(&radar_state, Path::new("data")).is_ok());

    let err = validate_overrides_value(
        &json!({
            "schemaVersion": 1,
            "models": {},
            "seedRevoked": [{
                "id": "vendor/removed:free",
                "reason": "flipped_paid",
                "detectedAt": "2026-01-01T00:00:00.000Z",
                "looksFreeBySuffix": "yes"
            }]
        }),
        Path::new("data"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("looksFreeBySuffix"), "{err}");

    let active_id = seeded.active_models.keys().next().unwrap().clone();
    seeded.revoked.insert(
        active_id.clone(),
        RevokedEntry {
            id: active_id.clone(),
            qualified_id: format!("kilo/{active_id}"),
            reason: RevokedReason::FlippedPaid,
            detected_at: "2026-01-02T00:00:00.000Z".to_string(),
            looks_free_by_suffix: true,
            note: None,
        },
    );
    let mut bad_state = RadarState::default();
    bad_state.providers.insert("kilo".to_string(), seeded);
    let err = validate_state_struct(&bad_state, Path::new("data"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("both active and revoked"), "{err}");
}
