use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use free_llm_radar::state::{
    acquire_state_lock, assert_safe_provider_name, commit_public_directory, load_state,
    load_tracked_consumers, replace_directory_atomic, validate_overrides_value,
    validate_state_value, RADAR_MANIFEST_FILE,
};

#[test]
fn rejects_traversal_and_reserved_provider_names() {
    assert!(assert_safe_provider_name("kilo").is_ok());
    assert!(assert_safe_provider_name("openrouter").is_ok());
    assert!(assert_safe_provider_name("../evil").is_err());
    assert!(assert_safe_provider_name("constructor").is_err());
    assert!(assert_safe_provider_name("Kilo!").is_err());
}

#[test]
fn validates_state_and_overrides_shapes_deeply() {
    assert!(validate_state_value(
        &json!({ "schemaVersion": 1, "providers": { "../x": {} } }),
        Path::new("data")
    )
    .is_err());

    let mk_state = |model_patch: Value, provider_patch: Value| {
        let mut model = json!({
            "id": "a/b",
            "qualifiedId": "kilo/a/b",
            "kind": "chat",
            "privacyTier": "standard",
            "free": true,
            "freeSource": "isFree",
            "toolOnly": false,
            "firstSeenAt": "2026-12-19T00:00:00.000Z",
            "lastSeenAt": "2026-12-19T00:00:00.000Z",
            "tags": [],
            "advertised": {
                "tools": false,
                "vision": false,
                "inputModalities": ["text"],
                "outputModalities": ["text"],
                "supportedParameters": []
            }
        });
        for (k, v) in model_patch.as_object().unwrap() {
            model[k] = v.clone();
        }
        let mut prov = json!({
            "provider": "kilo",
            "source": "https://api.kilo.ai/api/gateway/models",
            "lastRunAt": "2026-12-19T00:00:00.000Z",
            "lastCatalogCount": 1,
            "activeModels": { "a/b": model },
            "revoked": {},
            "events": []
        });
        for (k, v) in provider_patch.as_object().unwrap() {
            prov[k] = v.clone();
        }
        json!({ "schemaVersion": 1, "providers": { "kilo": prov } })
    };

    assert!(validate_state_value(
        &mk_state(json!({"kind": "bad-kind"}), json!({})),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("kind is invalid"));
    assert!(validate_state_value(
        &mk_state(json!({"advertised": "nope"}), json!({})),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("advertised must be an object"));
    assert!(validate_state_value(
        &mk_state(json!({"probes": {"lastProbedAt": "bad"}}), json!({})),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("probes is malformed"));
    assert!(validate_state_value(
        &mk_state(
            json!({"health": {"samples": [], "consecutiveFailures": 0, "latencyP50Ms": 500, "latencyP95Ms": 100}}),
            json!({})
        ),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("latencyP95Ms"));
    assert!(validate_state_value(
        &mk_state(
            json!({}),
            json!({"source": "https://user:pass@api.kilo.ai/models"})
        ),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("source"));
    assert!(validate_state_value(
        &mk_state(json!({}), json!({"events": [{"bad": true}]})),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("events[0]"));
    assert!(validate_state_value(
        &mk_state(json!({}), json!({"peakFreeCount": -1})),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("peakFreeCount"));

    assert!(validate_overrides_value(
        &json!({ "schemaVersion": 1, "models": { "a/b": { "privacyTier": "bogus" } } }),
        Path::new("data")
    )
    .unwrap_err()
    .to_string()
    .contains("privacyTier is invalid"));

    let raw_proto: Value =
        serde_json::from_str(r#"{"schemaVersion":1,"models":{"__proto__":{"notes":"x"}}}"#)
            .unwrap();
    assert!(validate_overrides_value(&raw_proto, Path::new("data")).is_err());
}

#[test]
fn preserves_non_generated_files_prunes_orphans_and_supports_rollback() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("public");
    let stage = root.path().join(".stage");
    fs::create_dir_all(target.join("v1")).unwrap();
    fs::create_dir_all(stage.join("v1")).unwrap();
    fs::write(target.join("CNAME"), "radar.example.com\n").unwrap();
    fs::write(target.join("v1/old.json"), r#"{"old":true}"#).unwrap();
    fs::write(stage.join("v1/kilo.json"), r#"{"new":true}"#).unwrap();

    replace_directory_atomic(&stage, &target).unwrap();
    assert_eq!(
        fs::read_to_string(target.join("CNAME")).unwrap(),
        "radar.example.com\n"
    );
    assert_eq!(
        fs::read_to_string(target.join("v1/kilo.json")).unwrap(),
        r#"{"new":true}"#
    );
    assert!(!target.join("v1/old.json").exists());
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(target.join(RADAR_MANIFEST_FILE)).unwrap())
            .unwrap();
    assert_eq!(manifest["files"], json!(["v1/kilo.json"]));

    let stage2 = root.path().join(".stage2");
    fs::create_dir_all(stage2.join("v1")).unwrap();
    fs::write(stage2.join("v1/kilo.json"), r#"{"v2":true}"#).unwrap();
    fs::write(stage2.join("extra.txt"), "hello").unwrap();
    let mut handle = commit_public_directory(&stage2, &target).unwrap();
    assert_eq!(
        fs::read_to_string(target.join("v1/kilo.json")).unwrap(),
        r#"{"v2":true}"#
    );
    assert_eq!(
        fs::read_to_string(target.join("extra.txt")).unwrap(),
        "hello"
    );
    handle.rollback().unwrap();
    assert_eq!(
        fs::read_to_string(target.join("v1/kilo.json")).unwrap(),
        r#"{"new":true}"#
    );
    assert!(!target.join("extra.txt").exists());
    assert_eq!(
        fs::read_to_string(target.join("CNAME")).unwrap(),
        "radar.example.com\n"
    );
}

#[test]
fn rejects_malformed_tracked_consumers_and_null_state_and_locks_state_dir() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("tracked-consumers.json"),
        json!({
            "schemaVersion": 1,
            "consumers": [{ "name": "broken", "provider": "kilo" }]
        })
        .to_string(),
    )
    .unwrap();
    assert!(load_tracked_consumers(dir.path())
        .unwrap_err()
        .to_string()
        .contains("tracked-consumers"));

    fs::write(dir.path().join("state.json"), "null").unwrap();
    assert!(load_state(dir.path())
        .unwrap_err()
        .to_string()
        .contains("Unsupported state.json"));

    let lock = acquire_state_lock(dir.path()).unwrap();
    assert!(dir.path().join(".radar.lock").exists());
    drop(lock);
}
