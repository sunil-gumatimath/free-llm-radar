use std::collections::HashMap;

use free_llm_radar::config::{
    load_config, parse_cli, redact_secrets, sanitize_error_message, RadarCommand,
};

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn fails_loud_on_invalid_ratio_timeout_bool_env_and_conflicting_duplicate_flags() {
    let err = load_config(
        &env(&[("RADAR_MIN_CATALOG_RATIO", "not-a-number")]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Invalid env RADAR_MIN_CATALOG_RATIO"), "{err}");

    let err = load_config(&env(&[("RADAR_FETCH_TIMEOUT_MS", "-10")]), &[], 0.0)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Invalid env RADAR_FETCH_TIMEOUT_MS"), "{err}");

    let err = load_config(&env(&[("RADAR_DRY_RUN", "maybe")]), &[], 0.0)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Invalid boolean env RADAR_DRY_RUN"), "{err}");

    assert!(
        load_config(&env(&[("RADAR_DRY_RUN", "1")]), &[], 0.0)
            .unwrap()
            .dry_run
    );
    assert_eq!(
        load_config(
            &env(&[("KILO_BASE_URL", "https://api.kilo.ai/api/gateway///")]),
            &[],
            0.0
        )
        .unwrap()
        .kilo_base_url,
        "https://api.kilo.ai/api/gateway"
    );

    let err = parse_cli(
        &args(&["discover", "--dry-run", "--dry-run=false"]),
        &env(&[]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Conflicting duplicate CLI flag"), "{err}");

    let err = parse_cli(
        &args(&["discover", "--min-free-ratio=0.5", "--min-free-ratio=0.3"]),
        &env(&[]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Conflicting duplicate CLI flag"), "{err}");

    let err = parse_cli(&args(&["run", "--concurrency=1.5"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("expected integer"), "{err}");
}

#[test]
fn requires_unsafe_flag_to_disable_catalog_guards_and_rejects_dangerous_public_dir() {
    let err = parse_cli(
        &args(&["discover", "--min-free-ratio=0", "--min-free-count=0"]),
        &env(&[]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("unsafe-disable-catalog-guard"), "{err}");

    let err = parse_cli(
        &args(&["discover", "--min-cumulative-free-ratio=0"]),
        &env(&[]),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("unsafe-disable-catalog-guard"), "{err}");

    let parsed = parse_cli(
        &args(&[
            "discover",
            "--min-free-ratio=0",
            "--min-free-count=0",
            "--min-cumulative-free-ratio=0",
            "--unsafe-disable-catalog-guard",
        ]),
        &env(&[]),
    )
    .unwrap();
    assert!(parsed.config.unsafe_disable_catalog_guard);

    for bad_dir in [".", "..", "data", ".git/out"] {
        let flag = format!("--public-dir={bad_dir}");
        let err = parse_cli(&args(&["build", &flag]), &env(&[]))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Unsafe --public-dir"),
            "dir={bad_dir} err={err}"
        );
    }
}

#[test]
fn rejects_non_http_base_urls() {
    let err = load_config(&env(&[("KILO_BASE_URL", "ftp://example.com")]), &[], 0.0)
        .unwrap_err()
        .to_string();
    assert!(err.to_lowercase().contains("protocol"), "{err}");
}

#[test]
fn rejects_remote_http_credentials_query_and_fragment_allows_loopback() {
    let err = load_config(
        &env(&[("KILO_BASE_URL", "http://api.kilo.ai/api/gateway")]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Insecure http:"), "{err}");

    let err = load_config(
        &env(&[("KILO_BASE_URL", "https://user:pass@api.kilo.ai/api/gateway")]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Credentials"), "{err}");

    let err = load_config(
        &env(&[(
            "KILO_BASE_URL",
            "https://api.kilo.ai/api/gateway?token=secret",
        )]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Query strings"), "{err}");

    let err = load_config(
        &env(&[("KILO_BASE_URL", "https://api.kilo.ai/api/gateway#frag")]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("Query strings"), "{err}");

    assert_eq!(
        load_config(
            &env(&[("KILO_BASE_URL", "http://127.0.0.1:8080/v1")]),
            &[],
            0.0
        )
        .unwrap()
        .kilo_base_url,
        "http://127.0.0.1:8080/v1"
    );
}

#[test]
fn rejects_unknown_cli_flags_bad_booleans_and_extra_positionals() {
    let err = parse_cli(&args(&["discover", "--dryrun"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown CLI flag"), "{err}");

    let err = parse_cli(&args(&["discover", "--dry-run=maybe"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Invalid boolean value"), "{err}");

    assert!(
        parse_cli(&args(&["discover", "--dry-run=true"]), &env(&[]))
            .unwrap()
            .config
            .dry_run
    );
    assert!(
        !parse_cli(&args(&["discover", "--dry-run=false"]), &env(&[]))
            .unwrap()
            .config
            .dry_run
    );

    let err = parse_cli(&args(&["discover", "extra"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.to_lowercase().contains("extra argument"), "{err}");

    let err = parse_cli(&args(&["run", "--max-requests=NaN"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Invalid --max-requests"), "{err}");
}

#[test]
fn parses_cli_command_and_flags() {
    let parsed = parse_cli(
        &args(&[
            "build",
            "--dry-run",
            "--allow-train-on-prompts",
            "--min-catalog-ratio=0.75",
            "--base-url=https://kilo.test/v1/",
        ]),
        &env(&[]),
    )
    .unwrap();
    assert_eq!(parsed.command, RadarCommand::Build);
    assert!(parsed.config.dry_run);
    assert!(parsed.config.allow_train_on_prompts_in_coding);
    assert_eq!(parsed.config.min_catalog_ratio, 0.75);
    assert_eq!(parsed.config.kilo_base_url, "https://kilo.test/v1");
}

#[test]
fn rejects_unknown_cli_command() {
    let err = parse_cli(&args(&["bogus"]), &env(&[]))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Unknown command"), "{err}");
}

#[test]
fn redacts_secrets_bearer_tokens_and_x_api_key_headers() {
    let secret = "super-secret-kilo-token";
    let input = format!(
        "auth failed with {secret}, Authorization: Bearer abc.def_123, x-api-key: xyz987, sk-abcdefgh123456"
    );
    let out = redact_secrets(&input, &[secret]);
    assert!(!out.contains(secret));
    assert!(!out.contains("abc.def_123"));
    assert!(!out.contains("xyz987"));
    assert!(!out.contains("sk-abcdefgh123456"));
    assert!(out.contains("[REDACTED]"));
}

#[test]
fn truncates_sanitized_error_messages() {
    let msg = sanitize_error_message(&"x".repeat(300), &[], 40);
    assert_eq!(msg.chars().count(), 41);
    assert!(msg.ends_with('…'));
}

#[test]
fn bounds_history_retention_days_and_parses_u64_env_strictly() {
    for bad in ["0", "3651", "106751991168", "9999999999999999999.5"] {
        let err = load_config(&env(&[("RADAR_HISTORY_RETENTION_DAYS", bad)]), &[], 0.0)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Invalid env RADAR_HISTORY_RETENTION_DAYS"),
            "bad={bad} err={err}"
        );
    }
    let err = load_config(
        &env(&[("RADAR_FETCH_TIMEOUT_MS", "9999999999999999999.5")]),
        &[],
        0.0,
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("expected integer"), "{err}");
    assert_eq!(
        load_config(&env(&[("RADAR_HISTORY_RETENTION_DAYS", "30")]), &[], 0.0)
            .unwrap()
            .history_retention_days,
        30
    );
}
