use std::fs;

use serde_json::Value;

use free_llm_radar::adapters::kilo::normalize_kilo_catalog;
use free_llm_radar::diff::{reconcile_catalog, CatalogGuardOptions, ReconcileInput};
use free_llm_radar::render::json::{build_provider_output, emit_provider_json, BuildOutputOptions};
use free_llm_radar::render::readme::{
    render_readme_section, replace_readme_section, README_END_MARKER, README_START_MARKER,
};
use free_llm_radar::render::rss::{escape_xml, render_rss_feed, RenderRssOptions};
use free_llm_radar::types::{
    ChangeEvent, ChangeEventKind, ModelHealthState, ModelProbeSnapshot, OverridesFile, PrivacyTier,
    ProbeOutcome, ProviderState, ReasoningProbeOutcome,
};

fn baseline_state() -> ProviderState {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap();
    let catalog =
        normalize_kilo_catalog(&fixture, "https://api.kilo.ai/api/gateway/models").unwrap();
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
fn emits_schema_version_1_json_output_with_sorted_models_and_tombstones() {
    let state = baseline_state();
    let output = build_provider_output(&state, &BuildOutputOptions::default()).unwrap();
    assert_eq!(output.schema_version, 1);
    assert_eq!(output.provider, "kilo");
    assert_eq!(output.catalog_count, 10);
    assert!(output.models.iter().all(|m| m.free && m.status == "active"));
    assert!(!output
        .models
        .iter()
        .any(|m| m.id == "thinkingmachines/inkling-2-small:free"));
    assert!(output
        .revoked
        .iter()
        .any(|r| r.id == "thinkingmachines/inkling-2-small:free"));
    assert!(output.profiles.coding_agent.is_empty());
    assert!(output.profiles.finance_json.is_empty());
    assert!(output.profiles.fast_chat.is_empty());
}

#[test]
fn renders_valid_rss_xml_with_escaped_characters_and_stable_guids() {
    let mut state = baseline_state();
    state.events = vec![ChangeEvent {
        id: r#"kilo:added:a<b&c:"test":2026-12-19T12:00:00.000Z"#.to_string(),
        kind: ChangeEventKind::Added,
        provider: "kilo".to_string(),
        model_id: r#"a<b&c:"test""#.to_string(),
        qualified_id: r#"kilo/a<b&c:"test""#.to_string(),
        detected_at: "2026-12-19T12:00:00.000Z".to_string(),
        summary: "Contains <tag> & 'quote'".to_string(),
        details: None,
    }];
    let xml = render_rss_feed(
        &state,
        &RenderRssOptions::new("https://example.github.io/free-llm-radar/"),
    );
    assert!(xml.contains(r#"<?xml version="1.0" encoding="UTF-8"?>"#));
    assert!(xml.contains(r#"<rss version="2.0""#));
    assert!(xml.contains(&escape_xml("Contains <tag> & 'quote'")));
    assert!(xml.contains(r#"isPermaLink="false""#));
    assert!(!xml.contains("<tag>"));
}

#[test]
fn replaces_only_marked_readme_section_and_rejects_missing_markers() {
    let state = baseline_state();
    let section = render_readme_section(&state);
    let doc = format!("# Title\n\n{README_START_MARKER}\nold\n{README_END_MARKER}\n\nFooter\n");
    let updated = replace_readme_section(&doc, &section).unwrap();
    assert!(updated.contains("# Title"));
    assert!(updated.contains("Footer"));
    assert!(!updated.contains("\nold\n"));
    assert!(updated.contains("nvidia/nemotron-3.5-super-vl:free"));
    assert!(updated.contains("thinkingmachines/inkling-2-small:free"));

    let err = replace_readme_section("# No markers here", &section)
        .unwrap_err()
        .to_string();
    assert!(err.contains("markers"), "{err}");
}

#[test]
fn emits_per_profile_json_files_alongside_kilo_json() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = baseline_state();
    let id = "nvidia/nemotron-3.5-super-vl:free";
    let probed_at = state.last_run_at.clone();
    let m = state.active_models.get_mut(id).unwrap();
    m.privacy_tier = PrivacyTier::Standard;
    m.advertised.may_train_on_your_prompts = Some(false);
    m.probes = Some(ModelProbeSnapshot {
        last_probed_at: probed_at.clone(),
        chat_text: ProbeOutcome {
            ok: true,
            status: Some(200),
            latency_ms: Some(400),
            ..Default::default()
        },
        tool_call: ProbeOutcome {
            ok: true,
            status: Some(200),
            latency_ms: Some(500),
            ..Default::default()
        },
        reasoning_disableable: ReasoningProbeOutcome {
            base: ProbeOutcome {
                ok: true,
                status: Some(200),
                latency_ms: Some(400),
                ..Default::default()
            },
            supported_efforts: None,
            ..Default::default()
        },
        json_extraction: ProbeOutcome {
            ok: true,
            score: Some(1.0),
            status: Some(200),
            ..Default::default()
        },
        finance_math: ProbeOutcome {
            ok: true,
            score: Some(1.0),
            status: Some(200),
            ..Default::default()
        },
        vision: None,
    });
    m.health = Some(ModelHealthState {
        samples: vec![],
        consecutive_failures: 0,
        last_ok_at: Some(probed_at.clone()),
        last_probed_at: Some(probed_at),
        last_failed_at: None,
        last_failure_status: None,
        success_rate_7d: Some(1.0),
        rate_limit_hits_7d: Some(0),
        latency_p50_ms: Some(400),
        latency_p95_ms: Some(400),
    });

    let emitted =
        emit_provider_json(dir.path(), &state, true, &BuildOutputOptions::default()).unwrap();
    assert!(emitted
        .provider_path
        .to_string_lossy()
        .contains("kilo.json"));
    assert_eq!(emitted.profile_paths.len(), 3);

    let coding: Value = serde_json::from_str(
        &fs::read_to_string(dir.path().join("v1/profiles/coding-agent.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(coding["profile"], "coding-agent");
    assert_eq!(coding["models"], serde_json::json!([id]));
    assert_eq!(coding["entries"][0]["id"], id);
}
