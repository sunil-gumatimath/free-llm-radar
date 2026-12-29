use indexmap::IndexMap;

use free_llm_radar::cost_gate::{assert_free_for_probe, can_probe_model_kind};
use free_llm_radar::types::{
    AdvertisedCapabilities, FreeSource, ModelKind, NormalizedCatalogEntry, RevokedEntry,
    RevokedReason,
};

fn make_entry() -> NormalizedCatalogEntry {
    NormalizedCatalogEntry {
        id: "example/model:free".to_string(),
        qualified_id: "kilo/example/model:free".to_string(),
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
            tools: true,
            vision: false,
            input_modalities: vec!["text".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: vec!["tools".to_string(), "max_tokens".to_string()],
            ..Default::default()
        },
    }
}

#[test]
fn allows_verified_is_free_entry_without_extra_fees_or_tombstone() {
    let empty = IndexMap::new();
    assert!(assert_free_for_probe(&make_entry(), Some(&empty)).is_ok());
}

#[test]
fn blocks_non_free_entry() {
    let mut e = make_entry();
    e.free = false;
    e.raw_is_free = Some(false);
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn blocks_entry_whose_is_free_is_not_strictly_true() {
    let mut e = make_entry();
    e.raw_is_free = Some(false);
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn blocks_entry_with_positive_extra_pricing_even_when_is_free_true() {
    let mut e = make_entry();
    e.has_non_zero_extra_pricing = true;
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn blocks_pricing_fallback_without_zero_token_rates() {
    let mut e = make_entry();
    e.free_source = FreeSource::Pricing;
    e.raw_is_free = None;
    e.has_zero_token_pricing = false;
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn blocks_tombstoned_model_in_revoked_map() {
    let mut revoked = IndexMap::new();
    revoked.insert(
        "example/model:free".to_string(),
        RevokedEntry {
            id: "example/model:free".to_string(),
            qualified_id: "kilo/example/model:free".to_string(),
            reason: RevokedReason::FlippedPaid,
            detected_at: "2026-12-19T00:00:00.000Z".to_string(),
            looks_free_by_suffix: true,
            note: None,
        },
    );
    assert!(assert_free_for_probe(&make_entry(), Some(&revoked)).is_err());
}

#[test]
fn blocks_is_free_true_entry_with_positive_token_pricing() {
    let mut e = make_entry();
    e.pricing_present = Some(true);
    e.has_zero_token_pricing = false;
    e.has_positive_token_pricing = Some(true);
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn blocks_is_free_true_entry_with_incomplete_pricing() {
    let mut e = make_entry();
    e.pricing_present = Some(true);
    e.has_zero_token_pricing = false;
    assert!(assert_free_for_probe(&e, None).is_err());
}

#[test]
fn skips_non_chat_model_kinds_and_allowlists_chat_only() {
    assert!(can_probe_model_kind(ModelKind::Chat).eligible);
    assert!(!can_probe_model_kind(ModelKind::Router).eligible);
    assert!(!can_probe_model_kind(ModelKind::Moderation).eligible);
    assert!(!can_probe_model_kind(ModelKind::Audio).eligible);
    assert!(!can_probe_model_kind(ModelKind::Image).eligible);
    assert!(!can_probe_model_kind(ModelKind::Embedding).eligible);
    assert!(!can_probe_model_kind(ModelKind::Video).eligible);
    assert!(!can_probe_model_kind(ModelKind::Unknown).eligible);
}

#[test]
fn blocks_reserved_prototype_model_ids() {
    let mut e1 = make_entry();
    e1.id = "constructor".to_string();
    assert!(assert_free_for_probe(&e1, None).is_err());

    let mut e2 = make_entry();
    e2.id = "__proto__".to_string();
    assert!(assert_free_for_probe(&e2, None).is_err());
}
