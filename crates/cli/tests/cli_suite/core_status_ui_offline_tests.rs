use kernel_core::branding::DEFAULT_HTTP_PORT;
use kernel_core::config::resolve_socket_path;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_uds::UdsClient;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir, spawn_mock_uds_server};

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
    for _ in 0..400 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        if let Some(status) = daemon_child.try_wait().unwrap() {
            panic!("daemon exited prematurely with status {status}");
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
    assert_eq!(status_json["daemon_running"], Value::Bool(true));
    assert!(status_json.get("replica").is_some());

    // 2. `chaosfold ui` without `--open`
    let ui_out = Command::new(cli_bin())
        .args(["--home", &home_str, "ui"])
        .env("RUST_LOG", "warn")
        .output()
        .unwrap();
    assert!(ui_out.status.success());
    let ui_url = String::from_utf8(ui_out.stdout).unwrap();
    assert!(ui_url.trim().starts_with("http://127.0.0.1:0/?pair="));
    assert!(!ui_url.contains("token="));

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
    let opened_stdout = String::from_utf8(ui_open_out.stdout).unwrap();
    assert!(captured.starts_with("http://127.0.0.1:0/?pair="));
    assert_ne!(captured, ui_url.trim(), "each ui invocation must mint a fresh single-use pair code");
    assert!(
        opened_stdout.lines().next().unwrap_or("").trim() == "http://127.0.0.1:0",
        "ui --open must print clean base URL without leaking an unused ?pair= credential, got: {opened_stdout}"
    );
    assert!(
        !opened_stdout.contains("?pair=") && !opened_stdout.contains("token="),
        "ui --open stdout must not leave a lingering secret URL in terminal scrollback: {opened_stdout}"
    );
    assert!(
        opened_stdout.contains("chaosfold ui"),
        "ui --open stdout should tell the user how to get a copyable URL for another browser: {opened_stdout}"
    );

    // 3b. `chaosfold ui --open` when browser launcher is unavailable (e.g. headless SSH):
    // must fall back to printing the usable one-time `?pair=` URL instead of claiming success.
    let empty_bin_dir = short_tempdir();
    let ui_open_fallback = Command::new(cli_bin())
        .args(["--home", &home_str, "ui", "--open"])
        .env("PATH", empty_bin_dir.path())
        .output()
        .unwrap();
    assert!(ui_open_fallback.status.success());
    let fallback_stdout = String::from_utf8(ui_open_fallback.stdout).unwrap();
    assert!(
        fallback_stdout.lines().next().unwrap_or("").starts_with("http://127.0.0.1:0/?pair="),
        "ui --open must fall back to printing copyable pair URL when browser spawn fails, got: {fallback_stdout}"
    );
    assert!(
        fallback_stdout.contains("Could not launch a browser automatically"),
        "ui --open fallback should explain why the link was printed: {fallback_stdout}"
    );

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
        format!("http://127.0.0.1:{}/?pair=pair_mock_123", DEFAULT_HTTP_PORT)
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
                        causality: None,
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
                    causality: None,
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
