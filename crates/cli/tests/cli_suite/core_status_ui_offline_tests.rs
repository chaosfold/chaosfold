use kernel_core::branding::DEFAULT_HTTP_PORT;
use kernel_core::config::resolve_socket_path;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{
    cli_bin, short_tempdir, spawn_cli_daemon_with_ephemeral_port,
    spawn_inprocess_daemon_with_ephemeral_port, spawn_mock_uds_server,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_daemon_subcommands_status_ui_open_hook_and_asset_register() {
    let home = short_tempdir();
    let home_str = home.path().to_str().unwrap().to_string();
    let daemon_cwd = short_tempdir();
    let cli_cwd = short_tempdir();

    // Start `chaosfold --home <tmp> daemon --http-port <port>` with ephemeral-port collision retry.
    let (http_port, mut daemon_child) =
        spawn_cli_daemon_with_ephemeral_port(home.path(), daemon_cwd.path()).await;
    let expected_base = format!("http://127.0.0.1:{http_port}");
    let expected_pair_prefix = format!("{expected_base}/?pair=");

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
    assert!(ui_url.trim().starts_with(&expected_pair_prefix));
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
    assert!(captured.starts_with(&expected_pair_prefix));
    assert_ne!(captured, ui_url.trim(), "each ui invocation must mint a fresh single-use pair code");
    assert!(
        opened_stdout.lines().next().unwrap_or("").trim() == expected_base,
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
        fallback_stdout.lines().next().unwrap_or("").starts_with(&expected_pair_prefix),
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
            "dataset://test/sample",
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

    // Online `ingest-transcript` with nonexistent file MUST fail non-zero (matching offline parity).
    let missing_t = fake_bin_dir.path().join("does-not-exist.jsonl");
    let live_ing_err = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            missing_t.to_str().unwrap(),
            "--session-id",
            "ses_live_missing",
        ])
        .output()
        .unwrap();
    assert!(
        !live_ing_err.status.success(),
        "online ingest-transcript on missing file must exit non-zero (stdout={}, stderr={})",
        String::from_utf8_lossy(&live_ing_err.stdout),
        String::from_utf8_lossy(&live_ing_err.stderr)
    );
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

    // 6b. Online `ingest-transcript` with a relative path MUST resolve against the CLI's CWD,
    // never the daemon's CWD.
    fs::write(
        daemon_cwd.path().join("conversation.jsonl"),
        format!("{}\n", json!({"role": "user", "content": "DAEMON_CWD_PRIVATE_WRONG"})),
    )
    .unwrap();
    fs::write(
        cli_cwd.path().join("conversation.jsonl"),
        format!("{}\n", json!({"role": "user", "content": "CLI_CWD_EXPECTED_CONTENT"})),
    )
    .unwrap();
    let rel_ing = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            "conversation.jsonl",
            "--session-id",
            "review",
        ])
        .output()
        .unwrap();
    assert!(
        rel_ing.status.success(),
        "relative online ingest failed: {}",
        String::from_utf8_lossy(&rel_ing.stderr)
    );

    // 6c. Online `purge-transcript` MUST percent-encode session IDs containing URI delimiters
    // (e.g. `review?draft`) so purging `review?draft` never deletes `review`.
    let draft_t = cli_cwd.path().join("draft.jsonl");
    fs::write(
        &draft_t,
        format!("{}\n", json!({"role": "user", "content": "DRAFT_TO_BE_PURGED"})),
    )
    .unwrap();
    let draft_ing = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "ingest-transcript",
            draft_t.to_str().unwrap(),
            "--session-id",
            "review?draft",
        ])
        .output()
        .unwrap();
    assert!(draft_ing.status.success());

    let purge_draft = Command::new(cli_bin())
        .args(["--home", &home_str, "purge-transcript", "review?draft"])
        .output()
        .unwrap();
    assert!(
        purge_draft.status.success(),
        "purge-transcript 'review?draft' failed: {}",
        String::from_utf8_lossy(&purge_draft.stderr)
    );

    // 6d. Relative `skill save` and `skill push --path` resolve against CLI CWD, never daemon CWD.
    fs::create_dir_all(daemon_cwd.path().join("rel-skill")).unwrap();
    fs::write(
        daemon_cwd.path().join("rel-skill/SKILL.md"),
        "# WRONG DAEMON CWD SKILL\n",
    )
    .unwrap();
    fs::create_dir_all(cli_cwd.path().join("rel-skill")).unwrap();
    fs::write(
        cli_cwd.path().join("rel-skill/SKILL.md"),
        "# CLI_CWD_SKILL_V1\n",
    )
    .unwrap();
    let sk_save = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", &home_str, "skill", "save", "./rel-skill"])
        .output()
        .unwrap();
    assert!(
        sk_save.status.success(),
        "relative skill save failed: {}",
        String::from_utf8_lossy(&sk_save.stderr)
    );
    let sk_insp_v1 = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", &home_str, "skill", "inspect", "rel-skill", "--file", "SKILL.md"])
        .output()
        .unwrap();
    assert!(sk_insp_v1.status.success());
    let sk_insp_v1_out = String::from_utf8_lossy(&sk_insp_v1.stdout);
    assert!(sk_insp_v1_out.contains("CLI_CWD_SKILL_V1"), "got: {sk_insp_v1_out}");
    assert!(!sk_insp_v1_out.contains("WRONG DAEMON CWD SKILL"));

    fs::write(
        cli_cwd.path().join("rel-skill/SKILL.md"),
        "# CLI_CWD_SKILL_V2\n",
    )
    .unwrap();
    let sk_push = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "skill",
            "push",
            "rel-skill",
            "--path",
            "./rel-skill",
        ])
        .output()
        .unwrap();
    assert!(
        sk_push.status.success(),
        "relative skill push failed: {}",
        String::from_utf8_lossy(&sk_push.stderr)
    );
    let sk_insp = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", &home_str, "skill", "inspect", "rel-skill", "--file", "SKILL.md"])
        .output()
        .unwrap();
    assert!(sk_insp.status.success());
    let sk_insp_out = String::from_utf8_lossy(&sk_insp.stdout);
    assert!(sk_insp_out.contains("CLI_CWD_SKILL_V2"), "got: {sk_insp_out}");
    assert!(!sk_insp_out.contains("WRONG DAEMON CWD SKILL"));

    // 6e. Online `dream complete` without `--notes` succeeds; invalid dream/cache/asset-register
    //     calls return non-zero exit codes instead of swallowing daemon HTTP 4xx/5xx responses.
    let d_prep = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "prepare", "--force"])
        .output()
        .unwrap();
    assert!(d_prep.status.success());
    let prep_json: serde_json::Value = serde_json::from_slice(&d_prep.stdout).unwrap();
    let run_id = prep_json["run_id"].as_str().unwrap();
    let d_comp = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "complete", "--run-id", run_id])
        .output()
        .unwrap();
    assert!(
        d_comp.status.success(),
        "dream complete without --notes failed: {}",
        String::from_utf8_lossy(&d_comp.stderr)
    );
    let d_bad = Command::new(cli_bin())
        .args(["--home", &home_str, "dream", "complete", "--run-id", "nonexistent-run"])
        .output()
        .unwrap();
    assert!(!d_bad.status.success(), "invalid dream complete must exit non-zero");

    let bad_asset_reg = Command::new(cli_bin())
        .args(["--home", &home_str, "asset-register", "/nonexistent-cli-asset-xyz"])
        .output()
        .unwrap();
    assert!(
        !bad_asset_reg.status.success(),
        "asset-register on missing file must exit non-zero"
    );

    // 6f. `wait_and_announce_demo` announces cleanly when live daemon reports a non-zero `http_port`.
    let demo_announced = kernel_cli::demo::wait_and_announce_demo(
        home.path().to_path_buf(),
        http_port,
        true,
        5,
        std::time::Duration::from_millis(20),
    )
    .await;
    assert!(
        demo_announced,
        "wait_and_announce_demo should announce when daemon has non-zero http_port"
    );

    // 6g. `space init` resolves relative `--root-dir` to absolute path and preserves `--priority`
    //     on subsequent label-only updates.
    let sp_home = short_tempdir();
    let sp_home_str = sp_home.path().to_str().unwrap();
    let sp_init_1 = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            sp_home_str,
            "space",
            "init",
            "beta",
            "--root-dir",
            "./team-storage",
            "--path",
            "/projects/shared",
            "--priority",
            "10",
        ])
        .output()
        .unwrap();
    assert!(
        sp_init_1.status.success(),
        "space init failed: {}",
        String::from_utf8_lossy(&sp_init_1.stderr)
    );
    let sp_init_2 = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", sp_home_str, "space", "init", "beta", "--label", "Updated Beta"])
        .output()
        .unwrap();
    assert!(sp_init_2.status.success());
    let sp_cfg = kernel_core::config::Config::load_strict(sp_home.path()).unwrap();
    let beta_cfg = &sp_cfg.spaces["beta"];
    assert_eq!(beta_cfg.label, "Updated Beta");
    assert_eq!(beta_cfg.priority, 10, "label-only update must preserve priority");
    assert!(
        beta_cfg.root_dir.try_expand_tilde().unwrap().is_absolute(),
        "relative root_dir must be persisted as absolute path, got: {}",
        beta_cfg.root_dir
    );

    // 6h. `daily sync-transcripts --codex-sessions-dir ./sessions` resolves against CLI CWD,
    //     rejects blank or missing explicit overrides, and ingests the exact fixture session.
    let rel_codex_dir = cli_cwd.path().join("rel-codex-sessions");
    let empty_brain_dir = cli_cwd.path().join("empty-brain");
    let empty_claude_dir = cli_cwd.path().join("empty-claude");
    let empty_cursor_dir = cli_cwd.path().join("empty-cursor");
    fs::create_dir_all(&rel_codex_dir).unwrap();
    fs::create_dir_all(&empty_brain_dir).unwrap();
    fs::create_dir_all(&empty_claude_dir).unwrap();
    fs::create_dir_all(&empty_cursor_dir).unwrap();
    fs::write(
        rel_codex_dir.join("rollout-2026-01-01-rel.jsonl"),
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"ses_rel_cli_cwd\",\"cwd\":\"/tmp\"}}\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\",\"role\":\"user\",\"content\":[{\"type\":\"input_text\",\"text\":\"hello from cli cwd\"}]}}\n",
    )
    .unwrap();
    let sync_rel = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "daily",
            "sync-transcripts",
            "--brain-dir",
            "./empty-brain",
            "--codex-sessions-dir",
            "./rel-codex-sessions",
            "--claude-projects-dir",
            "./empty-claude",
            "--cursor-projects-dir",
            "./empty-cursor",
        ])
        .output()
        .unwrap();
    assert!(
        sync_rel.status.success(),
        "relative sync-transcripts failed: {}",
        String::from_utf8_lossy(&sync_rel.stderr)
    );
    let sync_rel_json: serde_json::Value = serde_json::from_slice(&sync_rel.stdout).unwrap();
    assert_eq!(
        sync_rel_json["scanned"].as_u64(),
        Some(1),
        "expected exactly the isolated relative codex session to be scanned: {sync_rel_json}"
    );
    let sync_blank = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "daily",
            "sync-transcripts",
            "--codex-sessions-dir",
            "",
        ])
        .output()
        .unwrap();
    assert!(
        !sync_blank.status.success(),
        "blank explicit --codex-sessions-dir must exit non-zero"
    );
    let sync_missing = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "daily",
            "sync-transcripts",
            "--codex-sessions-dir",
            "./does-not-exist-sessions",
        ])
        .output()
        .unwrap();
    assert!(
        !sync_missing.status.success(),
        "missing explicit --codex-sessions-dir must exit non-zero"
    );

    // 6i. `view check` exits non-zero (1) when error-level assertions fail (`ok: false`),
    //     while still printing the structured JSON report.
    let ds_file = cli_cwd.path().join("metrics_check.jsonl");
    fs::write(&ds_file, "{\"svc\":\"api\",\"p99\":12}\n").unwrap();
    let ds_put = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args([
            "--home",
            &home_str,
            "data",
            "put",
            "data://shared/ops/check_metrics",
            "--format",
            "jsonl",
            "--file",
            "./metrics_check.jsonl",
        ])
        .output()
        .unwrap();
    assert!(
        ds_put.status.success(),
        "data put failed: {}",
        String::from_utf8_lossy(&ds_put.stderr)
    );
    let bad_view = cli_cwd.path().join("failing_view.json");
    fs::write(
        &bad_view,
        serde_json::json!({
            "schema_v": 1,
            "inputs": { "m": "data://shared/ops/check_metrics" },
            "queries": {
                "summary": {
                    "sql": "SELECT svc, p99 FROM m",
                    "assertions": [{
                        "id": "need_100_rows",
                        "severity": "error",
                        "rule": { "type": "min_rows", "value": 100 }
                    }]
                }
            },
            "blocks": [{ "id": "b", "type": "assertion_banner", "query": "summary" }]
        })
        .to_string(),
    )
    .unwrap();
    let v_chk = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", &home_str, "view", "check", "--file", "./failing_view.json"])
        .output()
        .unwrap();
    assert_eq!(
        v_chk.status.code(),
        Some(1),
        "view check with failed error-level assertion must exit 1, stdout: {}, stderr: {}",
        String::from_utf8_lossy(&v_chk.stdout),
        String::from_utf8_lossy(&v_chk.stderr)
    );
    let v_chk_json: serde_json::Value = serde_json::from_slice(&v_chk.stdout).unwrap();
    assert_eq!(v_chk_json["ok"], serde_json::Value::Bool(false));
    assert_eq!(v_chk_json["mode"], "draft_check");

    let ok_view = cli_cwd.path().join("passing_view.json");
    fs::write(
        &ok_view,
        serde_json::json!({
            "schema_v": 1,
            "inputs": { "m": "data://shared/ops/check_metrics" },
            "queries": {
                "summary": {
                    "sql": "SELECT svc, p99 FROM m",
                    "assertions": [{
                        "id": "need_1_row",
                        "severity": "error",
                        "rule": { "type": "min_rows", "value": 1 }
                    }]
                }
            },
            "blocks": [{ "id": "b", "type": "assertion_banner", "query": "summary" }]
        })
        .to_string(),
    )
    .unwrap();
    let v_ok = Command::new(cli_bin())
        .current_dir(cli_cwd.path())
        .args(["--home", &home_str, "view", "check", "--file", "./passing_view.json"])
        .output()
        .unwrap();
    assert!(
        v_ok.status.success(),
        "passing view check must exit 0, stdout: {}, stderr: {}",
        String::from_utf8_lossy(&v_ok.stdout),
        String::from_utf8_lossy(&v_ok.stderr)
    );
    let v_ok_json: serde_json::Value = serde_json::from_slice(&v_ok.stdout).unwrap();
    assert_eq!(v_ok_json["ok"], serde_json::Value::Bool(true));

    // 6j. `write_line_safe` treats BrokenPipe as Ok(()) and propagates write AND flush I/O errors.
    struct MockWriter {
        write_err: Option<std::io::ErrorKind>,
        flush_err: Option<std::io::ErrorKind>,
    }
    impl std::io::Write for MockWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if let Some(kind) = self.write_err {
                return Err(std::io::Error::new(kind, "mock write error"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            if let Some(kind) = self.flush_err {
                return Err(std::io::Error::new(kind, "mock flush error"));
            }
            Ok(())
        }
    }
    assert!(kernel_cli::agent_cmds::write_line_safe(
        &mut MockWriter { write_err: Some(std::io::ErrorKind::BrokenPipe), flush_err: None },
        "ok"
    )
    .is_ok());
    assert!(kernel_cli::agent_cmds::write_line_safe(
        &mut MockWriter { write_err: Some(std::io::ErrorKind::WriteZero), flush_err: None },
        "fail"
    )
    .is_err());
    assert!(kernel_cli::agent_cmds::write_line_safe(
        &mut MockWriter { write_err: None, flush_err: Some(std::io::ErrorKind::BrokenPipe) },
        "ok-flush"
    )
    .is_ok());
    assert!(kernel_cli::agent_cmds::write_line_safe(
        &mut MockWriter { write_err: None, flush_err: Some(std::io::ErrorKind::WriteZero) },
        "fail-flush"
    )
    .is_err());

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

    // Verify both invariants directly against the persisted Store after clean daemon exit:
    let store_check = Store::open(home.path()).unwrap();
    let review_turns = store_check.read_transcript_turns("review", 0, 10).unwrap();
    assert_eq!(review_turns.len(), 1, "session `review` must survive purging `review?draft`");
    assert!(review_turns[0].content.contains("CLI_CWD_EXPECTED_CONTENT"));
    assert!(!review_turns[0].content.contains("DAEMON_CWD_PRIVATE_WRONG"));
    let draft_sess = store_check.get_transcript_session("review?draft").unwrap().unwrap();
    assert!(draft_sess.purged, "session `review?draft` must be purged");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn online_space_list_explicit_space_urls_and_daily_sync_exit_code() {
    let dir = short_tempdir();
    let home = dir.path().to_path_buf();
    let home_str = home.to_string_lossy().to_string();
    let mut cfg = kernel_core::config::Config::default();
    cfg.spaces.insert(
        "corp".into(),
        kernel_core::config::SpaceConfig {
            label: "Corp".into(),
            ..Default::default()
        },
    );
    cfg.save(&home).unwrap();

    let (_http_port, tx, srv) = spawn_inprocess_daemon_with_ephemeral_port(&home).await;

    // 1. Online `space list` honors `--space corp` instead of always returning `default`
    let sp_out = Command::new(cli_bin())
        .args(["--home", &home_str, "--space", "corp", "space", "list"])
        .output()
        .unwrap();
    assert!(sp_out.status.success(), "stderr: {}", String::from_utf8_lossy(&sp_out.stderr));
    let sp_v: Value = serde_json::from_slice(&sp_out.stdout).unwrap();
    assert_eq!(sp_v["active_space"], "corp");
    assert!(
        sp_v["spaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "corp" && s["loaded"] == true),
        "online space list must hit live daemon (loaded == true), got: {sp_v}"
    );

    // 2. Explicit `--space default` preserves `&space=default` in `ui` and `remote pair`
    let ui_def = Command::new(cli_bin())
        .args(["--home", &home_str, "--space", "default", "ui"])
        .output()
        .unwrap();
    assert!(ui_def.status.success());
    let ui_def_url = String::from_utf8(ui_def.stdout).unwrap();
    assert!(
        ui_def_url.trim().ends_with("&space=default"),
        "explicit --space default must be preserved in ui URL: {ui_def_url}"
    );

    let pair_def = Command::new(cli_bin())
        .args(["--home", &home_str, "--space", "default", "remote", "pair", "--json", "--no-qr"])
        .output()
        .unwrap();
    assert!(pair_def.status.success(), "stderr: {}", String::from_utf8_lossy(&pair_def.stderr));
    let pair_def_v: Value = serde_json::from_slice(&pair_def.stdout).unwrap();
    assert_eq!(pair_def_v["space"], "default");
    assert!(
        pair_def_v["pair_url"].as_str().unwrap().ends_with("&space=default"),
        "explicit --space default must be preserved in remote pair URL: {pair_def_v}"
    );

    let pair_corp = Command::new(cli_bin())
        .args(["--home", &home_str, "--space", "corp", "remote", "pair", "--json", "--no-qr"])
        .output()
        .unwrap();
    assert!(pair_corp.status.success());
    let pair_corp_v: Value = serde_json::from_slice(&pair_corp.stdout).unwrap();
    assert_eq!(pair_corp_v["space"], "corp");
    assert!(
        pair_corp_v["pair_url"].as_str().unwrap().ends_with("&space=corp"),
        "explicit --space corp must be preserved in remote pair URL: {pair_corp_v}"
    );

    // 3. `daily sync-transcripts` exits non-zero (1) while still printing JSON when `ok == false`
    // Switch config to single-space mode so unattributed conv-bad attempts ingest into default
    // and hits the broken WAL directory instead of being deferred as multi-space unattributed.
    kernel_core::config::Config::default().save(&home).unwrap();
    let err_brain = dir.path().join("broken-brain");
    let err_conv = err_brain.join("conv-bad/.system_generated/logs");
    fs::create_dir_all(&err_conv).unwrap();
    fs::write(
        err_conv.join("transcript.jsonl"),
        "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-01-14T05:00:00Z\",\"content\":\"<USER_REQUEST>\\nhello\\n</USER_REQUEST>\"}\n",
    )
    .unwrap();
    let wal_path = home.join("store/ops/current.wal");
    let _ = fs::remove_file(&wal_path);
    fs::create_dir_all(&wal_path).unwrap();
    let sync_out = Command::new(cli_bin())
        .args([
            "--home",
            &home_str,
            "daily",
            "sync-transcripts",
            "--brain-dir",
            err_brain.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(
        sync_out.status.code(),
        Some(1),
        "daily sync-transcripts must exit 1 when ok == false; stdout={} stderr={}",
        String::from_utf8_lossy(&sync_out.stdout),
        String::from_utf8_lossy(&sync_out.stderr)
    );
    let sync_v: Value = serde_json::from_slice(&sync_out.stdout).unwrap();
    assert_eq!(sync_v["ok"], false);
    assert!(!sync_v["errors"].as_array().unwrap().is_empty());

    let _ = tx.send(());
    let _ = srv.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_port_zero_fails_cleanly_for_ui_and_remote_pair() {
    use kernel_cli::{run_cli, Cli, Commands};

    let dir = short_tempdir();
    let home = dir.path().to_path_buf();

    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let h_srv = home.clone();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_srv, Some(0), None, async move {
            let _ = rx.await;
        })
        .await;
    });
    let uds = kernel_uds::UdsClient::new(&home);
    let mut ready = false;
    for _ in 0..80 {
        if uds.healthz().await {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ready, "UDS-only daemon failed to become healthy");

    let ui_err = run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Ui {
            open: false,
            host: None,
        },
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(ui_err.contains("http_port = 0"), "unexpected ui err: {ui_err}");

    let pair_err = run_cli(Cli {
        home: Some(home.clone()),
        space: None,
        session_id: None,
        command: Commands::Remote {
            action: kernel_cli::RemoteAction::Pair {
                ttl: 60,
                url: None,
                no_qr: true,
                json: false,
            },
        },
    })
    .await
    .unwrap_err()
    .to_string();
    assert!(pair_err.contains("http_port = 0"), "unexpected pair err: {pair_err}");

    // `wait_and_announce_demo` MUST refuse to announce when daemon reports `http_port: 0`.
    let demo_announced = kernel_cli::demo::wait_and_announce_demo(
        home.clone(),
        23653,
        true,
        3,
        std::time::Duration::from_millis(20),
    )
    .await;
    assert!(
        !demo_announced,
        "wait_and_announce_demo must not announce when daemon has http_port == 0"
    );

    let _ = tx.send(());
    let _ = srv.await;
}
