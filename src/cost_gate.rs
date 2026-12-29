use indexmap::IndexMap;
use thiserror::Error;

use crate::adapters::shared::is_reserved_id;
use crate::types::{FreeSource, ModelKind, NormalizedCatalogEntry, RevokedEntry};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error(r#"Cost gate blocked probe for "{model_id}": {reason}"#)]
pub struct CostGateError {
    pub model_id: String,
    pub reason: String,
}

impl CostGateError {
    pub fn new(model_id: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            model_id: model_id.into(),
            reason: reason.into(),
        }
    }
}

/// Double-locked cost gate — must pass before ANY live inference probe request.
///
/// No override flag exists (`--allow-paid-probes` is intentionally absent).
/// Blocks any model that is not confirmed `$0` by the live catalog, carries
/// non-zero or unparseable extra fees, uses a reserved ID, or sits in `revoked`.
pub fn assert_free_for_probe(
    entry: &NormalizedCatalogEntry,
    revoked: Option<&IndexMap<String, RevokedEntry>>,
) -> Result<(), CostGateError> {
    if is_reserved_id(&entry.id) {
        return Err(CostGateError::new(
            &entry.id,
            "reserved model ID is forbidden",
        ));
    }

    if let Some(rev) = revoked.and_then(|m| m.get(&entry.id)) {
        return Err(CostGateError::new(
            &entry.id,
            format!("model is in revoked tombstones ({})", rev.reason),
        ));
    }

    if entry.invalid_is_free == Some(true) {
        return Err(CostGateError::new(
            &entry.id,
            "catalog isFree field is not a strict boolean",
        ));
    }

    if !entry.free {
        return Err(CostGateError::new(
            &entry.id,
            "catalog marks model as non-free",
        ));
    }

    if entry.free_source == FreeSource::IsFree && entry.raw_is_free != Some(true) {
        return Err(CostGateError::new(
            &entry.id,
            "authoritative isFree flag is not true",
        ));
    }

    // Pricing, when present, must confirm $0 regardless of freeSource:
    // isFree=true does not override positive/incomplete token pricing.
    if entry.has_positive_token_pricing == Some(true) {
        return Err(CostGateError::new(
            &entry.id,
            "catalog pricing includes a positive prompt/completion rate",
        ));
    }
    if entry.pricing_present == Some(true) && !entry.has_zero_token_pricing {
        return Err(CostGateError::new(
            &entry.id,
            "pricing present but lacks explicit zero prompt and completion rates",
        ));
    }
    if entry.free_source == FreeSource::Pricing && !entry.has_zero_token_pricing {
        return Err(CostGateError::new(
            &entry.id,
            "pricing fallback lacks explicit zero prompt and completion rates",
        ));
    }

    if entry.has_non_zero_extra_pricing {
        return Err(CostGateError::new(
            &entry.id,
            "catalog pricing includes a non-zero or unparseable extra fee",
        ));
    }

    Ok(())
}

pub struct KindEligibility {
    pub eligible: bool,
    pub skip_reason: Option<String>,
}

/// Allowlist only `"chat"` — unknown/corrupt kinds fail closed.
pub fn can_probe_model_kind(kind: ModelKind) -> KindEligibility {
    if kind != ModelKind::Chat {
        return KindEligibility {
            eligible: false,
            skip_reason: Some(format!("non-chat kind ({kind})")),
        };
    }
    KindEligibility {
        eligible: true,
        skip_reason: None,
    }
}
