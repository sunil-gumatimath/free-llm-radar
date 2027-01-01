use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{bail, Result};
use regex::Regex;
use url::Url;

use crate::adapters::ProviderName;
use crate::types::parse_iso_ms;

#[derive(Debug, Clone)]
pub struct RadarConfig {
    pub kilo_base_url: String,
    pub kilo_api_key: String,
    pub openrouter_base_url: String,
    pub openrouter_api_key: String,
    pub providers: Vec<ProviderName>,
    pub min_catalog_ratio: f64,
    pub min_free_ratio: f64,
    pub min_free_count: usize,
    pub min_cumulative_free_ratio: f64,
    pub allow_free_collapse: bool,
    pub unsafe_disable_catalog_guard: bool,
    pub max_provider_age_hours: f64,
    pub as_of_iso: Option<String>,
    pub fetch_timeout_ms: u64,
    pub probe_timeout_ms: u64,
    pub probe_concurrency: usize,
    pub probe_fresh_hours: f64,
    pub probe_max_requests: usize,
    pub probe_max_duration_ms: u64,
    pub allow_stealth_in_coding: bool,
    pub allow_train_on_prompts_in_coding: bool,
    pub probe_models: Vec<String>,
    pub data_dir: PathBuf,
    pub public_dir: PathBuf,
    pub readme_path: PathBuf,
    pub feed_site_url: String,
    pub history_retention_days: u64,
    pub tombstone_retention_days: u64,
    pub max_events: usize,
    pub dry_run: bool,
    pub serve_host: String,
    pub serve_port: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadarCommand {
    Discover,
    Probe,
    Diff,
    Build,
    Validate,
    Run,
    Serve,
}

#[derive(Debug, Clone)]
pub struct ParsedCli {
    pub command: RadarCommand,
    pub config: RadarConfig,
}

struct FlagSpec {
    name: &'static str,
    value_name: Option<&'static str>,
    help: &'static str,
}

const COMMAND_SPECS: &[(&str, &str)] = &[
    (
        "discover",
        "Fetch provider catalogs, update state, public/ artifacts, and README",
    ),
    (
        "probe",
        "Re-check live catalogs and run double-gated capability probes",
    ),
    (
        "diff",
        "Print latest changelog, profiles, and consumer drift (offline)",
    ),
    (
        "build",
        "Re-render public/ artifacts and README table from persisted state (offline)",
    ),
    (
        "validate",
        "Validate published JSON schemas under public/v1/",
    ),
    (
        "run",
        "Discovery + bounded live probes (default skip-fresh-hours=20)",
    ),
    (
        "serve",
        "Serve the generated static dashboard from public/ over HTTP (default port 8080)",
    ),
];

const FLAG_SPECS: &[FlagSpec] = &[
    FlagSpec {
        name: "providers",
        value_name: Some("LIST"),
        help: "Comma-separated providers (default: kilo,openrouter; env: RADAR_PROVIDERS)",
    },
    FlagSpec {
        name: "base-url",
        value_name: Some("URL"),
        help: "Override Kilo Gateway base URL (env: KILO_BASE_URL)",
    },
    FlagSpec {
        name: "dry-run",
        value_name: None,
        help: "Run without executing probes or writing files (env: RADAR_DRY_RUN)",
    },
    FlagSpec {
        name: "models",
        value_name: Some("IDS"),
        help: "Limit probing to specific free model IDs (env: RADAR_PROBE_MODELS)",
    },
    FlagSpec {
        name: "concurrency",
        value_name: Some("N"),
        help: "Concurrent models probed (1-4, default 2; env: RADAR_PROBE_CONCURRENCY)",
    },
    FlagSpec {
        name: "skip-fresh-hours",
        value_name: Some("HOURS"),
        help: "Skip healthy models probed within N hours (env: RADAR_PROBE_FRESH_HOURS)",
    },
    FlagSpec {
        name: "max-requests",
        value_name: Some("N"),
        help: "Max live HTTP inference requests per provider sweep (default 150; env: RADAR_PROBE_MAX_REQUESTS)",
    },
    FlagSpec {
        name: "allow-stealth",
        value_name: None,
        help: "Opt stealth/* models into coding-agent profile (env: RADAR_ALLOW_STEALTH_CODING)",
    },
    FlagSpec {
        name: "allow-train-on-prompts",
        value_name: None,
        help: "Opt mayTrainOnYourPrompts models into coding-agent profile (env: RADAR_ALLOW_TRAIN_CODING)",
    },
    FlagSpec {
        name: "min-catalog-ratio",
        value_name: Some("RATIO"),
        help: "Fail-loud guard against truncated catalogs (default 0.5; env: RADAR_MIN_CATALOG_RATIO)",
    },
    FlagSpec {
        name: "min-free-ratio",
        value_name: Some("RATIO"),
        help: "Fail-loud guard against sudden free-tier drop (default 0.5; env: RADAR_MIN_FREE_RATIO)",
    },
    FlagSpec {
        name: "min-free-count",
        value_name: Some("N"),
        help: "Minimum absolute free model count (default 1; env: RADAR_MIN_FREE_COUNT)",
    },
    FlagSpec {
        name: "min-cumulative-free-ratio",
        value_name: Some("RATIO"),
        help: "Cumulative floor vs peak free count (default 0.25; env: RADAR_MIN_CUMULATIVE_FREE_RATIO)",
    },
    FlagSpec {
        name: "allow-free-collapse",
        value_name: None,
        help: "Intentionally override free-count collapse guards (env: RADAR_ALLOW_FREE_COLLAPSE)",
    },
    FlagSpec {
        name: "unsafe-disable-catalog-guard",
        value_name: None,
        help: "Disable all catalog safety guards (env: RADAR_UNSAFE_DISABLE_GUARD)",
    },
    FlagSpec {
        name: "max-provider-age-hours",
        value_name: Some("HOURS"),
        help: "Max provider snapshot age before marking stale (default 48; env: RADAR_MAX_PROVIDER_AGE_HOURS)",
    },
    FlagSpec {
        name: "as-of",
        value_name: Some("ISO"),
        help: "Deterministic reference ISO-8601 timestamp",
    },
    FlagSpec {
        name: "data-dir",
        value_name: Some("DIR"),
        help: "State/data directory override (default: data; env: RADAR_DATA_DIR)",
    },
    FlagSpec {
        name: "public-dir",
        value_name: Some("DIR"),
        help: "Published output directory override (default: public; env: RADAR_PUBLIC_DIR)",
    },
    FlagSpec {
        name: "readme-path",
        value_name: Some("PATH"),
        help: "README.md path override (default: README.md; env: RADAR_README_PATH)",
    },
    FlagSpec {
        name: "feed-url",
        value_name: Some("URL"),
        help: "Public site URL for RSS feed links (env: RADAR_FEED_SITE_URL)",
    },
    FlagSpec {
        name: "tombstone-retention-days",
        value_name: Some("DAYS"),
        help: "Days before removed_from_catalog tombstones expire (default 180; env: RADAR_TOMBSTONE_RETENTION_DAYS)",
    },
    FlagSpec {
        name: "host",
        value_name: Some("ADDR"),
        help: "Bind host for `serve` command (default: 0.0.0.0; env: RADAR_SERVE_HOST)",
    },
    FlagSpec {
        name: "port",
        value_name: Some("PORT"),
        help: "Bind port for `serve` command (default: 8080; env: RADAR_SERVE_PORT)",
    },
];

fn find_flag_spec(name: &str) -> Option<&'static FlagSpec> {
    FLAG_SPECS.iter().find(|spec| spec.name == name)
}

static LOOPBACK_IPV4_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^127\.\d{1,3}\.\d{1,3}\.\d{1,3}$").expect("valid regex"));
static BEARER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)Bearer\s+[A-Za-z0-9._~+/=-]+").expect("valid regex"));
static X_API_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(x-api-key\s*[:=]\s*)[^\s,;}"']+"#).expect("valid regex"));
static SK_KEY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bsk-[A-Za-z0-9_-]{8,}\b").expect("valid regex"));
static WS_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid regex"));

fn is_truthy(s: &str) -> bool {
    matches!(s, "1" | "true" | "yes" | "y" | "on")
}

fn is_falsy(s: &str) -> bool {
    matches!(s, "0" | "false" | "no" | "n" | "off")
}

pub fn render_help() -> String {
    let mut out = String::new();
    out.push_str("Tracker, live probe runner, and catalog drift monitor for free LLM endpoints across Kilo Gateway and OpenRouter.\n\n");
    out.push_str("Usage: free-llm-radar [OPTIONS] [COMMAND]\n\nCommands:\n");
    for (name, desc) in COMMAND_SPECS {
        out.push_str(&format!("  {name:<10} {desc}\n"));
    }
    out.push_str("\nOptions:\n");
    for spec in FLAG_SPECS {
        let label = match spec.value_name {
            Some(v) => format!("--{} <{v}>", spec.name),
            None => format!("--{} [BOOL]", spec.name),
        };
        out.push_str(&format!("  {label:<38} {}\n", spec.help));
    }
    out.push_str("  -h, --help                             Print help\n");
    out.push_str("  -V, --version                          Print version\n");
    out
}

/// Returns `Some(exit_code)` if `--help`/`-h`/`--version`/`-V`/`help` was handled.
pub fn maybe_handle_help_or_version(argv: &[String]) -> Option<i32> {
    let wants_help = argv.iter().any(|a| a == "--help" || a == "-h")
        || argv.first().map(|s| s.as_str()) == Some("help");
    let wants_version = argv.iter().any(|a| a == "--version" || a == "-V");
    if !wants_help && !wants_version {
        return None;
    }
    if wants_version && !wants_help {
        println!("free-llm-radar {}", env!("CARGO_PKG_VERSION"));
        return Some(0);
    }
    let sub_name = if argv.first().map(|s| s.as_str()) == Some("help") {
        argv.get(1).map(|s| s.as_str())
    } else {
        argv.iter()
            .find(|a| !a.starts_with('-'))
            .map(|s| s.as_str())
    };
    if let Some(sub) = sub_name {
        if let Some((name, desc)) = COMMAND_SPECS.iter().find(|(n, _)| *n == sub) {
            println!("{desc}\n\nUsage: free-llm-radar {name} [OPTIONS]\n");
            println!("{}", render_help());
            return Some(0);
        }
    }
    print!("{}", render_help());
    Some(0)
}

fn env_str(env: &HashMap<String, String>, key: &str, fallback: &str) -> String {
    match env.get(key).map(|v| v.trim()) {
        Some(v) if !v.is_empty() => v.to_string(),
        _ => fallback.to_string(),
    }
}

fn env_bool_strict(env: &HashMap<String, String>, key: &str, fallback: bool) -> Result<bool> {
    let Some(raw) = env.get(key) else {
        return Ok(fallback);
    };
    let norm = raw.trim().to_lowercase();
    if norm.is_empty() {
        return Ok(fallback);
    }
    if is_truthy(&norm) {
        return Ok(true);
    }
    if is_falsy(&norm) {
        return Ok(false);
    }
    bail!(r#"Invalid boolean env {key}="{raw}". Expected true/false/1/0/yes/no/on/off."#);
}

fn env_number_strict(
    env: &HashMap<String, String>,
    key: &str,
    fallback: f64,
    min: f64,
    max: f64,
) -> Result<f64> {
    let Some(raw) = env.get(key) else {
        return Ok(fallback);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(fallback);
    }
    let n: f64 = trimmed.parse().unwrap_or(f64::NAN);
    if !n.is_finite() || n < min || n > max {
        bail!(r#"Invalid env {key}="{raw}": expected number in [{min}, {max}]."#);
    }
    Ok(n)
}

fn env_int_strict(
    env: &HashMap<String, String>,
    key: &str,
    fallback: u64,
    min: u64,
    max: u64,
) -> Result<u64> {
    let Some(raw) = env.get(key) else {
        return Ok(fallback);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(fallback);
    }
    let Ok(n) = trimmed.parse::<u64>() else {
        bail!(r#"Invalid env {key}="{raw}": expected integer in [{min}, {max}]."#);
    };
    if !(min..=max).contains(&n) {
        bail!(r#"Invalid env {key}="{raw}": expected integer in [{min}, {max}]."#);
    }
    Ok(n)
}

fn parse_strict_number(raw: &str, label: &str, min: f64, max: f64) -> Result<f64> {
    let n: f64 = raw.parse().unwrap_or(f64::NAN);
    if !n.is_finite() || n < min || n > max {
        bail!(r#"Invalid {label} "{raw}": expected number in [{min}, {max}]."#);
    }
    Ok(n)
}

fn parse_strict_int(raw: &str, label: &str, min: u64, max: u64) -> Result<u64> {
    let Ok(n) = raw.parse::<u64>() else {
        bail!(r#"Invalid {label} "{raw}": expected integer in [{min}, {max}]."#);
    };
    if !(min..=max).contains(&n) {
        bail!(r#"Invalid {label} "{raw}": expected integer in [{min}, {max}]."#);
    }
    Ok(n)
}

fn is_loopback_hostname(hostname: &str) -> bool {
    let bare = hostname
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim()
        .to_lowercase();
    bare == "localhost"
        || bare == "::1"
        || bare == "0:0:0:0:0:0:0:1"
        || LOOPBACK_IPV4_RE.is_match(&bare)
        || bare == "::ffff:127.0.0.1"
        || bare == "::ffff:7f00:1"
}

/// Remove userinfo, query string, and fragment before logging or publishing URLs.
pub fn strip_url_sensitive_parts(value: &str) -> String {
    match Url::parse(value) {
        Ok(mut parsed) => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string().trim_end_matches('/').to_string()
        }
        Err(_) => "[invalid-url]".to_string(),
    }
}

pub fn validate_service_url(value: &str, label: &str) -> Result<String> {
    let parsed = match Url::parse(value) {
        Ok(u) => u,
        Err(_) => bail!(r#"Invalid {label}: "{}""#, strip_url_sensitive_parts(value)),
    };
    let scheme = parsed.scheme();
    if scheme != "https" && scheme != "http" {
        bail!(
            r#"Invalid {label} protocol "{scheme}:" (expected https; http allowed on localhost only)"#
        );
    }
    let host = parsed.host_str().unwrap_or("");
    if scheme == "http" && !is_loopback_hostname(host) {
        bail!(
            r#"Insecure http: URL rejected for {label} ("{host}"). Use https:// (http:// is allowed for loopback only)."#
        );
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("Credentials in URL are not allowed for {label}.");
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        bail!("Query strings and fragments are not allowed in {label}.");
    }
    Ok(parsed.to_string().trim_end_matches('/').to_string())
}

/// Lexically normalize a path (resolving `.` and `..` without requiring it to exist on disk).
pub fn normalize_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    Some(Component::RootDir) | Some(Component::Prefix(_)) | None
                ) {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// Normalize a path while resolving symlinks on its longest existing prefix.
fn resolve_path_for_safety(path: &Path) -> PathBuf {
    let norm = normalize_path(path);
    let mut probe = norm.as_path();
    let mut tail = Vec::new();
    while !probe.exists() {
        let Some(name) = probe.file_name() else {
            return norm;
        };
        let Some(parent) = probe.parent() else {
            return norm;
        };
        tail.push(name.to_os_string());
        probe = parent;
    }
    let mut resolved = std::fs::canonicalize(probe).unwrap_or_else(|_| probe.to_path_buf());
    for part in tail.into_iter().rev() {
        resolved.push(part);
    }
    resolved
}

fn is_same_or_inside(child: &Path, parent: &Path) -> bool {
    child == parent || child.starts_with(parent)
}

fn assert_safe_public_dir(
    public_dir_raw: &str,
    public_dir: &Path,
    data_dir: &Path,
    readme_path: &Path,
) -> Result<()> {
    let norm = resolve_path_for_safety(public_dir);
    if norm.parent().is_none() {
        bail!(r#"Unsafe --public-dir "{public_dir_raw}": cannot be filesystem root."#);
    }
    if norm
        .components()
        .any(|c| matches!(c, Component::Normal(s) if s == ".git"))
    {
        bail!(r#"Unsafe --public-dir "{public_dir_raw}": cannot point inside .git."#);
    }
    let cwd =
        resolve_path_for_safety(&std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if is_same_or_inside(&cwd, &norm) {
        bail!(
            r#"Unsafe --public-dir "{public_dir_raw}": cannot be repo root or an ancestor of working directory."#
        );
    }
    let norm_data = resolve_path_for_safety(data_dir);
    if is_same_or_inside(&norm_data, &norm) || is_same_or_inside(&norm, &norm_data) {
        bail!(
            r#"Unsafe --public-dir "{public_dir_raw}": must not overlap dataDir ("{}")."#,
            norm_data.display()
        );
    }
    let norm_readme = resolve_path_for_safety(readme_path);
    if is_same_or_inside(&norm_readme, &norm) {
        bail!(
            r#"Unsafe --public-dir "{public_dir_raw}": must not contain readmePath ("{}")."#,
            norm_readme.display()
        );
    }
    Ok(())
}

struct StrictFlags {
    positionals: Vec<String>,
    bools: HashMap<String, bool>,
    values: HashMap<String, String>,
}

fn parse_strict_flags(argv: &[String]) -> Result<StrictFlags> {
    let mut positionals = Vec::new();
    let mut bools: HashMap<String, bool> = HashMap::new();
    let mut values: HashMap<String, String> = HashMap::new();

    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if !arg.starts_with('-') {
            positionals.push(arg.clone());
            i += 1;
            continue;
        }
        if !arg.starts_with("--") || arg == "--" {
            bail!(r#"Unknown CLI flag "{arg}"."#);
        }
        let rest = &arg[2..];
        let (name, raw_val) = match rest.find('=') {
            Some(eq) => (&rest[..eq], Some(&rest[eq + 1..])),
            None => (rest, None),
        };

        let Some(spec) = find_flag_spec(name) else {
            bail!(r#"Unknown CLI flag "--{name}"."#);
        };

        if spec.value_name.is_none() {
            let parsed_val = match raw_val {
                None => true,
                Some(v) => {
                    let norm = v.trim().to_lowercase();
                    if is_truthy(&norm) {
                        true
                    } else if is_falsy(&norm) {
                        false
                    } else {
                        bail!(
                            r#"Invalid boolean value "{v}" for flag "--{name}". Expected true/false."#
                        );
                    }
                }
            };
            if let Some(&prev) = bools.get(name) {
                if prev != parsed_val {
                    bail!(r#"Conflicting duplicate CLI flag "--{name}"."#);
                }
            }
            bools.insert(name.to_string(), parsed_val);
            i += 1;
            continue;
        }

        let owned_val = match raw_val {
            Some(v) => v.to_string(),
            None => {
                if let Some(next) = argv.get(i + 1) {
                    if !next.starts_with('-') {
                        i += 1;
                        next.clone()
                    } else {
                        bail!(r#"Flag "--{name}" requires a non-empty value (--{name}=...)."#);
                    }
                } else {
                    bail!(r#"Flag "--{name}" requires a non-empty value (--{name}=...)."#);
                }
            }
        };
        let trimmed = owned_val.trim().to_string();
        if trimmed.is_empty() {
            bail!(r#"Flag "--{name}" requires a non-empty value (--{name}=...)."#);
        }
        if let Some(prev) = values.get(name) {
            if prev != &trimmed {
                bail!(r#"Conflicting duplicate CLI flag "--{name}"."#);
            }
        }
        values.insert(name.to_string(), trimmed);
        i += 1;
    }

    Ok(StrictFlags {
        positionals,
        bools,
        values,
    })
}

fn load_config_from_flags(
    env: &HashMap<String, String>,
    flags: &StrictFlags,
    default_probe_fresh_hours: f64,
) -> Result<RadarConfig> {
    let base_url_raw = flags
        .values
        .get("base-url")
        .cloned()
        .unwrap_or_else(|| env_str(env, "KILO_BASE_URL", "https://api.kilo.ai/api/gateway"));
    let openrouter_base_url_raw =
        env_str(env, "OPENROUTER_BASE_URL", "https://openrouter.ai/api/v1");

    let providers_raw = flags
        .values
        .get("providers")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_PROVIDERS", "kilo,openrouter"));

    let mut providers = Vec::new();
    for part in providers_raw.split(',') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = trimmed.to_lowercase();
        let Some(name) = ProviderName::parse(&normalized) else {
            bail!(r#"Unknown provider "{trimmed}". Expected one of: kilo, openrouter."#);
        };
        if !providers.contains(&name) {
            providers.push(name);
        }
    }
    if providers.is_empty() {
        bail!("At least one provider must be configured (kilo, openrouter).");
    }

    let unsafe_disable_catalog_guard = match flags.bools.get("unsafe-disable-catalog-guard") {
        Some(&v) => v,
        None => env_bool_strict(env, "RADAR_UNSAFE_DISABLE_GUARD", false)?,
    };

    let min_catalog_ratio = match flags.values.get("min-catalog-ratio") {
        Some(raw) => parse_strict_number(raw, "--min-catalog-ratio", 0.0, 1.0)?,
        None => env_number_strict(env, "RADAR_MIN_CATALOG_RATIO", 0.5, 0.0, 1.0)?,
    };

    let min_free_ratio = match flags.values.get("min-free-ratio") {
        Some(raw) => parse_strict_number(raw, "--min-free-ratio", 0.0, 1.0)?,
        None => env_number_strict(env, "RADAR_MIN_FREE_RATIO", 0.5, 0.0, 1.0)?,
    };

    let min_free_count = match flags.values.get("min-free-count") {
        Some(raw) => parse_strict_int(raw, "--min-free-count", 0, 10_000)? as usize,
        None => env_int_strict(env, "RADAR_MIN_FREE_COUNT", 1, 0, 10_000)? as usize,
    };

    let min_cumulative_free_ratio = match flags.values.get("min-cumulative-free-ratio") {
        Some(raw) => parse_strict_number(raw, "--min-cumulative-free-ratio", 0.0, 1.0)?,
        None => env_number_strict(env, "RADAR_MIN_CUMULATIVE_FREE_RATIO", 0.25, 0.0, 1.0)?,
    };

    if !unsafe_disable_catalog_guard {
        if min_catalog_ratio == 0.0 {
            bail!("Disabling minCatalogRatio (0) requires --unsafe-disable-catalog-guard.");
        }
        if min_free_ratio == 0.0 && min_free_count == 0 {
            bail!("Disabling both minFreeRatio and minFreeCount (0) requires --unsafe-disable-catalog-guard.");
        }
        if min_cumulative_free_ratio == 0.0 {
            bail!("Disabling minCumulativeFreeRatio (0) requires --unsafe-disable-catalog-guard.");
        }
    }

    let as_of_iso = flags.values.get("as-of").cloned();
    if let Some(ref ts) = as_of_iso {
        if parse_iso_ms(ts).is_none() {
            bail!(r#"Invalid --as-of timestamp "{ts}". Expected ISO date string."#);
        }
    }

    let max_provider_age_hours = match flags.values.get("max-provider-age-hours") {
        Some(raw) => parse_strict_number(raw, "--max-provider-age-hours", 1.0, 720.0)?,
        None => env_number_strict(env, "RADAR_MAX_PROVIDER_AGE_HOURS", 48.0, 1.0, 720.0)?,
    };

    let probe_concurrency = match flags.values.get("concurrency") {
        Some(raw) => parse_strict_int(raw, "--concurrency", 1, 4)? as usize,
        None => env_int_strict(env, "RADAR_PROBE_CONCURRENCY", 2, 1, 4)? as usize,
    };

    let probe_fresh_hours = match flags.values.get("skip-fresh-hours") {
        Some(raw) => parse_strict_number(raw, "--skip-fresh-hours", 0.0, 168.0)?,
        None => env_number_strict(
            env,
            "RADAR_PROBE_FRESH_HOURS",
            default_probe_fresh_hours,
            0.0,
            168.0,
        )?,
    };

    let probe_max_requests = match flags.values.get("max-requests") {
        Some(raw) => parse_strict_int(raw, "--max-requests", 0, 1000)? as usize,
        None => env_int_strict(env, "RADAR_PROBE_MAX_REQUESTS", 150, 0, 1000)? as usize,
    };

    let probe_models_raw = flags
        .values
        .get("models")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_PROBE_MODELS", ""));
    let probe_models: Vec<String> = probe_models_raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let data_dir_raw = flags
        .values
        .get("data-dir")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_DATA_DIR", "data"));
    let public_dir_raw = flags
        .values
        .get("public-dir")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_PUBLIC_DIR", "public"));
    let readme_path_raw = flags
        .values
        .get("readme-path")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_README_PATH", "README.md"));

    let data_dir = normalize_path(Path::new(&data_dir_raw));
    let public_dir = normalize_path(Path::new(&public_dir_raw));
    let readme_path = normalize_path(Path::new(&readme_path_raw));
    assert_safe_public_dir(&public_dir_raw, &public_dir, &data_dir, &readme_path)?;

    let feed_url_raw = flags.values.get("feed-url").cloned().unwrap_or_else(|| {
        env_str(
            env,
            "RADAR_FEED_SITE_URL",
            "https://sunil-gumatimath.github.io/free-llm-radar",
        )
    });
    let feed_site_url = validate_service_url(&feed_url_raw, "feed site URL")?;

    let tombstone_retention_days = match flags.values.get("tombstone-retention-days") {
        Some(raw) => parse_strict_int(raw, "--tombstone-retention-days", 0, 3650)?,
        None => env_int_strict(env, "RADAR_TOMBSTONE_RETENTION_DAYS", 180, 0, 3650)?,
    };

    let serve_host = flags
        .values
        .get("host")
        .cloned()
        .unwrap_or_else(|| env_str(env, "RADAR_SERVE_HOST", "0.0.0.0"));
    let serve_port = match flags.values.get("port") {
        Some(raw) => parse_strict_int(raw, "--port", 1, 65535)? as u16,
        None => env_int_strict(env, "RADAR_SERVE_PORT", 8080, 1, 65535)? as u16,
    };

    Ok(RadarConfig {
        kilo_base_url: validate_service_url(&base_url_raw, "KILO_BASE_URL")?,
        kilo_api_key: env_str(env, "KILO_API_KEY", ""),
        openrouter_base_url: validate_service_url(&openrouter_base_url_raw, "OPENROUTER_BASE_URL")?,
        openrouter_api_key: env_str(env, "OPENROUTER_API_KEY", ""),
        providers,
        min_catalog_ratio,
        min_free_ratio,
        min_free_count,
        min_cumulative_free_ratio,
        allow_free_collapse: match flags.bools.get("allow-free-collapse") {
            Some(&v) => v,
            None => env_bool_strict(env, "RADAR_ALLOW_FREE_COLLAPSE", false)?,
        },
        unsafe_disable_catalog_guard,
        max_provider_age_hours,
        as_of_iso,
        fetch_timeout_ms: env_int_strict(env, "RADAR_FETCH_TIMEOUT_MS", 20_000, 1_000, u64::MAX)?,
        probe_timeout_ms: env_int_strict(env, "RADAR_PROBE_TIMEOUT_MS", 20_000, 1_000, 60_000)?,
        probe_concurrency,
        probe_fresh_hours,
        probe_max_requests,
        probe_max_duration_ms: env_int_strict(
            env,
            "RADAR_PROBE_MAX_DURATION_MS",
            300_000,
            5_000,
            1_800_000,
        )?,
        allow_stealth_in_coding: match flags.bools.get("allow-stealth") {
            Some(&v) => v,
            None => env_bool_strict(env, "RADAR_ALLOW_STEALTH_CODING", false)?,
        },
        allow_train_on_prompts_in_coding: match flags.bools.get("allow-train-on-prompts") {
            Some(&v) => v,
            None => env_bool_strict(env, "RADAR_ALLOW_TRAIN_CODING", false)?,
        },
        probe_models,
        data_dir,
        public_dir,
        readme_path,
        feed_site_url,
        history_retention_days: env_int_strict(env, "RADAR_HISTORY_RETENTION_DAYS", 30, 1, 3650)?,
        tombstone_retention_days,
        max_events: env_int_strict(env, "RADAR_MAX_EVENTS", 200, 10, u64::MAX)? as usize,
        dry_run: match flags.bools.get("dry-run") {
            Some(&v) => v,
            None => env_bool_strict(env, "RADAR_DRY_RUN", false)?,
        },
        serve_host,
        serve_port,
    })
}

pub fn load_config(
    env: &HashMap<String, String>,
    argv: &[String],
    default_probe_fresh_hours: f64,
) -> Result<RadarConfig> {
    let flags = parse_strict_flags(argv)?;
    load_config_from_flags(env, &flags, default_probe_fresh_hours)
}

pub fn parse_cli(argv: &[String], env: &HashMap<String, String>) -> Result<ParsedCli> {
    let flags = parse_strict_flags(argv)?;
    if flags.positionals.len() > 1 {
        bail!(
            r#"Unexpected extra argument "{}". Expected at most one command."#,
            flags.positionals[1]
        );
    }
    let first_positional = flags.positionals.first().map(|s| s.as_str());
    let candidate = first_positional.unwrap_or("discover").to_lowercase();
    let command = match candidate.as_str() {
        "discover" => RadarCommand::Discover,
        "probe" => RadarCommand::Probe,
        "diff" => RadarCommand::Diff,
        "build" => RadarCommand::Build,
        "validate" => RadarCommand::Validate,
        "run" => RadarCommand::Run,
        "serve" => RadarCommand::Serve,
        _ => bail!(
            r#"Unknown command "{}". Expected one of: discover, probe, diff, build, validate, run, serve."#,
            first_positional.unwrap_or("")
        ),
    };
    let default_fresh = if command == RadarCommand::Run {
        20.0
    } else {
        0.0
    };
    Ok(ParsedCli {
        command,
        config: load_config_from_flags(env, &flags, default_fresh)?,
    })
}

/// Redact known secrets and bearer/API-key patterns before writing errors to
/// logs, state, or published output.
pub fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for &secret in secrets {
        if secret.len() >= 4 {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out = BEARER_RE
        .replace_all(&out, "Bearer [REDACTED]")
        .into_owned();
    out = X_API_KEY_RE
        .replace_all(&out, "${1}[REDACTED]")
        .into_owned();
    out = SK_KEY_RE.replace_all(&out, "[REDACTED]").into_owned();
    out
}

pub fn sanitize_error_message(raw: &str, secrets: &[&str], max_len: usize) -> String {
    let redacted = redact_secrets(raw, secrets);
    let single_line = WS_RE.replace_all(&redacted, " ").trim().to_string();
    let char_count = single_line.chars().count();
    if char_count > max_len {
        let prefix: String = single_line.chars().take(max_len).collect();
        format!("{prefix}…")
    } else {
        single_line
    }
}
