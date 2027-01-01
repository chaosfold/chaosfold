use kernel_cli::{
    run_cli, Cli, Commands,
};
use kernel_uds::UdsClient;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;
use crate::cli_harness::{cli_bin, short_tempdir};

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
            "[mounts.m_local]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = true\nencrypt_tables = false\nsync_todo_images = true\ntodo_image_encryption = \"none\"\n",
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
                    "versions": [{ "publication_id": "pub_cli_miss", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": "deadbeef_missing" }]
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
            "[mounts.m_local]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = true\nencrypt_tables = false\nsync_todo_images = true\ntodo_image_encryption = \"none\"\n",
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
            "[mounts.m_local]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nmount_sentinel = \".dp-mounted\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = false\n",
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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &f1, host_hint: "generic", session_id_override: Some("ses_off_ok"), workstream_id: None, cwd: "", repo_root: "", actor: kernel_core::ops::ActorRef::default() })
        .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &f2, host_hint: "generic", session_id_override: Some("ses_off_retry"), workstream_id: None, cwd: "", repo_root: "", actor: kernel_core::ops::ActorRef::default() })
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

    // Hit live demo HTTP endpoints after exchanging the reusable demo `?pair=` code for an HttpOnly cookie!
    let parsed_base = demo_url.split('?').next().unwrap().trim_end_matches('/');
    let pair_code = demo_url
        .split("pair=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let cookie_jar = short_tempdir();
    let cookie_file = cookie_jar.path().join("demo.cookies");
    let ex_out = Command::new("curl")
        .args([
            "-fsS",
            "-c",
            cookie_file.to_str().unwrap(),
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("Origin: {}", parsed_base),
            "-d",
            &serde_json::json!({ "code": pair_code }).to_string(),
            &format!("{}/auth/exchange", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(
        ex_out.status.success(),
        "demo pair exchange failed: {}",
        String::from_utf8_lossy(&ex_out.stderr)
    );
    let ws_out = Command::new("curl")
        .args([
            "-fsS",
            "-b",
            cookie_file.to_str().unwrap(),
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
            "-b",
            cookie_file.to_str().unwrap(),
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
            "-b",
            cookie_file.to_str().unwrap(),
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
            "-b",
            cookie_file.to_str().unwrap(),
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
                "-b",
                cookie_file.to_str().unwrap(),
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
            "-b",
            cookie_file.to_str().unwrap(),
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

    let detail_out = Command::new("curl")
        .args([
            "-fsS",
            "-b",
            cookie_file.to_str().unwrap(),
            &format!("{}/api/v1/workstreams/checkout-latency-v2", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(detail_out.status.success());
    let detail_resp: serde_json::Value = serde_json::from_slice(&detail_out.stdout).unwrap();
    assert!(detail_resp.get("swimlane").is_none());
    let act_json = &detail_resp["activity_summary"];
    assert_eq!(act_json["workstream_slug"], serde_json::json!("checkout-latency-v2"));
    assert_eq!(
        act_json["active_source"],
        serde_json::json!("transcript_turns")
    );
    assert!(
        act_json["active_ms"].as_i64().unwrap_or(0) > 0,
        "demo checkout activity_summary should compute positive burst-clustered active_ms: {}",
        act_json
    );
    assert!(
        act_json["session_count"].as_u64().unwrap_or(0) >= 6,
        "demo checkout activity_summary should showcase synthetic multi-agent sessions: {}",
        act_json
    );
    assert!(
        act_json["event_count"].as_u64().unwrap_or(0) > 0,
        "demo checkout activity_summary should include unpaginated timeline counts: {}",
        act_json
    );
    let dag_nodes = detail_resp["sub_workstreams_dag"]["nodes"].as_array().unwrap();
    assert_eq!(dag_nodes.len(), 5);

    // Verify stub opener received the exact same live demo URL printed in the terminal,
    // AND verify the demo-only reusable session code exchanges cleanly a second time from
    // a fresh unauthenticated browser (no cookies).
    for _ in 0..100 {
        if open_log.is_file() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let opened_url = fs::read_to_string(&open_log).unwrap();
    let opened_url = opened_url.trim();
    assert_eq!(
        opened_url, demo_url,
        "demo stub opener URL must match the exact URL printed in the terminal"
    );
    let ex2_out = Command::new("curl")
        .args([
            "-fsS",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "-H",
            &format!("Origin: {}", parsed_base),
            "-d",
            &format!(r#"{{"code":"{}"}}"#, pair_code),
            &format!("{}/auth/exchange", parsed_base),
        ])
        .output()
        .unwrap();
    assert!(
        ex2_out.status.success(),
        "demo reusable pair code must exchange cleanly across multiple fresh browsers: {}",
        String::from_utf8_lossy(&ex2_out.stderr)
    );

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

#[cfg(unix)]
#[test]
fn p2_09_install_sh_token_newline_guard_accepts_valid_and_rejects_cr_lf() {
    use std::os::unix::fs::PermissionsExt;
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/install.sh");
    let stub_dir = short_tempdir();
    let marker = stub_dir.path().join("curl_invoked");
    let stub_curl = stub_dir.path().join("curl");
    fs::write(
        &stub_curl,
        format!(
            "#!/bin/sh\necho invoked > \"{}\"\nexit 42\n",
            marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&stub_curl, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = format!(
        "{}:{}",
        stub_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let ok_out = Command::new("/bin/sh")
        .arg(&script)
        .env("PATH", &path_env)
        .env("CHAOSFOLD_RELEASE_TOKEN", "example_valid_token_0123")
        .env("CHAOSFOLD_INSTALL_DIR", stub_dir.path())
        .output()
        .unwrap();
    assert_eq!(ok_out.status.code(), Some(42), "stderr: {}", String::from_utf8_lossy(&ok_out.stderr));
    assert!(marker.is_file(), "valid token must pass guard and invoke curl");

    for bad in ["tok_line1\ntok_line2", "tok_line1\rtok_line2"] {
        let _ = fs::remove_file(&marker);
        let bad_out = Command::new("/bin/sh")
            .arg(&script)
            .env("PATH", &path_env)
            .env("CHAOSFOLD_RELEASE_TOKEN", bad)
            .env("CHAOSFOLD_INSTALL_DIR", stub_dir.path())
            .output()
            .unwrap();
        assert_eq!(bad_out.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&bad_out.stderr).contains("must not contain newline characters")
        );
        assert!(!marker.exists(), "rejected token must not invoke curl");
    }
}

#[cfg(unix)]
#[test]
fn r13_p1_18_cli_rekey_exits_nonzero_when_incomplete_with_zero_skipped_blobs() {
    let bin = cli_bin();
    let home_dir = short_tempdir();
    let dp_dir = short_tempdir();
    fs::write(
        home_dir.path().join("config.toml"),
        format!(
            "[mounts.m_local]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_local\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"none\"\nsync_tables = true\nencrypt_tables = false\nsync_todo_images = false\n",
            dp_dir.path().display()
        ),
    )
    .unwrap();

    // Ingest and upload a transcript chunk, then mark its sole remote copy `retiring` with NO live
    // survivor -> `--tables-only --rekey` preflight passes (skipped_missing_blobs == 0), while the
    // decoupled retiring sweeper refuses to delete the sole copy and marks `report.incomplete = true`.
    let log_file = home_dir.path().join("r13_p118.jsonl");
    fs::write(
        &log_file,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-13T10:00:00Z\",\"content\":\"cli rekey incomplete check\"}\n",
    )
    .unwrap();
    {
        let store = kernel_store::Store::open(home_dir.path()).unwrap();
        store
            .ingest_transcript_file(kernel_store::TranscriptIngestInput {
                source_path: &log_file,
                host_hint: "generic",
                session_id_override: Some("ses_r13_p118"),
                workstream_id: None,
                cwd: "/repo",
                repo_root: "/repo",
                actor: kernel_core::ops::ActorRef::default(),
            })
            .unwrap();
    }
    let seed_out = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--transcripts-only",
        ])
        .output()
        .unwrap();
    assert!(
        seed_out.status.success(),
        "seed transcript sync failed: {}",
        String::from_utf8_lossy(&seed_out.stderr)
    );
    {
        let store = kernel_store::Store::open(home_dir.path()).unwrap();
        let objs = store.list_transcript_remote_objects("ses_r13_p118").unwrap();
        assert_eq!(objs.len(), 1);
        let obj = &objs[0];
        store
            .commit_ops(
                kernel_core::ops::ActorRef::default(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: obj.session_id.clone(),
                    chunk_id: obj.chunk_id.clone(),
                    destination_id: obj.destination_id.clone(),
                    remote_key: obj.remote_key.clone(),
                    blake3_hash: obj.blake3_hash.clone(),
                    encrypted: obj.encrypted,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_RETIRING.into()),
                    key_fingerprint: Some(obj.key_fingerprint.clone()),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                }],
            )
            .unwrap();
    }

    let out = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--tables-only",
            "--rekey",
        ])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "CLI --rekey MUST exit nonzero when report.incomplete is true (stdout: {}, stderr: {})",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["ok"], serde_json::json!(false));
    assert_eq!(body["report"]["incomplete"], serde_json::json!(true));
    assert_eq!(body["report"]["skipped_missing_blobs"], serde_json::json!(0));
}

#[cfg(unix)]
#[test]
fn s8_01_install_sh_fails_closed_on_empty_malformed_or_failed_sha256_command() {
    use std::os::unix::fs::PermissionsExt;
    let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/install.sh");

    let run_case = |sha_body: &str, failing_hasher: bool| -> (Option<i32>, String, bool) {
        let dir = short_tempdir();
        let bin_dir = dir.path().join("bin");
        let install_dir = dir.path().join("installed");
        let tar_marker = dir.path().join("tar_invoked");
        fs::create_dir_all(&bin_dir).unwrap();

        // Stub curl: writes dummy payload for .tar.xz and controlled content for .sha256
        let sha_fixture = dir.path().join("fixture.sha256");
        fs::write(&sha_fixture, sha_body).unwrap();
        let stub_curl = bin_dir.join("curl");
        fs::write(
            &stub_curl,
            format!(
                r#"#!/bin/sh
out=""
url=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -*) shift ;;
    *) url="$1"; shift ;;
  esac
done
case "$url" in
  *.sha256) cp "{}" "$out" ;;
  *) printf 'dummy-archive-bytes\n' > "$out" ;;
esac
"#,
                sha_fixture.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&stub_curl, fs::Permissions::from_mode(0o755)).unwrap();

        // Stub tar to prove install.sh NEVER extracts when checksum validation fails
        let stub_tar = bin_dir.join("tar");
        fs::write(
            &stub_tar,
            format!("#!/bin/sh\necho extracted > \"{}\"\nexit 0\n", tar_marker.display()),
        )
        .unwrap();
        fs::set_permissions(&stub_tar, fs::Permissions::from_mode(0o755)).unwrap();

        if failing_hasher {
            for tool in ["shasum", "sha256sum"] {
                let p = bin_dir.join(tool);
                fs::write(&p, "#!/bin/sh\nexit 2\n").unwrap();
                fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let out = Command::new("/bin/sh")
            .arg(&script)
            .env("PATH", &path_env)
            .env_remove("CHAOSFOLD_RELEASE_TOKEN")
            .env("CHAOSFOLD_RELEASE_BASE_URL", "http://127.0.0.1:9")
            .env("CHAOSFOLD_INSTALL_DIR", &install_dir)
            .env("CHAOSFOLD_HOME", dir.path().join("home"))
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
            tar_marker.exists(),
        )
    };

    // 1. Empty .sha256 + failing shasum/sha256sum MUST NOT pass `"" == ""`!
    let (code, _stderr, extracted) = run_case("", true);
    assert_ne!(code, Some(0), "empty sha256 + failing hasher must fail");
    assert!(!extracted, "tar must never run when hasher fails");

    // 1b. Valid 64-hex .sha256 + failing hasher must also fail closed on hasher exit status
    let valid_dummy_sha = format!("{}  chaosfold.tar.xz\n", "a".repeat(64));
    let (code, _stderr, extracted) = run_case(&valid_dummy_sha, true);
    assert_ne!(code, Some(0), "valid sha256 + failing hasher must fail");
    assert!(!extracted, "tar must never run when hasher exits non-zero");

    // 2. Empty .sha256 with working hasher must fail with invalid expected SHA-256
    let (code, stderr, extracted) = run_case("", false);
    assert_eq!(code, Some(1), "empty sha256 must fail: {stderr}");
    assert!(stderr.contains("invalid expected SHA-256"), "stderr: {stderr}");
    assert!(!extracted);

    // 3. Non-hex / truncated .sha256 must fail strict 64-hex validation
    let (code, stderr, extracted) = run_case("<html>not-a-hash</html>  chaosfold.tar.xz\n", false);
    assert_eq!(code, Some(1), "malformed sha256 must fail: {stderr}");
    assert!(stderr.contains("invalid expected SHA-256"), "stderr: {stderr}");
    assert!(!extracted);

    // 3b. Multiline .sha256 with conflicting/extra second line must fail closed
    let multiline = format!(
        "{}  chaosfold.tar.xz\n{}  other.tar.xz\n",
        "a".repeat(64),
        "b".repeat(64)
    );
    let (code, stderr, extracted) = run_case(&multiline, false);
    assert_eq!(code, Some(1), "multiline sha256 must fail: {stderr}");
    assert!(stderr.contains("invalid expected SHA-256"), "stderr: {stderr}");
    assert!(!extracted);

    // 4. Valid 64-hex but wrong digest must fail with SHA-256 mismatch
    let wrong = format!("{}  chaosfold.tar.xz\n", "0".repeat(64));
    let (code, stderr, extracted) = run_case(&wrong, false);
    assert_eq!(code, Some(1), "mismatched sha256 must fail: {stderr}");
    assert!(stderr.contains("SHA-256 mismatch"), "stderr: {stderr}");
    assert!(!extracted);
}

#[cfg(unix)]
#[tokio::test]
async fn w2_r1_offline_sync_now_runs_3plus1_orchestrator_and_cli_dp_sync_pins_env_key_fp() {
    use kernel_sync::crypto::{generate_key_bytes, key_fingerprint, resolve_key_path, write_key_file};

    let bin = cli_bin();
    let home_dir = short_tempdir();
    let cp_dir = short_tempdir();
    let dp_dir = short_tempdir();

    let key = generate_key_bytes();
    let other_key = generate_key_bytes();
    assert_ne!(key_fingerprint(&key), key_fingerprint(&other_key));
    write_key_file(
        &resolve_key_path(home_dir.path(), &"sync.key".into()).unwrap(),
        &key,
        true,
    )
    .unwrap();

    // Configure OpenDAL fs Control Plane (encrypted) + Data Plane (initially plaintext transcripts).
    let write_cfg = |tx_enc: &str| {
        fs::write(
            home_dir.path().join("config.toml"),
            format!(
                "[sync]\nenabled = true\nbackend = \"opendal\"\nencryption = \"xchacha20poly1305\"\n\n[sync.opendal]\nprovider = \"fs\"\nroot = \"{}\"\n\n[mounts.m_dp]\nbackend = \"fs\"\naccess_mode = \"read_write\"\nroot = \"\"\n\n[data_plane]\nmode = \"opendal\"\nmount_name = \"m_dp\"\nroot = \"{}\"\nsync_transcripts = true\ntranscript_encryption = \"{tx_enc}\"\nsync_tables = false\nsync_todo_images = false\n",
                cp_dir.path().display(),
                dp_dir.path().display(),
            ),
        )
        .unwrap();
    };
    write_cfg("none");

    let store = kernel_store::Store::open(home_dir.path()).unwrap();
    let t1 = home_dir.path().join("t_r1.jsonl");
    fs::write(&t1, "{\"role\":\"user\",\"content\":\"offline sync now 3plus1\"}\n").unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &t1,
            host_hint: "generic",
            session_id_override: Some("ses_r1_off_sync"),
            workstream_id: None,
            cwd: "",
            repo_root: "",
            actor: kernel_core::ops::ActorRef::default(),
        })
        .unwrap();
    drop(store);

    // Step A: Initial offline `sync now` publishes plaintext K1 on both DP and CP.
    let s1 = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "sync", "now"])
        .env_remove("CHAOSFOLD_SYNC_KEY")
        .output()
        .unwrap();
    assert!(
        s1.status.success(),
        "initial offline sync now failed: {}",
        String::from_utf8_lossy(&s1.stderr)
    );
    let k1_key = {
        let store = kernel_store::Store::open(home_dir.path()).unwrap();
        let rows = store.list_transcript_remote_objects("ses_r1_off_sync").unwrap();
        assert_eq!(rows.len(), 1);
        rows[0].remote_key.clone()
    };
    assert!(dp_dir.path().join(&k1_key).is_file());

    // Step B: Switch transcript encryption on and run standalone offline `data-plane sync --rekey`.
    //         K1 MUST stay alive (retiring) until CP publishes K2.
    write_cfg("xchacha20poly1305");
    let rekey_out = Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
            "--rekey",
        ])
        .env_remove("CHAOSFOLD_SYNC_KEY")
        .output()
        .unwrap();
    assert!(
        rekey_out.status.success(),
        "offline rekey failed: {}",
        String::from_utf8_lossy(&rekey_out.stderr)
    );
    assert!(
        dp_dir.path().join(&k1_key).is_file(),
        "standalone rekey must defer deleting K1 until CP publishes K2"
    );

    // Step C: Offline `chaosfold sync now` runs the unified 3+1 orchestrator,
    //                    publishes K2 to CP, and sweeps retiring K1!
    let s2 = Command::new(&bin)
        .args(["--home", home_dir.path().to_str().unwrap(), "sync", "now"])
        .env_remove("CHAOSFOLD_SYNC_KEY")
        .output()
        .unwrap();
    assert!(
        s2.status.success(),
        "post-rekey offline sync now failed: {}",
        String::from_utf8_lossy(&s2.stderr)
    );
    assert!(
        !dp_dir.path().join(&k1_key).exists(),
        "offline `chaosfold sync now` must sweep retiring K1 once CP publishes K2"
    );

    // Step D: Online `chaosfold data-plane sync` MUST send `expected_key_fingerprint`
    //                    when `CHAOSFOLD_SYNC_KEY` is set, failing closed on daemon key mismatch!
    let (tx_stop, rx_stop) = tokio::sync::oneshot::channel::<()>();
    let h_daemon = home_dir.path().to_path_buf();
    let srv = tokio::spawn(async move {
        let _ = kernel_daemon::run_daemon_with_shutdown(&h_daemon, Some(0), None, async move {
            let _ = rx_stop.await;
        })
        .await;
    });
    let uds = UdsClient::new(home_dir.path());
    for _ in 0..80 {
        if uds.healthz().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(uds.healthz().await, "in-process test daemon failed to start");

    let wrong_b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, other_key);
    let dp_mismatch = tokio::process::Command::new(&bin)
        .args([
            "--home",
            home_dir.path().to_str().unwrap(),
            "data-plane",
            "sync",
        ])
        .env("CHAOSFOLD_SYNC_KEY", &wrong_b64)
        .output()
        .await
        .unwrap();
    let _ = tx_stop.send(());
    let _ = srv.await;
    assert!(
        !dp_mismatch.status.success(),
        "online `data-plane sync` with mismatched CHAOSFOLD_SYNC_KEY MUST fail closed (stdout: {}, stderr: {})",
        String::from_utf8_lossy(&dp_mismatch.stdout),
        String::from_utf8_lossy(&dp_mismatch.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&dp_mismatch.stdout),
        String::from_utf8_lossy(&dp_mismatch.stderr)
    );
    assert!(
        combined.contains("fingerprint mismatch"),
        "expected fingerprint mismatch error, got: {combined}"
    );
}
