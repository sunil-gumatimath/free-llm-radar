use std::collections::{BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::LazyLock;

use anyhow::{bail, Context, Result};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::adapters::shared::is_reserved_id;
use crate::config::validate_service_url;
use crate::types::{
    locale_cmp, parse_iso_ms, ChangeEvent, HistorySnapshot, OverridesFile, ProviderState,
    RadarState, TrackedConsumer, TrackedConsumersFile,
};

pub const RADAR_MANIFEST_FILE: &str = ".radar-manifest.json";

static SAFE_PROVIDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9_-]{0,31}$").unwrap());
static SCHEME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*:").unwrap());
static HTTP_SCHEME_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^https?://").unwrap());
static FIXTURE_SCHEME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^fixture://").unwrap());
static DRIVE_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z]:").unwrap());
static LEGACY_BADGE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^badge-[a-z0-9][a-z0-9_-]{0,31}\.svg$").unwrap());
static LEGACY_V1_PROVIDER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v1/[a-z0-9][a-z0-9_-]{0,31}\.json$").unwrap());
static LEGACY_PROFILE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^v1/profiles/(coding-agent|finance-json|fast-chat)\.json$").unwrap()
});
static HISTORY_FILE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:[a-z0-9_-]+-)?(\d{4}-\d{2}-\d{2})\.json$").unwrap());

const VALID_KINDS: &[&str] = &[
    "chat",
    "moderation",
    "audio",
    "image",
    "embedding",
    "video",
    "router",
    "unknown",
];
const VALID_PRIVACY: &[&str] = &["standard", "router", "stealth", "logged-upstream"];
const VALID_FREE_SOURCES: &[&str] = &["isFree", "pricing"];
const VALID_REVOKED_REASONS: &[&str] = &["flipped_paid", "removed_from_catalog"];
const VALID_EVENT_KINDS: &[&str] = &[
    "added",
    "removed",
    "flipped_paid",
    "reinstated",
    "capability_changed",
    "privacy_changed",
];
const VALID_PROFILE_KEYS: &[&str] = &["coding-agent", "finance-json", "fast-chat"];

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_tmp_suffix(tag: &str) -> String {
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let pid = std::process::id();
    let ms = chrono::Utc::now().timestamp_millis();
    format!("{tag}-{pid}-{ms}-{seq}")
}

/// Exclusive advisory file lock guarding `data/` state mutations against concurrent runs.
pub struct StateLockGuard {
    file: File,
}

impl Drop for StateLockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

pub fn acquire_state_lock(data_dir: &Path) -> Result<StateLockGuard> {
    fs::create_dir_all(data_dir)
        .with_context(|| format!("Failed to create data directory {}", data_dir.display()))?;
    let lock_path = data_dir.join(".radar.lock");
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
        .with_context(|| format!("Failed to open state lock {}", lock_path.display()))?;
    file.lock().with_context(|| {
        format!(
            "Failed to acquire exclusive lock on {}",
            lock_path.display()
        )
    })?;
    Ok(StateLockGuard { file })
}

pub fn assert_safe_provider_name(provider: &str) -> Result<()> {
    if !SAFE_PROVIDER_RE.is_match(provider) || is_reserved_id(provider) {
        bail!(r#"Invalid provider name "{provider}"."#);
    }
    Ok(())
}

fn is_iso_string(value: Option<&Value>) -> bool {
    match value {
        Some(Value::String(s)) => parse_iso_ms(s).is_some(),
        _ => false,
    }
}

fn is_string_array(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(arr)) => arr.iter().all(|v| v.is_string()),
        _ => false,
    }
}

fn is_finite_non_neg(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Number(n)) => n
            .as_f64()
            .map(|f| f.is_finite() && f >= 0.0)
            .unwrap_or(false),
        _ => false,
    }
}

pub fn is_safe_source_string(source: &str) -> bool {
    if source.trim().is_empty() {
        return false;
    }
    if HTTP_SCHEME_RE.is_match(source) {
        return validate_service_url(source, "source").is_ok();
    }
    if SCHEME_RE.is_match(source) && !FIXTURE_SCHEME_RE.is_match(source) {
        return false;
    }
    true
}

pub fn read_json_value(file_path: &Path) -> Result<Option<Value>> {
    match fs::read_to_string(file_path) {
        Ok(raw) => {
            let parsed = serde_json::from_str::<Value>(&raw).map_err(|err| {
                anyhow::anyhow!("Failed to read JSON file {}: {err}", file_path.display())
            })?;
            Ok(Some(parsed))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => bail!("Failed to read JSON file {}: {err}", file_path.display()),
    }
}

pub fn write_bytes_atomic(file_path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = file_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp_name = format!(
        "{}.{}",
        file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file"),
        next_tmp_suffix("tmp")
    );
    let tmp_path = file_path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));

    fs::write(&tmp_path, bytes)?;
    match fs::rename(&tmp_path, file_path) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Single-file bind mounts in Docker (e.g. ./README.md:/app/README.md) reject rename
            // with EXDEV (18) or EBUSY (16); fall back to in-place write + cleanup.
            let raw_os = err.raw_os_error();
            let is_bind_mount_err = matches!(raw_os, Some(16) | Some(18))
                || matches!(err.kind(), ErrorKind::PermissionDenied);
            if is_bind_mount_err {
                let write_res = fs::write(file_path, bytes);
                let _ = fs::remove_file(&tmp_path);
                write_res?;
                Ok(())
            } else {
                let _ = fs::remove_file(&tmp_path);
                Err(err.into())
            }
        }
    }
}

pub fn write_text_atomic(file_path: &Path, content: &str) -> Result<()> {
    write_bytes_atomic(file_path, content.as_bytes())
}

pub fn write_json_atomic<T: Serialize>(file_path: &Path, data: &T) -> Result<()> {
    let mut serialized = serde_json::to_string_pretty(data)?;
    serialized.push('\n');
    write_text_atomic(file_path, &serialized)
}

fn is_safe_relative_manifest_path(rel_path: &str) -> bool {
    if rel_path.is_empty() || rel_path.contains('\0') || rel_path.contains('\\') {
        return false;
    }
    if rel_path.starts_with('/') || DRIVE_PREFIX_RE.is_match(rel_path) {
        return false;
    }
    rel_path
        .split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn list_relative_files(root_dir: &Path, prefix: &str) -> Result<Vec<String>> {
    let entries = match fs::read_dir(root_dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let ft = entry.file_type()?;
        if ft.is_dir() {
            out.extend(list_relative_files(&entry.path(), &rel)?);
        } else if ft.is_file() {
            out.push(rel);
        }
    }
    out.sort();
    Ok(out)
}

fn is_legacy_generated_path(rel_path: &str) -> bool {
    if matches!(
        rel_path,
        "feed.xml" | "index.html" | "badge.json" | "badge.svg"
    ) {
        return true;
    }
    if LEGACY_BADGE_RE.is_match(rel_path)
        || LEGACY_V1_PROVIDER_RE.is_match(rel_path)
        || LEGACY_PROFILE_RE.is_match(rel_path)
    {
        return true;
    }
    false
}

fn prune_empty_subdirs(root_dir: &Path, dir: &Path) -> Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            prune_empty_subdirs(root_dir, &entry.path())?;
        }
    }
    if dir != root_dir {
        if let Ok(mut rd) = fs::read_dir(dir) {
            if rd.next().is_none() {
                let _ = fs::remove_dir(dir);
            }
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RadarManifest {
    schema_version: u32,
    files: Vec<String>,
}

pub struct PublicCommitHandle {
    pub generated_files: Vec<String>,
    stage_dir: PathBuf,
    target_dir: PathBuf,
    backups: IndexMap<String, Option<Vec<u8>>>,
}

impl PublicCommitHandle {
    pub fn rollback(&mut self) -> Result<()> {
        for (rel, prev_bytes) in &self.backups {
            let dest = self.target_dir.join(rel);
            match prev_bytes {
                None => {
                    let _ = fs::remove_file(&dest);
                }
                Some(bytes) => {
                    write_bytes_atomic(&dest, bytes)?;
                }
            }
        }
        prune_empty_subdirs(&self.target_dir, &self.target_dir)?;
        Ok(())
    }

    pub fn finalize(&mut self) -> Result<()> {
        self.backups.clear();
        let _ = fs::remove_dir_all(&self.stage_dir);
        Ok(())
    }
}

/// Crash-safe, manifest-preserving publish into `target_dir`:
/// - Never renames or deletes `target_dir` itself.
/// - Never touches non-generated user files (e.g. `CNAME`, `.nojekyll`, `fonts/`, `logo.svg`).
/// - Atomically replaces each generated file via temp-file + `rename()`.
/// - Prunes orphaned previously-generated files only after new files succeed,
///   writing `.radar-manifest.json` last.
pub fn commit_public_directory(stage_dir: &Path, target_dir: &Path) -> Result<PublicCommitHandle> {
    let new_files: Vec<String> = list_relative_files(stage_dir, "")?
        .into_iter()
        .filter(|f| f != RADAR_MANIFEST_FILE)
        .collect();
    for rel in &new_files {
        if !is_safe_relative_manifest_path(rel) {
            bail!(r#"Unsafe generated relative path "{rel}"."#);
        }
    }
    let new_file_set: HashSet<&str> = new_files.iter().map(|s| s.as_str()).collect();

    let manifest_path = target_dir.join(RADAR_MANIFEST_FILE);
    let raw_manifest = read_json_value(&manifest_path)?;
    let old_files: Vec<String> = if let Some(val) = raw_manifest {
        let obj = val.as_object().ok_or_else(|| {
            anyhow::anyhow!("Invalid {RADAR_MANIFEST_FILE} in {}.", target_dir.display())
        })?;
        let ver_ok = obj.get("schemaVersion").and_then(|v| v.as_u64()) == Some(1);
        let files_val = obj.get("files");
        if !ver_ok || !is_string_array(files_val) {
            bail!("Invalid {RADAR_MANIFEST_FILE} in {}.", target_dir.display());
        }
        let list: Vec<String> = files_val
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
        for rel in &list {
            if !is_safe_relative_manifest_path(rel) {
                bail!(r#"Unsafe path "{rel}" in {RADAR_MANIFEST_FILE}."#);
            }
        }
        list
    } else {
        list_relative_files(target_dir, "")?
            .into_iter()
            .filter(|f| is_legacy_generated_path(f))
            .collect()
    };

    let orphans: Vec<String> = old_files
        .iter()
        .filter(|f| !new_file_set.contains(f.as_str()))
        .cloned()
        .collect();

    let mut all_affected: BTreeSet<String> = BTreeSet::new();
    for f in &new_files {
        all_affected.insert(f.clone());
    }
    for f in &orphans {
        all_affected.insert(f.clone());
    }
    all_affected.insert(RADAR_MANIFEST_FILE.to_string());

    let mut backups: IndexMap<String, Option<Vec<u8>>> = IndexMap::new();
    for rel in all_affected {
        let p = target_dir.join(&rel);
        if p.exists() {
            backups.insert(rel, Some(fs::read(&p)?));
        } else {
            backups.insert(rel, None);
        }
    }

    let mut handle = PublicCommitHandle {
        generated_files: new_files.clone(),
        stage_dir: stage_dir.to_path_buf(),
        target_dir: target_dir.to_path_buf(),
        backups,
    };

    fs::create_dir_all(target_dir)?;
    let write_res: Result<()> = (|| {
        for rel in &new_files {
            let bytes = fs::read(stage_dir.join(rel))?;
            let dest = target_dir.join(rel);
            write_bytes_atomic(&dest, &bytes)?;
        }
        for rel in &orphans {
            match fs::remove_file(target_dir.join(rel)) {
                Ok(()) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        prune_empty_subdirs(target_dir, target_dir)?;
        write_json_atomic(
            &manifest_path,
            &RadarManifest {
                schema_version: 1,
                files: new_files.clone(),
            },
        )?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = handle.rollback();
        return Err(err);
    }

    Ok(handle)
}

pub fn replace_directory_atomic(stage_dir: &Path, target_dir: &Path) -> Result<()> {
    let mut handle = commit_public_directory(stage_dir, target_dir)?;
    handle.finalize()
}

fn validate_probe_outcome_state(value: Option<&Value>, label: &str) -> Result<()> {
    let Some(obj) = value.and_then(|v| v.as_object()) else {
        bail!("Invalid state.json: {label} must be an object with boolean ok.");
    };
    if !matches!(obj.get("ok"), Some(Value::Bool(_))) {
        bail!("Invalid state.json: {label} must be an object with boolean ok.");
    }
    if let Some(lat) = obj.get("latencyMs") {
        if !is_finite_non_neg(Some(lat)) {
            bail!("Invalid state.json: {label}.latencyMs must be non-negative.");
        }
    }
    if let Some(score) = obj.get("score") {
        let valid = score
            .as_f64()
            .map(|f| f.is_finite() && (0.0..=1.0).contains(&f))
            .unwrap_or(false);
        if !valid {
            bail!("Invalid state.json: {label}.score must be in [0, 1].");
        }
    }
    Ok(())
}

fn validate_health_state(value: &Value, label: &str) -> Result<()> {
    let Some(obj) = value.as_object() else {
        bail!("Invalid state.json: {label} must be an object.");
    };
    let Some(samples) = obj.get("samples").and_then(|v| v.as_array()) else {
        bail!("Invalid state.json: {label}.samples must be an array.");
    };
    for (i, s) in samples.iter().enumerate() {
        let Some(so) = s.as_object() else {
            bail!("Invalid state.json: {label}.samples[{i}] is malformed.");
        };
        if !is_iso_string(so.get("at")) || !matches!(so.get("ok"), Some(Value::Bool(_))) {
            bail!("Invalid state.json: {label}.samples[{i}] is malformed.");
        }
    }
    if !is_finite_non_neg(obj.get("consecutiveFailures")) {
        bail!("Invalid state.json: {label}.consecutiveFailures is invalid.");
    }
    if let Some(sr) = obj.get("successRate7d").filter(|v| !v.is_null()) {
        let valid = sr
            .as_f64()
            .map(|f| f.is_finite() && (0.0..=1.0).contains(&f))
            .unwrap_or(false);
        if !valid {
            bail!("Invalid state.json: {label}.successRate7d must be in [0, 1].");
        }
    }
    if let Some(hits) = obj.get("rateLimitHits7d").filter(|v| !v.is_null()) {
        if !is_finite_non_neg(Some(hits)) {
            bail!("Invalid state.json: {label}.rateLimitHits7d is invalid.");
        }
    }
    let p50 = obj.get("latencyP50Ms").filter(|v| !v.is_null());
    let p95 = obj.get("latencyP95Ms").filter(|v| !v.is_null());
    if let Some(v) = p50 {
        if !is_finite_non_neg(Some(v)) {
            bail!("Invalid state.json: {label}.latencyP50Ms is invalid.");
        }
    }
    if let Some(v) = p95 {
        if !is_finite_non_neg(Some(v)) {
            bail!("Invalid state.json: {label}.latencyP95Ms is invalid.");
        }
    }
    if let (Some(a), Some(b)) = (p50.and_then(|v| v.as_f64()), p95.and_then(|v| v.as_f64())) {
        if b < a {
            bail!("Invalid state.json: {label}.latencyP95Ms must be >= latencyP50Ms.");
        }
    }
    Ok(())
}

pub fn validate_state_value(raw: &Value, data_dir: &Path) -> Result<RadarState> {
    let Some(root) = raw.as_object() else {
        bail!(
            "Unsupported state.json format in {} (expected schemaVersion: 1 and providers object).",
            data_dir.display()
        );
    };
    let ver_ok = root.get("schemaVersion").and_then(|v| v.as_u64()) == Some(1);
    let Some(providers) = root.get("providers").and_then(|v| v.as_object()) else {
        bail!(
            "Unsupported state.json format in {} (expected schemaVersion: 1 and providers object).",
            data_dir.display()
        );
    };
    if !ver_ok {
        bail!(
            "Unsupported state.json format in {} (expected schemaVersion: 1 and providers object).",
            data_dir.display()
        );
    }

    for (name, provider_val) in providers {
        assert_safe_provider_name(name)?;
        let Some(ps) = provider_val.as_object() else {
            bail!("Invalid state.json: providers.{name} must be an object.");
        };
        if ps.get("provider").and_then(|v| v.as_str()) != Some(name.as_str()) {
            bail!(
                r#"Invalid state.json: providers.{name}.provider mismatch ("{}")."#,
                ps.get("provider")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "undefined".to_string())
            );
        }
        match ps.get("source").and_then(|v| v.as_str()) {
            Some(src) if is_safe_source_string(src) => {}
            _ => bail!(
                "Invalid state.json: providers.{name}.source must be a safe URL or identifier."
            ),
        }
        if !is_iso_string(ps.get("lastRunAt")) {
            bail!("Invalid state.json: providers.{name}.lastRunAt must be an ISO date.");
        }
        if !is_finite_non_neg(ps.get("lastCatalogCount")) {
            bail!(
                "Invalid state.json: providers.{name}.lastCatalogCount must be a non-negative number."
            );
        }
        if let Some(v) = ps.get("peakCatalogCount") {
            if !is_finite_non_neg(Some(v)) {
                bail!(
                    "Invalid state.json: providers.{name}.peakCatalogCount must be a non-negative number."
                );
            }
        }
        if let Some(v) = ps.get("peakFreeCount") {
            if !is_finite_non_neg(Some(v)) {
                bail!(
                    "Invalid state.json: providers.{name}.peakFreeCount must be a non-negative number."
                );
            }
        }
        let Some(active_models) = ps.get("activeModels").and_then(|v| v.as_object()) else {
            bail!("Invalid state.json: providers.{name}.activeModels must be an object.");
        };
        let mut active_ids = HashSet::new();
        for (id, model_val) in active_models {
            let m_label = format!(r#"providers.{name}.activeModels["{id}"]"#);
            let Some(model) = model_val.as_object() else {
                bail!("Invalid state.json: {m_label} is malformed.");
            };
            if is_reserved_id(id)
                || id.trim().is_empty()
                || model.get("id").and_then(|v| v.as_str()) != Some(id.as_str())
            {
                bail!("Invalid state.json: {m_label} is malformed.");
            }
            let expected_q = format!("{name}/{id}");
            if model.get("qualifiedId").and_then(|v| v.as_str()) != Some(expected_q.as_str()) {
                bail!("Invalid state.json: {m_label}.qualifiedId is invalid.");
            }
            if !model
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|k| VALID_KINDS.contains(&k))
                .unwrap_or(false)
            {
                bail!("Invalid state.json: {m_label}.kind is invalid.");
            }
            if !model
                .get("privacyTier")
                .and_then(|v| v.as_str())
                .map(|p| VALID_PRIVACY.contains(&p))
                .unwrap_or(false)
            {
                bail!("Invalid state.json: {m_label}.privacyTier is invalid.");
            }
            if !matches!(model.get("free"), Some(Value::Bool(_))) {
                bail!("Invalid state.json: {m_label}.free must be boolean.");
            }
            if !model
                .get("freeSource")
                .and_then(|v| v.as_str())
                .map(|f| VALID_FREE_SOURCES.contains(&f))
                .unwrap_or(false)
            {
                bail!("Invalid state.json: {m_label}.freeSource is invalid.");
            }
            if !matches!(model.get("toolOnly"), Some(Value::Bool(_))) {
                bail!("Invalid state.json: {m_label}.toolOnly must be boolean.");
            }
            for str_key in ["name", "description", "notes"] {
                if let Some(v) = model.get(str_key) {
                    if !v.is_string() {
                        bail!("Invalid state.json: {m_label}.{str_key} must be string.");
                    }
                }
            }
            for num_key in ["contextLength", "maxOutput"] {
                if let Some(v) = model.get(num_key) {
                    let ok = v
                        .as_f64()
                        .map(|f| f.is_finite() && f > 0.0)
                        .unwrap_or(false);
                    if !ok {
                        bail!("Invalid state.json: {m_label}.{num_key} is invalid.");
                    }
                }
            }
            if !is_iso_string(model.get("firstSeenAt")) || !is_iso_string(model.get("lastSeenAt")) {
                bail!("Invalid state.json: {m_label}.firstSeenAt/lastSeenAt must be ISO dates.");
            }
            if !is_string_array(model.get("tags")) {
                bail!("Invalid state.json: {m_label}.tags must be string[].");
            }
            let Some(adv) = model.get("advertised").and_then(|v| v.as_object()) else {
                bail!("Invalid state.json: {m_label}.advertised must be an object.");
            };
            if !matches!(adv.get("tools"), Some(Value::Bool(_)))
                || !matches!(adv.get("vision"), Some(Value::Bool(_)))
                || !is_string_array(adv.get("inputModalities"))
                || !is_string_array(adv.get("outputModalities"))
                || !is_string_array(adv.get("supportedParameters"))
            {
                bail!("Invalid state.json: {m_label}.advertised is malformed.");
            }
            for bool_key in [
                "mayTrainOnYourPrompts",
                "reasoning",
                "reasoningEffort",
                "structuredOutputs",
                "responseFormat",
                "toolOnlyHint",
            ] {
                if let Some(v) = adv.get(bool_key) {
                    if !v.is_boolean() {
                        bail!(
                            "Invalid state.json: {m_label}.advertised.{bool_key} must be boolean."
                        );
                    }
                }
            }
            if let Some(v) = adv.get("tokenizer") {
                if !v.is_string() {
                    bail!("Invalid state.json: {m_label}.advertised.tokenizer must be string.");
                }
            }
            if let Some(v) = adv.get("autoRoutingModels") {
                if !is_string_array(Some(v)) {
                    bail!(
                        "Invalid state.json: {m_label}.advertised.autoRoutingModels must be string[]."
                    );
                }
            }
            if let Some(probes_val) = model.get("probes").filter(|v| !v.is_null()) {
                let Some(probes) = probes_val.as_object() else {
                    bail!("Invalid state.json: {m_label}.probes is malformed.");
                };
                if !is_iso_string(probes.get("lastProbedAt")) {
                    bail!("Invalid state.json: {m_label}.probes is malformed.");
                }
                for key in [
                    "chatText",
                    "toolCall",
                    "reasoningDisableable",
                    "jsonExtraction",
                    "financeMath",
                ] {
                    validate_probe_outcome_state(
                        probes.get(key),
                        &format!("{m_label}.probes.{key}"),
                    )?;
                }
                if let Some(vision) = probes.get("vision") {
                    validate_probe_outcome_state(
                        Some(vision),
                        &format!("{m_label}.probes.vision"),
                    )?;
                }
            }
            if let Some(health_val) = model.get("health") {
                validate_health_state(health_val, &format!("{m_label}.health"))?;
            }
            active_ids.insert(id.clone());
        }

        let Some(revoked) = ps.get("revoked").and_then(|v| v.as_object()) else {
            bail!("Invalid state.json: providers.{name}.revoked must be an object.");
        };
        for (id, entry_val) in revoked {
            let r_label = format!(r#"providers.{name}.revoked["{id}"]"#);
            let Some(entry) = entry_val.as_object() else {
                bail!("Invalid state.json: {r_label} is malformed.");
            };
            if is_reserved_id(id)
                || id.trim().is_empty()
                || entry.get("id").and_then(|v| v.as_str()) != Some(id.as_str())
            {
                bail!("Invalid state.json: {r_label} is malformed.");
            }
            if active_ids.contains(id) {
                bail!("Invalid state.json: {r_label} is both active and revoked.");
            }
            let expected_q = format!("{name}/{id}");
            if entry.get("qualifiedId").and_then(|v| v.as_str()) != Some(expected_q.as_str()) {
                bail!("Invalid state.json: {r_label}.qualifiedId is invalid.");
            }
            if !entry
                .get("reason")
                .and_then(|v| v.as_str())
                .map(|r| VALID_REVOKED_REASONS.contains(&r))
                .unwrap_or(false)
            {
                bail!("Invalid state.json: {r_label}.reason is invalid.");
            }
            if !is_iso_string(entry.get("detectedAt")) {
                bail!("Invalid state.json: {r_label}.detectedAt must be an ISO date.");
            }
            if !matches!(entry.get("looksFreeBySuffix"), Some(Value::Bool(_))) {
                bail!("Invalid state.json: {r_label}.looksFreeBySuffix must be boolean.");
            }
            if let Some(v) = entry.get("note") {
                if !v.is_string() {
                    bail!("Invalid state.json: {r_label}.note must be string.");
                }
            }
        }

        if let Some(profiles_val) = ps.get("profiles") {
            let Some(profiles) = profiles_val.as_object() else {
                bail!("Invalid state.json: providers.{name}.profiles must be an object.");
            };
            for pk in VALID_PROFILE_KEYS {
                if !is_string_array(profiles.get(*pk)) {
                    bail!("Invalid state.json: providers.{name}.profiles.{pk} must be string[].");
                }
            }
        }

        let Some(events) = ps.get("events").and_then(|v| v.as_array()) else {
            bail!("Invalid state.json: providers.{name}.events must be an array.");
        };
        for (i, ev_val) in events.iter().enumerate() {
            let Some(ev) = ev_val.as_object() else {
                bail!("Invalid state.json: providers.{name}.events[{i}] is malformed.");
            };
            let ev_id = ev.get("id").and_then(|v| v.as_str());
            let ev_kind = ev.get("kind").and_then(|v| v.as_str());
            let ev_provider = ev.get("provider").and_then(|v| v.as_str());
            let ev_model_id = ev.get("modelId").and_then(|v| v.as_str());
            let ev_qid = ev.get("qualifiedId").and_then(|v| v.as_str());
            let ev_summary = ev.get("summary").and_then(|v| v.as_str());
            if ev_id.is_none()
                || !ev_kind
                    .map(|k| VALID_EVENT_KINDS.contains(&k))
                    .unwrap_or(false)
                || ev_provider.is_none()
                || ev_model_id.is_none()
                || ev_qid.is_none()
                || !is_iso_string(ev.get("detectedAt"))
                || ev_summary.is_none()
            {
                bail!("Invalid state.json: providers.{name}.events[{i}] is malformed.");
            }
            if ev_provider != Some(name.as_str()) {
                bail!("Invalid state.json: providers.{name}.events[{i}].provider is invalid.");
            }
            let expected_q = format!("{name}/{}", ev_model_id.unwrap());
            if ev_qid != Some(expected_q.as_str()) {
                bail!("Invalid state.json: providers.{name}.events[{i}].qualifiedId is invalid.");
            }
        }
    }

    let parsed: RadarState = serde_json::from_value(raw.clone())?;
    Ok(parsed)
}

pub fn validate_state_struct(state: &RadarState, data_dir: &Path) -> Result<()> {
    let val = serde_json::to_value(state)?;
    let _ = validate_state_value(&val, data_dir)?;
    Ok(())
}

pub fn validate_overrides_value(raw: &Value, data_dir: &Path) -> Result<OverridesFile> {
    let Some(root) = raw.as_object() else {
        bail!(
            "Unsupported overrides.json format in {} (expected schemaVersion: 1).",
            data_dir.display()
        );
    };
    if root.get("schemaVersion").and_then(|v| v.as_u64()) != Some(1) {
        bail!(
            "Unsupported overrides.json format in {} (expected schemaVersion: 1).",
            data_dir.display()
        );
    }

    if let Some(models_val) = root.get("models") {
        let Some(models_map) = models_val.as_object() else {
            bail!(r#"Invalid overrides.json: "models" must be an object."#);
        };
        for (id, ov_val) in models_map {
            let Some(ov) = ov_val.as_object() else {
                bail!(r#"Invalid overrides.json: models["{id}"] must be an object."#);
            };
            if is_reserved_id(id) || id.trim().is_empty() {
                bail!(r#"Invalid overrides.json: models["{id}"] must be an object."#);
            }
            if let Some(k) = ov.get("kind") {
                if !k
                    .as_str()
                    .map(|s| VALID_KINDS.contains(&s))
                    .unwrap_or(false)
                {
                    bail!(r#"Invalid overrides.json: models["{id}"].kind is invalid."#);
                }
            }
            if let Some(p) = ov.get("privacyTier") {
                if !p
                    .as_str()
                    .map(|s| VALID_PRIVACY.contains(&s))
                    .unwrap_or(false)
                {
                    bail!(r#"Invalid overrides.json: models["{id}"].privacyTier is invalid."#);
                }
            }
            if let Some(t) = ov.get("toolOnly") {
                if !t.is_boolean() {
                    bail!(r#"Invalid overrides.json: models["{id}"].toolOnly must be boolean."#);
                }
            }
            if let Some(n) = ov.get("notes") {
                if !n.is_string() {
                    bail!(r#"Invalid overrides.json: models["{id}"].notes must be string."#);
                }
            }
            if let Some(tags) = ov.get("tags") {
                if !is_string_array(Some(tags)) {
                    bail!(r#"Invalid overrides.json: models["{id}"].tags must be string[]."#);
                }
            }
        }
    }

    if let Some(seed_val) = root.get("seedRevoked") {
        let Some(seed_arr) = seed_val.as_array() else {
            bail!(r#"Invalid overrides.json: "seedRevoked" must be an array."#);
        };
        for (i, entry_val) in seed_arr.iter().enumerate() {
            let Some(entry) = entry_val.as_object() else {
                bail!("Invalid overrides.json: seedRevoked[{i}].id is invalid.");
            };
            let id_ok = entry
                .get("id")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty() && !is_reserved_id(s))
                .unwrap_or(false);
            if !id_ok {
                bail!("Invalid overrides.json: seedRevoked[{i}].id is invalid.");
            }
            if !entry
                .get("reason")
                .and_then(|v| v.as_str())
                .map(|r| VALID_REVOKED_REASONS.contains(&r))
                .unwrap_or(false)
            {
                bail!("Invalid overrides.json: seedRevoked[{i}].reason is invalid.");
            }
            if !is_iso_string(entry.get("detectedAt")) {
                bail!("Invalid overrides.json: seedRevoked[{i}].detectedAt must be an ISO date.");
            }
            if let Some(q) = entry.get("qualifiedId") {
                if !q.is_string() {
                    bail!("Invalid overrides.json: seedRevoked[{i}].qualifiedId must be a string.");
                }
            }
            if let Some(l) = entry.get("looksFreeBySuffix") {
                if !l.is_boolean() {
                    bail!(
                        "Invalid overrides.json: seedRevoked[{i}].looksFreeBySuffix must be boolean."
                    );
                }
            }
            if let Some(n) = entry.get("note") {
                if !n.is_string() {
                    bail!("Invalid overrides.json: seedRevoked[{i}].note must be string.");
                }
            }
        }
    }

    let parsed: OverridesFile = serde_json::from_value(raw.clone())?;
    Ok(parsed)
}

pub fn validate_tracked_consumers_value(
    raw: &Value,
    data_dir: &Path,
) -> Result<TrackedConsumersFile> {
    let Some(root) = raw.as_object() else {
        bail!(
            "Unsupported tracked-consumers.json format in {} (expected schemaVersion: 1 and consumers array).",
            data_dir.display()
        );
    };
    let ver_ok = root.get("schemaVersion").and_then(|v| v.as_u64()) == Some(1);
    let Some(arr) = root.get("consumers").and_then(|v| v.as_array()) else {
        bail!(
            "Unsupported tracked-consumers.json format in {} (expected schemaVersion: 1 and consumers array).",
            data_dir.display()
        );
    };
    if !ver_ok {
        bail!(
            "Unsupported tracked-consumers.json format in {} (expected schemaVersion: 1 and consumers array).",
            data_dir.display()
        );
    }

    let mut consumers = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let label = format!("Invalid tracked-consumers.json: consumers[{i}]");
        let Some(c) = item.as_object() else {
            bail!("{label} must be an object.");
        };
        let Some(name) = c
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            bail!("{label}.name must be a non-empty string.");
        };
        let Some(provider) = c.get("provider").and_then(|v| v.as_str()) else {
            bail!("{label}.provider must be a string.");
        };
        if let Err(err) = assert_safe_provider_name(provider) {
            bail!("{label}.provider: {err}");
        }
        if !is_iso_string(c.get("verifiedAt")) {
            bail!("{label}.verifiedAt must be an ISO date.");
        }
        let verified_at = c.get("verifiedAt").and_then(|v| v.as_str()).unwrap();
        let Some(source) = c
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| is_safe_source_string(s))
        else {
            bail!("{label}.source must be a safe non-empty string.");
        };
        let Some(default_model) = c
            .get("defaultModel")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        else {
            bail!("{label}.defaultModel must be a non-empty string.");
        };
        let Some(require_standard_privacy) =
            c.get("requireStandardPrivacy").and_then(|v| v.as_bool())
        else {
            bail!("{label}.requireStandardPrivacy must be boolean.");
        };
        if !is_string_array(c.get("models")) {
            bail!("{label}.models must be string[].");
        }
        let models: Vec<String> = c
            .get("models")
            .and_then(|v| v.as_array())
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();

        consumers.push(TrackedConsumer {
            name: name.to_string(),
            provider: provider.to_string(),
            verified_at: verified_at.to_string(),
            source: source.to_string(),
            default_model: default_model.to_string(),
            require_standard_privacy,
            models,
        });
    }

    Ok(TrackedConsumersFile {
        schema_version: 1,
        consumers,
    })
}

pub fn load_state(data_dir: &Path) -> Result<RadarState> {
    match read_json_value(&data_dir.join("state.json"))? {
        None => Ok(RadarState::default()),
        Some(raw) => validate_state_value(&raw, data_dir),
    }
}

pub fn save_state(data_dir: &Path, state: &RadarState) -> Result<()> {
    validate_state_struct(state, data_dir)?;
    write_json_atomic(&data_dir.join("state.json"), state)
}

pub fn load_overrides(data_dir: &Path) -> Result<OverridesFile> {
    match read_json_value(&data_dir.join("overrides.json"))? {
        None => Ok(OverridesFile::default()),
        Some(raw) => validate_overrides_value(&raw, data_dir),
    }
}

pub fn load_tracked_consumers(data_dir: &Path) -> Result<TrackedConsumersFile> {
    match read_json_value(&data_dir.join("tracked-consumers.json"))? {
        None => Ok(TrackedConsumersFile::default()),
        Some(raw) => validate_tracked_consumers_value(&raw, data_dir),
    }
}

pub fn save_history_snapshot(
    data_dir: &Path,
    provider_state: &ProviderState,
    new_events: &[ChangeEvent],
    retention_days: u64,
) -> Result<PathBuf> {
    assert_safe_provider_name(&provider_state.provider)?;
    let date: String = provider_state.last_run_at.chars().take(10).collect();
    let history_dir = data_dir.join("history");
    let snapshot_path = history_dir.join(format!("{}-{}.json", provider_state.provider, date));

    let existing: Option<HistorySnapshot> = match read_json_value(&snapshot_path)? {
        Some(v) => serde_json::from_value(v).ok(),
        None => None,
    };

    let mut merged_events: IndexMap<String, ChangeEvent> = IndexMap::new();
    for ev in new_events {
        merged_events.insert(ev.id.clone(), ev.clone());
    }
    if let Some(ex) = existing {
        for ev in ex.events {
            merged_events.entry(ev.id.clone()).or_insert(ev);
        }
    }
    let mut events: Vec<ChangeEvent> = merged_events.into_values().collect();
    events.sort_by(|a, b| locale_cmp(&b.detected_at, &a.detected_at));

    let mut free_ids: Vec<String> = provider_state.active_models.keys().cloned().collect();
    free_ids.sort();
    let mut revoked_ids: Vec<String> = provider_state.revoked.keys().cloned().collect();
    revoked_ids.sort();

    let snapshot = HistorySnapshot {
        schema_version: 1,
        date: date.clone(),
        captured_at: provider_state.last_run_at.clone(),
        provider: provider_state.provider.clone(),
        source: provider_state.source.clone(),
        catalog_count: provider_state.last_catalog_count,
        free_ids,
        revoked_ids,
        events,
    };

    write_json_atomic(&snapshot_path, &snapshot)?;
    prune_history(&history_dir, &date, retention_days)?;
    Ok(snapshot_path)
}

fn prune_history(history_dir: &Path, current_date: &str, retention_days: u64) -> Result<()> {
    let entries = match fs::read_dir(history_dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    let Some(curr_ms) = parse_iso_ms(&format!("{current_date}T00:00:00.000Z")) else {
        return Ok(());
    };
    let cutoff_ms = curr_ms - (retention_days as i64) * 86_400_000;
    for entry in entries {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(caps) = HISTORY_FILE_RE.captures(&file) else {
            continue;
        };
        let Some(date_str) = caps.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if let Some(file_ms) = parse_iso_ms(&format!("{date_str}T00:00:00.000Z")) {
            if file_ms < cutoff_ms {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    Ok(())
}
