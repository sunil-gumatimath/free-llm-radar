use std::fs;

use serde_json::{json, Value};

use free_llm_radar::adapters::kilo::normalize_kilo_catalog;
use free_llm_radar::diff::{reconcile_catalog, CatalogGuardOptions, ReconcileInput};
use free_llm_radar::render::json::{
    build_all_providers_output, build_provider_output, BuildOutputOptions,
};
use free_llm_radar::types::{OverridesFile, ProviderState};
use free_llm_radar::validate::{
    validate_all_providers_output, validate_profile_output, validate_provider_output,
    validate_published_outputs,
};

fn baseline_state() -> ProviderState {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap();
    let catalog = normalize_kilo_catalog(&fixture, "https://kilo.test/models").unwrap();
    reconcile_catalog(ReconcileInput {
        catalog: &catalog,
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T12:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state
}

#[test]
fn accepts_valid_provider_profile_and_all_outputs() {
    let state = baseline_state();
    let provider_out = serde_json::to_value(
        build_provider_output(&state, &BuildOutputOptions::default()).unwrap(),
    )
    .unwrap();
    let res = validate_provider_output(&provider_out, "$");
    assert!(res.ok, "{:?}", res.errors);

    let profile_out = json!({
        "schemaVersion": 1,
        "provider": "kilo",
        "profile": "finance-json",
        "generatedAt": state.last_run_at,
        "source": state.source,
        "models": [],
        "entries": []
    });
    let res = validate_profile_output(&profile_out, "$");
    assert!(res.ok, "{:?}", res.errors);

    let all_out = serde_json::to_value(
        build_all_providers_output(&[state], &BuildOutputOptions::default()).unwrap(),
    )
    .unwrap();
    let res = validate_all_providers_output(&all_out, "$");
    assert!(res.ok, "{:?}", res.errors);
}

#[test]
fn rejects_malformed_schema_version_non_free_model_and_invalid_privacy() {
    let state = baseline_state();
    let mut bad = serde_json::to_value(
        build_provider_output(&state, &BuildOutputOptions::default()).unwrap(),
    )
    .unwrap();
    bad["schemaVersion"] = json!(2);
    let mut first = bad["models"][0].clone();
    first["free"] = json!(false);
    first["privacyTier"] = json!("unknown-tier");
    bad["models"] = json!([first]);

    let res = validate_provider_output(&bad, "$");
    assert!(!res.ok);
    assert!(res.errors.iter().any(|e| e.contains("schemaVersion")));
    assert!(res.errors.iter().any(|e| e.contains(".free")));
    assert!(res.errors.iter().any(|e| e.contains(".privacyTier")));
}

#[test]
fn enforces_cross_field_duplicate_range_and_profile_membership_checks() {
    let state = baseline_state();
    let valid = serde_json::to_value(
        build_provider_output(&state, &BuildOutputOptions::default()).unwrap(),
    )
    .unwrap();
    let first_id = valid["models"][0]["id"].as_str().unwrap().to_string();
    let first_qid = valid["models"][0]["qualifiedId"]
        .as_str()
        .unwrap()
        .to_string();

    let mut m0 = valid["models"][0].clone();
    m0["qualifiedId"] = json!("wrong-provider/id");
    m0["health"]["successRate7d"] = json!(1.5);
    m0["health"]["latencyP50Ms"] = json!(500);
    m0["health"]["latencyP95Ms"] = json!(100);

    let mut bad = valid.clone();
    bad["models"] = json!([m0, valid["models"][0]]);
    bad["revoked"] = json!([{
        "id": first_id,
        "qualifiedId": first_qid,
        "reason": "flipped_paid",
        "detectedAt": "2026-12-19T12:00:00.000Z",
        "looksFreeBySuffix": true
    }]);
    bad["profiles"] = json!({
        "coding-agent": ["missing/model"],
        "finance-json": [],
        "fast-chat": []
    });

    let res = validate_provider_output(&bad, "$");
    assert!(!res.ok);
    assert!(res.errors.iter().any(|e| e.contains("qualifiedId")));
    assert!(res.errors.iter().any(|e| e.contains("successRate7d")));
    assert!(res.errors.iter().any(|e| e.contains("latencyP95Ms")));
    assert!(res.errors.iter().any(|e| e.contains("duplicate model ID")));
    assert!(res
        .errors
        .iter()
        .any(|e| e.contains("both active and revoked")));
    assert!(res
        .errors
        .iter()
        .any(|e| e.contains("not in active models")));

    let mut bad_all = serde_json::to_value(
        build_all_providers_output(&[state], &BuildOutputOptions::default()).unwrap(),
    )
    .unwrap();
    bad_all["summary"]["activeFreeCount"] = json!(999);
    bad_all["events"] = json!([{ "bad": true }]);
    let all_res = validate_all_providers_output(&bad_all, "$");
    assert!(!all_res.ok);
    assert!(all_res
        .errors
        .iter()
        .any(|e| e.contains("summary.activeFreeCount")));
    assert!(all_res.errors.iter().any(|e| e.contains("events[0]")));
}

#[test]
fn rejects_empty_catalogs_privacy_contradictions_unsafe_source_and_cross_file_drift() {
    let state = baseline_state();
    let valid_struct = build_provider_output(&state, &BuildOutputOptions::default()).unwrap();
    let valid = serde_json::to_value(&valid_struct).unwrap();

    let mut empty = valid.clone();
    empty["models"] = json!([]);
    let empty_res = validate_provider_output(&empty, "$");
    assert!(!empty_res.ok);
    assert!(empty_res
        .errors
        .iter()
        .any(|e| e.contains("must not be empty")));

    let mut bad_priv = valid.clone();
    bad_priv["source"] = json!("https://user:pass@kilo.test/models?token=1");
    let mut m0 = valid["models"][0].clone();
    m0["privacyTier"] = json!("router");
    m0["advertised"]["mayTrainOnYourPrompts"] = json!(true);
    bad_priv["models"] = json!([m0]);
    let priv_res = validate_provider_output(&bad_priv, "$");
    assert!(!priv_res.ok);
    assert!(priv_res.errors.iter().any(|e| e.contains("contradicts")));
    assert!(priv_res.errors.iter().any(|e| e.contains(".source:")));

    let mut mutated = state.clone();
    let first_key = mutated.active_models.keys().next().unwrap().clone();
    mutated.active_models.get_mut(&first_key).unwrap().free = false;
    assert!(
        build_provider_output(&mutated, &BuildOutputOptions::default())
            .unwrap_err()
            .to_string()
            .contains("non-free model")
    );

    let dir = tempfile::tempdir().unwrap();
    let all_out = build_all_providers_output(&[state], &BuildOutputOptions::default()).unwrap();
    fs::create_dir_all(dir.path().join("v1")).unwrap();
    fs::write(
        dir.path().join("v1/kilo.json"),
        serde_json::to_string(&valid_struct).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.path().join("v1/all.json"),
        serde_json::to_string(&all_out).unwrap(),
    )
    .unwrap();
    assert_eq!(validate_published_outputs(dir.path()).unwrap(), 2);

    fs::create_dir_all(dir.path().join("v1/profiles")).unwrap();
    for profile in ["coding-agent", "finance-json", "fast-chat"] {
        fs::write(
            dir.path().join(format!("v1/profiles/{profile}.json")),
            json!({
                "schemaVersion": 1,
                "provider": "kilo",
                "profile": profile,
                "generatedAt": valid_struct.generated_at,
                "source": valid_struct.source,
                "models": [],
                "entries": []
            })
            .to_string(),
        )
        .unwrap();
    }
    assert_eq!(validate_published_outputs(dir.path()).unwrap(), 5);

    fs::write(
        dir.path().join("v1/profiles/coding-agent.json"),
        json!({
            "schemaVersion": 1,
            "provider": "kilo",
            "profile": "finance-json",
            "generatedAt": valid_struct.generated_at,
            "source": valid_struct.source,
            "models": [],
            "entries": []
        })
        .to_string(),
    )
    .unwrap();
    assert!(validate_published_outputs(dir.path())
        .unwrap_err()
        .to_string()
        .contains("Profile mismatch"));

    fs::write(
        dir.path().join("v1/profiles/coding-agent.json"),
        json!({
            "schemaVersion": 1,
            "provider": "kilo",
            "profile": "coding-agent",
            "generatedAt": valid_struct.generated_at,
            "source": valid_struct.source,
            "models": [],
            "entries": []
        })
        .to_string(),
    )
    .unwrap();

    let mut drifted = valid_struct.clone();
    drifted.catalog_count += 1;
    fs::write(
        dir.path().join("v1/kilo.json"),
        serde_json::to_string(&drifted).unwrap(),
    )
    .unwrap();
    assert!(validate_published_outputs(dir.path())
        .unwrap_err()
        .to_string()
        .contains("Cross-file mismatch"));
}

#[test]
fn validate_published_outputs_fails_on_empty_v1_and_invalid_profile_json() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("v1")).unwrap();
    assert!(validate_published_outputs(dir.path())
        .unwrap_err()
        .to_string()
        .contains("No JSON artifacts"));

    let state = baseline_state();
    let provider_out = build_provider_output(&state, &BuildOutputOptions::default()).unwrap();
    let all_out = build_all_providers_output(&[state], &BuildOutputOptions::default()).unwrap();
    fs::write(
        dir.path().join("v1/kilo.json"),
        serde_json::to_string(&provider_out).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.path().join("v1/all.json"),
        serde_json::to_string(&all_out).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(dir.path().join("v1/profiles")).unwrap();
    for profile in ["coding-agent", "fast-chat"] {
        fs::write(
            dir.path().join(format!("v1/profiles/{profile}.json")),
            json!({
                "schemaVersion": 1,
                "provider": "kilo",
                "profile": profile,
                "generatedAt": provider_out.generated_at,
                "source": provider_out.source,
                "models": [],
                "entries": []
            })
            .to_string(),
        )
        .unwrap();
    }
    fs::write(
        dir.path().join("v1/profiles/finance-json.json"),
        "{bad json",
    )
    .unwrap();
    assert!(validate_published_outputs(dir.path())
        .unwrap_err()
        .to_string()
        .contains("Failed to read JSON"));

    // Double .json suffix must not match provider name "kilo".
    let double_dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(double_dir.path().join("v1")).unwrap();
    fs::write(
        double_dir.path().join("v1/kilo.json.json"),
        serde_json::to_string(&provider_out).unwrap(),
    )
    .unwrap();
    fs::write(
        double_dir.path().join("v1/all.json"),
        serde_json::to_string(&all_out).unwrap(),
    )
    .unwrap();
    assert!(validate_published_outputs(double_dir.path())
        .unwrap_err()
        .to_string()
        .contains("Provider mismatch"));
}
