use kernel_cli::{
    run_cli, AssetAction, Cli, Commands, DreamAction, EvalAction, LearningAction, MemoryAction,
    ReflectAction, RemoteAction, ScopeAction, SyncAction, TailscaleAction, TimelineAction,
    TodoAction, WsAction,
};
use kernel_core::branding::DEFAULT_HTTP_PORT;
use kernel_core::config::resolve_socket_path;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_uds::UdsClient;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

fn short_tempdir() -> TempDir {
    tempfile::Builder::new().prefix("chaosfold").tempdir().unwrap()
}

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_chaosfold")
}

async fn spawn_mock_uds_server(
    sock_path: PathBuf,
    mode: &'static str,
) -> tokio::task::JoinHandle<()> {
    let _ = fs::remove_file(&sock_path);
    fs::create_dir_all(sock_path.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock_path).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");

                if (path == "/api/v1/hooks" && mode == "drop_hook")
                    || (path.starts_with("/api/v1/") && mode == "drop_api")
                {
                    let _ = stream.shutdown().await;
                    return;
                }

                let body = match (path, mode) {
                    ("/healthz", _) => r#"{"ok":true}"#.to_string(),
                    ("/api/v1/status", "no_port") => "{}".to_string(),
                    ("/api/v1/hooks", "bad_hook_json") => r#"{"unexpected":true}"#.to_string(),
                    _ => r#"{"ok":true}"#.to_string(),
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_daemon_subcommands_status_ui_open_hook_and_asset_register() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap().to_string();

    // Start `chaosfold --home <tmp> daemon --http-port 0` as a real subprocess
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = UdsClient::new(home.path());
    let mut ready = false;
    for _ in 0..200 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon failed to become healthy on UDS");

    // 1. `chaosfold status` (daemon running branch) with RUST_LOG unset to cover default filter closure
    let status_out = Command::new(cli_bin())
        .args(["--home", &home_str, "status"])
        .env_remove("RUST_LOG")
        .output()
        .unwrap();
    assert!(
        status_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert!(status_json.get("replica").is_some());

    // 2. `chaosfold ui` without `--open`
    let ui_out = Command::new(cli_bin())
        .args(["--home", &home_str, "ui"])
        .env("RUST_LOG", "warn")
        .output()
        .unwrap();
    assert!(ui_out.status.success());
    let ui_url = String::from_utf8(ui_out.stdout).unwrap();
    assert!(ui_url.trim().starts_with("http://127.0.0.1:0/?token="));

    // 3. `chaosfold ui --open` with a fake `open` script in PATH (never touches real macOS open!)
    let fake_bin_dir = short_tempdir();
    let captured_url_file = fake_bin_dir.path().join("opened_url.txt");
    #[cfg(target_os = "macos")]
    let opener_name = "open";
    #[cfg(target_os = "linux")]
    let opener_name = "xdg-open";
    let opener_path = fake_bin_dir.path().join(opener_name);
    fs::write(
        &opener_path,
        format!(
            "#!/bin/sh\nprintf '%s' \"$1\" > \"{}\"\n",
            captured_url_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&opener_path, fs::Permissions::from_mode(0o755)).unwrap();

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let patched_path = format!("{}:{}", fake_bin_dir.path().display(), orig_path);
    let ui_open_out = Command::new(cli_bin())
        .args(["--home", &home_str, "ui", "--open"])
        .env("PATH", &patched_path)
        .output()
        .unwrap();
    assert!(ui_open_out.status.success());
    // Wait briefly for spawned fake opener script to finish writing
    for _ in 0..40 {
        if captured_url_file.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let captured = fs::read_to_string(&captured_url_file).unwrap();
    assert_eq!(captured, ui_url.trim());

    // 4. `chaosfold asset-register` against live daemon with a local file:// asset
    let sample_asset = fake_bin_dir.path().join("dataset.txt");
    fs::write(&sample_asset, "sample payload").unwrap();
    let file_url = format!("file://{}", sample_asset.display());
    let reg_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "asset-register",
            &file_url,
            "--uri",
            "data://test/sample",
            "--title",
            "Sample Dataset",
            "--description",
            "Zero-copy local sample",
            "--link-memory",
            "mem.sample",
        ])
        .output()
        .unwrap();
    assert!(
        reg_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&reg_out.stderr)
    );
    let reg_json: Value = serde_json::from_slice(&reg_out.stdout).unwrap();
    assert!(reg_json.is_object());

    // 5. `chaosfold hook claude session-start` with piped JSON stdin against live daemon
    let mut hook_child = Command::new(cli_bin())
        .args(["--home", &home_str, "hook", "claude", "session-start"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    hook_child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(br#"{"session_id":"cli-hook-1","cwd":"/tmp"}"#)
        .unwrap();
    let hook_out = hook_child.wait_with_output().unwrap();
    assert!(hook_out.status.success());
    let hook_json: Value = serde_json::from_slice(&hook_out.stdout).unwrap();
    assert!(hook_json.is_object());

    // 6. Live-daemon UDS paths for `ingest-transcript`, `dream status|prepare|abort`, and `purge-transcript`
    let live_t = fake_bin_dir.path().join("live-session.jsonl");
    fs::write(
        &live_t,
        format!("{}\n", json!({"role": "user", "content": "Always run live daemon UDS ingest"})),
    )
    .unwrap();
    let live_ing = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            live_t.to_str().unwrap(),
            "--session-id",
            "ses_live_1",
        ])
        .output()
        .unwrap();
    assert!(live_ing.status.success());
    let live_st = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "status"])
        .output()
        .unwrap();
    assert!(live_st.status.success());
    let live_prep = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "prepare", "--executor", "cli"])
        .output()
        .unwrap();
    assert!(live_prep.status.success());
    let live_prep_json: Value = serde_json::from_slice(&live_prep.stdout).unwrap();
    let live_run_id = live_prep_json["run_id"].as_str().unwrap().to_string();
    let live_ab = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "abort", &live_run_id])
        .output()
        .unwrap();
    assert!(live_ab.status.success());
    let live_purge = Command::new(cli_bin())
        .args(["--home", &home_str, "purge-transcript", "ses_live_1"])
        .output()
        .unwrap();
    assert!(live_purge.status.success());

    // 7. Gracefully stop `chaosfold daemon` via SIGINT so it flushes coverage and exits 0
    let pid = daemon_child.id();
    let kill_status = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(kill_status.success());
    let daemon_status = daemon_child.wait().unwrap();
    assert!(
        daemon_status.success(),
        "daemon exited with {:?}",
        daemon_status
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mock_uds_covers_ui_default_port_and_hook_fallback_branches() {
    // 1. UI default port fallback + missing auth.token
    let dir_ui = short_tempdir();
    let sock_ui = resolve_socket_path(dir_ui.path());
    let h_ui = spawn_mock_uds_server(sock_ui, "no_port").await;

    let out = Command::new(cli_bin())
        .args(["--home", dir_ui.path().to_str().unwrap(), "ui"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let url = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        url.trim(),
        format!("http://127.0.0.1:{}/?token=", DEFAULT_HTTP_PORT)
    );
    h_ui.abort();

    // 2. Hook: daemon returns non-decision JSON -> serde fallback to empty_hook_decision()
    let dir_bad_json = short_tempdir();
    let sock_bad_json = resolve_socket_path(dir_bad_json.path());
    let h_bad_json = spawn_mock_uds_server(sock_bad_json, "bad_hook_json").await;

    let mut c1 = Command::new(cli_bin())
        .args([
            "--home",
            dir_bad_json.path().to_str().unwrap(),
            "hook",
            "codex",
            "stop",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c1.stdin.as_mut().unwrap().write_all(b"{}").unwrap();
    let o1 = c1.wait_with_output().unwrap();
    assert!(o1.status.success());
    let v1: Value = serde_json::from_slice(&o1.stdout).unwrap();
    assert_eq!(v1["continue"], true);
    h_bad_json.abort();

    // 3. Hook: daemon drops connection on /api/v1/hooks -> Err(_) fallback
    let dir_drop = short_tempdir();
    let sock_drop = resolve_socket_path(dir_drop.path());
    let h_drop = spawn_mock_uds_server(sock_drop, "drop_hook").await;

    let mut c2 = Command::new(cli_bin())
        .args([
            "--home",
            dir_drop.path().to_str().unwrap(),
            "hook",
            "antigravity",
            "stop",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c2.stdin.as_mut().unwrap().write_all(b"{}").unwrap();
    let o2 = c2.wait_with_output().unwrap();
    assert!(o2.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&o2.stdout).unwrap(), json!({}));
    h_drop.abort();

    // 4. Hook: ensure_daemon_running fails immediately (home/run is a regular file) -> else fallback
    let dir_fail = short_tempdir();
    fs::write(dir_fail.path().join("run"), "not-a-dir").unwrap();
    let mut c3 = Command::new(cli_bin())
        .args([
            "--home",
            dir_fail.path().to_str().unwrap(),
            "hook",
            "claude",
            "stop",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c3.stdin.as_mut().unwrap().write_all(b"{}").unwrap();
    let o3 = c3.wait_with_output().unwrap();
    assert!(o3.status.success());
    assert_eq!(serde_json::from_slice::<Value>(&o3.stdout).unwrap(), json!({}));

    // 5. Hook: invalid host & invalid event error paths
    let bad_host = Command::new(cli_bin())
        .args([
            "--home",
            dir_fail.path().to_str().unwrap(),
            "hook",
            "invalid-host",
            "stop",
        ])
        .output()
        .unwrap();
    assert!(!bad_host.status.success());

    let bad_event = Command::new(cli_bin())
        .args([
            "--home",
            dir_fail.path().to_str().unwrap(),
            "hook",
            "claude",
            "invalid-event",
        ])
        .output()
        .unwrap();
    assert!(!bad_event.status.success());
}

#[test]
fn offline_commands_navigate_locate_export_status_and_doctor_ok_and_fail() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap();

    // 1. Offline status
    let st = Command::new(cli_bin())
        .args(["--home", home_str, "status"])
        .output()
        .unwrap();
    assert!(st.status.success());
    let st_v: Value = serde_json::from_slice(&st.stdout).unwrap();
    assert_eq!(st_v["daemon_running"], false);

    // 2. Seed initial memory directly into Store
    {
        let store = Store::open(home.path()).unwrap();
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "cli-test".into(),
                    session_id: None,
                },
                None,
                vec![
                    OpPayload::MemoryUpsert {
                        id: "mem_alpha_node".into(),
                        key: "alpha.node".into(),
                        name: "Alpha Node".into(),
                        title: "Alpha Node".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: true,
                        freshness_profile: "workflow".into(),
                        description: "Searchable alpha memory".into(),
                        body: "# Alpha Node\nBody text.".into(),
                        base_op_id: String::new(),
                        pattern_key: "pk.alpha".into(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T00:00:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    },
                    OpPayload::MemorySetAdd {
                        memory_id: "mem_alpha_node".into(),
                        field: kernel_core::models::MemorySetField::RelatedFiles,
                        value: "src/main.rs".into(),
                    },
                    OpPayload::MemorySetAdd {
                        memory_id: "mem_alpha_node".into(),
                        field: kernel_core::models::MemorySetField::RelatedSymbols,
                        value: "run_cli".into(),
                    },
                ],
            )
            .unwrap();
    }

    // 3. Navigate (init set + explicit start_ids/depth/include-inactive)
    let nav = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "navigate",
            "alpha.node",
            "--depth",
            "1",
            "--include-inactive",
        ])
        .output()
        .unwrap();
    assert!(nav.status.success());
    let nav_v: Value = serde_json::from_slice(&nav.stdout).unwrap();
    assert!(nav_v.is_object());

    // 4. Locate
    let loc = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "locate",
            "--query",
            "alpha",
            "--file",
            "src/main.rs",
            "--symbol",
            "run_cli",
            "--pattern-key",
            "pk.alpha",
            "--limit",
            "5",
        ])
        .output()
        .unwrap();
    assert!(loc.status.success());
    let loc_v: Value = serde_json::from_slice(&loc.stdout).unwrap();
    assert!(loc_v.is_object());

    // 5. Export
    let exp_dir = short_tempdir();
    let exp = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "export",
            exp_dir.path().to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(exp.status.success());
    let exp_v: Value = serde_json::from_slice(&exp.stdout).unwrap();
    assert_eq!(exp_v["ok"], true);
    assert_eq!(exp_v["memories_exported"], 1);
    assert!(exp_dir.path().join("INDEX.md").is_file());

    // 6. Doctor healthy -> exit 0
    let doc_ok = Command::new(cli_bin())
        .args(["--home", home_str, "doctor"])
        .output()
        .unwrap();
    assert!(doc_ok.status.success());
    let doc_v: Value = serde_json::from_slice(&doc_ok.stdout).unwrap();
    assert_eq!(doc_v["ok"], true);

    // 7. Doctor mismatch -> exit 1 (covers `if !report.ok { return Ok(1); }` and `main.rs` `exit(1)`)
    let bad_home = short_tempdir();
    {
        let store = Store::open(bad_home.path()).unwrap();
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "doctor-test".into(),
                    session_id: None,
                },
                None,
                vec![OpPayload::MemoryUpsert {
                    id: "mem_corrupt".into(),
                    key: "corrupt.mem".into(),
                    name: "corrupt".into(),
                    title: "Corrupt".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "desc".into(),
                    body: "body".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-04-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
    }
    // Remove oplog files while leaving SQLite cache intact -> live=1 vs rebuilt=0
    for entry in fs::read_dir(bad_home.path().join("store/ops")).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            fs::remove_file(p).unwrap();
        }
    }
    let doc_fail = Command::new(cli_bin())
        .args(["--home", bad_home.path().to_str().unwrap(), "doctor"])
        .output()
        .unwrap();
    assert_eq!(doc_fail.status.code(), Some(1));
    let doc_fail_v: Value = serde_json::from_slice(&doc_fail.stdout).unwrap();
    assert_eq!(doc_fail_v["ok"], false);
}

#[test]
fn install_subcommand_covers_all_project_and_out_dir_combinations() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap();
    let fake_user_home = short_tempdir();

    // 1. --project with all (default)
    let proj_all = short_tempdir();
    let r1 = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--json",
            "--project",
            proj_all.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(r1.status.success());
    let v1: Value = serde_json::from_slice(&r1.stdout).unwrap();
    assert!(v1.get("claude_project").is_some());
    assert!(v1.get("antigravity_project").is_some());
    assert!(v1.get("codex_project").is_some());
    assert!(v1.get("cursor_project").is_some());
    assert!(!proj_all.path().join("AGENTS.md").exists());

    // 1b. --project --codex --write-agents-md opts in to writing AGENTS.md
    let proj_optin = short_tempdir();
    let r1b = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--project",
            proj_optin.path().to_str().unwrap(),
            "--codex",
            "--write-agents-md",
        ])
        .output()
        .unwrap();
    assert!(r1b.status.success());
    assert!(proj_optin.path().join("AGENTS.md").exists());

    // 2. --project with individual flags
    for (flag, expected_key) in [
        ("--claude", "claude_project"),
        ("--antigravity", "antigravity_project"),
        ("--codex", "codex_project"),
        ("--cursor", "cursor_project"),
    ] {
        let proj = short_tempdir();
        let out = Command::new(cli_bin())
            .args([
                "--home",
                home_str,
                "install",
                "--json",
                "--project",
                proj.path().to_str().unwrap(),
                flag,
            ])
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1);
        assert!(v.get(expected_key).is_some());
        assert_eq!(v[expected_key]["bin"].as_str(), Some("chaosfold"));
        let proj_err = String::from_utf8_lossy(&out.stderr);
        if flag == "--codex" {
            assert_eq!(
                v["codex_project"]["notice"].as_str(),
                Some(kernel_cli::installer::CODEX_DESKTOP_HOOKS_NOTICE)
            );
            assert!(proj_err.contains("restart Codex Desktop"));
            assert!(proj_err.contains("Settings -> Hooks"));
            assert!(proj_err.contains("Codex CLI"));
        } else if flag == "--antigravity" {
            assert_eq!(
                v["antigravity_project"]["notice"].as_str(),
                Some(kernel_cli::installer::ANTIGRAVITY_INSTALL_NOTICE)
            );
            assert!(proj_err.contains("start a new conversation"));
        } else {
            assert!(v[expected_key].get("notice").is_none());
            assert!(proj_err.trim().is_empty());
        }
    }

    // 2b. Explicit --bin override on both --project and global installs
    let proj_custom_bin = short_tempdir();
    let out_pbin = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--json",
            "--project",
            proj_custom_bin.path().to_str().unwrap(),
            "--antigravity",
            "--bin",
            "/custom/project/chaosfold",
        ])
        .output()
        .unwrap();
    assert!(out_pbin.status.success());
    let vpbin: Value = serde_json::from_slice(&out_pbin.stdout).unwrap();
    assert_eq!(vpbin["antigravity_project"]["bin"].as_str(), Some("/custom/project/chaosfold"));

    // 3. --out-dir with all
    let out_all = short_tempdir();
    let r2 = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--json",
            "--out-dir",
            out_all.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(r2.status.success());
    let v2: Value = serde_json::from_slice(&r2.stdout).unwrap();
    assert!(v2.get("claude").is_some());
    assert!(v2.get("antigravity").is_some());
    assert_eq!(
        v2["antigravity"]["notice"].as_str(),
        Some(kernel_cli::installer::ANTIGRAVITY_INSTALL_NOTICE)
    );
    assert!(v2.get("codex").is_some());
    assert_eq!(
        v2["codex"]["notice"].as_str(),
        Some(kernel_cli::installer::CODEX_DESKTOP_HOOKS_NOTICE)
    );
    let r2_err = String::from_utf8_lossy(&r2.stderr);
    assert!(r2_err.contains("start a new conversation"));
    assert!(r2_err.contains("Settings -> Hooks"));
    assert!(v2.get("cursor").is_some());

    // 4. Individual global install & uninstall flags with isolated temp HOME
    for (flag, expected_key) in [
        ("--claude", "claude"),
        ("--antigravity", "antigravity"),
        ("--codex", "codex"),
        ("--cursor", "cursor"),
    ] {
        let out = Command::new(cli_bin())
            .args(["--home", home_str, "install", "--json", flag])
            .env("HOME", fake_user_home.path())
            .output()
            .unwrap();
        assert!(out.status.success());
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v.as_object().unwrap().len(), 1);
        assert!(v.get(expected_key).is_some());
        assert!(
            std::path::Path::new(v[expected_key]["bin"].as_str().unwrap()).is_absolute(),
            "global install {} must embed absolute bin, got {:?}",
            flag,
            v[expected_key]["bin"]
        );
        let err_s = String::from_utf8_lossy(&out.stderr);
        if flag == "--codex" {
            assert_eq!(
                v["codex"]["notice"].as_str(),
                Some(kernel_cli::installer::CODEX_DESKTOP_HOOKS_NOTICE)
            );
            assert!(err_s.contains("restart Codex Desktop"));
            assert!(err_s.contains("Settings -> Hooks"));
            assert!(err_s.contains("Codex CLI"));
        } else if flag == "--antigravity" {
            assert_eq!(
                v["antigravity"]["notice"].as_str(),
                Some(kernel_cli::installer::ANTIGRAVITY_INSTALL_NOTICE)
            );
            assert!(err_s.contains("start a new conversation"));
            assert!(err_s.contains("restart Antigravity"));
        } else {
            assert!(err_s.trim().is_empty());
        }

        let un_out = Command::new(cli_bin())
            .args(["--home", home_str, "uninstall", flag])
            .env("HOME", fake_user_home.path())
            .output()
            .unwrap();
        assert!(un_out.status.success());
        let uv: Value = serde_json::from_slice(&un_out.stdout).unwrap();
        assert_eq!(uv.as_object().unwrap().len(), 1);
        assert!(uv.get(expected_key).is_some());
    }

    // 5. Global install all + legacy integrations/codex bundle cleanup on global uninstall all
    let all_home = short_tempdir();
    fs::create_dir_all(home.path().join("integrations/codex")).unwrap();
    fs::write(home.path().join("integrations/codex/hooks.json"), "{}").unwrap();
    let inst_all = Command::new(cli_bin())
        .args(["--home", home_str, "install", "--json"])
        .env("HOME", all_home.path())
        .output()
        .unwrap();
    assert!(inst_all.status.success());
    assert!(all_home.path().join(".codex/hooks.json").exists());
    assert!(all_home.path().join(".cursor/hooks.json").exists());

    // 5b. Default human-readable summary (no --json): plain when piped, ANSI green/yellow under CLICOLOR_FORCE,
    //     suppressed under NO_COLOR, and no Next steps block for hosts without notices
    let inst_human = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--claude",
            "--codex",
            "--cursor",
            "--antigravity",
        ])
        .env("HOME", all_home.path())
        .env_remove("CLICOLOR_FORCE")
        .env_remove("FORCE_COLOR")
        .env_remove("NO_COLOR")
        .output()
        .unwrap();
    assert!(inst_human.status.success());
    let human_out = String::from_utf8_lossy(&inst_human.stdout);
    let human_err = String::from_utf8_lossy(&inst_human.stderr);
    assert!(!human_out.trim_start().starts_with('{'));
    assert!(human_out.contains("✓ Installed Chaosfold hooks"));
    assert!(human_out.contains("✓ Claude Code"));
    assert!(human_out.contains("✓ Codex"));
    assert!(human_out.contains("✓ Cursor"));
    assert!(human_out.contains("✓ Antigravity"));
    assert!(human_out.contains("! Next steps:"));
    assert!(human_out.contains("Settings -> Hooks"));
    assert!(human_out.contains("start a new conversation"));
    assert!(!human_out.contains("\x1b["));
    assert!(human_err.trim().is_empty());

    let inst_color = Command::new(cli_bin())
        .args(["--home", home_str, "install", "--codex"])
        .env("HOME", all_home.path())
        .env("CLICOLOR_FORCE", "1")
        .env_remove("NO_COLOR")
        .env("TERM", "xterm-256color")
        .output()
        .unwrap();
    assert!(inst_color.status.success());
    let color_out = String::from_utf8_lossy(&inst_color.stdout);
    assert!(color_out.contains("\x1b[1;32m✓\x1b[0m"));
    assert!(color_out.contains("\x1b[1;33m! Next steps:\x1b[0m"));
    assert!(color_out.contains("\x1b[33m"));

    let inst_nocolor = Command::new(cli_bin())
        .args(["--home", home_str, "install", "--claude"])
        .env("HOME", all_home.path())
        .env("CLICOLOR_FORCE", "1")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(inst_nocolor.status.success());
    let nocolor_out = String::from_utf8_lossy(&inst_nocolor.stdout);
    assert!(!nocolor_out.contains("\x1b["));
    assert!(!nocolor_out.contains("! Next steps:"));

    // Verify `--cursor-ssh-probe` toggle on `chaosfold install --cursor` (defaults to false, can be enabled & disabled)
    let v_all: Value = serde_json::from_slice(&inst_all.stdout).unwrap();
    assert_eq!(v_all["cursor"]["cursor_ssh_probe"], false);

    let inst_probe_on = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--json",
            "--cursor",
            "--cursor-ssh-probe",
        ])
        .env("HOME", all_home.path())
        .output()
        .unwrap();
    assert!(inst_probe_on.status.success());
    let v_probe_on: Value = serde_json::from_slice(&inst_probe_on.stdout).unwrap();
    assert_eq!(v_probe_on["cursor"]["cursor_ssh_probe"], true);
    assert!(kernel_core::config::Config::load_or_default(home.path())
        .transcripts
        .cursor_ssh_probe);

    let inst_probe_off = Command::new(cli_bin())
        .args([
            "--home",
            home_str,
            "install",
            "--json",
            "--cursor",
            "--cursor-ssh-probe=false",
        ])
        .env("HOME", all_home.path())
        .output()
        .unwrap();
    assert!(inst_probe_off.status.success());
    let v_probe_off: Value = serde_json::from_slice(&inst_probe_off.stdout).unwrap();
    assert_eq!(v_probe_off["cursor"]["cursor_ssh_probe"], false);
    assert!(!kernel_core::config::Config::load_or_default(home.path())
        .transcripts
        .cursor_ssh_probe);
    assert!(all_home
        .path()
        .join(".gemini/config/plugins/chaosfold/plugin.json")
        .exists());
    assert!(all_home.path().join(".claude/settings.json").exists());
    assert!(all_home.path().join(".claude/CLAUDE.md").exists());

    let uninst_all = Command::new(cli_bin())
        .args(["--home", home_str, "uninstall"])
        .env("HOME", all_home.path())
        .output()
        .unwrap();
    assert!(uninst_all.status.success());
    assert!(!all_home.path().join(".codex/hooks.json").exists());
    assert!(!all_home.path().join(".cursor/hooks.json").exists());
    assert!(!all_home
        .path()
        .join(".gemini/config/plugins/chaosfold")
        .exists());
    assert!(!all_home.path().join(".claude/settings.json").exists());
    assert!(!all_home.path().join(".claude/CLAUDE.md").exists());
    assert!(!home.path().join("integrations/codex").exists());
}

#[tokio::test]
async fn run_cli_in_process_smoke_and_error_paths() {
    let home = short_tempdir();

    // Direct in-process call to run_cli for Status and Doctor
    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Doctor,
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    let code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Dream {
            action: DreamAction::Probe,
        },
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    // AssetRegister fails fast when home/run is a regular file (daemon cannot start)
    let broken_home = short_tempdir();
    fs::write(broken_home.path().join("run"), "blocker").unwrap();
    let err = run_cli(Cli {
        home: Some(broken_home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::AssetRegister {
            source_url: "file:///tmp/x".into(),
            uri: None,
            title: None,
            description: None,
            virtual_path: None,
            link_memories: vec![],
        },
    })
    .await;
    assert!(err.is_err());

    // Ui fails fast when home/run is a regular file
    let ui_err = run_cli(Cli {
        home: Some(broken_home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Ui {
            open: false,
            host: None,
        },
    })
    .await;
    assert!(ui_err.is_err());

    // Store::open and Daemon error paths when --home is a regular file
    let file_home_dir = short_tempdir();
    let file_home = file_home_dir.path().join("home-file");
    fs::write(&file_home, "not a dir").unwrap();

    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Serve {
            http_port: Some(0),
            ui_dir: None,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Navigate {
            start_ids: vec![],
            depth: None,
            include_inactive: false,
            include_all_children: false,
            scope: None,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
            session_id: None,
        command: Commands::Locate {
            query: Some("x".into()),
            file: None,
            symbol: None,
            pattern_key: None,
            asset_uri: None,
            scopes: vec![],
            project_scope: None,
            from: None,
            to: None,
            tz_offset: None,
            limit: 5,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: None,
            markdown: Some(file_home_dir.path().to_path_buf()),
            scope: "all".into(),
            link_style: "markdown".into(),
            memories_only: false,
            include_archived: false,
            clean: false,
            json: false,
        }),
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Doctor,
    })
    .await
    .is_err());

    // Export error when --markdown target is a regular file
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: None,
            markdown: Some(file_home.clone()),
            scope: "all".into(),
            link_style: "markdown".into(),
            memories_only: false,
            include_archived: false,
            clean: false,
            json: false,
        }),
    })
    .await
    .is_err());

    // Install error paths: --project, --out-dir, and --cursor-ssh-probe config.save pointing to a regular file
    assert!(run_cli(Cli {
        home: Some(file_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Install {
            claude: false,
            codex: false,
            antigravity: false,
            cursor: true,
            cursor_ssh_probe: Some(true),
            project: None,
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Install {
            claude: true,
            codex: false,
            antigravity: false,
            cursor: false,
            cursor_ssh_probe: None,
            project: Some(file_home.clone()),
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    for (claude, antigravity, codex, cursor) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        assert!(run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude,
                codex,
                antigravity,
                cursor,
                cursor_ssh_probe: None,
                project: None,
                write_agents_md: false,
                scope: None,
                bin: None,
                out_dir: Some(file_home.clone()),
                json: false,
            },
        })
        .await
        .is_err());
    }

    // Install --project errors when child installers fail (e.g., .claude / .agents / .codex / .cursor conflict)
    let bad_proj_claude = short_tempdir();
    fs::write(bad_proj_claude.path().join(".claude"), "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Install {
            claude: true,
            codex: false,
            antigravity: false,
            cursor: false,
            cursor_ssh_probe: None,
            project: Some(bad_proj_claude.path().to_path_buf()),
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    let bad_proj_agy = short_tempdir();
    fs::write(bad_proj_agy.path().join(".agents"), "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Install {
            claude: false,
            codex: false,
            antigravity: true,
            cursor: false,
            cursor_ssh_probe: None,
            project: Some(bad_proj_agy.path().to_path_buf()),
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    let bad_proj_codex = short_tempdir();
    fs::write(bad_proj_codex.path().join(".codex"), "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Install {
            claude: false,
            codex: true,
            antigravity: false,
            cursor: false,
            cursor_ssh_probe: None,
            project: Some(bad_proj_codex.path().to_path_buf()),
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    let bad_proj_cursor = short_tempdir();
    fs::write(bad_proj_cursor.path().join(".cursor"), "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Install {
            claude: false,
            codex: false,
            antigravity: false,
            cursor: true,
            cursor_ssh_probe: None,
            project: Some(bad_proj_cursor.path().to_path_buf()),
            write_agents_md: false,
            scope: None,
            bin: None,
            out_dir: None,
            json: false,
        },
    })
    .await
    .is_err());

    // Mock UDS server dropping /api/v1/* requests covers UDS request error propagation in Ui, Status, AssetRegister
    let drop_dir = short_tempdir();
    let drop_sock = resolve_socket_path(drop_dir.path());
    let drop_srv = spawn_mock_uds_server(drop_sock, "drop_api").await;

    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Ui {
            open: false,
            host: None,
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(drop_dir.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::AssetRegister {
            source_url: "file:///tmp/x".into(),
            uri: None,
            title: None,
            description: None,
            virtual_path: None,
            link_memories: vec![],
        },
    })
    .await
    .is_err());
    drop_srv.abort();
}

#[tokio::test]
async fn cli_transcript_and_dream_subcommands_cover_all_paths() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap().to_string();
    let transcript = home.path().join("sample-session.jsonl");
    fs::write(
        &transcript,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "Hard rule: cli_dream_token_42 must always keep full test coverage"}),
            json!({"role": "assistant", "content": "Understood, cli_dream_token_42 has been recorded."})
        ),
    )
    .unwrap();

    // 1. `chaosfold ingest-transcript`
    let ing_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            transcript.to_str().unwrap(),
            "--host",
            "auto",
            "--session-id",
            "ses_cli_1",
            "--cwd",
            "/tmp/proj",
        ])
        .output()
        .unwrap();
    assert!(
        ing_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ing_out.stderr)
    );
    let ing_json: Value = serde_json::from_slice(&ing_out.stdout).unwrap();
    assert_eq!(ing_json["new_turns"], 2);

    // 2. `chaosfold locate --query cli_dream_token_42 --scope transcripts`
    let loc_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "locate",
            "--query",
            "cli_dream_token_42",
            "--scope",
            "transcripts",
        ])
        .output()
        .unwrap();
    assert!(loc_out.status.success());
    let loc_json: Value = serde_json::from_slice(&loc_out.stdout).unwrap();
    assert_eq!(loc_json["related_evidence"].as_array().unwrap().len(), 2);

    // 3. `chaosfold dream status`
    let st_out = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "status"])
        .output()
        .unwrap();
    assert!(st_out.status.success());
    let st_json: Value = serde_json::from_slice(&st_out.stdout).unwrap();
    assert_eq!(st_json["undreamed_sessions"], 1);

    // 4. `chaosfold dream prepare` -> returns run_id & bounded packet
    let prep_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "dream",
            "prepare",
            "--executor",
            "codex",
            "--max-chars",
            "8000",
        ])
        .output()
        .unwrap();
    assert!(prep_out.status.success());
    let prep_json: Value = serde_json::from_slice(&prep_out.stdout).unwrap();
    let run_id = prep_json["run_id"].as_str().unwrap().to_string();

    // 5. `chaosfold dream abort <run_id>`
    let ab_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "dream",
            "abort",
            &run_id,
            "--notes",
            "cli test abort",
        ])
        .output()
        .unwrap();
    assert!(ab_out.status.success());
    let ab_json: Value = serde_json::from_slice(&ab_out.stdout).unwrap();
    assert_eq!(ab_json["status"], "aborted");

    // 6. `chaosfold purge-transcript ses_cli_1`
    let purge_out = Command::new(cli_bin())
        .args(["--home", &home_str, "purge-transcript", "ses_cli_1"])
        .output()
        .unwrap();
    assert!(purge_out.status.success());
    let purge_json: Value = serde_json::from_slice(&purge_out.stdout).unwrap();
    assert_eq!(purge_json["ok"], true);
    assert_eq!(purge_json["removed_blobs"], 1);
}

#[tokio::test]
async fn cli_scope_eval_history_uninstall_and_online_uds_paths() {
    let home = short_tempdir();
    let sample_dir = short_tempdir();

    // 1. Offline seed + scoped Navigate & Locate
    {
        let store = Store::open(home.path()).unwrap();
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "cli-test".into(),
                    session_id: None,
                },
                Some("project:alpha"),
                vec![OpPayload::MemoryUpsert {
                    id: "mem_eu_spans".into(),
                    key: "eu.spans".into(),
                    name: "eu-spans".into(),
                    title: "EU Spans Rule".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Use MetricsApi fetch_spans with window_v2 for EU 1min spans".into(),
                    body: "Always use MetricsApi fetch_spans window=window_v2 for EU/US.".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-04-01T00:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
    }
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Navigate {
                start_ids: vec![],
                depth: Some(0),
                include_inactive: false,
                include_all_children: true,
                scope: Some("project:alpha".into()),
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_offline_loc".into()),
            command: Commands::Locate {
                query: Some("MetricsApi".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec![],
                project_scope: Some("project:alpha".into()),
                from: Some("2020-01-01".into()),
                to: Some("2030-12-31".into()),
                tz_offset: Some(120),
                limit: 5,
            },
        })
        .await
        .unwrap(),
        0
    );
    for (f_opt, t_opt) in [
        (Some("2020-01-01".into()), None),
        (None, Some("2030-12-31".into())),
        (Some("   ".into()), Some("   ".into())),
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
                session_id: None,
                command: Commands::Locate {
                    query: Some("MetricsApi".into()),
                    file: None,
                    symbol: None,
                    pattern_key: None,
                    asset_uri: None,
                    scopes: vec![],
                    project_scope: Some("project:alpha".into()),
                    from: f_opt,
                    to: t_opt,
                    tz_offset: None,
                    limit: 5,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    // 2. Offline Scope Resolve / List / Merge
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Resolve {
                    path: sample_dir.path().to_path_buf(),
                    scope: Some("project:explicit".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Merge {
                    from: "project:alpha".into(),
                    to: "project:beta".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 3. Offline Eval Record / List / Run (pass -> 0, fail -> 1) & History
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.pass".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Use MetricsApi fetch_spans with window_v2.".into(),
                    required_facts: vec!["MetricsApi fetch_spans".into()],
                    forbidden_facts: vec!["unverified csv dump".into()],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["ops".into()],
                    status: None,
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.fail".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Never use MetricsApi".into(),
                    required_facts: vec!["nonexistent_xyz_fact".into()],
                    forbidden_facts: vec!["MetricsApi fetch_spans".into()],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["broken".into()],
                    status: Some("active".into()),
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::List {
                    query: None,
                    status: Some("active".into()),
                    tag: None,
                    source_memory: None,
                    limit: None,
                    offset: None,
                    scope: Some("project:beta".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Run {
                    case_ids: vec!["ev.pass".into()],
                    source_memory_id: None,
                    tag: None,
                    scope: Some("project:beta".into()),
                    full_suite: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Run {
                    case_ids: vec!["ev.fail".into()],
                    source_memory_id: None,
                    tag: None,
                    scope: Some("project:beta".into()),
                    full_suite: false,
                },
            },
        })
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::History {
                entity_id: "eu.spans".into(),
                limit: 10,
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Uninstall CLI command (all + individual host flags)
    let proj = short_tempdir();
    let cur_bundle_out = short_tempdir();
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude: false,
                codex: false,
                antigravity: false,
                cursor: true,
                cursor_ssh_probe: Some(true),
                project: None,
                scope: None,
                bin: Some("/opt/bin/chaosfold".into()),
                write_agents_md: false,
                out_dir: Some(cur_bundle_out.path().to_path_buf()),
                json: false,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude: false,
                codex: true,
                antigravity: false,
                cursor: false,
                cursor_ssh_probe: None,
                project: None,
                scope: None,
                bin: Some("/opt/bin/chaosfold".into()),
                write_agents_md: false,
                out_dir: Some(cur_bundle_out.path().to_path_buf()),
                json: true,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Install {
                claude: false,
                codex: false,
                antigravity: false,
                cursor: false,
                cursor_ssh_probe: Some(false),
                project: Some(proj.path().to_path_buf()),
                scope: Some("project:cli-un".into()),
                bin: Some("/opt/bin/chaosfold".into()),
                write_agents_md: false,
                out_dir: None,
                json: false,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Uninstall {
                claude: false,
                codex: false,
                antigravity: false,
                cursor: false,
                project: Some(proj.path().to_path_buf()),
            },
        })
        .await
        .unwrap(),
        0
    );
    for (c, x, a, u) in [
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (false, false, false, true),
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
                session_id: None,
                command: Commands::Uninstall {
                    claude: c,
                    codex: x,
                    antigravity: a,
                    cursor: u,
                    project: Some(proj.path().to_path_buf()),
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    // 5. Online UDS paths against a live daemon: Doctor, Scope List/Merge,
    //    Eval Record/List/Run, History, and Hook with explicit --scope!
    let home_str = home.path().to_str().unwrap().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = UdsClient::new(home.path());
    let mut ready = false;
    for _ in 0..200 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon did not start for online CLI test");

    // Online UDS local snapshot compaction + Navigate / Locate / Export + direct CLI Store lock guard:
    // Verifies `index.db` inode is NEVER unlinked or split-brained while the daemon is running,
    // even when a local snapshot exists on disk!
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Compact {
                    local_only: true,
                    prune_now: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    #[cfg(unix)]
    let ino_before = std::os::unix::fs::MetadataExt::ino(
        &fs::metadata(home.path().join("cache/index.db")).unwrap(),
    );

    // Direct `open_cli_store` MUST refuse while the daemon holds `daemon.instance.lock`
    let resolved_live = kernel_cli::agent_cmds::resolve_cli_space(
        home.path(),
        None,
        home.path(),
    )
    .unwrap();
    let lock_guard_err = kernel_cli::agent_cmds::open_cli_store(home.path(), &resolved_live)
        .err()
        .expect("open_cli_store must refuse while daemon runs");
    assert!(lock_guard_err.to_string().contains("daemon.instance.lock"));

    // Online UDS `Navigate`
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_online_nav".into()),
            command: Commands::Navigate {
                start_ids: vec![],
                depth: Some(0),
                include_inactive: false,
                include_all_children: false,
                scope: None,
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS `Locate` (success + 400 invalid date spec error)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: Some("ses_online_nav".into()),
            command: Commands::Locate {
                query: Some("MetricsApi".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec![],
                project_scope: None,
                from: None,
                to: None,
                tz_offset: None,
                limit: 5,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Locate {
            query: Some("MetricsApi".into()),
            file: None,
            symbol: None,
            pattern_key: None,
            asset_uri: None,
            scopes: vec![],
            project_scope: None,
            from: Some("not-a-valid-date".into()),
            to: None,
            tz_offset: None,
            limit: 5,
        },
    })
    .await
    .is_err());

    // Online UDS `Export` (success + 400 error when target path is a regular file)
    let online_exp_dir = short_tempdir();
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Export(kernel_cli::ExportArgs {
                out_dir: None,
                markdown: Some(online_exp_dir.path().to_path_buf()),
                scope: "all".into(),
                link_style: "markdown".into(),
                memories_only: false,
                include_archived: true,
                clean: false,
                json: true,
            }),
        })
        .await
        .unwrap(),
        0
    );
    assert!(online_exp_dir.path().join("memories/eu.spans.md").exists());

    let online_exp_bad = online_exp_dir.path().join("blocker_file");
    fs::write(&online_exp_bad, "file").unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Export(kernel_cli::ExportArgs {
            out_dir: Some(online_exp_bad),
            markdown: None,
            scope: "all".into(),
            link_style: "markdown".into(),
            memories_only: false,
            include_archived: false,
            clean: false,
            json: false,
        }),
    })
    .await
    .is_err());

    // Verify `chaosfold ws create` immediately reads back non-null workstream and `index.db` inode is unchanged!
    let ws_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ws",
            "create",
            "no-split-brain-ws",
            "--title",
            "No Split Brain",
            "--goal",
            "Verify live index.db inode parity",
        ])
        .output()
        .unwrap();
    assert!(ws_out.status.success());
    let ws_json: Value = serde_json::from_slice(&ws_out.stdout).unwrap();
    assert_eq!(ws_json["workstream"]["slug"], "no-split-brain-ws");

    #[cfg(unix)]
    {
        let ino_after = std::os::unix::fs::MetadataExt::ino(
            &fs::metadata(home.path().join("cache/index.db")).unwrap(),
        );
        assert_eq!(ino_before, ino_after, "live daemon index.db inode must remain identical");
    }

    // Online UDS doctor
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Doctor,
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS scope list & merge
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Scope {
                action: ScopeAction::Merge {
                    from: "project:beta".into(),
                    to: "project:gamma".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS eval record / list / run
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Record {
                    case_id: "ev.online".into(),
                    question: "Which source for EU 1min spans?".into(),
                    answer: "Use MetricsApi fetch_spans with window_v2.".into(),
                    required_facts: vec!["MetricsApi fetch_spans".into()],
                    forbidden_facts: vec![],
                    source_memory_ids: vec!["eu.spans".into()],
                    tags: vec!["online".into()],
                    status: None,
                    scope: Some("project:gamma".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::List {
                    query: None,
                    status: None,
                    tag: None,
                    source_memory: None,
                    limit: None,
                    offset: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Eval {
                action: EvalAction::Run {
                    case_ids: vec!["ev.online".into()],
                    source_memory_id: None,
                    tag: None,
                    scope: None,
                    full_suite: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online UDS history
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::History {
                entity_id: "eu.spans".into(),
                limit: 10,
            },
        })
        .await
        .unwrap(),
        0
    );

    // Hook with explicit --scope via subprocess (clean stdin)
    let mut hook_child = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "hook",
            "claude",
            "session-start",
            "--scope",
            "project:gamma",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hook_child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"session_id":"ses_hook_s2c","cwd":"/tmp"}"#)
        .unwrap();
    let hook_out = hook_child.wait_with_output().unwrap();
    assert!(hook_out.status.success());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}


#[tokio::test]
async fn cli_sync_subcommands_cover_offline_and_online_uds() {
    let dir = short_tempdir();
    let bare = dir.path().join("remote.git");
    fs::create_dir_all(&bare).unwrap();
    let init_out = Command::new("git")
        .current_dir(&bare)
        .args(["init", "--bare", "-q"])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    let home = short_tempdir();
    let bare_url = bare.to_string_lossy().to_string();

    // 1. Offline status (disabled)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );

    // 2. Offline init with --no-initial-sync and --encrypt (auto-generates sync.key)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: true,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(home.path().join("sync.key").exists());

    // 2b. Re-running init --encrypt with existing sync.key preserves it without regenerating
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: true,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 3. Keygen --force overwrites key cleanly (random + passphrase-derived)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Keygen {
                    force: true,
                    passphrase: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Keygen {
                    force: true,
                    passphrase: Some("my-custom-passphrase".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Re-init unencrypted + run immediate offline initial sync
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Init {
                    git: bare_url.clone(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: false,
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 5. Offline `chaosfold sync now`
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Now { force: false },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 6. Start live daemon and exercise online UDS status, now (ok), disable, and now (error)
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = kernel_uds::UdsClient::new(home.path());
    for _ in 0..200 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Now { force: true },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Disable -> online `chaosfold sync now` returns error cleanly
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: SyncAction::Disable,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Sync {
            action: SyncAction::Now { force: true },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}


#[tokio::test]
async fn cli_asset_tree_classify_candidates_and_objects_cover_offline_and_online() {
    let home = short_tempdir();
    let data_dir = short_tempdir();
    let csv = data_dir.path().join("events.csv");
    fs::write(&csv, "svc,ms\nAPI,120\n").unwrap();

    // Seed a pending candidate offline
    {
        let store = Store::open(home.path()).unwrap();
        store
            .record_asset_candidate(
                &csv.to_string_lossy(),
                "file",
                "csv",
                16,
                "ses_cli",
                &data_dir.path().to_string_lossy(),
                "Analytics/Events",
            )
            .unwrap();
    }

    // Offline paths: Tree, Candidates, DismissCandidate succeed; Classify/RenameFolder/Objects return clean Err
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: AssetAction::Tree {
                    query: None,
                    kind: None,
                    include_skills: false,
                    include_inactive: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: AssetAction::Candidates {
                    status: "pending".into(),
                    limit: 20,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: AssetAction::DismissCandidate {
                    path: csv.to_string_lossy().to_string(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    for offline_only in [
        AssetAction::Classify {
            asset_id: "ast_1".into(),
            virtual_path: "Analytics/Events".into(),
        },
        AssetAction::RenameFolder {
            from: "Analytics".into(),
            to: "Research".into(),
        },
        AssetAction::Objects {
            asset_id: "ast_1".into(),
            prefix: None,
            limit: 10,
        },
        AssetAction::Disable {
            asset_id: "ast_1".into(),
            reason: Some("pause".into()),
        },
        AssetAction::Enable {
            asset_id: "ast_1".into(),
        },
        AssetAction::Deprecate {
            asset_id: "ast_1".into(),
            reason: Some("retired".into()),
            replaced_by: None,
        },
    ] {
        assert!(run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: offline_only,
            },
        })
        .await
        .is_err());
    }

    // Online paths against live daemon over UDS
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let uds = UdsClient::new(home.path());
    for _ in 0..400 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    // Register local directory via AssetRegister with --virtual-path
    assert_eq!(
        run_cli(Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::AssetRegister {
                source_url: format!("file://{}", data_dir.path().display()),
                uri: Some("dataset://fs/cli-events".into()),
                title: Some("CLI Events".into()),
                description: None,
                virtual_path: Some("Analytics/Raw".into()),
                link_memories: vec![],
            },
        })
        .await
        .unwrap(),
        0
    );

    for online_action in [
        AssetAction::Tree {
            query: None,
            kind: None,
            include_skills: false,
            include_inactive: false,
        },
        AssetAction::Classify {
            asset_id: "dataset://fs/cli-events".into(),
            virtual_path: "Analytics/Clean".into(),
        },
        AssetAction::RenameFolder {
            from: "Analytics/Clean".into(),
            to: "Analytics/Verified".into(),
        },
        AssetAction::Candidates {
            status: "all".into(),
            limit: 20,
        },
        AssetAction::DismissCandidate {
            path: csv.to_string_lossy().to_string(),
        },
        AssetAction::Objects {
            asset_id: "dataset://fs/cli-events".into(),
            prefix: None,
            limit: 20,
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: Commands::Asset {
                    action: online_action,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online `chaosfold asset access` on an unknown/invalid asset or subpath MUST return Err (non-zero CLI exit)!
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Asset {
            action: AssetAction::Access {
                asset_id: "dataset://fs/nonexistent".into(),
                subpath: Some("v99".into()),
                materialize: false,
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}


#[tokio::test]
async fn cli_cache_and_data_plane_offline_and_online() {
    use kernel_cli::{CacheAction, DataPlaneAction};
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig};

    let home = short_tempdir();

    // Offline cache & data-plane commands
    for cmd in [
        Commands::Cache {
            action: CacheAction::Status,
        },
        Commands::Cache {
            action: CacheAction::Pin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Unpin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Prune {
                force_unpinned: true,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Status,
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: true,
                tables_only: false,
                rekey: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: true,
                rekey: false,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }
    // `--rekey` against local-only data_plane must fail cleanly rather than silently reporting skipped
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: true,
                rekey: true,
            },
        },
    })
    .await
    .is_err());

    // Online paths against live daemon over UDS
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let uds = UdsClient::new(home.path());
    for _ in 0..400 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    for cmd in [
        Commands::Cache {
            action: CacheAction::Status,
        },
        Commands::Cache {
            action: CacheAction::Pin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Unpin {
                target: "ck_demo".into(),
            },
        },
        Commands::Cache {
            action: CacheAction::Prune {
                force_unpinned: false,
            },
        },
        Commands::DataPlane {
            action: DataPlaneAction::Status,
        },
        Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online data-plane sync error propagation (400 when opendal mount is missing creds)
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "bad_dp".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "b".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "bad_dp".into(),
        ..Default::default()
    };
    cfg.save(home.path()).unwrap();
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::DataPlane {
            action: DataPlaneAction::Sync {
                transcripts_only: false,
                tables_only: false,
                rekey: false,
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}


#[tokio::test]
async fn cli_query_catalog_sql_and_materialize_offline_and_online() {
    use kernel_cli::QueryAction;

    let home = short_tempdir();

    // Offline query catalog, sql, materialize (with and without min_rows)
    for cmd in [
        Commands::Query {
            action: QueryAction::Catalog,
        },
        Commands::Query {
            action: QueryAction::Sql {
                sql: "SELECT 1 AS a, 'ok' AS status".into(),
                limit: 10,
                engine: None,
                assets: vec![],
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT 1 AS a".into(),
                slug: Some("cli_mat_off".into()),
                title: Some("CLI Mat Off".into()),
                virtual_path: Some("Crystallized/CLI".into()),
                min_rows: Some(1),
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT 2 AS b".into(),
                slug: Some("cli_mat_draft".into()),
                title: None,
                virtual_path: None,
                min_rows: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online query subcommands against live daemon over UDS
    let home_str = home.path().to_string_lossy().to_string();
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", &home_str, "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let uds = UdsClient::new(home.path());
    for _ in 0..400 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    for cmd in [
        Commands::Query {
            action: QueryAction::Catalog,
        },
        Commands::Query {
            action: QueryAction::Sql {
                sql: "SELECT a FROM cli_mat_off".into(),
                limit: 10,
                engine: Some("datafusion".into()),
                assets: vec![],
            },
        },
        Commands::Query {
            action: QueryAction::Materialize {
                sql: "SELECT a FROM cli_mat_off".into(),
                slug: Some("cli_mat_on".into()),
                title: Some("CLI Mat On".into()),
                virtual_path: None,
                min_rows: Some(1),
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home.path().to_path_buf()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Online error propagation (DROP denied by SQL sandbox)
    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Query {
            action: QueryAction::Sql {
                sql: "DROP TABLE cli_mat_off".into(),
                limit: 10,
                engine: None,
                assets: vec![],
            },
        },
    })
    .await
    .is_err());

    assert!(run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
            session_id: None,
        command: Commands::Query {
            action: QueryAction::Materialize {
                sql: "DROP TABLE cli_mat_off".into(),
                slug: None,
                title: None,
                virtual_path: None,
                min_rows: None,
            },
        },
    })
    .await
    .is_err());

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}


#[tokio::test]
async fn cli_first_full_agent_parity_and_cwd_stop_hook_clear() {
    let home = short_tempdir();
    let work = short_tempdir();
    let home_path = home.path().to_path_buf();

    // 1. Offline error branches for daemon-only Asset & Dream subcommands
    for cmd in [
        Commands::Asset {
            action: AssetAction::Register {
                source_url: "file:///tmp/x.csv".into(),
                uri: None,
                title: None,
                description: None,
                virtual_path: None,
                when_to_use: None,
                link_memories: vec![],
                inline_bundle: false,
                scope: None,
                json_stdin: false,
            },
        },
        Commands::Dream {
            action: DreamAction::ReadTranscript {
                session_id: "s1".into(),
                from_turn: 0,
                limit: 10,
            },
        },
    ] {
        assert!(run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: cmd,
        })
        .await
        .is_err());
    }

    // 2. Boot a real live daemon over UDS
    let mut daemon_child = Command::new(cli_bin())
        .args(["--home", home.path().to_str().unwrap(), "daemon", "--http-port", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let client = UdsClient::new(home.path());
    for _ in 0..400 {
        if client.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(client.healthz().await);

    // Prepare local files for zero-copy --file / --body-file / --state-file / --details-file
    let body_file = work.path().join("mem_body.md");
    fs::write(&body_file, "# CLI First Rule\nAlways prefer --file for large docs.").unwrap();
    let state_file = work.path().join("ws_state.md");
    fs::write(&state_file, "# Goal\nCLI-first parity\n# Status\nIn progress.").unwrap();
    let ref_file = work.path().join("report.md");
    fs::write(&ref_file, "# Full Report\nZero-copy attached from disk.").unwrap();
    let details_file = work.path().join("details.md");
    fs::write(&details_file, "Detailed notes from file.").unwrap();
    let csv_file = work.path().join("events.csv");
    fs::write(&csv_file, "service,p99_ms\nSVC.1001,100.5\n").unwrap();

    // 3. Memory commands: upsert (--body-file + all metadata) -> get -> feedback -> 404 error
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Upsert {
                    key: "cli.first-rule".into(),
                    title: Some("CLI First Rule".into()),
                    description: Some("CLI-first memory test".into()),
                    body: None,
                    body_file: Some(body_file.clone()),
                    scope_id: Some("personal".into()),
                    layer: Some("procedural".into()),
                    status: Some("active".into()),
                    freshness: Some("workflow".into()),
                    init: Some(true),
                    pattern_key: Some("cli.first".into()),
                    tags: vec!["cli".into()],
                    aliases: vec!["cli-first".into()],
                    related_files: vec!["crates/cli/src/agent_cmds.rs".into()],
                    related_symbols: vec!["call_daemon_json".into()],
                    parents: vec![],
                    load_next: vec![],
                    related: vec![],
                    promote_learnings: vec!["lrn_cli_demo".into()],
                    expected_revision: None,
                    json_stdin: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Child memory attached via --parent + --load-next + --related + conceptual freshness, plus `chaosfold memory orphans`
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("agy-cli-first-test".into()),
            command: Commands::Memory {
                action: MemoryAction::Upsert {
                    key: "cli.child-conceptual".into(),
                    title: Some("CLI Child Conceptual".into()),
                    description: Some("Conceptual model attached to cli.first-rule".into()),
                    body: Some("Conceptual mental model for recall test.".into()),
                    body_file: None,
                    scope_id: Some("personal".into()),
                    layer: Some("detailed".into()),
                    status: Some("active".into()),
                    freshness: Some("conceptual".into()),
                    init: Some(false),
                    pattern_key: None,
                    tags: vec![],
                    aliases: vec![],
                    related_files: vec![],
                    related_symbols: vec![],
                    parents: vec!["cli.first-rule".into()],
                    load_next: vec!["cli.leaf-target".into()],
                    related: vec!["cli.first-rule".into()],
                    promote_learnings: vec![],
                    expected_revision: None,
                    json_stdin: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Orphans { scope: None },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Orphans {
                    scope: Some("all".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Offline `chaosfold locate` hitting conceptual memory records recalled_conceptual_keys on session
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("agy-cli-first-test".into()),
            command: Commands::Locate {
                query: Some("Conceptual mental model".into()),
                file: None,
                symbol: None,
                pattern_key: None,
                asset_uri: None,
                scopes: vec!["memories".into()],
                project_scope: Some("all".into()),
                from: None,
                to: None,
                tz_offset: None,
                limit: 5,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Get {
                    id_or_key: "cli.first-rule".into(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home_path.clone()),
        space: None,
            session_id: None,
        command: Commands::Memory {
            action: MemoryAction::Get {
                id_or_key: "missing.key.xyz".into(),
            },
        },
    })
    .await
    .is_err());

    let (_, nav_v) = client
        .request(http::Method::POST, "/api/v1/memories/navigate", Some(json!({})), None, None)
        .await
        .unwrap();
    let trace_id = nav_v["trace_id"].as_str().unwrap().to_string();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Memory {
                action: MemoryAction::Feedback {
                    trace_id,
                    outcome: "helpful".into(),
                    notes: Some("CLI feedback worked".into()),
                    keys: vec!["cli.test.key".into()],
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. Workstream commands (all 10 actions) + Stop-hook clearing verification (auto-detected host session or X-Kernel-Cwd fallback)
    let cur_dir = std::env::current_dir().unwrap().to_string_lossy().to_string();
    let hook_sid = kernel_cli::agent_cmds::resolve_cli_session_id(None)
        .unwrap_or_else(|| "agy-cli-first-test".into());
    let _ = client
        .request(
            http::Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "post_tool_use",
                "session_id": hook_sid,
                "cwd": cur_dir,
                "touched_target": "crates/cli/src/lib.rs",
                "is_read_only": false
            })),
            None,
            None,
        )
        .await
        .unwrap();

    for ws_act in [
        WsAction::Create {
            slug: "cli-first-ws".into(),
            title: Some("CLI First WS".into()),
            goal: Some("Verify full CLI-first workflow".into()),
            state: None,
            state_file: Some(state_file.clone()),
            status: None,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_cautions: vec!["Check baseline first".into()],
            add_assets: vec![],
            pin: true,
            scope: Some("personal".into()),
            json_stdin: false,
        },
        WsAction::Unpin {
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Pin {
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Update {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: None,
            pin: false,
            unpin: true,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: false,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        },
        WsAction::Status {
            slug: None,
            scope: Some("all".into()),
            cwd: Some(cur_dir.clone()),
        },
        WsAction::Get {
            slug: Some("cli-first-ws".into()),
            scope: Some("all".into()),
        },
        WsAction::Dag {
            slug: Some("cli-first-ws".into()),
            scope: Some("all".into()),
        },
        WsAction::List {
            status: Some("active".into()),
            scope: Some("all".into()),
        },
        WsAction::Bind {
            slug: "cli-first-ws".into(),
        },
        WsAction::Update {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: Some("done".into()),
            pin: false,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: true,
            complete_open_todos: false,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        },
        WsAction::Update {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: None,
            state_file: None,
            status: Some("done".into()),
            pin: false,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: true,
            add_cautions: vec![],
            remove_cautions: vec![],
            add_assets: vec![],
            remove_assets: vec![],
            decisions: vec![],
            blockers: vec![],
            next_steps: vec![],
            open_questions: vec![],
            touched_files: vec![],
            expected_revision: None,
            json_stdin: false,
        },
        WsAction::Bind {
            slug: "cli-first-ws".into(),
        },
        WsAction::Update {
            slug: Some("cli-first-ws".into()),
            title: None,
            goal: None,
            state: Some("# Updated\nCleared Stop hook via X-Kernel-Cwd.".into()),
            state_file: None,
            status: Some("active".into()),
            pin: true,
            unpin: false,
            parent: None,
            parent_todo: None,
            depends_on: vec![],
            add_depends_on: vec![],
            remove_depends_on: vec![],
            cancel_open_todos: false,
            complete_open_todos: false,
            add_cautions: vec!["Keep coverage 100%".into()],
            remove_cautions: vec!["Check baseline".into()],
            add_assets: vec![],
            remove_assets: vec!["asset://nonexistent/noop".into()],
            decisions: vec!["Adopt CLI-first".into()],
            blockers: vec![],
            next_steps: vec!["Ship release".into()],
            open_questions: vec![],
            touched_files: vec!["crates/cli/src/agent_cmds.rs".into()],
            expected_revision: None,
            json_stdin: false,
        },
        WsAction::AddRef {
            slug: "cli-first-ws".into(),
            ref_name: "report.md".into(),
            description: Some("Disk report".into()),
            content: None,
            file: Some(ref_file.clone()),
        },
        WsAction::SearchRefs {
            slug: Some("cli-first-ws".into()),
            query: Some("report".into()),
        },
        WsAction::GetRef {
            ref_name: "report.md".into(),
            slug: Some("cli-first-ws".into()),
        },
        WsAction::Compact {
            slug: Some("cli-first-ws".into()),
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
            session_id: None,
                command: Commands::Ws { action: ws_act },
            })
            .await
            .unwrap(),
            0
        );
    }

    // Stop hook for `hook_sid` MUST now have 0 touched_count!
    let (_, stop_v) = client
        .request(
            http::Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": hook_sid,
                "cwd": cur_dir
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(stop_v["touched_count"], 0);
    assert!(stop_v["reminder"].is_null());

    // 5. Todo, Timeline, Learning, Reflection, Eval Get/Update, Asset Register/Describe/Discover/Access/Refresh, Dream Complete/Read/Search
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Todo {
                action: TodoAction::Create {
                    title: "Ship CLI first".into(),
                    description: Some("End-to-end verified".into()),
                    workstream: Some("cli-first-ws".into()),
                    priority: Some(1),
                    status: Some("open".into()),
                    blocker_reason: None,
                    due_at: None,
                    tags: vec!["cli".into()],
                    scope: Some("personal".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let (_, todos_v) = client
        .request(
            http::Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "list", "scope": "all" })),
            None,
            None,
        )
        .await
        .unwrap();
    let todo_id = todos_v["todos"][0]["id"].as_str().unwrap().to_string();
    for cmd in [
        Commands::Todo {
            action: TodoAction::List {
                workstream: None,
                status: Some("open".into()),
                scope: Some("all".into()),
            },
        },
        Commands::Todo {
            action: TodoAction::Get {
                id: todo_id.clone(),
            },
        },
        Commands::Todo {
            action: TodoAction::Update {
                id: todo_id.clone(),
                title: None,
                description: None,
                workstream: Some("cli-first-ws".into()),
                clear_workstream: false,
                status: Some("done".into()),
                priority: Some(0),
                blocker_reason: None,
                due_at: None,
                tags: vec!["shipped".into()],
                scope: Some("project:github.com/example/demo-app".into()),
                expected_revision: None,
            },
        },
        Commands::Todo {
            action: TodoAction::Update {
                id: todo_id.clone(),
                title: None,
                description: None,
                workstream: None,
                clear_workstream: true,
                status: None,
                priority: None,
                blocker_reason: None,
                due_at: None,
                tags: vec![],
                scope: None,
                expected_revision: None,
            },
        },
        Commands::Todo {
            action: TodoAction::Delete {
                id: todo_id.clone(),
            },
        },
        Commands::Timeline {
            action: TimelineAction::Log {
                summary: "Shipped CLI-first".into(),
                details: None,
                details_file: Some(details_file.clone()),
                kind: "milestone".into(),
                commit_sha: Some("abc1234".into()),
                workstream: Some("cli-first-ws".into()),
                todo_id: Some(todo_id),
                files: vec!["crates/cli/src/agent_cmds.rs".into()],
                scope_id: Some("personal".into()),
                no_workstream: true,
            },
        },
        Commands::Session {
            action: kernel_cli::SessionAction::Ack {
                reason: Some("casual Q&A acknowledged".into()),
            },
        },
        Commands::Session {
            action: kernel_cli::SessionAction::Ack { reason: None },
        },
        Commands::Learning {
            action: LearningAction::Capture {
                summary: "CLI-first eliminates MCP schema cache drift".into(),
                details: None,
                details_file: Some(details_file.clone()),
                learning_type: "best-practice".into(),
                why: Some("Transferable architecture lesson".into()),
                pattern_key: Some("cli.first".into()),
                workstream: Some("cli-first-ws".into()),
                scope_id: Some("personal".into()),
                related_files: vec!["crates/cli/src/agent_cmds.rs".into()],
                suggested_targets: vec!["cli.first-rule".into()],
            },
        },
        Commands::Reflect {
            action: ReflectAction::Scan,
        },
        Commands::Reflect {
            action: ReflectAction::List {
                status: None,
                limit: 20,
            },
        },
        Commands::Eval {
            action: EvalAction::Record {
                case_id: "cli-first-eval".into(),
                question: "How should large docs be attached?".into(),
                answer: "Use --file".into(),
                required_facts: vec!["--file".into()],
                forbidden_facts: vec![],
                source_memory_ids: vec!["cli.first-rule".into()],
                tags: vec!["cli".into()],
                status: Some("active".into()),
                scope: Some("personal".into()),
            },
        },
        Commands::Eval {
            action: EvalAction::Get {
                case_id: "cli-first-eval".into(),
            },
        },
        Commands::Eval {
            action: EvalAction::Update {
                case_id: "cli-first-eval".into(),
                question: None,
                answer: Some("Always prefer --file for large docs.".into()),
                required_facts: vec!["--file".into()],
                forbidden_facts: vec![],
                retire_claims: vec![],
                source_memory_ids: vec!["cli.first-rule".into()],
                tags: vec!["cli".into()],
                status: Some("active".into()),
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Register {
                source_url: format!("file://{}", csv_file.display()),
                uri: Some("dataset://cli/events".into()),
                title: Some("CLI Events CSV".into()),
                description: Some("Registered via chaosfold asset register".into()),
                virtual_path: Some("Analytics/Events".into()),
                when_to_use: Some("Test CLI asset register".into()),
                link_memories: vec!["cli.first-rule".into()],
                inline_bundle: false,
                scope: None,
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Describe {
                asset_id: "dataset://cli/events".into(),
                title: None,
                description: Some("Updated via chaosfold asset describe".into()),
                virtual_path: Some("Analytics/Events".into()),
                when_to_use: Some("Updated guidance".into()),
                access_recipe: Some("SELECT * FROM events".into()),
                link_memories: vec![],
                json_stdin: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Discover {
                query: Some("Events".into()),
                kind: None,
                include_skills: false,
                include_inactive: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Disable {
                asset_id: "dataset://cli/events".into(),
                reason: Some("paused for backfill".into()),
            },
        },
        Commands::Asset {
            action: AssetAction::Discover {
                query: Some("Events".into()),
                kind: None,
                include_skills: false,
                include_inactive: true,
            },
        },
        Commands::Asset {
            action: AssetAction::Deprecate {
                asset_id: "dataset://cli/events".into(),
                reason: Some("superseded".into()),
                replaced_by: Some("dataset://cli/events-v2".into()),
            },
        },
        Commands::Asset {
            action: AssetAction::Enable {
                asset_id: "dataset://cli/events".into(),
            },
        },
        Commands::Asset {
            action: AssetAction::Access {
                asset_id: "dataset://cli/events".into(),
                subpath: None,
                materialize: false,
            },
        },
        Commands::Asset {
            action: AssetAction::Refresh {
                asset_id: "dataset://cli/events".into(),
            },
        },
        Commands::Memory {
            action: MemoryAction::Rebalance {
                dry_run: true,
                scope: Some("personal".into()),
                plan_stdin: false,
            },
        },
        Commands::Dream {
            action: DreamAction::Probe,
        },
        Commands::Dream {
            action: DreamAction::SearchTranscripts {
                query: "hello".into(),
                limit: 5,
            },
        },
        Commands::Dream {
            action: DreamAction::ReadTranscript {
                session_id: "missing_ses".into(),
                from_turn: 0,
                limit: 10,
            },
        },
        Commands::Dream {
            action: DreamAction::Complete {
                run_id: Some("missing_run".into()),
                notes: Some("noop".into()),
                json_stdin: false,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
            session_id: None,
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    let (_, lrns_v) = client
        .request(http::Method::GET, "/api/v1/learnings?limit=5", None, None, None)
        .await
        .unwrap();
    let lrn_id = lrns_v["learnings"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Learning {
                action: LearningAction::Get { id: lrn_id },
            },
        })
        .await
        .unwrap(),
        0
    );

    let create_prop = |alias: &str| {
        let mut c = Command::new(cli_bin())
            .env("CHAOSFOLD_SESSION_ID", "ses_cli_env")
            .args([
                "--home",
                home.path().to_str().unwrap(),
                "reflect",
                "create",
                "--json-stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = json!({
            "kind": "add_alias",
            "title": format!("Add alias {}", alias),
            "target_memory_key": "cli.first-rule",
            "rationale": "CLI reflection test",
            "payload": { "alias": alias }
        });
        c.stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        v["proposal"]["id"].as_str().unwrap().to_string()
    };
    let p_apply = create_prop("cli-alias-apply");
    let p_reject = create_prop("cli-alias-reject");
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Reflect {
                action: ReflectAction::Apply { id: p_apply },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Reflect {
                action: ReflectAction::Reject {
                    id: p_reject,
                    archive_sources: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let p_reject_archive = create_prop("cli-alias-reject-archive");
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Reflect {
                action: ReflectAction::Reject {
                    id: p_reject_archive,
                    archive_sources: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Learning {
                action: LearningAction::List {
                    status: "inbox".into(),
                    learning_type: Some("correction".into()),
                    query: Some("cli".into()),
                    workstream: Some("cli-ws".into()),
                    scope: Some("all".into()),
                    limit: 20,
                    offset: 0,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Learning {
                action: LearningAction::List {
                    status: "inbox".into(),
                    learning_type: None,
                    query: None,
                    workstream: None,
                    scope: None,
                    limit: 20,
                    offset: 0,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Learning {
                action: LearningAction::Archive {
                    ids: vec![],
                    learning_type: Some("observation".into()),
                    before: Some("30d".into()),
                    dl_prefix: Some("DL-".into()),
                    status: Some("inbox".into()),
                    scope: Some("all".into()),
                    dry_run: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 9. Daily CLI commands (note, list, get, sync-transcripts) & Locate date filters
    let note_file = home_path.join("daily-summary.md");
    fs::write(&note_file, "Shipped Daily Episodic Log").unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Note {
                    date: "2026-01-14".into(),
                    headline: Some("Wednesday milestone".into()),
                    summary: None,
                    summary_file: Some(note_file.clone()),
                    notes: Some("Personal note".into()),
                    notes_file: None,
                    highlights: vec!["Added Daily tab".into()],
                    tags: vec!["daily".into()],
                    scope_id: Some("personal".into()),
                    tz_offset: Some(120),
                    json_stdin: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::List {
                    days: 14,
                    from: Some("2026-01-06".into()),
                    to: Some("2026-01-18".into()),
                    tz_offset: Some(-300),
                    scope: Some("all".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::List {
                    days: 7,
                    from: None,
                    to: None,
                    tz_offset: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Note {
                    date: "2026-01-15".into(),
                    headline: Some("Minimal note".into()),
                    summary: None,
                    summary_file: None,
                    notes: None,
                    notes_file: None,
                    highlights: vec![],
                    tags: vec![],
                    scope_id: None,
                    tz_offset: None,
                    json_stdin: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Get {
                    date: "2026-01-14".into(),
                    to: None,
                    tz_offset: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::Get {
                    date: "2026-01-14".into(),
                    to: Some("2026-01-16".into()),
                    tz_offset: Some(330),
                    scope: Some("all".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let brain_dir = home_path.join("fake-brain");
    let conv_log = brain_dir.join("conv-cli-1/.system_generated/logs/transcript.jsonl");
    fs::create_dir_all(conv_log.parent().unwrap()).unwrap();
    fs::write(
        &conv_log,
        format!(
            "{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-14T05:00:00Z","content":"<USER_REQUEST>\nLast Wednesday cache discussion\n</USER_REQUEST>"})
        ),
    )
    .unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: None,
            command: Commands::Daily {
                action: kernel_cli::DailyAction::SyncTranscripts {
                    brain_dir: Some(brain_dir.to_string_lossy().to_string()),
                    codex_sessions_dir: None,
                    claude_projects_dir: None,
                    cursor_projects_dir: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Exercise Locate date-filter branches: from-only, to-only, and blank whitespace
    for (f, t) in [
        (Some("2026-01-14".into()), None),
        (None, Some("2026-01-18".into())),
        (Some("   ".into()), Some("   ".into())),
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
            session_id: None,
                command: Commands::Locate {
                    query: Some("CLI".into()),
                    file: None,
                    symbol: None,
                    pattern_key: None,
                    asset_uri: None,
                    scopes: vec!["all".into()],
                    project_scope: None,
                    from: f,
                    to: t,
                    tz_offset: Some(0),
                    limit: 5,
                },
            })
            .await
            .unwrap(),
            0
        );
    }

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}

#[test]
fn write_line_safe_ignores_broken_pipe_and_propagates_other_io_errors() {
    struct FailWriter(std::io::ErrorKind);
    impl std::io::Write for FailWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(self.0, "simulated"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut ok_buf = Vec::new();
    kernel_cli::write_line_safe(&mut ok_buf, "hello").unwrap();
    assert_eq!(String::from_utf8(ok_buf).unwrap(), "hello\n");

    let mut bp = FailWriter(std::io::ErrorKind::BrokenPipe);
    kernel_cli::write_line_safe(&mut bp, "truncated").unwrap();

    let mut perm = FailWriter(std::io::ErrorKind::PermissionDenied);
    assert!(kernel_cli::write_line_safe(&mut perm, "boom").is_err());
}

#[tokio::test]
async fn cli_namespace_init_list_resolve_sync_and_isolation_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("cf-home");
    let mem_dir = tmp.path().join("corp-mem");
    let data_dir = tmp.path().join("corp-data");
    let corp_repo = tmp.path().join("work-corp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&corp_repo).unwrap();

    // 1. chaosfold ns init creates a split-directory namespace with git_remote + local path rules
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "corp".into(),
                    label: Some("Corp Vault".into()),
                    root_dir: Some(tmp.path().join("unused-root").to_string_lossy().to_string()),
                    memory_dir: Some(mem_dir.to_string_lossy().to_string()),
                    data_dir: Some(data_dir.to_string_lossy().to_string()),
                    credentials_file: Some("corp-creds.toml".into()),
                    git_remotes: vec!["git.example.com/ai".into()],
                    paths: vec![corp_repo.to_string_lossy().to_string()],
                    priority: 10,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Invalid namespace ID and colliding memory_dir are rejected
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Init {
                name: "default".into(),
                label: None,
                root_dir: None,
                memory_dir: None,
                data_dir: None,
                credentials_file: None,
                git_remotes: vec![],
                paths: vec![],
                priority: 0,
            },
        },
    })
    .await
    .is_err());
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Init {
                name: "dup".into(),
                label: None,
                root_dir: None,
                memory_dir: Some(mem_dir.to_string_lossy().to_string()),
                data_dir: None,
                credentials_file: None,
                git_remotes: vec![],
                paths: vec![],
                priority: 0,
            },
        },
    })
    .await
    .is_err());

    // Also test root_dir-only init (memory_dir = None), unknown --ns on offline list/resolve/hook
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "simple".into(),
                    label: None,
                    root_dir: Some(tmp.path().join("simple-root").to_string_lossy().to_string()),
                    memory_dir: None,
                    data_dir: None,
                    credentials_file: None,
                    git_remotes: vec![],
                    paths: vec![],
                    priority: 0,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("ghost".into()),
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: Some("ghost".into()),
            session_id: None,
        command: Commands::Space {
            action: kernel_cli::SpaceAction::Resolve {
                path: corp_repo.clone(),
            },
        },
    })
    .await
    .is_err());
    // Hook with unknown --ns via subprocess (clean piped stdin, fails open to default)
    let dir_hook_fail = short_tempdir();
    fs::write(dir_hook_fail.path().join("run"), "not-a-dir").unwrap();
    let mut ghost_hook = Command::new(cli_bin())
        .args([
            "--home",
            dir_hook_fail.path().to_str().unwrap(),
            "--ns",
            "ghost",
            "hook",
            "antigravity",
            "session-start",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    ghost_hook.stdin.as_mut().unwrap().write_all(b"{}").unwrap();
    let ghost_out = ghost_hook.wait_with_output().unwrap();
    assert!(ghost_out.status.success());

    // 2. Offline ns list, ns resolve, status, sync init/status/keygen/disable, doctor on --ns corp
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Resolve {
                    path: corp_repo.clone(),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Status,
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Init {
                    git: "https://git.example.com/me/sync.git".into(),
                    branch: "main".into(),
                    interval: 60,
                    encrypt: true,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(mem_dir.join("sync.key").exists());
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Status,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Disable,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Doctor,
        })
        .await
        .unwrap(),
        0
    );

    // 3. Online daemon: verify ns list, ui --ns corp, and memory upsert isolated to corp
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h_srv = home.clone();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = kernel_uds::UdsClient::new(&home);
    for _ in 0..40 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::List,
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp".into()),
            session_id: None,
            command: Commands::Ui {
            open: false,
            host: None,
        },
        })
        .await
        .unwrap(),
        0
    );
    // Explicit unknown namespace fails cleanly instead of falling back
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: Some("ghost".into()),
            session_id: None,
        command: Commands::Status,
    })
    .await
    .is_err());

    let _ = tx.send(());
    let _ = srv.await;
}

#[tokio::test]
async fn cli_sync_init_opendal_default_and_named_namespace_lifecycle() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let bucket_def = tmp.path().join("bucket-def");
    let bucket_ns = tmp.path().join("bucket-ns");
    std::fs::create_dir_all(&bucket_def).unwrap();
    std::fs::create_dir_all(&bucket_ns).unwrap();

    // 1. Default namespace: unencrypted init-opendal with immediate initial sync
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_def.to_string_lossy().to_string(),
                    interval: 45,
                    encrypt: false,
                    key_file: None,
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(bucket_def.join("meta/manifest.json").is_file());

    // 2. Named namespace: encrypted init-opendal auto-generating key, then reusing shared key
    let ns_dir = tmp.path().join("corp-ns");
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Space {
                action: kernel_cli::SpaceAction::Init {
                    name: "corp-work".into(),
                    root_dir: Some(ns_dir.to_string_lossy().to_string()),
                    memory_dir: None,
                    data_dir: None,
                    credentials_file: None,
                    git_remotes: vec!["*git.corp.example*".into()],
                    paths: vec![],
                    label: Some("Corp Work".into()),
                    priority: 0,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp-work".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_ns.to_string_lossy().to_string(),
                    interval: 60,
                    encrypt: true,
                    key_file: None,
                    no_initial_sync: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let generated_key = ns_dir.join("sync.key");
    assert!(generated_key.is_file());

    // Re-init with explicit shared key_file & live sync
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: Some("corp-work".into()),
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::InitOpendal {
                    mount: String::new(),
                    provider: "fs".into(),
                    bucket: String::new(),
                    region: String::new(),
                    endpoint: String::new(),
                    root: bucket_ns.to_string_lossy().to_string(),
                    interval: 60,
                    encrypt: true,
                    key_file: Some(generated_key.to_string_lossy().to_string()),
                    no_initial_sync: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert!(bucket_ns.join("meta/manifest.json").is_file());

    // 3. Single-string Base64 config export (raw + --json + --passphrase) & import onto new Mac home
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Export {
                    passphrase: None,
                    json: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Export {
                    passphrase: Some("mig-pw".into()),
                    json: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    let exported =
        kernel_sync::bundle::export_config_bundle(&home, Some("mig-pw")).unwrap();
    let new_mac_home = tmp.path().join("new-mac-home");
    // Missing bundle arg fails cleanly
    assert!(run_cli(Cli {
        home: Some(new_mac_home.clone()),
        space: None,
        session_id: None,
        command: Commands::Config {
            action: kernel_cli::ConfigAction::Import {
                bundle: None,
                file: None,
                passphrase: None,
                force: false,
                device_label: None,
            },
        },
    })
    .await
    .is_err());
    // Import single Base64 token directly as CLI positional arg
    assert_eq!(
        run_cli(Cli {
            home: Some(new_mac_home.clone()),
            space: None,
            session_id: None,
            command: Commands::Config {
                action: kernel_cli::ConfigAction::Import {
                    bundle: Some(exported.bundle),
                    file: None,
                    passphrase: Some("mig-pw".into()),
                    force: true,
                    device_label: Some("workstation-2".into()),
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        kernel_core::config::Config::load_or_default(&new_mac_home).device_label,
        "workstation-2"
    );

    // 4. Offline & online `chaosfold sync compact` (remote OpenDAL + --local-only + error propagation)
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: false,
                    prune_now: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: true,
                    prune_now: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // Online daemon compact (ok + bad-backend 400 error branch)
    let (tx_c, rx_c) = tokio::sync::oneshot::channel::<()>();
    let h_c = home.clone();
    let srv_c = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_c, Some(0), None, async move {
            let _ = rx_c.await;
        })
        .await;
    });
    let uds_c = kernel_uds::UdsClient::new(&home);
    for _ in 0..40 {
        if uds_c.healthz().await {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        run_cli(Cli {
            home: Some(home.clone()),
            space: None,
            session_id: None,
            command: Commands::Sync {
                action: kernel_cli::SyncAction::Compact {
                    local_only: false,
                    prune_now: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
    // Corrupt sync.backend -> daemon returns 400 -> run_sync_compact bails cleanly
    let mut bad_cfg = kernel_core::config::Config::load_or_default(&home);
    bad_cfg.sync.enabled = true;
    bad_cfg.sync.backend = "unsupported-xyz".into();
    bad_cfg.save(&home).unwrap();
    assert!(run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Sync {
            action: kernel_cli::SyncAction::Compact {
                local_only: false,
                prune_now: false,
            },
        },
    })
    .await
    .is_err());
    let _ = tx_c.send(());
    let _ = srv_c.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_skill_and_data_commands_roundtrip() {
    let (_, utf8_in, b64_none) = kernel_cli::read_data_put_input(
        false,
        None,
        &mut std::io::Cursor::new(b"{\"svc\":\"api\"}\n"),
    )
    .unwrap();
    assert_eq!(utf8_in.as_deref(), Some("{\"svc\":\"api\"}\n"));
    assert!(b64_none.is_none());

    let (_, txt_none, b64_in) = kernel_cli::read_data_put_input(
        false,
        Some(PathBuf::from("-")),
        &mut std::io::Cursor::new(&[0xff, 0x00, 0xfe]),
    )
    .unwrap();
    assert!(txt_none.is_none());
    assert!(b64_in.is_some());

    let home = tempfile::tempdir().unwrap();
    let home_path = home.path().to_path_buf();

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h_srv = home_path.clone();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = UdsClient::new(&home_path);
    for _ in 0..80 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    // 1. Bind a workstream for this session
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("ses-cli-sd".into()),
            command: Commands::Ws {
                action: kernel_cli::WsAction::Create {
                    slug: "cli-metrics".into(),
                    title: Some("CLI Metrics".into()),
                    goal: Some("Test skill & data CLI".into()),
                    state: None,
                    state_file: None,
                    status: None,
                    parent: None,
                    parent_todo: None,
                    depends_on: vec![],
                    add_cautions: vec![],
                    add_assets: vec![],
                    pin: false,
                    scope: None,
                    json_stdin: false,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 2. `chaosfold skill save | ls | inspect | use (--path-only & subpath) | push`
    let sk_dir = home.path().join("cli-skill");
    fs::create_dir_all(sk_dir.join("scripts")).unwrap();
    fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: CLI Skill\ndescription: Portable skill via CLI\n---\n# CLI Skill\n",
    )
    .unwrap();
    fs::write(sk_dir.join("scripts/run.sh"), "#!/usr/bin/env bash\necho hi\n").unwrap();

    for cmd in [
        Commands::Skill {
            action: kernel_cli::SkillAction::Save {
                path: sk_dir.clone(),
                slug: Some("cli-skill".into()),
                uri: None,
                title: None,
                description: None,
                when_to_use: None,
                link_memories: vec![],
                detach_host: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Ls {
                query: None,
                scope: Some("all".into()),
                limit: 50,
                include_inactive: false,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Inspect {
                target: "cli-skill".into(),
                file: None,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: None,
                path_only: false,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: None,
                path_only: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Use {
                target: "cli-skill".into(),
                subpath: Some("scripts/run.sh".into()),
                path_only: true,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Push {
                target: "cli-skill".into(),
                path: None,
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Push {
                target: "cli-skill".into(),
                path: Some(sk_dir.clone()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Disable {
                target: "cli-skill".into(),
                reason: Some("paused".into()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Ls {
                query: None,
                scope: Some("all".into()),
                limit: 50,
                include_inactive: true,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Deprecate {
                target: "cli-skill".into(),
                reason: Some("replaced by v2".into()),
                replaced_by: Some("skill://workspace/cli-skill-v2".into()),
                scope: None,
            },
        },
        Commands::Skill {
            action: kernel_cli::SkillAction::Enable {
                target: "cli-skill".into(),
                scope: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // 3. `chaosfold data put (--file & --sql) | ls | stat | head | get (--materialize-path) | diff`
    let csv1 = home.path().join("d1.csv");
    let csv2 = home.path().join("d2.csv");
    fs::write(&csv1, "svc,score\nAPI,1.2\nAUTH,1.8\n").unwrap();
    fs::write(&csv2, "svc,score\nAPI,2.1\nAUTH,1.8\nEDGE,2.4\n").unwrap();

    for cmd in [
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/scores".into(),
                file: Some(csv1),
                sql: None,
                format: None,
                pk: vec![],
                title: Some("Scores".into()),
                description: Some("Benchmark scores".into()),
                note: Some("v1".into()),
                derived_from: vec![],
                workstream: None,
                encrypt: false,
                scope: None,
                role: Some("deliverable".into()),
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/scores".into(),
                file: Some(csv2),
                sql: None,
                format: None,
                pk: vec![],
                title: None,
                description: None,
                note: Some("v2".into()),
                derived_from: vec![],
                workstream: None,
                encrypt: false,
                scope: None,
                role: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Put {
                target: "@ws/top_scores".into(),
                file: None,
                sql: Some("SELECT * FROM ws_cli_metrics_scores WHERE score > 2.0".into()),
                format: None,
                pk: vec![],
                title: None,
                description: None,
                note: None,
                derived_from: vec!["data://ws/cli-metrics/scores@v2".into()],
                workstream: None,
                encrypt: false,
                scope: None,
                role: Some("intermediate".into()),
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Ls {
                target: None,
                workstream: None,
                scope: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Stat {
                target: "@ws/scores".into(),
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Head {
                target: "@ws/scores".into(),
                version: Some("v1".into()),
                limit: 10,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Get {
                target: "@ws/scores".into(),
                version: None,
                materialize_path: false,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Get {
                target: "@ws/scores".into(),
                version: Some("v2".into()),
                materialize_path: true,
                workstream: None,
            },
        },
        Commands::Data {
            action: kernel_cli::DataAction::Diff {
                left: "@ws/scores".into(),
                right: None,
                on: vec!["svc".into()],
                workstream: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: cmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    let batch_a = home.path().join("batch_a.csv");
    let batch_b = home.path().join("batch_b.csv");
    fs::write(&batch_a, "k,v\nA,10\nB,20\n").unwrap();
    fs::write(&batch_b, "k,v\nA,10\nB,20\n").unwrap();
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path.clone()),
            space: None,
            session_id: Some("ses-cli-sd".into()),
            command: Commands::Data {
                action: kernel_cli::DataAction::PutBatch {
                    manifest: None,
                    items: vec![
                        format!("@ws/batch_a={}", batch_a.display()),
                        format!("@ws/batch_b={}", batch_b.display()),
                    ],
                    workstream: None,
                    scope: None,
                },
            },
        })
        .await
        .unwrap(),
        0
    );

    // 4. `chaosfold view schema | scaffold | check | put | ls | get | disable | enable | deprecate`
    let view_spec_path = home.path().join("scores_view.json");
    std::fs::write(
        &view_spec_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_v": 1,
            "title": "Scores Monitor",
            "inputs": { "s": "data://ws/cli-metrics/scores" },
            "queries": {
                "main": {
                    "sql": "SELECT svc, score FROM s",
                    "base_coverage": { "input": "s" },
                    "assertions": [
                        { "id": "non_empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                    ]
                }
            },
            "blocks": [
                { "id": "b1", "type": "assertion_banner", "query": "main" },
                { "id": "b2", "type": "data_table", "query": "main", "row_key": "svc",
                  "columns": [{ "key": "svc", "label": "Svc" }, { "key": "score", "label": "Score", "format": "number:2" }] }
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    for vcmd in [
        Commands::View {
            action: kernel_cli::ViewAction::Schema { example: true },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Scaffold {
                targets: vec!["@ws/scores".into()],
                mount: Some("ws".into()),
                category: Some("Engineering/Scores".into()),
                title: Some("Scaffolded Scores".into()),
                description: Some("Auto-generated draft".into()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Check {
                target: Some("@ws/scores_view".into()),
                file: Some(view_spec_path.clone()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Put {
                target: "@ws/scores_view".into(),
                file: Some(view_spec_path.clone()),
                title: Some("Scores Live View".into()),
                description: Some("Guarded scores table".into()),
                category: Some("Engineering/Scores".into()),
                mount: Some("ws".into()),
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Classify {
                target: Some("@ws/scores_view".into()),
                category: Some("Engineering/Benchmarks".into()),
                plan_stdin: false,
                rename_from: None,
                rename_to: None,
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Check {
                target: Some("@ws/scores_view".into()),
                file: None,
                workstream: None,
                scope: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Ls {
                target: Some("@ws".into()),
                mount: Some("ws".into()),
                workstream: None,
                scope: None,
                include_inactive: false,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Get {
                target: "@ws/scores_view".into(),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Disable {
                target: "@ws/scores_view".into(),
                reason: Some("pause".into()),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Enable {
                target: "@ws/scores_view".into(),
                reason: Some("resume".into()),
                workstream: None,
            },
        },
        Commands::View {
            action: kernel_cli::ViewAction::Deprecate {
                target: "@ws/scores_view".into(),
                reason: Some("done".into()),
                replaced_by: None,
                workstream: None,
            },
        },
    ] {
        assert_eq!(
            run_cli(Cli {
                home: Some(home_path.clone()),
                space: None,
                session_id: Some("ses-cli-sd".into()),
                command: vcmd,
            })
            .await
            .unwrap(),
            0
        );
    }

    // Exercise `chaosfold data put` stdin pipe (both UTF-8 JSONL and binary Parquet via subprocess)
    let pipe_out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "printf '{{\"svc\":\"api\",\"score\":3.1}}\\n' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped --format jsonl",
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        pipe_out.status.success(),
        "stdin put failed: {}",
        String::from_utf8_lossy(&pipe_out.stderr)
    );

    let mat_out = std::process::Command::new(cli_bin())
        .args([
            "--home",
            home_path.to_str().unwrap(),
            "--session-id",
            "ses-cli-sd",
            "data",
            "get",
            "@ws/piped",
            "--materialize-path",
        ])
        .output()
        .unwrap();
    assert!(mat_out.status.success());
    let pq_path = String::from_utf8_lossy(&mat_out.stdout).trim().to_string();

    let bin_pipe = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!(
            "cat '{}' | '{}' --home '{}' --session-id ses-cli-sd data put @ws/piped_bin",
            pq_path,
            cli_bin(),
            home_path.display()
        ))
        .output()
        .unwrap();
    assert!(
        bin_pipe.status.success(),
        "binary stdin put failed: {}",
        String::from_utf8_lossy(&bin_pipe.stderr)
    );

    let _ = tx.send(());
    let _ = srv.await;

    // Offline `chaosfold asset tree` filters out skills when `!include_skills && kind.is_none()`
    assert_eq!(
        run_cli(Cli {
            home: Some(home_path),
            space: None,
            session_id: None,
            command: Commands::Asset {
                action: kernel_cli::AssetAction::Tree {
                    query: None,
                    kind: None,
                    include_skills: false,
                    include_inactive: true,
                },
            },
        })
        .await
        .unwrap(),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ui_host_formatting_and_self_update_full_coverage() {
    use kernel_cli::format_ui_url;
    use kernel_cli::updater::{
        format_bytes, format_download_progress, format_eta, format_human_update_summary,
        format_progress_abort_newline, format_progress_frame, resolve_api_release_url,
        resolve_base_url_override, resolve_default_install_dir, resolve_public_release_prefix,
        resolve_release_repo, resolve_release_token, resolve_target_triple, resolve_user_home,
        restart_updated_daemon, run_self_update_with_env, sha256_file, sha256_hex,
        should_emit_progress, SelfUpdateOptions, SelfUpdateReport, Sha256Hasher,
    };
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    // 1. format_ui_url covers default, bare IPv4, explicit port, IPv6 bare & bracketed, scheme, and named space
    assert_eq!(
        format_ui_url(23653, "tok1", "default", None),
        "http://127.0.0.1:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "corp", Some("   ")),
        "http://127.0.0.1:23653/?token=tok1&space=corp"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("100.64.0.42")),
        "http://100.64.0.42:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("100.64.0.42:9000")),
        "http://100.64.0.42:9000/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "corp", Some("https://node.tail.ts.net/")),
        "https://node.tail.ts.net/?token=tok1&space=corp"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("[fd7a:115c::1]")),
        "http://[fd7a:115c::1]:23653/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("[fd7a:115c::1]:8899")),
        "http://[fd7a:115c::1]:8899/?token=tok1"
    );
    assert_eq!(
        format_ui_url(23653, "tok1", "default", Some("fd7a:115c::1")),
        "http://[fd7a:115c::1]:23653/?token=tok1"
    );

    // 2. sha256_hex & streaming sha256_file NIST test vectors (<56 byte, >=56 byte, >64 KiB multi-chunk, error)
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let sha_tmp = short_tempdir();
    let multi_chunk_path = sha_tmp.path().join("chunked.bin");
    // 70,000 bytes (> 65536 buffer) with non-block-aligned tail tests partial-buffer carry + streaming
    let multi_chunk_bytes: Vec<u8> = (0..70_000usize).map(|i| (i % 251) as u8).collect();
    fs::write(&multi_chunk_path, &multi_chunk_bytes).unwrap();
    assert_eq!(
        sha256_file(&multi_chunk_path).unwrap(),
        sha256_hex(&multi_chunk_bytes)
    );
    let mut inc = Sha256Hasher::new();
    inc.update(b"a");
    inc.update(b"bc");
    let big_tail = vec![b'z'; 70];
    inc.update(&big_tail);
    let mut combined = b"abc".to_vec();
    combined.extend_from_slice(&big_tail);
    assert_eq!(inc.finish(), sha256_hex(&combined));
    assert!(sha256_file(&sha_tmp.path().join("missing.bin")).is_err());

    // 2b. Progress formatting helpers (B/KB/MB, ETA, known vs unknown total, TTY vs non-TTY)
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KB");
    assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    assert_eq!(format_eta(12.4), "12s");
    assert_eq!(format_eta(75.0), "1m15s");
    let prog_known = format_download_progress(5 * 1024 * 1024, Some(10 * 1024 * 1024), 2.0, 10);
    assert!(prog_known.contains("50.0%"));
    assert!(prog_known.contains("ETA 2s"));
    let prog_done = format_download_progress(1024, Some(1024), 0.01, 10);
    assert!(prog_done.contains("100.0%"));
    assert!(prog_done.contains("-- B/s"));
    let prog_unknown = format_download_progress(4096, None, 1.0, 10);
    assert!(prog_unknown.contains("4.0 KB downloaded"));
    assert!(!should_emit_progress(true, 100, Some(1000), 100, 500));
    assert!(should_emit_progress(true, 200, Some(1000), 100, 100));
    assert!(!should_emit_progress(true, 200, Some(1000), 100, 20));
    assert!(should_emit_progress(false, 300, Some(1000), 0, 50));
    assert!(should_emit_progress(false, 10, None, 0, 2500));
    assert!(!should_emit_progress(false, 10, Some(1000), 0, 50));
    assert_eq!(format_progress_frame(true, "bar", false), "\r\x1b[2K  bar");
    assert_eq!(format_progress_frame(true, "bar", true), "\r\x1b[2K  bar\n");
    assert_eq!(format_progress_frame(false, "bar", false), "  bar\n");
    assert_eq!(format_progress_abort_newline(true, true), "\n");
    assert_eq!(format_progress_abort_newline(false, true), "");
    let base_rep = SelfUpdateReport {
        ok: true,
        updated: false,
        up_to_date: true,
        repo: kernel_core::branding::RELEASE_REPO.into(),
        target: "aarch64-apple-darwin".into(),
        current_version: "0.1.0".into(),
        current_git_sha: "abc1234".into(),
        latest_version: "0.1.0".into(),
        latest_tag: "v0.1.0".into(),
        latest_git_sha: "abc1234".into(),
        install_dir: "/tmp/bin".into(),
        daemon_stopped: false,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        hooks_changed_hosts: Vec::new(),
        elapsed_secs: 1.2,
    };
    assert!(format_human_update_summary(&base_rep).contains("already up to date"));
    assert!(kernel_cli::updater::format_human_update_summary_with_color(&base_rep, true)
        .contains("\x1b[1;32m✓\x1b[0m"));
    let avail_rep = SelfUpdateReport {
        up_to_date: false,
        latest_version: "0.2.0".into(),
        latest_tag: "v0.2.0".into(),
        latest_git_sha: "def5678".into(),
        ..base_rep.clone()
    };
    assert!(format_human_update_summary(&avail_rep).contains("Update available:"));
    let upd_restarted = SelfUpdateReport {
        updated: true,
        daemon_stopped: true,
        daemon_restarted: true,
        refreshed_hosts: vec!["antigravity".into(), "codex".into()],
        hooks_changed_hosts: Vec::new(),
        ..avail_rep.clone()
    };
    let s1 = format_human_update_summary(&upd_restarted);
    assert!(s1.contains("Daemon: restarted") && s1.contains("antigravity, codex"));
    assert!(!s1.contains("Next steps"));
    let upd_hooks_changed = SelfUpdateReport {
        hooks_changed_hosts: vec!["antigravity".into(), "codex".into()],
        ..upd_restarted.clone()
    };
    let s_hooks_color =
        kernel_cli::updater::format_human_update_summary_with_color(&upd_hooks_changed, true);
    assert!(s_hooks_color.contains("\x1b[1;33m! Next steps (hook definitions changed):\x1b[0m"));
    assert!(s_hooks_color.contains("Settings -> Hooks"));
    assert!(s_hooks_color.contains("start a new conversation"));
    let upd_stopped = SelfUpdateReport {
        updated: true,
        daemon_stopped: true,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        ..avail_rep.clone()
    };
    let s2 = format_human_update_summary(&upd_stopped);
    assert!(s2.contains("stopped (not restarted)") && s2.contains("Hosts refreshed: none"));
    let upd_not_running = SelfUpdateReport {
        updated: true,
        daemon_stopped: false,
        daemon_restarted: false,
        refreshed_hosts: Vec::new(),
        ..avail_rep
    };
    assert!(format_human_update_summary(&upd_not_running).contains("Daemon: not running"));

    // 3. Target triple & default install dir & token precedence helpers
    assert_eq!(
        resolve_target_triple("macos", "aarch64").unwrap(),
        "aarch64-apple-darwin"
    );
    assert_eq!(
        resolve_target_triple("macos", "x86_64").unwrap(),
        "x86_64-apple-darwin"
    );
    assert_eq!(
        resolve_target_triple("linux", "x86_64").unwrap(),
        "x86_64-unknown-linux-gnu"
    );
    assert_eq!(
        resolve_target_triple("linux", "aarch64").unwrap(),
        "aarch64-unknown-linux-gnu"
    );
    assert!(resolve_target_triple("windows", "x86_64").is_err());

    let user_home_tmp = short_tempdir();
    assert_eq!(resolve_user_home(Some("/Users/demo")), PathBuf::from("/Users/demo"));
    assert_eq!(resolve_user_home(Some("   ")), PathBuf::from("."));
    assert_eq!(resolve_user_home(None), PathBuf::from("."));
    assert_eq!(resolve_base_url_override(None, None), None);
    assert_eq!(resolve_base_url_override(Some("  "), Some("  ")), None);
    assert_eq!(
        resolve_public_release_prefix(None, "example/custom-releases", None),
        "https://github.com/example/custom-releases/releases/latest/download"
    );
    assert_eq!(
        resolve_api_release_url(None, "example/custom-releases", Some("v0.1.0")),
        "https://api.github.com/repos/example/custom-releases/releases/tags/v0.1.0"
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("/usr/local/bin/chaosfold")), user_home_tmp.path()),
        PathBuf::from("/usr/local/bin")
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("chaosfold")), user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert_eq!(
        resolve_default_install_dir(Some(std::path::Path::new("/tmp/cargo-test-bin")), user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert_eq!(
        resolve_default_install_dir(None, user_home_tmp.path()),
        user_home_tmp.path().join(".local").join("bin")
    );
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/opt/homebrew/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/opt/homebrew/Cellar/chaosfold/0.1.0/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/usr/local/Cellar/chaosfold/0.1.0/bin"
    )));
    assert!(kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/home/linuxbrew/.linuxbrew/bin"
    )));
    assert!(!kernel_cli::updater::is_homebrew_managed_dir(std::path::Path::new(
        "/Users/demo/.local/bin"
    )));
    // Exercise resolve_homebrew_exec_bin & resolve_brew_bin across all branches
    assert_eq!(kernel_cli::updater::resolve_brew_bin(None), "brew");
    assert_eq!(kernel_cli::updater::resolve_brew_bin(Some("   ")), "brew");
    assert_eq!(
        kernel_cli::updater::resolve_brew_bin(Some(" /opt/homebrew/bin/brew ")),
        "/opt/homebrew/bin/brew"
    );
    let brew_res_tmp = short_tempdir();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(brew_res_tmp.path()),
        brew_res_tmp.path().join("chaosfold")
    );
    let non_cellar_bin = brew_res_tmp.path().join("other/chaosfold/0.1.2/bin");
    fs::create_dir_all(&non_cellar_bin).unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&non_cellar_bin),
        non_cellar_bin.join("chaosfold")
    );
    let cellar_d = brew_res_tmp.path().join("Cellar/chaosfold/0.1.2/bin");
    fs::create_dir_all(&cellar_d).unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        cellar_d.join("chaosfold")
    );
    let opt_b = brew_res_tmp.path().join("opt/chaosfold/bin/chaosfold");
    fs::create_dir_all(opt_b.parent().unwrap()).unwrap();
    fs::write(&opt_b, "").unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        opt_b
    );
    let direct_b = brew_res_tmp.path().join("bin/chaosfold");
    fs::create_dir_all(direct_b.parent().unwrap()).unwrap();
    fs::write(&direct_b, "").unwrap();
    assert_eq!(
        kernel_cli::updater::resolve_homebrew_exec_bin(&cellar_d),
        direct_b
    );

    let tok_home = short_tempdir();
    assert_eq!(
        resolve_release_token(None, &|_| None, tok_home.path()),
        None
    );
    fs::write(
        tok_home.path().join("credentials.toml"),
        "release_token = \"cred-pat\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_token(Some("   "), &|_| Some("   ".into()), tok_home.path()),
        Some("cred-pat".into())
    );
    assert_eq!(
        resolve_release_token(None, &|_| Some("env-pat".into()), tok_home.path()),
        Some("env-pat".into())
    );
    assert_eq!(
        resolve_release_token(Some("explicit-pat"), &|_| Some("env-pat".into()), tok_home.path()),
        Some("explicit-pat".into())
    );

    // Release repo resolution precedence: explicit -> env -> config.toml -> credentials.toml -> RELEASE_REPO
    let repo_home = short_tempdir();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        kernel_core::branding::RELEASE_REPO
    );
    assert_eq!(
        resolve_release_repo(Some("   "), &|_| Some("   ".into()), repo_home.path()),
        kernel_core::branding::RELEASE_REPO
    );
    fs::write(
        repo_home.path().join("credentials.toml"),
        "release_repo = \"org/cred-releases\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        "org/cred-releases"
    );
    fs::write(
        repo_home.path().join("config.toml"),
        "release_repo = \"org/cfg-releases\"\n",
    )
    .unwrap();
    assert_eq!(
        resolve_release_repo(None, &|_| None, repo_home.path()),
        "org/cfg-releases"
    );
    assert_eq!(
        resolve_release_repo(None, &|_| Some("org/env-releases".into()), repo_home.path()),
        "org/env-releases"
    );
    assert_eq!(
        resolve_release_repo(Some("org/cli-releases"), &|_| Some("org/env-releases".into()), repo_home.path()),
        "org/cli-releases"
    );

    // Build valid & incomplete single-binary tar.gz fixtures
    let build_dir = short_tempdir();
    let valid_src = build_dir.path().join("valid_pkg");
    fs::create_dir_all(&valid_src).unwrap();
    let stub_bin = valid_src.join(kernel_core::branding::CLI_BIN);
    fs::write(&stub_bin, "#!/bin/sh\necho '{\"ok\":true}'\nexit 0\n").unwrap();
    fs::set_permissions(&stub_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let valid_tar = build_dir.path().join("valid.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            valid_tar.to_str().unwrap(),
            "-C",
            valid_src.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let valid_tar_bytes = fs::read(&valid_tar).unwrap();
    let valid_sha = sha256_hex(&valid_tar_bytes);

    // Variant where new CLI binary exits 1 on `install` (exercises refresh_installed_global_hosts non-zero branch)
    let fail_hook_src = build_dir.path().join("fail_hook_pkg");
    fs::create_dir_all(&fail_hook_src).unwrap();
    let fail_bin = fail_hook_src.join(kernel_core::branding::CLI_BIN);
    fs::write(&fail_bin, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&fail_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let fail_hook_tar = build_dir.path().join("fail_hook.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            fail_hook_tar.to_str().unwrap(),
            "-C",
            fail_hook_src.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let fail_hook_bytes = fs::read(&fail_hook_tar).unwrap();
    let fail_hook_sha = sha256_hex(&fail_hook_bytes);

    // Archive missing required CLI binary
    let missing_bin_src = build_dir.path().join("missing_pkg");
    fs::create_dir_all(&missing_bin_src).unwrap();
    fs::write(missing_bin_src.join("README.txt"), "empty\n").unwrap();
    let missing_bin_tar = build_dir.path().join("missing.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            missing_bin_tar.to_str().unwrap(),
            "-C",
            missing_bin_src.to_str().unwrap(),
            "README.txt",
        ])
        .status()
        .unwrap()
        .success());
    let missing_bin_bytes = fs::read(&missing_bin_tar).unwrap();
    let missing_bin_sha = sha256_hex(&missing_bin_bytes);

    let corrupt_bytes = b"not-a-valid-gzip-stream".to_vec();
    let corrupt_sha = sha256_hex(&corrupt_bytes);

    // Spawn local HTTP release mock server
    let routes: Arc<Mutex<HashMap<String, (u16, Vec<u8>)>>> = Arc::new(Mutex::new(HashMap::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{}", addr);
    let routes_srv = Arc::clone(&routes);
    let srv_handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let map = Arc::clone(&routes_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let auth_ok = !path.starts_with("/api/")
                    || req.lines().any(|l| l.eq_ignore_ascii_case("authorization: bearer secret-pat"));
                let (code, body) = if !auth_ok {
                    (401u16, b"unauthorized".to_vec())
                } else {
                    map.lock()
                        .unwrap()
                        .get(path)
                        .cloned()
                        .unwrap_or((404u16, b"not found".to_vec()))
                };
                let status_text = if code == 200 { "OK" } else { "ERR" };
                let hdr = format!(
                    "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    code,
                    status_text,
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                if path.contains("slow-") && body.len() > 16 {
                    let mid = body.len() / 2;
                    let _ = stream.write_all(&body[..mid]).await;
                    let _ = stream.flush().await;
                    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                    let _ = stream.write_all(&body[mid..]).await;
                } else {
                    let _ = stream.write_all(&body).await;
                }
            });
        }
    });

    let asset_name = "chaosfold-aarch64-apple-darwin.tar.gz";
    let target_entry = json!({
        "asset": asset_name,
        "sha256": valid_sha,
        "size": valid_tar_bytes.len(),
    });
    let manifest_v2 = json!({
        "version": "0.2.0",
        "tag": "v0.2.0",
        "git_sha": "abcdef1",
        "built_at": "2026-01-26T12:00:00Z",
        "targets": {
            "aarch64-apple-darwin": target_entry,
            "x86_64-apple-darwin": target_entry,
            "x86_64-unknown-linux-gnu": target_entry,
            "aarch64-unknown-linux-gnu": target_entry,
        }
    });
    {
        let mut m = routes.lock().unwrap();
        m.insert(
            "/releases/latest/download/latest.json".into(),
            (200, serde_json::to_vec(&manifest_v2).unwrap()),
        );
        m.insert(
            format!("/releases/latest/download/{}", asset_name),
            (200, valid_tar_bytes.clone()),
        );
        // Specific tag v0.1.9 (corrupt archive) & v0.1.8 (missing binary) & v0.1.7 (bad sha) & v0.1.6 (no target) & v0.1.5 (fail hook)
        m.insert(
            "/releases/download/v0.1.9/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.9",
                    "tag": "v0.1.9",
                    "git_sha": "corrupt",
                    "targets": { "aarch64-apple-darwin": { "asset": "corrupt.tar.gz", "sha256": corrupt_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.9/corrupt.tar.gz".into(), (200, corrupt_bytes));
        m.insert(
            "/releases/download/v0.1.8/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.8",
                    "tag": "v0.1.8",
                    "git_sha": "missbin",
                    "targets": { "aarch64-apple-darwin": { "asset": "missing.tar.gz", "sha256": missing_bin_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.8/missing.tar.gz".into(), (200, missing_bin_bytes));
        m.insert(
            "/releases/download/v0.1.7/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.7",
                    "tag": "v0.1.7",
                    "git_sha": "badsha1",
                    "targets": { "aarch64-apple-darwin": { "asset": asset_name, "sha256": "0000" } }
                }))
                .unwrap(),
            ),
        );
        m.insert(format!("/releases/download/v0.1.7/{}", asset_name), (200, valid_tar_bytes.clone()));
        m.insert(
            "/releases/download/v0.1.6/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.6",
                    "tag": "v0.1.6",
                    "git_sha": "notgt",
                    "targets": {}
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/releases/download/v0.1.5/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.5",
                    "tag": "v0.1.5",
                    "git_sha": "failhk",
                    "targets": { "aarch64-apple-darwin": { "asset": "fail_hook.tar.gz", "sha256": fail_hook_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.5/fail_hook.tar.gz".into(), (200, fail_hook_bytes));
        // Tag v0.1.4: manifest succeeds but archive URL returns 404 (covers curl_download_to_file error path)
        m.insert(
            "/releases/download/v0.1.4/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.4",
                    "tag": "v0.1.4",
                    "git_sha": "missdl",
                    "targets": { "aarch64-apple-darwin": { "asset": "missing_dl.tar.gz", "sha256": valid_sha } }
                }))
                .unwrap(),
            ),
        );
        // Tag v0.1.3: slow chunked asset (covers curl_download_to_file in-flight progress tick)
        m.insert(
            "/releases/download/v0.1.3/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.1.3",
                    "tag": "v0.1.3",
                    "git_sha": "slowdl",
                    "targets": { "aarch64-apple-darwin": { "asset": "slow-archive.tar.gz", "sha256": valid_sha, "size": valid_tar_bytes.len() } }
                }))
                .unwrap(),
            ),
        );
        m.insert("/releases/download/v0.1.3/slow-archive.tar.gz".into(), (200, valid_tar_bytes.clone()));

        // Private GitHub API routes (latest + tags/v0.2.0 + tags/no-target + tags/missing-asset)
        let gh_rel = json!({
            "assets": [
                { "name": "latest.json", "url": format!("{}/api/assets/1", base_url), "size": 256 },
                { "name": asset_name, "url": format!("{}/api/assets/2", base_url), "size": valid_tar_bytes.len() }
            ]
        });
        let gh_rel_no_size = json!({
            "assets": [
                { "name": "latest.json", "url": format!("{}/api/assets/1", base_url) },
                { "name": asset_name, "url": format!("{}/api/assets/2", base_url) }
            ]
        });
        let internal_repo = kernel_core::branding::RELEASE_REPO;
        m.insert(
            format!("/api/repos/{}/releases/latest", internal_repo),
            (200, serde_json::to_vec(&gh_rel).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/v0.2.0", internal_repo),
            (200, serde_json::to_vec(&gh_rel_no_size).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/no-manifest", internal_repo),
            (200, serde_json::to_vec(&json!({ "assets": [] })).unwrap()),
        );
        m.insert(
            format!("/api/repos/{}/releases/tags/no-target", internal_repo),
            (
                200,
                serde_json::to_vec(&json!({
                    "assets": [{ "name": "latest.json", "url": format!("{}/api/assets/empty_tgt", base_url) }]
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/api/assets/1".into(),
            (200, serde_json::to_vec(&manifest_v2).unwrap()),
        );
        m.insert("/api/assets/2".into(), (200, valid_tar_bytes.clone()));
        m.insert(
            "/api/assets/empty_tgt".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.2.0",
                    "tag": "v0.2.0",
                    "git_sha": "abcdef1",
                    "targets": {}
                }))
                .unwrap(),
            ),
        );
    }

    let cf_home = short_tempdir();
    let fake_user_home = short_tempdir();
    let install_dir = short_tempdir();

    let make_opts = || SelfUpdateOptions {
        home: cf_home.path().to_path_buf(),
        user_home: fake_user_home.path().to_path_buf(),
        install_dir: Some(install_dir.path().to_path_buf()),
        check_only: false,
        tag: None,
        force: false,
        repo_override: None,
        token_override: None,
        base_url_override: Some(base_url.clone()),
        current_version: "0.1.0".into(),
        current_git_sha: "0123456".into(),
        target_triple_override: Some("aarch64-apple-darwin".into()),
    };

    // A. `--check` mode (no download, reports up_to_date = false); also allowed for Homebrew install_dir
    let mut check_opts = make_opts();
    check_opts.check_only = true;
    check_opts.install_dir = Some(PathBuf::from("/opt/homebrew/bin"));
    let rep_check = run_self_update_with_env(&check_opts, &|_| None).unwrap();
    assert!(!rep_check.updated);
    assert!(!rep_check.up_to_date);
    assert_eq!(rep_check.latest_version, "0.2.0");

    // Homebrew --tag pinning fails closed cleanly
    let mut brew_tag_opts = make_opts();
    brew_tag_opts.install_dir = Some(PathBuf::from("/opt/homebrew/bin"));
    brew_tag_opts.tag = Some("v0.2.0".into());
    let brew_tag_err = run_self_update_with_env(&brew_tag_opts, &|_| None).unwrap_err();
    assert!(brew_tag_err.to_string().contains("cannot pin --tag"));

    // Homebrew upgrade failure paths (missing binary, stderr error, stdout-only error)
    let brew_sim = short_tempdir();
    let brew_cellar = brew_sim.path().join("Cellar/chaosfold/0.1.1/bin");
    let brew_linked_dir = brew_sim.path().join("bin");
    fs::create_dir_all(&brew_cellar).unwrap();
    fs::create_dir_all(&brew_linked_dir).unwrap();
    let mut brew_opts = make_opts();
    brew_opts.install_dir = Some(brew_cellar.clone());
    assert!(run_self_update_with_env(&brew_opts, &|k| {
        if k == "CHAOSFOLD_BREW_BIN" {
            Some(brew_sim.path().join("missing-brew").to_string_lossy().to_string())
        } else {
            None
        }
    })
    .is_err());

    let mock_brew_err = brew_sim.path().join("mock-brew-err.sh");
    fs::write(&mock_brew_err, "#!/bin/sh\necho 'brew stderr failure' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_brew_err, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e_stderr = run_self_update_with_env(&brew_opts, &|k| {
        (k == "CHAOSFOLD_BREW_BIN").then(|| mock_brew_err.to_string_lossy().to_string())
    })
    .unwrap_err();
    assert!(e_stderr.to_string().contains("brew stderr failure"));

    let mock_brew_out = brew_sim.path().join("mock-brew-out.sh");
    fs::write(&mock_brew_out, "#!/bin/sh\necho 'brew stdout failure'\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_brew_out, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let e_stdout = run_self_update_with_env(&brew_opts, &|k| {
        (k == "CHAOSFOLD_BREW_BIN").then(|| mock_brew_out.to_string_lossy().to_string())
    })
    .unwrap_err();
    assert!(e_stdout.to_string().contains("brew stdout failure"));

    // Full Homebrew upgrade happy path + custom host config env dirs + hooks_changed_hosts detection
    let brew_user_home = short_tempdir();
    let custom_claude = brew_sim.path().join("custom-claude");
    let custom_codex = brew_sim.path().join("custom-codex");
    let custom_cursor = brew_sim.path().join("custom-cursor");
    let agy_plugin = brew_user_home.path().join(".gemini/config/plugins/chaosfold");
    fs::create_dir_all(custom_claude.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(custom_codex.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(custom_cursor.join("skills/chaosfold")).unwrap();
    fs::create_dir_all(&agy_plugin).unwrap();
    fs::write(custom_claude.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(custom_codex.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(custom_cursor.join("skills/chaosfold/SKILL.md"), "old").unwrap();
    fs::write(agy_plugin.join("plugin.json"), "{}").unwrap();
    fs::write(custom_codex.join("hooks.json"), "{\"hooks\":{}}\n").unwrap();
    fs::write(agy_plugin.join("hooks.json"), "{\"chaosfold\":{}}\n").unwrap();

    // Mock upgraded binary writes updated codex/agy hooks on first run and stays unchanged on second run
    let brew_stub_bin = brew_linked_dir.join("chaosfold");
    let mock_brew_ok = brew_sim.path().join("mock-brew-ok.sh");
    let seen_home_file = brew_sim.path().join("seen-home.txt");
    fs::write(
        &brew_stub_bin,
        format!(
            "#!/bin/sh\nprintf '%s' \"$CHAOSFOLD_HOME\" > \"{}\"\nprintf '{{\"hooks\":{{\"Stop\":[]}}}}\\n' > \"$CODEX_HOME/hooks.json\"\nprintf '{{\"chaosfold\":{{\"Stop\":[]}}}}\\n' > \"$HOME/.gemini/config/plugins/chaosfold/hooks.json\"\nexit 0\n",
            seen_home_file.display()
        ),
    )
    .unwrap();
    fs::write(&mock_brew_ok, "#!/bin/sh\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&brew_stub_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&mock_brew_ok, fs::Permissions::from_mode(0o755)).unwrap();
    }
    brew_opts.user_home = brew_user_home.path().to_path_buf();
    let brew_env = |k: &str| match k {
        "CHAOSFOLD_BREW_BIN" => Some(mock_brew_ok.to_string_lossy().to_string()),
        "CLAUDE_CONFIG_DIR" => Some(custom_claude.to_string_lossy().to_string()),
        "CODEX_HOME" => Some(custom_codex.to_string_lossy().to_string()),
        "CURSOR_CONFIG_DIR" => Some(custom_cursor.to_string_lossy().to_string()),
        _ => None,
    };
    let rep_brew_1 = run_self_update_with_env(&brew_opts, &brew_env).unwrap();
    assert!(rep_brew_1.updated);
    assert_eq!(
        fs::read_to_string(&seen_home_file).unwrap(),
        brew_opts.home.to_string_lossy()
    );
    assert_eq!(rep_brew_1.install_dir, brew_linked_dir.to_string_lossy());
    assert_eq!(
        rep_brew_1.refreshed_hosts,
        vec!["claude", "antigravity", "codex", "cursor"]
    );
    assert_eq!(
        rep_brew_1.hooks_changed_hosts,
        vec!["antigravity", "codex"]
    );

    // Second forced Homebrew update with unchanged hooks.json -> hooks_changed_hosts is empty!
    brew_opts.force = true;
    let rep_brew_2 = run_self_update_with_env(&brew_opts, &brew_env).unwrap();
    assert!(rep_brew_2.updated);
    assert!(rep_brew_2.hooks_changed_hosts.is_empty());

    // B. Already up-to-date short-circuit without `--force`
    let mut same_opts = make_opts();
    same_opts.current_version = "0.2.0".into();
    same_opts.current_git_sha = "abcdef1".into();
    let rep_same = run_self_update_with_env(&same_opts, &|_| None).unwrap();
    assert!(!rep_same.updated);
    assert!(rep_same.up_to_date);

    // C. Daemon PID edge cases: non-numeric, pid <= 1, dead pid, and live child pid
    fs::create_dir_all(cf_home.path().join("run")).unwrap();
    fs::write(cf_home.path().join("run/daemon.pid"), "not-a-pid\n").unwrap();
    let rep_bad_pid = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(rep_bad_pid.updated);
    assert!(!rep_bad_pid.daemon_stopped);
    assert!(rep_bad_pid.refreshed_hosts.is_empty());

    fs::write(cf_home.path().join("run/daemon.pid"), "1\n").unwrap();
    let rep_pid1 = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(!rep_pid1.daemon_stopped);

    fs::write(cf_home.path().join("run/daemon.pid"), "999999\n").unwrap();
    let rep_dead_pid = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    assert!(!rep_dead_pid.daemon_stopped);

    // Live child process stopped cleanly + all 4 host marker files refreshed!
    let mut sleeper = Command::new("sleep").arg("30").spawn().unwrap();
    fs::write(
        cf_home.path().join("run/daemon.pid"),
        format!("{}\n", sleeper.id()),
    )
    .unwrap();
    fs::create_dir_all(fake_user_home.path().join(".claude/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".claude/skills/chaosfold/SKILL.md"), "s").unwrap();
    fs::create_dir_all(fake_user_home.path().join(".gemini/config/plugins/chaosfold")).unwrap();
    fs::write(
        fake_user_home.path().join(".gemini/config/plugins/chaosfold/plugin.json"),
        "{}",
    )
    .unwrap();
    fs::create_dir_all(fake_user_home.path().join(".codex/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".codex/skills/chaosfold/SKILL.md"), "s").unwrap();
    fs::create_dir_all(fake_user_home.path().join(".cursor/skills/chaosfold")).unwrap();
    fs::write(fake_user_home.path().join(".cursor/skills/chaosfold/SKILL.md"), "s").unwrap();

    let rep_live = run_self_update_with_env(&make_opts(), &|_| None).unwrap();
    let _ = sleeper.wait();
    assert!(rep_live.daemon_stopped);
    assert!(!rep_live.daemon_restarted);
    assert_eq!(
        rep_live.refreshed_hosts,
        vec!["claude", "antigravity", "codex", "cursor"]
    );
    fs::remove_file(cf_home.path().join("run/daemon.pid")).unwrap();

    // Live real-daemon hot-upgrade (`v0.3.0` single-binary wrapper forwarding `serve` to real CLI `--http-port 0`):
    // Verifies `update` atomically installs the new single binary first, stops the old daemon, and automatically
    // spawns & verifies the new daemon (`daemon_stopped == true && daemon_restarted == true`)!
    let live_daemon_pkg = build_dir.path().join("live_daemon_pkg");
    fs::create_dir_all(&live_daemon_pkg).unwrap();
    let wrap_bin = live_daemon_pkg.join(kernel_core::branding::CLI_BIN);
    fs::write(
        &wrap_bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = \"serve\" ]; then\n  shift\n  exec \"{}\" serve \"$@\" --http-port 0\nfi\necho '{{\"ok\":true}}'\nexit 0\n",
            cli_bin()
        ),
    )
    .unwrap();
    fs::set_permissions(&wrap_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let live_daemon_tar = build_dir.path().join("live_daemon.tar.gz");
    assert!(Command::new("tar")
        .args([
            "-czf",
            live_daemon_tar.to_str().unwrap(),
            "-C",
            live_daemon_pkg.to_str().unwrap(),
            kernel_core::branding::CLI_BIN,
        ])
        .status()
        .unwrap()
        .success());
    let live_daemon_bytes = fs::read(&live_daemon_tar).unwrap();
    let live_daemon_sha = sha256_hex(&live_daemon_bytes);
    {
        let mut m = routes.lock().unwrap();
        m.insert(
            "/releases/download/v0.3.0/latest.json".into(),
            (
                200,
                serde_json::to_vec(&json!({
                    "version": "0.3.0",
                    "tag": "v0.3.0",
                    "git_sha": "hotrest",
                    "targets": { "aarch64-apple-darwin": { "asset": "live_daemon.tar.gz", "sha256": live_daemon_sha } }
                }))
                .unwrap(),
            ),
        );
        m.insert(
            "/releases/download/v0.3.0/live_daemon.tar.gz".into(),
            (200, live_daemon_bytes),
        );
    }

    let hot_home = short_tempdir();
    let hot_install = short_tempdir();
    let mut old_daemon = Command::new(cli_bin())
        .args([
            "--home",
            hot_home.path().to_str().unwrap(),
            "serve",
            "--http-port",
            "0",
        ])
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let hot_uds = UdsClient::new(hot_home.path());
    for _ in 0..200 {
        if hot_uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(hot_uds.healthz().await);
    let old_pid: u32 = fs::read_to_string(hot_home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let mut hot_opts = make_opts();
    hot_opts.home = hot_home.path().to_path_buf();
    hot_opts.install_dir = Some(hot_install.path().to_path_buf());
    hot_opts.tag = Some("v0.3.0".into());
    let rep_hot = run_self_update_with_env(&hot_opts, &|_| None).unwrap();
    let _ = old_daemon.wait();
    assert!(rep_hot.updated);
    assert!(rep_hot.daemon_stopped);
    assert!(rep_hot.daemon_restarted);
    assert!(hot_uds.healthz().await);

    // Also cover `restart_updated_daemon` when `daemon.instance.lock` is ALREADY held (launchd KeepAlive path):
    // 1) Socket present -> returns true immediately without spawning
    assert!(restart_updated_daemon(
        hot_home.path(),
        std::path::Path::new("/nonexistent"),
        2,
        5
    ));
    // 2) Socket unlinked while lock still held -> exhausts polls and returns false
    let _ = fs::remove_file(resolve_socket_path(hot_home.path()));
    assert!(!restart_updated_daemon(
        hot_home.path(),
        std::path::Path::new("/nonexistent"),
        2,
        5
    ));

    let new_pid: u32 = fs::read_to_string(hot_home.path().join("run/daemon.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_ne!(old_pid, new_pid);
    let _ = Command::new("kill").args(["-TERM", &new_pid.to_string()]).status();
    // Also exercise both `<home>/logs` regular-file Err->null fallback and normal directory Ok(file) branch
    let bad_log_home = short_tempdir();
    fs::write(bad_log_home.path().join("logs"), "not-a-dir").unwrap();
    assert!(!restart_updated_daemon(
        bad_log_home.path(),
        &stub_bin,
        2,
        5
    ));
    let ok_log_home = short_tempdir();
    assert!(!restart_updated_daemon(
        ok_log_home.path(),
        &stub_bin,
        2,
        5
    ));

    // Refresh host non-zero exit fallback (v0.1.5 stub chaosfold exits 1)
    let mut fail_hk_opts = make_opts();
    fail_hk_opts.tag = Some("v0.1.5".into());
    let rep_fail_hk = run_self_update_with_env(&fail_hk_opts, &|_| None).unwrap();
    assert!(rep_fail_hk.updated);
    assert!(rep_fail_hk.refreshed_hosts.is_empty());

    // D. Private Token mode (latest + explicit tag + base_url via env lookup + default install_dir)
    let mut tok_opts = make_opts();
    tok_opts.base_url_override = None;
    tok_opts.install_dir = None;
    tok_opts.target_triple_override = None;
    tok_opts.token_override = Some("secret-pat".into());
    let base_for_env = base_url.clone();
    let rep_tok = run_self_update_with_env(&tok_opts, &move |k| {
        if k == "CHAOSFOLD_RELEASE_BASE_URL" {
            Some(base_for_env.clone())
        } else {
            None
        }
    })
    .unwrap();
    assert!(rep_tok.updated);

    let mut tok_tag_opts = make_opts();
    tok_tag_opts.token_override = Some("secret-pat".into());
    tok_tag_opts.tag = Some("v0.2.0".into());
    assert!(run_self_update_with_env(&tok_tag_opts, &|_| None).unwrap().updated);

    // E. Error branches: HTTP 404/401, missing asset, missing target, SHA mismatch, corrupt tar, missing binary
    let mut bad_tok_opts = make_opts();
    bad_tok_opts.token_override = Some("wrong-pat".into());
    assert!(run_self_update_with_env(&bad_tok_opts, &|_| None).is_err());

    let mut no_man_opts = make_opts();
    no_man_opts.token_override = Some("secret-pat".into());
    no_man_opts.tag = Some("no-manifest".into());
    assert!(run_self_update_with_env(&no_man_opts, &|_| None).is_err());

    let mut no_tgt_api = make_opts();
    no_tgt_api.token_override = Some("secret-pat".into());
    no_tgt_api.tag = Some("no-target".into());
    assert!(run_self_update_with_env(&no_tgt_api, &|_| None).is_err());

    // Slow chunked download tag v0.1.3 exercises live progress tick in curl_download_to_file
    let mut slow_opts = make_opts();
    slow_opts.tag = Some("v0.1.3".into());
    assert!(run_self_update_with_env(&slow_opts, &|_| None).unwrap().updated);

    for bad_tag in ["v0.1.9", "v0.1.8", "v0.1.7", "v0.1.6", "v0.1.4", "v9.9.9"] {
        let mut o = make_opts();
        o.tag = Some(bad_tag.into());
        assert!(run_self_update_with_env(&o, &|_| None).is_err(), "tag={}", bad_tag);
    }

    // F. End-to-end `chaosfold update` CLI subcommand (with legacy `self-update` & `upgrade` aliases removed) + `codesign` failure
    use clap::Parser;
    assert!(Cli::try_parse_from(["chaosfold", "update", "--check"]).is_ok());
    assert!(Cli::try_parse_from(["chaosfold", "self-update"]).is_err());
    assert!(Cli::try_parse_from(["chaosfold", "upgrade"]).is_err());

    let cli_home = short_tempdir();
    let out_sub = Command::new(cli_bin())
        .args([
            "--home",
            cli_home.path().to_str().unwrap(),
            "update",
            "--check",
        ])
        .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
        .output()
        .unwrap();
    assert!(
        out_sub.status.success(),
        "chaosfold update --check failed: {}",
        String::from_utf8_lossy(&out_sub.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&out_sub.stdout);
    assert!(
        human_stdout.contains("Update available:") && !human_stdout.trim_start().starts_with('{'),
        "default chaosfold update should print human summary, got: {}",
        human_stdout
    );

    let out_sub_json = Command::new(cli_bin())
        .args([
            "--home",
            cli_home.path().to_str().unwrap(),
            "update",
            "--check",
            "--json",
        ])
        .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
        .output()
        .unwrap();
    assert!(out_sub_json.status.success());
    let parsed_json: serde_json::Value = serde_json::from_slice(&out_sub_json.stdout).unwrap();
    assert_eq!(parsed_json["ok"], true);
    assert_eq!(parsed_json["latest_tag"], "v0.2.0");

    // Also invoke subprocess `update` with fake failing `codesign` in PATH on macOS to cover codesign failure branch
    // and assert atomic temp-file install preserves the pre-existing installed binary and leaves no `.install.*` file!
    #[cfg(target_os = "macos")]
    {
        let existing_bin = install_dir.path().join(kernel_core::branding::CLI_BIN);
        let prior_bytes = fs::read(&existing_bin).unwrap();
        let fake_sign_dir = short_tempdir();
        let fake_codesign = fake_sign_dir.path().join("codesign");
        fs::write(&fake_codesign, "#!/bin/sh\necho 'mock codesign err' >&2\nexit 1\n").unwrap();
        fs::set_permissions(&fake_codesign, fs::Permissions::from_mode(0o755)).unwrap();
        let bad_sign_path = format!(
            "{}:{}",
            fake_sign_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let fail_sign_out = Command::new(cli_bin())
            .args([
                "--home",
                cli_home.path().to_str().unwrap(),
                "update",
                "--install-dir",
                install_dir.path().to_str().unwrap(),
                "--force",
            ])
            .env("CHAOSFOLD_RELEASE_BASE_URL", &base_url)
            .env("PATH", &bad_sign_path)
            .output()
            .unwrap();
        assert!(!fail_sign_out.status.success());
        assert_eq!(fs::read(&existing_bin).unwrap(), prior_bytes);
        let leftover_tmp = fs::read_dir(install_dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".install."));
        assert!(!leftover_tmp, "failed atomic install must remove temp file");
    }

    srv_handle.abort();
}

#[test]
fn build_data_put_batch_items_covers_manifest_items_and_errors() {
    use kernel_cli::build_data_put_batch_items;
    use std::io::Cursor;

    let tmp = short_tempdir();
    let csv_rel = tmp.path().join("rel.csv");
    let csv_abs = tmp.path().join("abs.csv");
    fs::write(&csv_rel, "k,v\nA,1\n").unwrap();
    fs::write(&csv_abs, "k,v\nB,2\n").unwrap();

    // 1. File manifest as JSON array with relative `file` and absolute `path`
    let m_arr = tmp.path().join("manifest_arr.json");
    fs::write(
        &m_arr,
        serde_json::to_string(&serde_json::json!([
            { "target": "@ws/rel", "file": "rel.csv", "pk": ["k"] },
            { "target": "@ws/abs", "path": csv_abs.to_string_lossy() }
        ]))
        .unwrap(),
    )
    .unwrap();
    let mut empty_in = Cursor::new(Vec::<u8>::new());
    let items = build_data_put_batch_items(Some(m_arr), &[], &mut empty_in).unwrap();
    assert_eq!(items.len(), 2);
    assert!(items[0]["path"].as_str().unwrap().ends_with("rel.csv"));
    assert!(items[1]["path"].as_str().unwrap().ends_with("abs.csv"));

    // 2. Stdin manifest (`-`) as `{ "items": [...] }` combined with `--item`
    let obj_manifest = serde_json::to_string(&serde_json::json!({
        "items": [{ "target": "@ws/inline", "content": "k,v\nC,3\n", "format": "csv" }]
    }))
    .unwrap();
    let mut stdin_cur = Cursor::new(obj_manifest.into_bytes());
    let items2 = build_data_put_batch_items(
        Some(PathBuf::from("-")),
        &[format!("@ws/cli_arg={}", csv_rel.display())],
        &mut stdin_cur,
    )
    .unwrap();
    assert_eq!(items2.len(), 2);
    assert_eq!(items2[0]["target"], "@ws/inline");
    assert_eq!(items2[1]["target"], "@ws/cli_arg");

    // 3. Error branches: bad root type, non-object item, malformed --item, empty --item halves, empty batch
    let mut bad_root = Cursor::new(br#"{"not_items":1}"#.to_vec());
    assert!(build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut bad_root).is_err());
    let mut bad_elem = Cursor::new(br#"[123]"#.to_vec());
    assert!(build_data_put_batch_items(Some(PathBuf::from("-")), &[], &mut bad_elem).is_err());
    let mut c3 = Cursor::new(Vec::<u8>::new());
    assert!(build_data_put_batch_items(None, &["missing_equals".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &["=path.csv".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &["@ws/x=".into()], &mut c3).is_err());
    assert!(build_data_put_batch_items(None, &[], &mut c3).is_err());

    // 4. `build_view_classify_body` covers plan_stdin (object, array, invalid), rename_category, single target, and error guards
    use kernel_cli::build_view_classify_body;
    let mut p_arr = Cursor::new(br#"[{"target":"@ws/a","category":"Eng/Bench"}]"#.to_vec());
    let b_arr = build_view_classify_body(None, None, true, None, None, Some("ws-1".into()), &mut p_arr).unwrap();
    assert_eq!(b_arr["action"], "classify");
    assert_eq!(b_arr["workstream"], "ws-1");
    assert_eq!(b_arr["items"][0]["target"], "@ws/a");

    let mut p_obj = Cursor::new(br#"{"rename_category":{"from":"Old","to":"New"}}"#.to_vec());
    let b_obj = build_view_classify_body(None, None, true, None, None, None, &mut p_obj).unwrap();
    assert_eq!(b_obj["rename_category"]["to"], "New");

    let mut p_bad = Cursor::new(br#"123"#.to_vec());
    assert!(build_view_classify_body(None, None, true, None, None, None, &mut p_bad).is_err());

    let mut empty_in2 = Cursor::new(Vec::<u8>::new());
    let b_ren = build_view_classify_body(None, None, false, Some("A".into()), Some("B".into()), None, &mut empty_in2).unwrap();
    assert_eq!(b_ren["rename_category"]["from"], "A");
    assert!(build_view_classify_body(None, None, false, Some("A".into()), None, None, &mut empty_in2).is_err());

    let b_single = build_view_classify_body(Some("@ws/v".into()), Some("Ops/Alerts".into()), false, None, None, None, &mut empty_in2).unwrap();
    assert_eq!(b_single["target"], "@ws/v");
    assert_eq!(b_single["category"], "Ops/Alerts");
    let b_ws_only = build_view_classify_body(Some("@shared/p/cockpit".into()), None, false, None, None, Some("ws-1".into()), &mut empty_in2).unwrap();
    assert_eq!(b_ws_only["target"], "@shared/p/cockpit");
    assert_eq!(b_ws_only["workstream"], "ws-1");
    assert!(build_view_classify_body(Some("@shared/p/cockpit".into()), None, false, None, None, None, &mut empty_in2).is_err());
    assert!(build_view_classify_body(None, None, false, None, None, None, &mut empty_in2).is_err());
}

#[tokio::test]
async fn cli_remote_tailscale_and_pair_cover_all_modes_and_errors() {
    let home = short_tempdir();
    let cfg_path = home.path().join("config.toml");
    fs::write(
        &cfg_path,
        "http_port = 23653\nallowed_hosts = [\"node1.tailnet.ts.net\", \"100.64.1.2\", \"custom.local\"]\n",
    )
    .unwrap();

    let script_dir = short_tempdir();
    let mock_ts = script_dir.path().join("mock-tailscale");
    let log_file = script_dir.path().join("calls.log");
    let state_flag = script_dir.path().join("mode.txt");
    fs::write(&state_flag, "https_ok").unwrap();
    fs::write(
        &mock_ts,
        format!(
            r#"#!/bin/sh
echo "$@" >> "{log}"
MODE=$(cat "{flag}")
if [ "$1" = "status" ]; then
  if [ "$MODE" = "stopped" ]; then
    echo '{{"BackendState":"Stopped","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2"]}},"CertDomains":[]}}'
    exit 0
  elif [ "$MODE" = "tcp_only" ]; then
    echo '{{"BackendState":"Running","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]}},"CertDomains":[]}}'
    exit 0
  elif [ "$MODE" = "fail_stderr" ]; then
    echo "boom stderr" >&2
    exit 1
  elif [ "$MODE" = "fail_stdout" ]; then
    echo "boom stdout"
    exit 1
  else
    echo '{{"BackendState":"Running","Self":{{"DNSName":"node1.tailnet.ts.net.","TailscaleIPs":["100.64.1.2","fd7a::1"]}},"CertDomains":["node1.tailnet.ts.net."]}}'
    exit 0
  fi
fi
if [ "$1" = "debug" ] && [ "$2" = "prefs" ]; then
  echo '{{"CorpDNS":false}}'
  exit 0
fi
if [ "$1" = "serve" ]; then
  if [ "$MODE" = "serve_fail" ]; then
    echo "serve rejected" >&2
    exit 1
  fi
  echo "ok"
  exit 0
fi
exit 0
"#,
            log = log_file.display(),
            flag = state_flag.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&mock_ts, fs::Permissions::from_mode(0o755)).unwrap();

    let prev_ts = std::env::var("TAILSCALE_BIN").ok();
    std::env::set_var("TAILSCALE_BIN", &mock_ts);

    let run = |action: RemoteAction| {
        let h = home.path().to_path_buf();
        async move {
            run_cli(Cli {
                home: Some(h),
                space: None,
                session_id: None,
                command: Commands::Remote { action },
            })
            .await
        }
    };

    // 1. Idempotent `off` when already disabled (both text and json) + status when disabled
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: false },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: true },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // 2. Validation errors: port=0, invalid mode, stopped backend, failing status stderr/stdout
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: Some(0),
            json: false,
        },
    })
    .await
    .is_err());
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "bogus".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "stopped").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "fail_stderr").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    fs::write(&state_flag, "fail_stdout").unwrap();
    assert!(run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .is_err());

    // Status works cleanly even when tailscale node is unavailable
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // 3. Auto -> TCP fallback when CertDomains is empty (text + json status)
    fs::write(&state_flag, "tcp_only").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    let st_tcp = kernel_core::remote::load_remote_state(home.path()).unwrap();
    assert_eq!(st_tcp.mode, "tcp");
    assert_eq!(st_tcp.url, "http://100.64.1.2:23653");
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: true },
    })
    .await
    .unwrap();

    // 4. Auto -> HTTPS upgrade when CertDomains enabled: tears down prior `--tcp=23653 off` non-destructively (never `reset`)!
    fs::write(&state_flag, "https_ok").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "auto".into(),
            port: None,
            json: true,
        },
    })
    .await
    .unwrap();
    let st_https = kernel_core::remote::load_remote_state(home.path()).unwrap();
    assert_eq!(st_https.mode, "https");
    assert_eq!(st_https.url, "https://node1.tailnet.ts.net");
    assert_eq!(st_https.https_only_hosts, vec!["node1.tailnet.ts.net"]);

    // Status text prints split-tunnel + split-DNS snippets + legacy overlap
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Status { json: false },
    })
    .await
    .unwrap();

    // Explicit `--mode tcp` on top of HTTPS tears down `--https=443 off`, then back to HTTPS for pair test
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "tcp".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();

    // 5. Real in-process daemon: test `chaosfold remote pair` (default remote URL + QR, `--json`, `--url` override + `--no-qr`, and localhost fallback after `off`)
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let d_home = home.path().to_path_buf();
    let daemon_task = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&d_home, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = UdsClient::new(home.path());
    for _ in 0..80 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    run(RemoteAction::Pair {
        ttl: 60,
        url: None,
        no_qr: false,
        json: false,
    })
    .await
    .unwrap();
    run(RemoteAction::Pair {
        ttl: 90,
        url: Some("https://custom.tailnet.ts.net/".into()),
        no_qr: true,
        json: true,
    })
    .await
    .unwrap();

    // 6. `off` (text & json paths) tears down `--https=443 off` without running `reset`, then `pair` falls back to localhost URL
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: false },
    })
    .await
    .unwrap();
    assert!(kernel_core::remote::load_remote_state(home.path()).is_none());

    run(RemoteAction::Pair {
        ttl: 45,
        url: None,
        no_qr: true,
        json: false,
    })
    .await
    .unwrap();

    // Also test idempotent same-mode re-enable (no teardown) + clean config.toml (no overlap hint) + `off --json`
    fs::write(home.path().join("config.toml"), "http_port = 23653\n").unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::On {
            mode: "https".into(),
            port: None,
            json: false,
        },
    })
    .await
    .unwrap();
    run(RemoteAction::Tailscale {
        action: TailscaleAction::Off { json: true },
    })
    .await
    .unwrap();

    let calls = fs::read_to_string(&log_file).unwrap();
    assert!(calls.contains("serve --bg --tcp=23653 tcp://127.0.0.1:23653"));
    assert!(calls.contains("serve --tcp=23653 off"));
    assert!(calls.contains("serve --bg http://127.0.0.1:23653"));
    assert!(calls.contains("serve --https=443 off"));
    assert!(!calls.contains("serve reset"));

    let _ = tx.send(());
    let _ = daemon_task.await;
    match prev_ts {
        Some(v) => std::env::set_var("TAILSCALE_BIN", v),
        None => std::env::remove_var("TAILSCALE_BIN"),
    }
}

#[tokio::test]
async fn cli_vault_export_and_import_cover_offline_daemon_flags_and_errors() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let run_exp = |args: kernel_cli::ExportArgs| {
        let cli = Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Export(args),
        };
        async move { run_cli(cli).await }
    };
    let run_imp = |args: kernel_cli::ImportArgs| {
        let cli = Cli {
            home: Some(home.path().to_path_buf()),
            space: None,
            session_id: None,
            command: Commands::Import(args),
        };
        async move { run_cli(cli).await }
    };

    // 1. Flag validation errors (missing out_dir + invalid link_style/format/folder_routers/on_conflict)
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: None,
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: Some(work.path().join("bad_out")),
        markdown: None,
        scope: "all".into(),
        link_style: "invalid".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());

    let mk_imp = |src: PathBuf, fmt: &str, fr: &str, conflict: &str, dry: bool, as_json: bool| {
        kernel_cli::ImportArgs {
            src_dir: src,
            format: fmt.into(),
            scope_id: None,
            parent: None,
            key_prefix: None,
            folder_routers: fr.into(),
            freshness: "conceptual".into(),
            on_conflict: conflict.into(),
            preserve_init: false,
            exclude: vec![],
            fail_on_secret: false,
            dry_run: dry,
            json: as_json,
        }
    };
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "bad", "auto", "skip", true, false))
        .await
        .is_err());
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "obsidian", "bad", "skip", true, false))
        .await
        .is_err());
    assert!(run_imp(mk_imp(work.path().to_path_buf(), "obsidian", "auto", "bad", true, false))
        .await
        .is_err());

    // 2. Offline export (no daemon running yet -> uses open_cli_store fallback, text output)
    let offline_out = work.path().join("offline_vault");
    run_exp(kernel_cli::ExportArgs {
        out_dir: Some(offline_out.clone()),
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .unwrap();
    assert!(offline_out.join("INDEX.md").is_file());

    // 3. Start real in-process daemon and test UDS import (text + json + 400 error) & export (json + 400 error)
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let d_home = home.path().to_path_buf();
    let daemon_task = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&d_home, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = UdsClient::new(home.path());
    for _ in 0..80 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await);

    let src_vault = work.path().join("src_obsidian");
    fs::create_dir_all(&src_vault).unwrap();
    fs::write(src_vault.join("guide.md"), "# Guide\n\nUseful architecture note.\n").unwrap();

    run_imp(mk_imp(src_vault.clone(), "obsidian", "auto", "skip", true, false))
        .await
        .unwrap();
    run_imp(mk_imp(src_vault.clone(), "obsidian", "auto", "skip", false, true))
        .await
        .unwrap();
    assert!(run_imp(mk_imp(
        work.path().join("missing_src"),
        "obsidian",
        "auto",
        "skip",
        false,
        false
    ))
    .await
    .is_err());

    let daemon_out = work.path().join("daemon_vault");
    run_exp(kernel_cli::ExportArgs {
        out_dir: Some(daemon_out.clone()),
        markdown: None,
        scope: "all".into(),
        link_style: "wikilink".into(),
        memories_only: true,
        include_archived: false,
        clean: true,
        json: true,
    })
    .await
    .unwrap();
    assert!(daemon_out.join("INDEX.md").is_file());

    let blocker = work.path().join("blocker_file");
    fs::write(&blocker, "not-a-dir").unwrap();
    assert!(run_exp(kernel_cli::ExportArgs {
        out_dir: Some(blocker),
        markdown: None,
        scope: "all".into(),
        link_style: "markdown".into(),
        memories_only: false,
        include_archived: false,
        clean: false,
        json: false,
    })
    .await
    .is_err());

    let _ = tx.send(());
    let _ = daemon_task.await;
}

#[cfg(unix)]
#[tokio::test]
async fn serve_binary_sigint_sigterm_alias_and_error_exit() {
    let bin = cli_bin();

    // 1. Spawn `serve` without RUST_LOG -> wait healthy -> send SIGINT (covers ctrl_c & default "info" filter)
    let dir1 = short_tempdir();
    let mut child1 = Command::new(&bin)
        .arg("serve")
        .arg("--home")
        .arg(dir1.path())
        .arg("--http-port")
        .arg("0")
        .env_remove("RUST_LOG")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client1 = UdsClient::new(dir1.path());
    let mut ready1 = false;
    for _ in 0..400 {
        if client1.healthz().await {
            ready1 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready1, "serve (SIGINT test) did not become healthy");

    let status_kill = Command::new("/bin/kill")
        .args(["-INT", &child1.id().to_string()])
        .status()
        .unwrap();
    assert!(status_kill.success());
    let exit1 = child1.wait().unwrap();
    assert!(exit1.success(), "serve did not exit cleanly on SIGINT: {:?}", exit1);
    assert!(!dir1.path().join("run").join("daemon.pid").exists());

    // 2. Spawn `daemon` visible alias with RUST_LOG=warn & --ui-dir -> wait healthy -> send SIGTERM
    let dir2 = short_tempdir();
    let ui_dir = dir2.path().join("ui");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<h1>daemon</h1>").unwrap();
    let mut child2 = Command::new(&bin)
        .arg("daemon")
        .arg("--home")
        .arg(dir2.path())
        .arg("--http-port")
        .arg("0")
        .arg("--ui-dir")
        .arg(&ui_dir)
        .env("RUST_LOG", "warn")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client2 = UdsClient::new(dir2.path());
    let mut ready2 = false;
    for _ in 0..400 {
        if client2.healthz().await {
            ready2 = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready2, "daemon alias (SIGTERM test) did not become healthy");

    let status_term = Command::new("/bin/kill")
        .args(["-TERM", &child2.id().to_string()])
        .status()
        .unwrap();
    assert!(status_term.success());
    let exit2 = child2.wait().unwrap();
    assert!(exit2.success(), "daemon alias did not exit cleanly on SIGTERM: {:?}", exit2);
    assert!(!dir2.path().join("run").join("daemon.pid").exists());

    // 3. Invalid home (regular file) -> exits non-zero cleanly
    let dir3 = short_tempdir();
    let bad_home = dir3.path().join("file-home");
    fs::write(&bad_home, "x").unwrap();
    let exit3 = Command::new(&bin)
        .arg("serve")
        .arg("--home")
        .arg(&bad_home)
        .arg("--http-port")
        .arg("0")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(!exit3.success());
}

#[cfg(unix)]
#[tokio::test]
async fn skill_save_detects_project_host_exposure_via_kernel_cwd_header() {
    let bin = cli_bin();
    let user_home_dir = short_tempdir();
    let app_home = user_home_dir.path().join(".chaosfold");
    fs::create_dir_all(&app_home).unwrap();
    let project_dir = short_tempdir();
    let nested_src = project_dir.path().join("src/nested");
    fs::create_dir_all(project_dir.path().join(".git")).unwrap();
    fs::create_dir_all(&nested_src).unwrap();
    let src_dir = short_tempdir();

    // Seed BOTH a project-root host entry (`<project>/.claude/skills/proj-leak`) AND a
    // user-level host entry (`<user_home>/.codex/skills/proj-leak`) under a renamed `.chaosfold` home.
    let host_skill = project_dir.path().join(".claude/skills/proj-leak");
    fs::create_dir_all(&host_skill).unwrap();
    fs::write(
        host_skill.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Leaked in project host dir\n---\n# Body\n",
    )
    .unwrap();
    let user_host_skill = user_home_dir.path().join(".codex/skills/proj-leak");
    fs::create_dir_all(&user_host_skill).unwrap();
    fs::write(
        user_host_skill.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Leaked in user host dir\n---\n# Body\n",
    )
    .unwrap();
    let clean_src = src_dir.path().join("proj-leak");
    fs::create_dir_all(&clean_src).unwrap();
    fs::write(
        clean_src.join("SKILL.md"),
        "---\nname: proj-leak\ndescription: Clean source copy\n---\n# Body\n",
    )
    .unwrap();

    let mut daemon = Command::new(&bin)
        .args([
            "serve",
            "--home",
            app_home.to_str().unwrap(),
            "--http-port",
            "0",
        ])
        .env("HOME", user_home_dir.path())
        .env("RUST_LOG", "error")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uds = UdsClient::new(&app_home);
    let mut ready = false;
    for _ in 0..400 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ready, "daemon did not start for skill save regression test");

    // Run from a nested subdirectory inside the Git repository!
    let out = Command::new(&bin)
        .current_dir(&nested_src)
        .env("HOME", user_home_dir.path())
        .args([
            "--home",
            app_home.to_str().unwrap(),
            "skill",
            "save",
            clean_src.to_str().unwrap(),
            "--slug",
            "proj-leak",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "skill save failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let warn = parsed["host_pollution_warning"].as_str().unwrap_or("");
    assert!(
        warn.contains("Host skill auto-scan exposure detected")
            && warn.contains(".claude/skills/proj-leak")
            && warn.contains(".codex/skills/proj-leak"),
        "expected both project-root and user-level host exposure paths from nested subdir + renamed home, got: {}",
        parsed
    );

    let _ = Command::new("/bin/kill")
        .args(["-TERM", &daemon.id().to_string()])
        .status();
    let _ = daemon.wait();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_private_tags_and_mask_mode_persist_sanitized_across_restart_and_index_rebuild() {
    let bin = cli_bin();

    async fn spawn_and_wait(bin: &str, home: &std::path::Path) -> std::process::Child {
        let child = Command::new(bin)
            .args(["serve", "--home", home.to_str().unwrap(), "--http-port", "0"])
            .env("RUST_LOG", "error")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let uds = UdsClient::new(home);
        for _ in 0..400 {
            if uds.healthz().await {
                return child;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("daemon failed to start in {}", home.display());
    }

    fn stop_child(child: &mut std::process::Child) {
        let _ = Command::new("/bin/kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        let _ = child.wait();
    }

    for mode in ["block", "mask"] {
        let home_dir = short_tempdir();
        let work_dir = short_tempdir();
        fs::write(
            home_dir.path().join("config.toml"),
            format!("redact_mode = \"{}\"\n", mode),
        )
        .unwrap();
        fs::write(
            home_dir.path().join("credentials.toml"),
            "release_token = \"custom_cli_secret_998877\"\n",
        )
        .unwrap();

        let skill_dir = work_dir.path().join("priv-skill");
        fs::create_dir_all(&skill_dir).unwrap();
        let skill_extra = if mode == "mask" {
            " token=custom_cli_secret_998877"
        } else {
            ""
        };
        fs::write(
            skill_dir.join("SKILL.md"),
            format!(
                "---\nname: Priv Skill\ndescription: Safe desc <private>hidden_skill_desc</private>\n---\nPublic line <PRIVATE>hidden_skill_body</private>{}\n",
                skill_extra
            ),
        )
        .unwrap();

        let mut daemon = spawn_and_wait(&bin, home_dir.path()).await;

        let run_cli = |args: &[&str]| -> serde_json::Value {
            let out = Command::new(&bin)
                .current_dir(work_dir.path())
                .arg("--home")
                .arg(home_dir.path())
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "cli {:?} (mode={}) failed: {}",
                args,
                mode,
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice(&out.stdout).unwrap()
        };

        // 1. Memory with mixed public, nested case-insensitive <private> blocks, unclosed <private>, and guarded tags/aliases
        let mem_body = if mode == "mask" {
            "Public A <private>outer <PRIVATE>inner</PRIVATE> nested_tail</private> mid <PRIVATE>secret_two</private> tok=custom_cli_secret_998877 <private>unclosed_tail"
        } else {
            "Public A <private>outer <PRIVATE>inner</PRIVATE> nested_tail</private> mid <PRIVATE>secret_two</private> ok <private>unclosed_tail"
        };
        run_cli(&[
            "memory",
            "upsert",
            "priv.test.note",
            "--title",
            "Title <private>hidden_title</private>",
            "--description",
            "Desc <private>hidden_desc</private>",
            "--body",
            mem_body,
            "--tag",
            "pubtag <private>hidden_mem_tag</private>",
            "--alias",
            "pubalias <private>hidden_mem_alias</private>",
            "--scope-id",
            "personal",
        ]);

        // 2. Workstream + Workstream Ref
        run_cli(&[
            "ws",
            "create",
            "priv-ws",
            "--title",
            "WS <private>hidden_ws_title</private>",
            "--goal",
            "Goal <private>hidden_ws_goal</private>",
        ]);
        let ref_file = work_dir.path().join("ref.md");
        fs::write(
            &ref_file,
            if mode == "mask" {
                "Ref visible <private>hidden_ref_word</private> and custom_cli_secret_998877"
            } else {
                "Ref visible <private>hidden_ref_word</private> clean"
            },
        )
        .unwrap();
        let ref_res = run_cli(&[
            "ws",
            "add-ref",
            "priv-ws",
            "priv-ref.md",
            "--file",
            ref_file.to_str().unwrap(),
        ]);
        let ref_id = ref_res["refs"][0]["id"].as_str().unwrap().to_string();

        // 3. Todo
        let todo_desc = if mode == "mask" {
            "Todo public <private>hidden_todo_word</private> key=custom_cli_secret_998877"
        } else {
            "Todo public <private>hidden_todo_word</private> end"
        };
        let todo_res = run_cli(&[
            "todo",
            "create",
            "Todo title <private>hidden_todo_title</private>",
            "--description",
            todo_desc,
            "--tag",
            "todotag <private>hidden_todo_tag</private>",
            "--workstream",
            "priv-ws",
        ]);
        let todo_id = todo_res["todo"]["id"].as_str().unwrap().to_string();

        // 4. Skill save (verify sanitized content AND recomputed blake3 hash)
        let sk_res = run_cli(&[
            "skill",
            "save",
            skill_dir.to_str().unwrap(),
            "--slug",
            "priv-skill",
        ]);
        let sk_hash_live = sk_res["bundle_blake3"].as_str().unwrap().to_string();

        let verify_all = |phase: &str| {
            let mem = run_cli(&["memory", "get", "priv.test.note"]);
            let mb = mem["memory"]["body"].as_str().unwrap();
            assert!(mb.contains("Public A") && mb.contains("mid"), "mode={} phase={} mb={}", mode, phase, mb);
            assert!(
                !mb.contains("outer")
                    && !mb.contains("inner")
                    && !mb.contains("nested_tail")
                    && !mb.contains("secret_two")
                    && !mb.contains("unclosed_tail"),
                "mode={} phase={} mb={}",
                mode,
                phase,
                mb
            );
            assert!(!mem["memory"]["title"].as_str().unwrap().contains("hidden_title"));
            assert!(!mem["memory"]["description"].as_str().unwrap().contains("hidden_desc"));
            assert!(!mem["memory"]["tags"].to_string().contains("hidden_mem_tag"));
            assert!(!mem["memory"]["aliases"].to_string().contains("hidden_mem_alias"));

            let ws = run_cli(&["ws", "get", "priv-ws"]);
            assert!(!ws["workstream"]["title"].as_str().unwrap().contains("hidden_ws_title"));
            assert!(!ws["workstream"]["goal"].as_str().unwrap().contains("hidden_ws_goal"));

            let rf = run_cli(&["ws", "get-ref", &ref_id]);
            let rc = rf["ref"]["content_md"].as_str().unwrap();
            assert!(rc.contains("Ref visible") && !rc.contains("hidden_ref_word"), "mode={} phase={} rc={}", mode, phase, rc);

            let td = run_cli(&["todo", "get", &todo_id]);
            let tdesc = td["todo"]["description"].as_str().unwrap();
            assert!(tdesc.contains("Todo public") && !tdesc.contains("hidden_todo_word"), "mode={} phase={} tdesc={}", mode, phase, tdesc);
            assert!(!td["todo"]["title"].as_str().unwrap().contains("hidden_todo_title"));
            assert!(!td["todo"]["tags"].to_string().contains("hidden_todo_tag"));

            let sk = run_cli(&["skill", "inspect", "priv-skill"]);
            let sk_md = sk["content"].as_str().unwrap();
            assert!(sk_md.contains("Public line") && !sk_md.contains("hidden_skill_body"), "mode={} phase={} sk_md={}", mode, phase, sk_md);
            assert!(!sk["description"].as_str().unwrap().contains("hidden_skill_desc"));
            let mut expected_files = std::collections::BTreeMap::new();
            expected_files.insert("SKILL.md".to_string(), sk_md.to_string());
            assert_eq!(
                kernel_core::skill_bundle::compute_skill_bundle_hash(&expected_files),
                sk_hash_live
            );

            if mode == "mask" {
                assert!(mb.contains("[REDACTED:known_secret]") && !mb.contains("custom_cli_secret_998877"));
                assert!(rc.contains("[REDACTED:known_secret]") && !rc.contains("custom_cli_secret_998877"));
                assert!(tdesc.contains("[REDACTED:known_secret]") && !tdesc.contains("custom_cli_secret_998877"));
                assert!(sk_md.contains("[REDACTED:known_secret]") && !sk_md.contains("custom_cli_secret_998877"));
            }
        };

        verify_all("before-restart");

        // Stop daemon, wipe disposable SQLite cache/index.db*, restart to force full OpLog rebuild, and re-verify!
        stop_child(&mut daemon);
        for name in ["index.db", "index.db-wal", "index.db-shm"] {
            let _ = fs::remove_file(home_dir.path().join("cache").join(name));
        }
        let mut daemon2 = spawn_and_wait(&bin, home_dir.path()).await;
        verify_all("after-index-rebuild");
        stop_child(&mut daemon2);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cli_data_plane_rekey_exits_nonzero_when_missing_blobs_and_transcripts_only_skips_images() {
    let bin = cli_bin();
    let home_dir = short_tempdir();
    let dp_dir = short_tempdir();
    let dp_dir_2 = short_tempdir();
    fs::write(
        home_dir.path().join("config.toml"),
        format!(
            "[mounts.m_local]\nbackend = \"fs\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = true\nencrypt_tables = false\n",
            dp_dir.path().display()
        ),
    )
    .unwrap();

    // Seed an artifact referencing a missing local blob + a local Todo image
    let store = kernel_store::Store::open(home_dir.path()).unwrap();
    let (img_bf, _) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\ncli_rekey_img", "png")
        .unwrap();
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_cli_missing".into(),
                uri: "data://ws/demo/missing_cli".into(),
                title: "MissingCli".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "deadbeef_missing".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 10,
                object_count: 1,
                etag: "deadbeef".into(),
                schema: serde_json::json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: serde_json::json!({
                    "versions": [{ "version": "v1", "local_blob_sha256": "deadbeef_missing" }]
                }),
                verification_status: "verified".into(),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();
    drop(store);

    // 1. Offline `--rekey` with missing blob MUST exit non-zero, print incomplete JSON report,
    //    AND abort atomically before pushing any todo images!
    let out_offline = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--rekey",
        ])
        .output()
        .unwrap();
    assert!(!out_offline.status.success(), "expected non-zero exit on incomplete rekey");
    let v_off: serde_json::Value = serde_json::from_slice(&out_offline.stdout).unwrap();
    assert_eq!(v_off["ok"], serde_json::json!(false));
    assert_eq!(v_off["report"]["incomplete"], serde_json::json!(true));
    assert_eq!(v_off["report"]["skipped_missing_blobs"], serde_json::json!(1));
    assert_eq!(v_off["report"]["todo_images_pushed"], serde_json::json!(0));
    assert!(
        !dp_dir.path().join(format!("todo_images/{}", img_bf)).exists(),
        "atomic rekey preflight must not push todo images when an artifact blob is missing"
    );

    // 1b. `--tables-only` and `--transcripts-only` must be mutually exclusive in CLI parsing
    let out_conflict = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--tables-only",
            "--transcripts-only",
        ])
        .output()
        .unwrap();
    assert!(
        !out_conflict.status.success(),
        "expected clap conflict error when both --tables-only and --transcripts-only are passed"
    );

    // 2. Switch target to dp_dir_2 and run `--transcripts-only --rekey` -> exits 0 and leaves todo images untouched!
    fs::write(
        home_dir.path().join("config.toml"),
        format!(
            "[mounts.m_local]\nbackend = \"fs\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = true\nencrypt_tables = false\n",
            dp_dir_2.path().display()
        ),
    )
    .unwrap();
    let out_tx = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--transcripts-only",
            "--rekey",
        ])
        .output()
        .unwrap();
    assert!(
        out_tx.status.success(),
        "transcripts-only rekey failed: {}",
        String::from_utf8_lossy(&out_tx.stderr)
    );
    let v_tx: serde_json::Value = serde_json::from_slice(&out_tx.stdout).unwrap();
    assert_eq!(v_tx["ok"], serde_json::json!(true));
    assert_eq!(v_tx["report"]["todo_images_pushed"], serde_json::json!(0));
    assert!(!dp_dir_2
        .path()
        .join(format!("todo_images/{}", img_bf))
        .exists());
}

#[cfg(unix)]
#[tokio::test]
async fn cli_offline_purge_transcript_cleans_remote_or_retains_retry_record() {
    let bin = cli_bin();
    let home_dir = short_tempdir();
    let dp_dir = short_tempdir();
    let sentinel = dp_dir.path().join(".dp-mounted");
    fs::write(&sentinel, b"ok").unwrap();
    fs::write(
        home_dir.path().join("config.toml"),
        format!(
            "[mounts.m_local]\nbackend = \"fs\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nmount_sentinel = \".dp-mounted\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = false\n",
            dp_dir.path().display()
        ),
    )
    .unwrap();

    let store = kernel_store::Store::open(home_dir.path()).unwrap();
    let f1 = home_dir.path().join("t1.jsonl");
    let f2 = home_dir.path().join("t2.jsonl");
    fs::write(&f1, "{\"role\":\"user\",\"content\":\"offline purge direct\"}\n").unwrap();
    fs::write(&f2, "{\"role\":\"user\",\"content\":\"offline purge retry\"}\n").unwrap();
    store
        .ingest_transcript_file(&f1, "generic", Some("ses_off_ok"), None, "", "", kernel_core::ops::ActorRef::default())
        .unwrap();
    store
        .ingest_transcript_file(&f2, "generic", Some("ses_off_retry"), None, "", "", kernel_core::ops::ActorRef::default())
        .unwrap();
    drop(store);

    // Sync both sessions to dp_dir while offline
    let sync_out = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "data-plane", "sync"])
        .output()
        .unwrap();
    assert!(sync_out.status.success(), "sync failed: {}", String::from_utf8_lossy(&sync_out.stderr));

    // 1. Daemon stopped + reachable Data Plane: offline purge removes remote copy immediately!
    let p1 = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "purge-transcript", "ses_off_ok"])
        .output()
        .unwrap();
    assert!(p1.status.success(), "purge 1 failed: {}", String::from_utf8_lossy(&p1.stderr));
    let v1: serde_json::Value = serde_json::from_slice(&p1.stdout).unwrap();
    assert_eq!(v1["removed_remote_blobs"], serde_json::json!(1));
    assert_eq!(v1["unresolved_remote_blobs"], serde_json::json!(0));
    let rem1: Vec<_> = fs::read_dir(dp_dir.path().join("transcripts/ses_off_ok"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .collect();
    assert!(rem1.is_empty());

    // 2. Disconnect sentinel -> offline purge removes local, reports unresolved=1 & keeps retry record;
    //    reconnecting sentinel and retrying `purge-transcript ses_off_retry` cleans the remote copy!
    fs::remove_file(&sentinel).unwrap();
    let p2_unavail = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "purge-transcript", "ses_off_retry"])
        .output()
        .unwrap();
    assert!(p2_unavail.status.success());
    let v2a: serde_json::Value = serde_json::from_slice(&p2_unavail.stdout).unwrap();
    assert_eq!(v2a["removed_remote_blobs"], serde_json::json!(0));
    assert_eq!(v2a["unresolved_remote_blobs"], serde_json::json!(1));

    // Even if `cache/index.db*` is wiped & rebuilt before reconnecting, durable `transcript_remote_objects`
    // retains the pending remote key so retrying `purge-transcript` still deletes it!
    for entry in fs::read_dir(home_dir.path().join("cache")).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = fs::remove_file(entry.path());
        }
    }

    fs::write(&sentinel, b"ok").unwrap();
    let p2_retry = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "purge-transcript", "ses_off_retry"])
        .output()
        .unwrap();
    assert!(p2_retry.status.success());
    let v2b: serde_json::Value = serde_json::from_slice(&p2_retry.stdout).unwrap();
    assert_eq!(v2b["removed_remote_blobs"], serde_json::json!(1));
    assert_eq!(v2b["unresolved_remote_blobs"], serde_json::json!(0));
    let rem2: Vec<_> = fs::read_dir(dp_dir.path().join("transcripts/ses_off_retry"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .collect();
    assert!(rem2.is_empty());
}

#[tokio::test]
async fn cli_demo_seed_only_and_live_disposable_server_lifecycle() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    // 1. Direct port helper covers both explicit port and ephemeral 0 allocation
    assert_eq!(kernel_cli::demo::resolve_demo_port(17899).unwrap(), 17899);
    let eph = kernel_cli::demo::resolve_demo_port(0).unwrap();
    assert!(eph > 0);

    // 2. `--seed-only` via run_cli seeds a disposable workspace and exits cleanly
    let code = run_cli(Cli {
        home: None,
        space: None,
        session_id: None,
        command: Commands::Demo {
            port: 0,
            no_open: true,
            seed_only: true,
        },
    })
    .await
    .unwrap();
    assert_eq!(code, 0);

    // 3. Real subprocess `chaosfold demo --port 0` with stub browser opener on PATH:
    //    verifies live HTTP Workbench APIs (workstreams, views, healthz) & clean SIGTERM shutdown!
    let fake_bin = short_tempdir();
    let open_log = fake_bin.path().join("opened.txt");
    #[cfg(target_os = "macos")]
    let opener_name = "open";
    #[cfg(not(target_os = "macos"))]
    let opener_name = "xdg-open";
    let opener_path = fake_bin.path().join(opener_name);
    fs::write(
        &opener_path,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" > \"{0}.tmp\" && mv \"{0}.tmp\" \"{0}\"\n",
            open_log.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&opener_path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let orig_path = std::env::var("PATH").unwrap_or_default();
    let test_path = format!("{}:{}", fake_bin.path().display(), orig_path);

    let mut child = Command::new(cli_bin())
        .args(["demo", "--port", "0"])
        .env("PATH", &test_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut demo_url = String::new();
    for _ in 0..10 {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        let t = line.trim();
        if t.starts_with("http://127.0.0.1:") {
            demo_url = t.to_string();
            break;
        }
    }
    assert!(
        demo_url.starts_with("http://127.0.0.1:"),
        "demo did not emit localhost URL"
    );

    // Hit live demo HTTP endpoints with curl to confirm seeded workstreams & dynamic view evaluate live!
    let parsed_base = demo_url.split('?').next().unwrap().trim_end_matches('/');
    let token = demo_url
        .split("token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let ws_out = Command::new("curl")
        .args([
            "-fsS",
            "-H",
            &format!("Authorization: Bearer {}", token),
            &format!("{}/api/v1/workstreams", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(ws_out.status.success());
    let ws_json: serde_json::Value = serde_json::from_slice(&ws_out.stdout).unwrap();
    let ws_list = ws_json["workstreams"].as_array().unwrap();
    assert_eq!(ws_list.len(), 8);
    let top_level_count = ws_list
        .iter()
        .filter(|w| w["parent_workstream_id"].is_null())
        .count();
    assert_eq!(top_level_count, 3);
    for w in ws_list {
        let total_todos = w["open_todos_count"].as_u64().unwrap_or(0)
            + w["done_todos_count"].as_u64().unwrap_or(0);
        assert!(
            total_todos >= 2,
            "demo workstream {} should have >= 2 todos, got {}",
            w["slug"],
            total_todos
        );
    }

    let dag_out = Command::new("curl")
        .args([
            "-fsS",
            "-H",
            &format!("Authorization: Bearer {}", token),
            &format!("{}/api/v1/workstreams/checkout-latency-v2/dag", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(dag_out.status.success());
    let dag_json: serde_json::Value = serde_json::from_slice(&dag_out.stdout).unwrap();
    let dag = &dag_json["dag"];
    assert_eq!(dag["waves"].as_array().unwrap().len(), 3);
    assert_eq!(dag["edges"].as_array().unwrap().len(), 6);
    assert_eq!(dag["counts"]["total"], serde_json::json!(5));
    assert_eq!(dag["counts"]["done"], serde_json::json!(2));
    assert_eq!(dag["counts"]["running"], serde_json::json!(1));
    assert_eq!(dag["counts"]["ready"], serde_json::json!(1));
    assert_eq!(dag["counts"]["waiting"], serde_json::json!(1));
    assert_eq!(
        dag["ready_to_launch"],
        serde_json::json!(["checkout-canary-ramp"])
    );

    let status_out = Command::new("curl")
        .args([
            "-fsS",
            "-H",
            &format!("Authorization: Bearer {}", token),
            &format!("{}/api/v1/status", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["replica"]["device_label"], serde_json::json!("demo-workstation"));
    assert_eq!(status_json["replica"]["replica_id"], serde_json::json!("rep_demo_workstation"));
    assert_eq!(
        status_json["replica"]["hw_fingerprint_sha256"],
        serde_json::json!(kernel_store::replica::DEMO_HW_FINGERPRINT)
    );

    let vw_out = Command::new("curl")
        .args([
            "-fsS",
            "-H",
            &format!("Authorization: Bearer {}", token),
            &format!("{}/api/v1/views/rcp_demo_view/run", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(vw_out.status.success());
    let vw_json: serde_json::Value = serde_json::from_slice(&vw_out.stdout).unwrap();
    assert_eq!(vw_json["passed"], serde_json::json!(true));
    assert_eq!(
        vw_json["queries"]["summary"]["row_count"],
        serde_json::json!(4)
    );
    for (view_id, qname, expected_rows) in [
        ("rcp_demo_slo_view", "fleet", 6u64),
        ("rcp_demo_canary_view", "trend", 12u64),
    ] {
        let extra_out = Command::new("curl")
            .args([
                "-fsS",
                "-H",
                &format!("Authorization: Bearer {}", token),
                &format!("{}/api/v1/views/{}/run", parsed_base, view_id),
            ])
            .output()
            .unwrap();
        assert!(extra_out.status.success(), "demo view {} failed", view_id);
        let extra_json: serde_json::Value = serde_json::from_slice(&extra_out.stdout).unwrap();
        assert_eq!(extra_json["passed"], serde_json::json!(true));
        assert_eq!(
            extra_json["queries"][qname]["row_count"],
            serde_json::json!(expected_rows)
        );
    }
    let graph_out = Command::new("curl")
        .args([
            "-fsS",
            "-H",
            &format!("Authorization: Bearer {}", token),
            &format!("{}/api/v1/graph/overview", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(graph_out.status.success());
    let graph_json: serde_json::Value = serde_json::from_slice(&graph_out.stdout).unwrap();
    assert_eq!(graph_json["nodes"].as_array().unwrap().len(), 134);
    assert!(graph_json["edges"].as_array().unwrap().len() >= 150);
    assert_eq!(kernel_cli::demo::resolve_demo_port(17789).unwrap(), 17789);
    assert!(kernel_cli::demo::resolve_demo_port(0).unwrap() > 0);
    let empty_home = tempfile::tempdir().unwrap();
    assert!(
        !kernel_cli::demo::wait_and_announce_demo(
            empty_home.path().to_path_buf(),
            17789,
            true,
            1,
            std::time::Duration::from_millis(1)
        )
        .await
    );
    kernel_cli::demo::announce_demo_ready(empty_home.path(), 17789, true);

    // Verify stub opener received the demo URL, then cleanly stop via SIGTERM
    for _ in 0..100 {
        if open_log.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(fs::read_to_string(&open_log).unwrap().trim(), demo_url);

    let _ = Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status();
    let st = child.wait().unwrap();
    assert!(st.success(), "chaosfold demo did not exit cleanly on SIGTERM: {:?}", st);
}

#[test]
fn open_cli_store_retains_exclusive_instance_lock_for_store_lifetime() {
    let dir = tempfile::tempdir().unwrap();
    let resolved = kernel_cli::agent_cmds::resolve_cli_space(dir.path(), None, dir.path()).unwrap();
    let store1 = kernel_cli::agent_cmds::open_cli_store(dir.path(), &resolved).unwrap();
    // While store1 is alive, another offline CLI open (or daemon boot) MUST fail closed!
    assert!(kernel_cli::agent_cmds::open_cli_store(dir.path(), &resolved).is_err());
    drop(store1);
    // Once store1 is dropped, lock is released and another open succeeds cleanly
    let _store2 = kernel_cli::agent_cmds::open_cli_store(dir.path(), &resolved).unwrap();
}

#[tokio::test]
async fn high_roi_online_scope_merge_error_exit_code_and_updater_delayed_lock_restart() {
    use kernel_cli::updater::restart_updated_daemon;
    use kernel_cli::{Cli, Commands, ScopeAction};

    // 1. Online `chaosfold scope merge` with invalid same from==to returns exit code 1 (not 0!)
    let home = short_tempdir();
    let bin = cli_bin();
    let mut daemon_child = Command::new(bin)
        .args([
            "--home",
            &home.path().to_string_lossy(),
            "serve",
            "--http-port",
            "0",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let uds = kernel_uds::UdsClient::new(home.path());
    for _ in 0..200 {
        if uds.healthz().await {
            break;
        }
        if let Ok(Some(st)) = daemon_child.try_wait() {
            let out = daemon_child.wait_with_output().unwrap();
            panic!(
                "daemon exited early ({}): {}",
                st,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(uds.healthz().await);

    let exit_code = run_cli(Cli {
        home: Some(home.path().to_path_buf()),
        space: None,
        session_id: None,
        command: Commands::Scope {
            action: ScopeAction::Merge {
                from: "personal".into(),
                to: "personal".into(),
            },
        },
    })
    .await
    .unwrap();
    assert_eq!(exit_code, 1, "failed online scope merge must return exit code 1");

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();

    // 2. `restart_updated_daemon` waits for a departing old daemon to release `daemon.instance.lock`
    //    and then spawns the new binary instead of permanently giving up!
    let upd_home = short_tempdir();
    fs::write(upd_home.path().join("config.toml"), "http_port = 0\n").unwrap();
    let held_lock = kernel_uds::try_acquire_instance_lock(upd_home.path()).unwrap();
    let release_thread = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        let _ = fs2::FileExt::unlock(&held_lock);
        drop(held_lock);
    });
    let restarted = restart_updated_daemon(upd_home.path(), std::path::Path::new(bin), 120, 25);
    release_thread.join().unwrap();
    assert!(
        restarted,
        "restart_updated_daemon must spawn new daemon once old lock is released"
    );
    let pid_txt = fs::read_to_string(upd_home.path().join("run/daemon.pid")).unwrap();
    let new_pid: u32 = pid_txt.trim().parse().unwrap();
    let _ = Command::new("kill")
        .args(["-TERM", &new_pid.to_string()])
        .status();
    for _ in 0..40 {
        if !kernel_uds::is_daemon_running(upd_home.path()) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}
