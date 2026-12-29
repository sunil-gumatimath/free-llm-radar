use std::collections::HashMap;

use indexmap::IndexMap;
use serde_json::Value;

use free_llm_radar::adapters::kilo::normalize_kilo_catalog;
use free_llm_radar::classify::{classify_model, looks_free_by_suffix};
use free_llm_radar::types::{
    AdvertisedCapabilities, FreeSource, ModelKind, ModelOverride, NormalizedCatalogEntry,
    PrivacyTier,
};

fn baseline_by_id() -> HashMap<String, NormalizedCatalogEntry> {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/kilo-catalog-baseline.json")).unwrap();
    normalize_kilo_catalog(&fixture, "fixture://baseline")
        .unwrap()
        .entries
        .into_iter()
        .map(|e| (e.id.clone(), e))
        .collect()
}

fn base_entry(id: &str) -> NormalizedCatalogEntry {
    NormalizedCatalogEntry {
        id: id.to_string(),
        qualified_id: format!("kilo/{id}"),
        name: None,
        description: None,
        free: true,
        free_source: FreeSource::IsFree,
        context_length: None,
        max_output: None,
        advertised: AdvertisedCapabilities {
            tools: false,
            vision: false,
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: vec![],
            ..Default::default()
        },
        raw_is_free: Some(true),
        has_zero_token_pricing: true,
        has_non_zero_extra_pricing: false,
        pricing_present: Some(true),
        has_positive_token_pricing: Some(false),
        invalid_is_free: None,
    }
}

#[test]
fn detects_free_tier_suffixes() {
    assert!(looks_free_by_suffix("foo/bar:free"));
    assert!(looks_free_by_suffix("upstage/solar-mini-4-5-free"));
    assert!(!looks_free_by_suffix("stealth/glyph-cluster"));
}

#[test]
fn classifies_audio_moderation_router_stealth_and_tool_only_models() {
    let by_id = baseline_by_id();
    let empty = IndexMap::new();

    let lyria = classify_model(&by_id["google/lyria-3-pro-preview"], &empty);
    assert_eq!(lyria.kind, ModelKind::Audio);

    let safety = classify_model(&by_id["nvidia/nemotron-3.5-content-safety:free"], &empty);
    assert_eq!(safety.kind, ModelKind::Moderation);
    assert!(safety.tags.contains(&"moderation".to_string()));

    let auto_free = classify_model(&by_id["kilo-auto/free"], &empty);
    assert_eq!(auto_free.kind, ModelKind::Router);
    assert_eq!(auto_free.privacy_tier, PrivacyTier::LoggedUpstream);
    assert_eq!(auto_free.advertised.may_train_on_your_prompts, Some(true));

    let glyph = classify_model(&by_id["stealth/glyph-cluster"], &empty);
    assert_eq!(glyph.kind, ModelKind::Chat);
    assert_eq!(glyph.privacy_tier, PrivacyTier::Stealth);

    let toolcall = classify_model(&by_id["scaledown/toolcall:free"], &empty);
    assert_eq!(toolcall.kind, ModelKind::Chat);
    assert!(toolcall.tool_only);
    assert!(toolcall.tags.contains(&"tool-only".to_string()));
}

#[test]
fn classifies_image_only_output_modality_as_image() {
    let mut entry = base_entry("example/image-gen:free");
    entry.advertised.output_modalities = vec!["image".to_string()];
    let model = classify_model(&entry, &IndexMap::new());
    assert_eq!(model.kind, ModelKind::Image);
}

#[test]
fn classifies_may_train_models_as_logged_upstream() {
    let by_id = baseline_by_id();
    let entry = &by_id["nvidia/nemotron-3.5-super-vl:free"];
    assert_eq!(entry.advertised.may_train_on_your_prompts, Some(true));
    assert_eq!(
        classify_model(entry, &IndexMap::new()).privacy_tier,
        PrivacyTier::LoggedUpstream
    );
}

#[test]
fn classifies_embedding_video_router_ids_and_training_flag() {
    let empty = IndexMap::new();
    assert_eq!(
        classify_model(&base_entry("vendor/text-embedding-3:free"), &empty).kind,
        ModelKind::Embedding
    );
    assert_eq!(
        classify_model(&base_entry("vendor/video-gen:free"), &empty).kind,
        ModelKind::Video
    );
    assert_eq!(
        classify_model(&base_entry("vendor/smart-router:free"), &empty).kind,
        ModelKind::Router
    );
    let mut chat = base_entry("vendor/chat:free");
    chat.advertised.may_train_on_your_prompts = Some(true);
    assert_eq!(
        classify_model(&chat, &empty).privacy_tier,
        PrivacyTier::LoggedUpstream
    );
}

#[test]
fn applies_manual_overrides_with_precedence_over_heuristics() {
    let by_id = baseline_by_id();
    let entry = &by_id["baidu/ernie-5.5-flash-preview:free"];
    let mut overrides = IndexMap::new();
    overrides.insert(
        entry.id.clone(),
        ModelOverride {
            kind: None,
            privacy_tier: Some(PrivacyTier::LoggedUpstream),
            tool_only: Some(true),
            notes: Some("manual override".to_string()),
            tags: Some(vec!["curated".to_string()]),
        },
    );
    let model = classify_model(entry, &overrides);
    assert_eq!(model.privacy_tier, PrivacyTier::LoggedUpstream);
    assert!(model.tool_only);
    assert_eq!(model.notes.as_deref(), Some("manual override"));
    assert!(model.tags.contains(&"curated".to_string()));
}

#[test]
fn scopes_qualified_overrides_per_provider_and_blocks_privacy_downgrades() {
    let mut overrides = IndexMap::new();
    overrides.insert(
        "openrouter/free".to_string(),
        ModelOverride {
            kind: Some(ModelKind::Router),
            privacy_tier: Some(PrivacyTier::Router),
            ..Default::default()
        },
    );
    overrides.insert(
        "kilo/openrouter/free".to_string(),
        ModelOverride {
            kind: Some(ModelKind::Router),
            notes: Some("kilo-specific".to_string()),
            ..Default::default()
        },
    );

    let mut kilo_entry = base_entry("openrouter/free");
    kilo_entry.qualified_id = "kilo/openrouter/free".to_string();
    kilo_entry.advertised.may_train_on_your_prompts = Some(true);
    let kilo = classify_model(&kilo_entry, &overrides);
    assert_eq!(kilo.privacy_tier, PrivacyTier::LoggedUpstream);
    assert_eq!(kilo.notes.as_deref(), Some("kilo-specific"));

    let mut or_entry = base_entry("openrouter/free");
    or_entry.qualified_id = "openrouter/openrouter/free".to_string();
    let or = classify_model(&or_entry, &overrides);
    assert_eq!(or.privacy_tier, PrivacyTier::Router);

    let mut forced_overrides = IndexMap::new();
    forced_overrides.insert(
        "kilo/openrouter/free".to_string(),
        ModelOverride {
            privacy_tier: Some(PrivacyTier::Standard),
            ..Default::default()
        },
    );
    let forced = classify_model(&kilo_entry, &forced_overrides);
    assert_eq!(forced.privacy_tier, PrivacyTier::LoggedUpstream);
}

#[test]
fn handles_uppercase_mixed_unknown_modalities_and_non_chat_regexes() {
    let empty = IndexMap::new();

    let mut video_mod = base_entry("vendor/clip:free");
    video_mod.advertised.output_modalities = vec!["VIDEO".to_string()];
    assert_eq!(classify_model(&video_mod, &empty).kind, ModelKind::Video);

    let mut mixed = base_entry("vendor/mixed:free");
    mixed.advertised.output_modalities = vec!["text".to_string(), "EMBEDDING".to_string()];
    assert_eq!(classify_model(&mixed, &empty).kind, ModelKind::Embedding);

    let mut unknown = base_entry("vendor/mesh:free");
    unknown.advertised.output_modalities = vec!["text".to_string(), "3d".to_string()];
    assert_eq!(classify_model(&unknown, &empty).kind, ModelKind::Unknown);

    assert_eq!(
        classify_model(&base_entry("google/veo3:free"), &empty).kind,
        ModelKind::Video
    );
    assert_eq!(
        classify_model(&base_entry("google/embeddinggemma-300m:free"), &empty).kind,
        ModelKind::Embedding
    );
    assert_eq!(
        classify_model(&base_entry("vendor/model-router-v2:free"), &empty).kind,
        ModelKind::Router
    );
    assert_eq!(
        classify_model(&base_entry("vendor/foo_router:free"), &empty).kind,
        ModelKind::Router
    );
}
