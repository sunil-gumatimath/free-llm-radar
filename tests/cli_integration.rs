use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use free_llm_radar::serve::serve_dashboard;
use free_llm_radar::state::{load_overrides, load_state, load_tracked_consumers};

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_free-llm-radar")
}

fn run_cli(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(bin_path());
    cmd.args(args);
    cmd.env_remove("KILO_API_KEY");
    cmd.env_remove("OPENROUTER_API_KEY");
    cmd.env_remove("RADAR_DRY_RUN");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("spawn free-llm-radar");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

async fn spawn_catalog_server(
    probe_posts: Arc<AtomicUsize>,
) -> (String, tokio::task::JoinHandle<()>) {
    let fixture = include_str!("fixtures/kilo-catalog-baseline.json").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let fixture = fixture.clone();
            let posts = Arc::clone(&probe_posts);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let mut parts = first_line.split_whitespace();
                let method = parts.next().unwrap_or("");
                let path = parts.next().unwrap_or("");
                let resp = if method == "POST" && path.ends_with("/chat/completions") {
                    posts.fetch_add(1, Ordering::Relaxed);
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 17\r\nConnection: close\r\n\r\nshould not happen".to_string()
                } else if path.ends_with("/models") {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{fixture}",
                        fixture.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found".to_string()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), handle)
}

#[test]
fn cli_help_and_existing_repo_data_compatibility() {
    let (code, stdout, stderr) = run_cli(&["--help"], &[]);
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(stdout.contains("free-llm-radar"));
    assert!(stdout.contains("discover"));
    assert!(stdout.contains("probe"));
    assert!(stdout.contains("diff"));
    assert!(stdout.contains("build"));
    assert!(stdout.contains("validate"));
    assert!(stdout.contains("run"));
    assert!(stdout.contains("serve"));

    // Verify existing repository data files load cleanly with zero migration.
    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data");
    let state = load_state(&data_dir).expect("existing data/state.json loads");
    assert_eq!(state.schema_version, 1);
    assert!(state.providers.contains_key("kilo"));
    assert!(state.providers.contains_key("openrouter"));

    let overrides = load_overrides(&data_dir).expect("existing data/overrides.json loads");
    assert_eq!(overrides.schema_version, 1);
    assert!(!overrides.models.is_empty());

    let tracked =
        load_tracked_consumers(&data_dir).expect("existing data/tracked-consumers.json loads");
    assert_eq!(tracked.schema_version, 1);
    assert!(!tracked.consumers.is_empty());
}

async fn run_cli_async(args: &[&str], envs: &[(&str, &str)]) -> (i32, String, String) {
    let args_owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    let envs_owned: Vec<(String, String)> = envs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    tokio::task::spawn_blocking(move || {
        let arg_refs: Vec<&str> = args_owned.iter().map(|s| s.as_str()).collect();
        let env_refs: Vec<(&str, &str)> = envs_owned
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        run_cli(&arg_refs, &env_refs)
    })
    .await
    .expect("join cli")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_command_dry_run_performs_zero_writes_and_zero_probe_posts() {
    let probe_posts = Arc::new(AtomicUsize::new(0));
    let (base_url, handle) = spawn_catalog_server(Arc::clone(&probe_posts)).await;

    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("data");
    let public_dir = root.path().join("public");
    let readme_path = root.path().join("README.md");
    fs::write(
        &readme_path,
        "# Test\n\n<!-- RADAR:TABLE:START -->\nold\n<!-- RADAR:TABLE:END -->\n",
    )
    .unwrap();

    let f_base = format!("--base-url={base_url}");
    let f_data = format!("--data-dir={}", data_dir.display());
    let f_pub = format!("--public-dir={}", public_dir.display());
    let f_readme = format!("--readme-path={}", readme_path.display());

    // 1. discover --dry-run
    let (code, _, stderr) = run_cli_async(
        &[
            "discover",
            "--dry-run",
            "--providers=kilo",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("KILO_API_KEY", "test-key")],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(!data_dir.join("state.json").exists());
    assert!(!public_dir.join("v1/kilo.json").exists());

    // 2. run with RADAR_DRY_RUN=1
    let (code, _, stderr) = run_cli_async(
        &[
            "run",
            "--providers=kilo",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("KILO_API_KEY", "test-key"), ("RADAR_DRY_RUN", "1")],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(!data_dir.join("state.json").exists());
    assert_eq!(probe_posts.load(Ordering::Relaxed), 0);

    // 3. probe --dry-run
    let (code, _, stderr) = run_cli_async(
        &[
            "probe",
            "--dry-run",
            "--providers=kilo",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("KILO_API_KEY", "test-key")],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(!data_dir.join("state.json").exists());
    assert_eq!(probe_posts.load(Ordering::Relaxed), 0);

    // Real discover writes state + public + README (keeping non-generated CNAME).
    fs::create_dir_all(&public_dir).unwrap();
    fs::write(public_dir.join("CNAME"), "radar.example.com\n").unwrap();
    let (code, _, stderr) = run_cli_async(
        &[
            "discover",
            "--providers=kilo",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(
        fs::read_to_string(public_dir.join("CNAME")).unwrap(),
        "radar.example.com\n"
    );
    let readme_before = fs::read_to_string(&readme_path).unwrap();

    // 4. build --dry-run leaves README untouched.
    let (code, _, stderr) =
        run_cli_async(&["build", "--dry-run", &f_data, &f_pub, &f_readme], &[]).await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert_eq!(fs::read_to_string(&readme_path).unwrap(), readme_before);

    handle.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_providers_emit_preserves_others_and_build_uses_wall_clock_staleness() {
    let probe_posts = Arc::new(AtomicUsize::new(0));
    let (base_url, handle) = spawn_catalog_server(probe_posts).await;

    let root = tempfile::tempdir().unwrap();
    let data_dir = root.path().join("data");
    let public_dir = root.path().join("public");
    let readme_path = root.path().join("README.md");
    fs::write(
        &readme_path,
        "# Test\n\n<!-- RADAR:TABLE:START -->\nold\n<!-- RADAR:TABLE:END -->\n",
    )
    .unwrap();
    fs::create_dir_all(&public_dir).unwrap();
    fs::write(public_dir.join("CNAME"), "radar.example.com\n").unwrap();

    let f_base = format!("--base-url={base_url}");
    let f_data = format!("--data-dir={}", data_dir.display());
    let f_pub = format!("--public-dir={}", public_dir.display());
    let f_readme = format!("--readme-path={}", readme_path.display());

    // Seed both kilo and openrouter dated 2026-10-01.
    let (code, _, stderr) = run_cli_async(
        &[
            "discover",
            "--as-of=2026-10-01T00:00:00.000Z",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("OPENROUTER_BASE_URL", &base_url)],
    )
    .await;
    assert_eq!(stderr, "");
    assert_eq!(code, 0);
    assert!(public_dir.join("v1/openrouter.json").exists());

    // Inject stale profile into openrouter state.
    let state_path = data_dir.join("state.json");
    let mut seeded: Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    let stale_or_id = seeded["providers"]["openrouter"]["activeModels"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    seeded["providers"]["openrouter"]["profiles"]["coding-agent"] = json!([stale_or_id]);
    fs::write(
        &state_path,
        format!("{}\n", serde_json::to_string_pretty(&seeded).unwrap()),
    )
    .unwrap();

    // Partial discover for kilo only preserves openrouter and recomputes its profiles.
    let (code, _, stderr) = run_cli_async(
        &[
            "discover",
            "--providers=kilo",
            "--as-of=2026-10-02T00:00:00.000Z",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("OPENROUTER_BASE_URL", &base_url)],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    assert!(public_dir.join("v1/openrouter.json").exists());
    assert_eq!(
        fs::read_to_string(public_dir.join("CNAME")).unwrap(),
        "radar.example.com\n"
    );
    let all_after: Value =
        serde_json::from_str(&fs::read_to_string(public_dir.join("v1/all.json")).unwrap()).unwrap();
    let mut prov_keys: Vec<&str> = all_after["providers"]
        .as_object()
        .unwrap()
        .keys()
        .map(|s| s.as_str())
        .collect();
    prov_keys.sort();
    assert_eq!(prov_keys, vec!["kilo", "openrouter"]);

    let partial_state: Value =
        serde_json::from_str(&fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(
        partial_state["providers"]["openrouter"]["profiles"]["coding-agent"],
        json!([])
    );

    // Wall-clock build (no --as-of) flags both old providers as stale.
    let (code, _, stderr) = run_cli_async(
        &["build", &f_base, &f_data, &f_pub, &f_readme],
        &[("OPENROUTER_BASE_URL", &base_url)],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    let all_stale: Value =
        serde_json::from_str(&fs::read_to_string(public_dir.join("v1/all.json")).unwrap()).unwrap();
    let mut stale: Vec<&str> = all_stale["staleProviders"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    stale.sort();
    assert_eq!(stale, vec!["kilo", "openrouter"]);

    // Explicit --as-of matching snapshot keeps them fresh.
    let (code, _, stderr) = run_cli_async(
        &[
            "build",
            "--as-of=2026-10-02T12:00:00.000Z",
            &f_base,
            &f_data,
            &f_pub,
            &f_readme,
        ],
        &[("OPENROUTER_BASE_URL", &base_url)],
    )
    .await;
    assert_eq!(code, 0, "stderr={stderr}");
    let all_fresh: Value =
        serde_json::from_str(&fs::read_to_string(public_dir.join("v1/all.json")).unwrap()).unwrap();
    assert_eq!(all_fresh["staleProviders"], json!([]));

    handle.abort();
}

#[tokio::test]
async fn serve_dashboard_serves_index_json_healthz_and_blocks_traversal_and_dotfiles() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("v1")).unwrap();
    fs::write(
        dir.path().join("index.html"),
        "<!doctype html><h1>radar</h1>",
    )
    .unwrap();
    fs::write(dir.path().join("v1/all.json"), r#"{"schemaVersion":1}"#).unwrap();
    fs::write(
        dir.path().join(".radar-manifest.json"),
        r#"{"secret":true}"#,
    )
    .unwrap();

    // Find a free ephemeral port
    let probe_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = probe_listener.local_addr().unwrap().port();
    drop(probe_listener);

    let root = dir.path().to_path_buf();
    let srv = tokio::spawn(async move {
        let _ = serve_dashboard(&root, "127.0.0.1", port).await;
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    let client = reqwest::Client::new();
    let r_root = client
        .get(format!("http://127.0.0.1:{port}/"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_root.status().as_u16(), 200);
    assert!(r_root.text().await.unwrap().contains("<h1>radar</h1>"));

    let r_json = client
        .get(format!("http://127.0.0.1:{port}/v1/all.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_json.status().as_u16(), 200);
    assert_eq!(r_json.text().await.unwrap(), r#"{"schemaVersion":1}"#);

    let r_health = client
        .get(format!("http://127.0.0.1:{port}/healthz"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_health.status().as_u16(), 200);

    let r_dot = client
        .get(format!("http://127.0.0.1:{port}/.radar-manifest.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_dot.status().as_u16(), 403);

    // /healthz with query string returns 200.
    let r_health_q = client
        .get(format!("http://127.0.0.1:{port}/healthz?check=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_health_q.status().as_u16(), 200);

    // HEAD returns 200 with Content-Length and empty body.
    let r_head = client
        .head(format!("http://127.0.0.1:{port}/v1/all.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(r_head.status().as_u16(), 200);
    assert!(r_head.headers().get("content-length").is_some());
    assert!(r_head.bytes().await.unwrap().is_empty());

    // Request line split across two TCP packets still succeeds.
    {
        let mut sock = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        sock.write_all(b"GET ").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        sock.write_all(b"/healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut resp = Vec::new();
        sock.read_to_end(&mut resp).await.unwrap();
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(resp_str.starts_with("HTTP/1.1 200 OK"), "{resp_str}");
        assert!(resp_str.contains(r#"{"ok":true}"#), "{resp_str}");
    }

    // Symlink pointing outside public_dir is blocked with 403.
    let outside_dir = tempfile::tempdir().unwrap();
    let outside_file = outside_dir.path().join("secret.txt");
    fs::write(&outside_file, "top-secret").unwrap();
    let link_path = dir.path().join("leak.txt");
    #[cfg(unix)]
    let link_created = std::os::unix::fs::symlink(&outside_file, &link_path).is_ok();
    #[cfg(windows)]
    let link_created = std::os::windows::fs::symlink_file(&outside_file, &link_path).is_ok();
    if link_created {
        let r_link = client
            .get(format!("http://127.0.0.1:{port}/leak.txt"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_link.status().as_u16(), 403);
    }

    srv.abort();
}
