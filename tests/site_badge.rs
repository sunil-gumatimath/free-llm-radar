use serde_json::{json, Value};

use free_llm_radar::adapters::kilo::normalize_kilo_catalog;
use free_llm_radar::adapters::openrouter::normalize_openrouter_catalog;
use free_llm_radar::diff::{reconcile_catalog, CatalogGuardOptions, ReconcileInput};
use free_llm_radar::render::badge::{build_badge_endpoint, render_badge_svg};
use free_llm_radar::render::json::{build_all_providers_output, BuildOutputOptions};
use free_llm_radar::render::readme::render_readme_section;
use free_llm_radar::render::rss::escape_xml;
use free_llm_radar::render::site::render_status_page;
use free_llm_radar::types::{OverridesFile, ProviderState};

fn make_states() -> (ProviderState, ProviderState) {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap();
    let kilo_cat = normalize_kilo_catalog(&fixture, "https://kilo.test/models").unwrap();
    let kilo_state = reconcile_catalog(ReconcileInput {
        catalog: &kilo_cat,
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T12:00:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;

    let or_cat = normalize_openrouter_catalog(
        &json!({
            "data": [{
                "id": "prime-intellect/intellect-4:free",
                "name": "INTELLECT-4 </script><img src=x onerror=alert(1)>",
                "context_length": 1_048_576,
                "top_provider": { "max_completion_tokens": 131_072 },
                "pricing": { "prompt": "0", "completion": "0" },
                "architecture": { "input_modalities": ["text"], "output_modalities": ["text"] },
                "supported_parameters": ["tools", "max_tokens"]
            }]
        }),
        "https://openrouter.ai/api/v1/models",
    )
    .unwrap();
    let or_state = reconcile_catalog(ReconcileInput {
        catalog: &or_cat,
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T12:05:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;

    (kilo_state, or_state)
}

#[test]
fn aggregates_multiple_providers_into_all_providers_output() {
    let (kilo_state, or_state) = make_states();
    let all = build_all_providers_output(
        &[kilo_state.clone(), or_state],
        &BuildOutputOptions::default(),
    )
    .unwrap();
    assert_eq!(all.summary.provider_count, 2);
    assert_eq!(
        all.summary.active_free_count,
        kilo_state.active_models.len() + 1
    );
    let mut keys: Vec<&str> = all.providers.keys().map(|s| s.as_str()).collect();
    keys.sort();
    assert_eq!(keys, vec!["kilo", "openrouter"]);
    assert!(all.models.iter().any(|m| m.provider == "openrouter"));
    assert!(!all.events.is_empty());
}

#[test]
fn renders_valid_xml_escaped_svg_badge_and_shields_endpoint_json() {
    let svg = render_badge_svg("free & <radar>", "29 free", "#10b981");
    assert!(svg.contains("<svg "));
    assert!(svg.contains("free &amp; &lt;radar&gt;"));
    assert!(svg.contains("29 free"));
    let ep = build_badge_endpoint("free-llm-radar", 29);
    assert_eq!(ep.schema_version, 1);
    assert_eq!(ep.label, "free-llm-radar");
    assert_eq!(ep.message, "29 free");
    assert_eq!(ep.color, "brightgreen");
    assert_eq!(build_badge_endpoint("free-llm-radar", 0).color, "red");
}

#[test]
fn renders_filterable_static_html_status_page_with_injection_safe_json() {
    let (kilo_state, or_state) = make_states();
    let all = build_all_providers_output(&[kilo_state, or_state], &BuildOutputOptions::default())
        .unwrap();
    let html = render_status_page(&all).unwrap();
    assert!(html.contains("<!doctype html>"));
    assert!(html.contains(r#"id="f-profile""#));
    assert!(html.contains(r#"id="f-privacy""#));
    assert!(html.contains(r#"id="f-max-lat""#));
    assert!(html.contains(r#"id="f-min-up""#));
    assert!(html.contains(r#"id="timeline""#));
    assert!(html.contains(r#"id="revoked-body""#));
    assert!(!html.contains("INTELLECT-4 </script>"));
    assert!(html.contains(r"INTELLECT-4 \u003c/script\u003e"));
    assert!(html.contains(r#"<a href="v1/kilo.json">kilo.json</a>"#));
    assert!(html.contains(r#"<a href="v1/openrouter.json">openrouter.json</a>"#));
    assert!(html.contains("esc(lat)"));
    assert!(html.contains("esc(up)"));
    assert!(html.contains("esc(fmtTok(m.contextLength))"));
    assert!(html.contains(r#"font-family: "Paper Mono""#));
    assert!(html.contains(r#"url("fonts/PaperMono-Variable.woff2")"#));
    assert!(html.contains(r#"href="favicon.svg""#));
    assert!(html.contains(r#"src="logo.svg""#));
    assert!(html.contains(r#"id="stale-banner""#));
    assert!(html.contains(r#"id="kpi-unique""#));
    assert!(html.contains(r#"p("vis", probes.vision)"#));
    assert!(html.contains("m.tags"));
    assert!(html.contains("m.name"));
    assert!(html.contains(r#"data-theme="light""#));
    assert!(html.contains(r#"id="theme-toggle""#));
    assert!(html.contains("logo-light.svg"));
    assert!(html.contains("localStorage"));
}

#[test]
fn strips_invalid_xml_control_chars_uses_unique_free_count_and_escapes_backticks() {
    assert_eq!(escape_xml("ok\u{0000}bad\u{0007}end"), "okbadend");
    let svg = render_badge_svg("radar\u{0000}", "2\u{0008} free", "#10b981");
    assert!(!svg.contains('\u{0000}'));
    assert!(!svg.contains('\u{0008}'));

    let (kilo_state, _) = make_states();
    let overlap_cat = normalize_openrouter_catalog(
        &json!({
            "data": [{
                "id": "nvidia/nemotron-3.5-super-vl:free",
                "pricing": { "prompt": "0", "completion": "0" }
            }]
        }),
        "https://openrouter.ai/api/v1/models",
    )
    .unwrap();
    let overlap_state = reconcile_catalog(ReconcileInput {
        catalog: &overlap_cat,
        previous_state: None,
        overrides: &OverridesFile::default(),
        now_iso: "2026-12-19T12:05:00.000Z",
        guard: CatalogGuardOptions::default(),
        max_events: 200,
        tombstone_retention_days: 180,
    })
    .unwrap()
    .state;
    let all = build_all_providers_output(
        &[kilo_state.clone(), overlap_state],
        &BuildOutputOptions::default(),
    )
    .unwrap();
    assert_eq!(
        all.summary.active_free_count,
        kilo_state.active_models.len() + 1
    );
    assert_eq!(
        all.summary.unique_free_count,
        Some(kilo_state.active_models.len())
    );

    let mut md_state = kilo_state.clone();
    let mut sample = kilo_state.active_models.values().next().unwrap().clone();
    sample.id = "bad`id".to_string();
    md_state.active_models.clear();
    md_state.active_models.insert("bad`id".to_string(), sample);
    let md = render_readme_section(&md_state);
    assert!(md.contains("``bad`id``"), "{md}");
}
