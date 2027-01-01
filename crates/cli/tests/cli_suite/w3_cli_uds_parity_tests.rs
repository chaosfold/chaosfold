use crate::cli_harness::{cli_bin, short_tempdir};
use kernel_core::config::resolve_socket_path;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use kernel_uds::UdsClient;
use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

fn init_git_repo_with_origin(dir: &Path, origin_url: &str) {
    fs::create_dir_all(dir).unwrap();
    assert!(Command::new("git")
        .current_dir(dir)
        .arg("init")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(dir)
        .args(["remote", "add", "origin", origin_url])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success());
}

fn run_cli_cmd(home: &Path, cwd: &Path, args: &[&str], stdin_bytes: Option<&[u8]>) -> std::process::Output {
    let mut cmd = Command::new(cli_bin());
    cmd.arg("--home")
        .arg(home)
        .args(args)
        .current_dir(cwd)
        .env_remove("CHAOSFOLD_SCOPE")
        .env_remove("CHAOSFOLD_SPACE")
        .env_remove("CHAOSFOLD_SESSION_ID")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(bytes) = stdin_bytes {
        cmd.stdin(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(bytes).unwrap();
        child.wait_with_output().unwrap()
    } else {
        cmd.stdin(Stdio::null()).output().unwrap()
    }
}

fn run_cli_json(home: &Path, cwd: &Path, args: &[&str], stdin_bytes: Option<&[u8]>) -> Value {
    let out = run_cli_cmd(home, cwd, args, stdin_bytes);
    assert!(
        out.status.success(),
        "cli {:?} failed ({}):\nstdout: {}\nstderr: {}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from cli {:?}: {e}\nstdout: {}",
            args,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

async fn start_live_daemon(home: &Path) -> std::process::Child {
    let child = Command::new(cli_bin())
        .args(["--home", home.to_str().unwrap(), "serve", "--http-port", "0"])
        .env("RUST_LOG", "error")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let uds = UdsClient::new(home);
    for _ in 0..300 {
        if uds.healthz().await {
            return child;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("daemon failed to become healthy for {}", home.display());
}

fn seed_parity_fixture(home: &Path, proj_scope: &str, other_scope: &str) {
    let store = Store::open(home).unwrap();
    let actor = ActorRef {
        kind: "test".into(),
        client: "w3-test".into(),
        session_id: None,
    };
    let mk_mem = |id: &str, key: &str, title: &str| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: true,
        freshness_profile: "conceptual".into(),
        description: format!("paritytoken {title}"),
        body: format!("Body for paritytoken {key}"),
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
    };
    store
        .commit_ops(actor.clone(), Some(proj_scope), vec![mk_mem("mem_w3_proj", "w3.proj-rule", "Proj Rule")])
        .unwrap();
    store
        .commit_ops(actor.clone(), Some("personal"), vec![mk_mem("mem_w3_pers", "w3.pers-rule", "Personal Rule")])
        .unwrap();
    store
        .commit_ops(actor.clone(), Some(other_scope), vec![mk_mem("mem_w3_other", "w3.other-rule", "Other Rule")])
        .unwrap();

    // Seed assets across project, personal, and unrelated project
    let mk_asset = |id: &str, uri: &str, title: &str| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: title.into(),
        description: "W3 parity asset".into(),
        kind: "table".into(),
        storage_mode: "reference".into(),
        source_url: format!("file:///tmp/{id}.csv"),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 16,
        object_count: 1,
        etag: String::new(),
        schema: json!({}),
        descriptor: kernel_core::models::AssetDescriptor {
            virtual_path: "W3".into(),
            ..Default::default()
        },
        current_version: String::new(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: "2026-04-01T00:00:00Z".into(),
    };
    store
        .commit_ops(actor.clone(), Some(proj_scope), vec![mk_asset("ast_w3_proj", "data://w3/proj", "Proj Asset")])
        .unwrap();
    store
        .commit_ops(actor.clone(), Some("personal"), vec![mk_asset("ast_w3_pers", "data://w3/pers", "Pers Asset")])
        .unwrap();
    store
        .commit_ops(actor.clone(), Some(other_scope), vec![mk_asset("ast_w3_other", "data://w3/other", "Other Asset")])
        .unwrap();

    // Seed an unrelated-project eval case + eval run to prove offline `eval list` never leaks global runs
    store
        .commit_ops(
            actor.clone(),
            Some(other_scope),
            vec![
                OpPayload::EvalCaseUpsert {
                    id: "eval_other_proj".into(),
                    case_id: "ev_other_proj".into(),
                    suite: "default".into(),
                    case_type: "qa".into(),
                    status: "active".into(),
                    description: String::new(),
                    question: "Other project question?".into(),
                    active_answer_id: "ans_1".into(),
                    current_answer: json!({ "answer": "Other project answer" }),
                    answer_history: json!([]),
                    evidence: json!([]),
                    diagnostics: json!({}),
                    tags: vec!["w3".into()],
                    timestamp: "2026-04-01T00:00:00Z".into(),
                },
                OpPayload::EvalRunAppend {
                    run_id: "run_other_proj".into(),
                    case_id: "ev_other_proj".into(),
                    verdict: "pass".into(),
                    trace_id: String::new(),
                    summary: json!({ "passed": true }),
                    ran_at: "2026-04-01T00:00:01Z".into(),
                },
            ],
        )
        .unwrap();

    // Seed dirty Stop-hook touches for offline eval/materialize & online asset/eval/dream/materialize
    for sid in [
        "ses_eval_off",
        "ses_mat_off",
        "ses_asset_on",
        "ses_eval_on",
        "ses_dream_on",
        "ses_mat_on",
    ] {
        store.record_session_touch(sid, "src/lib.rs").unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn w3_seam05_stale_daemon_refusal_across_dual_mode_commands() {
    let home = short_tempdir();
    let cwd = short_tempdir();
    let _inst_lock = kernel_uds::try_acquire_instance_lock(home.path()).unwrap();
    let sock = resolve_socket_path(home.path());
    fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let body = r#"{"status":"ok","version":"0.0.1","git_sha":"deadbee","replica_id":"rep_stale"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });

    for args in [
        &["asset", "tree"][..],
        &["eval", "list"][..],
        &["navigate"][..],
        &["locate", "--query", "demo"][..],
        &["query", "catalog"][..],
        &["dream", "status"][..],
        &["sync", "status"][..],
    ] {
        let out = run_cli_cmd(home.path(), cwd.path(), args, None);
        assert!(
            !out.status.success(),
            "SEAM_05: {:?} must fail closed against stale daemon",
            args
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("release 0.0.1 (deadbee)")
                && stderr.contains("serve --restart-if-running"),
            "SEAM_05: {:?} stderr must cite stale daemon mismatch & valid recovery command, got: {stderr}",
            args
        );
    }

    // `chaosfold serve` exits with DAEMON_LOCK_CONTENTION_EXIT_CODE (75) when instance lock is held
    let serve_contend = run_cli_cmd(home.path(), cwd.path(), &["serve", "--http-port", "0"], None);
    assert_eq!(
        serve_contend.status.code(),
        Some(kernel_core::protocol::DAEMON_LOCK_CONTENTION_EXIT_CODE),
        "S6_08: contended serve must exit with code 75, stderr: {}",
        String::from_utf8_lossy(&serve_contend.stderr)
    );

    srv.abort();
}

#[tokio::test]
async fn w3_cli_cjk_workspace_scope_asset_eval_dream_rebalance_and_view_check_parity() {
    let home = short_tempdir();
    let work_root = short_tempdir();
    let proj_dir = work_root.path().join("demo-proj");
    let cjk_dir = work_root.path().join("中文项目").join("demo-cjk");
    init_git_repo_with_origin(&proj_dir, "https://github.com/demo-lab/w3-parity.git");
    init_git_repo_with_origin(&cjk_dir, "https://github.com/demo-lab/w3-cjk.git");
    let proj_scope = "project:github.com/demo-lab/w3-parity";
    let other_scope = "project:github.com/demo-lab/other-proj";

    seed_parity_fixture(home.path(), proj_scope, other_scope);

    // 1. S6_04 Offline navigate/locate with --scope project | layered
    let nav_proj_off = run_cli_json(home.path(), &proj_dir, &["navigate", "--scope", "project", "--full"], None);
    let nav_proj_keys: Vec<&str> = nav_proj_off["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert_eq!(nav_proj_keys, vec!["w3.proj-rule"]);

    let nav_lay_off = run_cli_json(home.path(), &proj_dir, &["navigate", "--scope", "layered", "--full"], None);
    let nav_lay_keys: Vec<&str> = nav_lay_off["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert!(nav_lay_keys.contains(&"w3.proj-rule") && nav_lay_keys.contains(&"w3.pers-rule"));
    assert!(!nav_lay_keys.contains(&"w3.other-rule"));

    let loc_proj_off = run_cli_json(
        home.path(),
        &proj_dir,
        &["locate", "--query", "paritytoken", "--project-scope", "project", "--full"],
        None,
    );
    let loc_keys_off: Vec<&str> = loc_proj_off["hits"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["key"].as_str())
        .collect();
    assert_eq!(loc_keys_off, vec!["w3.proj-rule"]);

    // 2. S6_05 Offline `asset tree` uses layered [project, personal] (excluding other-proj)
    let tree_off = run_cli_json(home.path(), &proj_dir, &["asset", "tree"], None);
    assert_eq!(tree_off["total_assets"], 2);

    // 3. S6_07 Offline `eval record` files into active project scope + clears Stop-hook touch,
    //    and offline `eval list --scope project` matches online schema without leaking global runs
    let rec_off = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "--session-id",
            "ses_eval_off",
            "eval",
            "record",
            "--case-id",
            "ev_proj_off",
            "--question",
            "How does W3 scope work?",
            "--answer",
            "Project scoped",
            "--scope",
            "project",
        ],
        None,
    );
    assert_eq!(rec_off["eval_case"]["scope_id"], proj_scope);
    // Offline `query materialize` clears Stop-hook dirty touches
    let mat_off = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "--session-id",
            "ses_mat_off",
            "query",
            "materialize",
            "SELECT 1 AS n",
            "--slug",
            "w3_mat_off",
        ],
        None,
    );
    assert_eq!(mat_off["row_count"], 1);
    let eval_list_off = run_cli_json(home.path(), &proj_dir, &["eval", "list", "--scope", "project"], None);
    assert_eq!(eval_list_off["total"], 1);
    assert_eq!(eval_list_off["limit"], 50);
    assert_eq!(eval_list_off["offset"], 0);
    assert_eq!(eval_list_off["truncated"], false);
    assert_eq!(eval_list_off["eval_cases"][0]["case_id"], "ev_proj_off");
    assert!(
        eval_list_off["latest_runs"].as_array().unwrap().is_empty(),
        "S6_07: offline eval list must NOT leak unrelated project eval runs"
    );
    {
        let st = Store::open(home.path()).unwrap();
        for sid in ["ses_eval_off", "ses_mat_off"] {
            assert!(
                st.get_session(sid).unwrap().unwrap().touched_files.is_empty(),
                "S6_07: offline command must clear Stop-hook dirty touches for {sid}"
            );
        }
    }

    // 4. Boot live daemon and verify Online parity + S6_02 CJK cwd + S6_05/S6_07/S6_10/S6_11
    let mut daemon = start_live_daemon(home.path()).await;

    // S6_02: CJK workspace path works cleanly end-to-end against live daemon via X-Kernel-Cwd-B64
    let cjk_up = run_cli_json(
        home.path(),
        &cjk_dir,
        &[
            "memory",
            "upsert",
            "w3.cjk-rule",
            "--title",
            "CJK Workspace Rule",
            "--body",
            "Saved from a Chinese directory path.",
        ],
        None,
    );
    assert_eq!(cjk_up["memory"]["scope_id"], "project:github.com/demo-lab/w3-cjk");

    // S6_04 Online navigate/locate/eval list --scope project match offline
    let nav_proj_on = run_cli_json(home.path(), &proj_dir, &["navigate", "--scope", "project", "--full"], None);
    let nav_proj_on_keys: Vec<&str> = nav_proj_on["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert_eq!(nav_proj_on_keys, vec!["w3.proj-rule"]);

    let eval_list_on = run_cli_json(home.path(), &proj_dir, &["eval", "list", "--scope", "project"], None);
    assert_eq!(eval_list_on["total"], 1);
    assert_eq!(eval_list_on["eval_cases"][0]["case_id"], "ev_proj_off");
    assert!(eval_list_on["latest_runs"].as_array().unwrap().is_empty());

    // S6_05 Online asset-register files under project scope, clears Stop-hook touch, and online tree matches offline + 1
    let csv_path = proj_dir.join("metrics.csv");
    fs::write(&csv_path, "service,p99_ms\nSVC.1001,42.5\n").unwrap();
    let reg_on = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "--session-id",
            "ses_asset_on",
            "asset-register",
            csv_path.to_str().unwrap(),
            "--uri",
            "dataset://w3/registered-online",
            "--title",
            "Registered Online",
        ],
        None,
    );
    assert_eq!(reg_on["status"], "ok");
    // Re-registering an existing personal asset from inside a project repo without --scope
    // MUST preserve its original `personal` scope instead of hijacking it to `proj_scope`!
    let pers_csv = proj_dir.join("pers_keep.csv");
    fs::write(&pers_csv, "k,v\na,1\n").unwrap();
    let reg_pers = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "asset",
            "register",
            pers_csv.to_str().unwrap(),
            "--uri",
            "dataset://w3/personal-preserved",
            "--title",
            "Personal Preserved",
            "--scope",
            "personal",
        ],
        None,
    );
    assert_eq!(reg_pers["status"], "ok");
    let rereg_pers = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "asset-register",
            pers_csv.to_str().unwrap(),
            "--uri",
            "dataset://w3/personal-preserved",
            "--title",
            "Personal Preserved Updated",
        ],
        None,
    );
    assert_eq!(rereg_pers["status"], "ok");
    let tree_on = run_cli_json(home.path(), &proj_dir, &["asset", "tree"], None);
    assert_eq!(tree_on["total_assets"], 5);

    // S6_07: Online eval record (`--scope project` resolved to concrete project scope),
    // online query materialize, and online dream complete clear Stop-hook touches
    let rec_on = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "--session-id",
            "ses_eval_on",
            "eval",
            "record",
            "--case-id",
            "ev_proj_on",
            "--question",
            "Online eval?",
            "--answer",
            "Yes",
            "--scope",
            "project",
        ],
        None,
    );
    assert_eq!(rec_on["eval_case"]["scope_id"], proj_scope);

    let mat_on = run_cli_json(
        home.path(),
        &proj_dir,
        &[
            "--session-id",
            "ses_mat_on",
            "query",
            "materialize",
            "SELECT 2 AS n",
            "--slug",
            "w3_mat_on",
        ],
        None,
    );
    assert_eq!(mat_on["row_count"], 1);

    let prep = run_cli_json(home.path(), &proj_dir, &["dream", "prepare", "--force"], None);
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let comp = run_cli_json(
        home.path(),
        &proj_dir,
        &["--session-id", "ses_dream_on", "dream", "complete", "--run-id", &run_id],
        None,
    );
    assert_eq!(comp["ok"], true);

    // S6_10: `memory rebalance --dry-run --plan-stdin` MUST NOT let JSON `"dry_run": false` mutate graph
    let reb = run_cli_json(
        home.path(),
        &proj_dir,
        &["memory", "rebalance", "--dry-run", "--plan-stdin"],
        Some(br#"{"dry_run":false,"groups":[{"router_key":"w3.fake-router","parent_root_key":"w3.proj-rule","title":"Fake Router","description":"Must not commit","member_keys":["w3.proj-rule"]}]}"#),
    );
    assert_eq!(reb["dry_run"], true);
    let check_not_created = run_cli_cmd(home.path(), &proj_dir, &["memory", "get", "w3.fake-router"], None);
    assert!(
        !check_not_created.status.success(),
        "S6_10: dry-run rebalance must NOT commit w3.fake-router"
    );

    // `memory rebalance --plan-stdin` with empty groups MUST fail closed (never auto-flatten)
    let empty_plan_out = run_cli_cmd(
        home.path(),
        &proj_dir,
        &["memory", "rebalance", "--dry-run", "--plan-stdin"],
        Some(br#"{"groups":[]}"#),
    );
    assert!(!empty_plan_out.status.success());
    assert!(String::from_utf8_lossy(&empty_plan_out.stderr).contains("non-empty \"groups\""));

    // S6_11: `view check <target> --file -` with empty stdin or invalid UTF-8 MUST fail closed
    let empty_view_out = run_cli_cmd(
        home.path(),
        &proj_dir,
        &["view", "check", "data://views/any", "--file", "-"],
        Some(b"   \n"),
    );
    assert!(!empty_view_out.status.success());
    assert!(String::from_utf8_lossy(&empty_view_out.stderr).contains("empty"));

    let invalid_utf8_out = run_cli_cmd(
        home.path(),
        &proj_dir,
        &["view", "check", "data://views/any", "--file", "-"],
        Some(&[0xFF, 0xFE, 0x00]),
    );
    assert!(!invalid_utf8_out.status.success());
    assert!(String::from_utf8_lossy(&invalid_utf8_out.stderr).contains("UTF-8"));

    let _ = daemon.kill();
    let _ = daemon.wait();

    // Verify online asset-register scope & Stop-hook dirty touches cleared for asset-register, eval record, and dream complete
    let st = Store::open(home.path()).unwrap();
    let reg_asset = st
        .get_asset_by_uri("dataset://w3/registered-online")
        .unwrap()
        .expect("registered asset must exist");
    assert_eq!(
        reg_asset.scope_id, proj_scope,
        "S6_05: online asset-register must file under active project scope (not personal)"
    );
    let pers_asset = st
        .get_asset_by_uri("dataset://w3/personal-preserved")
        .unwrap()
        .expect("re-registered personal asset must exist");
    assert_eq!(
        pers_asset.scope_id, "personal",
        "re-registering an existing personal asset without --scope must preserve scope_id"
    );
    for sid in ["ses_asset_on", "ses_eval_on", "ses_dream_on", "ses_mat_on"] {
        assert!(
            st.get_session(sid).unwrap().unwrap().touched_files.is_empty(),
            "S6_05/S6_07: online command must clear Stop-hook dirty touches for {sid}"
        );
    }
}

#[tokio::test]
async fn w3_s6_03_offline_sync_now_runs_3step_dp_and_pending_transcript_purge() {
    let tmp = short_tempdir();
    let home = tmp.path().join("home");
    let cp_root = tmp.path().join("cp-remote");
    let cwd = tmp.path().join("repo");
    fs::create_dir_all(&cp_root).unwrap();
    fs::create_dir_all(&cwd).unwrap();

    // 1. Keygen + init-opendal (offline)
    run_cli_json(&home, &cwd, &["sync", "keygen"], None);
    run_cli_json(
        &home,
        &cwd,
        &[
            "sync",
            "init-opendal",
            "--provider",
            "fs",
            "--root",
            cp_root.to_str().unwrap(),
            "--no-initial-sync",
        ],
        None,
    );

    // Enable encrypted Data Plane sharing the sync.opendal remote + transcript sync
    kernel_core::config::Config::update_locked(&home, |cfg| -> anyhow::Result<()> {
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.share_sync_opendal = true;
        cfg.data_plane.sync_transcripts = true;
        cfg.data_plane.transcript_encryption =
            kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305;
        Ok(())
    })
    .unwrap();

    // 2. Seed a local transcript session + initial offline sync now so DP uploads the transcript chunk
    let tr_file = tmp.path().join("claude_session.jsonl");
    fs::write(
        &tr_file,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "hello w3 sync transcript"}),
            json!({"role": "assistant", "content": "world w3 sync transcript"})
        ),
    )
    .unwrap();
    let ing = run_cli_json(
        &home,
        &cwd,
        &[
            "--session-id",
            "ses_w3_purge",
            "ingest-transcript",
            tr_file.to_str().unwrap(),
            "--host",
            "auto",
            "--cwd",
            cwd.to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(ing["new_turns"], 2);

    let sync1 = run_cli_json(&home, &cwd, &["sync", "now"], None);
    assert_eq!(sync1["ok"], true, "first offline sync now failed: {sync1}");
    assert!(
        sync1["data_plane"].is_object(),
        "S6_03: offline sync now must run Data Plane orchestration, got: {sync1}"
    );
    assert!(
        sync1["data_plane"]["transcripts_pushed"].as_u64().unwrap_or(0) >= 1,
        "S6_03: offline sync now must upload transcript chunks to DP, got: {sync1}"
    );
    assert!(cp_root.join("meta/manifest.json").is_file());

    // 3. Purge the transcript offline (with DP remote temporarily unreachable via bad mode, or direct Store::purge_transcript_session leaving pending remote deletion)
    {
        let store = Store::open(&home).unwrap();
        let actor = ActorRef {
            kind: "test".into(),
            client: "w3-test".into(),
            session_id: None,
        };
        store.purge_transcript_session("ses_w3_purge", actor).unwrap();
        assert!(
            !store.list_pending_remote_transcript_cleanup().unwrap().is_empty(),
            "expected pending remote transcript purge marker"
        );
    }

    // 4. Offline `sync now` MUST drain pending remote transcript purge AND publish updated CP state
    let sync2 = run_cli_json(&home, &cwd, &["sync", "now"], None);
    assert_eq!(sync2["ok"], true, "second offline sync now failed: {sync2}");
    let store = Store::open(&home).unwrap();
    assert!(
        store.list_pending_remote_transcript_cleanup().unwrap().is_empty(),
        "S6_03: offline sync now must drain pending remote transcript purges"
    );
}

#[tokio::test]
async fn wave_c_offline_asset_dismiss_and_eval_update_cli_clear_flags_parity() {
    let home = short_tempdir();
    let cwd = short_tempdir();

    // Seed an asset candidate offline and confirm shared dismiss_candidate + candidates helpers
    let cwd_str = cwd.path().to_string_lossy().to_string();
    {
        let store = Store::open(home.path()).unwrap();
        store
            .record_asset_candidate(&kernel_store::AssetCandidateInput {
                path: "/tmp/demo-lab/service_metrics.csv",
                kind_hint: "structured_dataset",
                ext: "csv",
                byte_size: 128,
                session_id: "ses_wave_c",
                cwd: &cwd_str,
                suggested_virtual_path: "Analytics/Metrics",
            })
            .unwrap();
    }

    // 1. Offline `asset candidates` returns `existing_folders` matching online REST & `/manage`
    let cands = run_cli_json(home.path(), cwd.path(), &["asset", "candidates"], None);
    assert_eq!(cands["total"], 1);
    assert!(cands["existing_folders"].is_array());

    // 2. Offline `asset dismiss-candidate` rejects blank path and trims whitespace identically to REST
    let blank_out = run_cli_cmd(
        home.path(),
        cwd.path(),
        &["asset", "dismiss-candidate", "   "],
        None,
    );
    assert!(
        !blank_out.status.success(),
        "offline dismiss-candidate must reject blank path"
    );
    assert!(
        String::from_utf8_lossy(&blank_out.stderr).contains("path is required"),
        "expected 'path is required', got: {}",
        String::from_utf8_lossy(&blank_out.stderr)
    );

    let trimmed = run_cli_json(
        home.path(),
        cwd.path(),
        &["asset", "dismiss-candidate", "  /tmp/demo-lab/service_metrics.csv  "],
        None,
    );
    assert_eq!(trimmed["dismissed"], true);

    // 3. Online `eval update`: omitted flags preserve `--json-stdin` fields & existing tags/sources;
    //    `--clear-tags` and `--clear-source-memories` clear them cleanly.
    let mut daemon_child = start_live_daemon(home.path()).await;
    let rec = run_cli_json(
        home.path(),
        cwd.path(),
        &[
            "eval",
            "record",
            "--case-id",
            "eval.cli-wave-c",
            "--question",
            "What is p99_ms budget?",
            "--answer",
            "Under 50ms",
            "--tag",
            "slo",
            "--source-memory",
            "mem.alpha",
        ],
        None,
    );
    assert_eq!(rec["eval_case"]["tags"], json!(["slo"]));
    assert_eq!(
        rec["eval_case"]["evidence"]["source_memory_ids"],
        json!(["mem.alpha"])
    );

    // `--json-stdin` supplies new tags/sources while CLI omits `--tag`/`--source-memory`:
    // base JSON must NOT clobber stdin with empty arrays.
    let stdin_upd = run_cli_json(
        home.path(),
        cwd.path(),
        &["eval", "update", "eval.cli-wave-c", "--json-stdin"],
        Some(br#"{"tags":["p99","v2"],"source_memory_ids":["mem.beta"]}"#),
    );
    assert_eq!(stdin_upd["eval_case"]["tags"], json!(["p99", "v2"]));
    assert_eq!(
        stdin_upd["eval_case"]["evidence"]["source_memory_ids"],
        json!(["mem.beta"])
    );

    // Explicit `--clear-tags` + `--clear-source-memories` clears both cleanly
    let cleared = run_cli_json(
        home.path(),
        cwd.path(),
        &[
            "eval",
            "update",
            "eval.cli-wave-c",
            "--clear-tags",
            "--clear-source-memories",
        ],
        None,
    );
    assert_eq!(cleared["eval_case"]["tags"], json!([]));
    assert_eq!(
        cleared["eval_case"]["evidence"]["source_memory_ids"],
        json!([])
    );

    let _ = daemon_child.kill();
    let _ = daemon_child.wait();
}
