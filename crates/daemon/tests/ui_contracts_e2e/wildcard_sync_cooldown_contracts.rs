use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn contract_14_corp_wildcard_namespace_opendal_cp_dp_encrypted_sync_and_github_transcript_isolation(
) {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, OpenDalSyncConfig, SpaceConfig, SyncConfig,
        SyncEncryptionMode, TranscriptEncryptionMode,
    };
    use kernel_sync::crypto::{generate_key_bytes, write_key_file};

    let tmp = tempdir().unwrap();
    let bucket_cp = tmp.path().join("tx-s3-bucket/control-plane");
    let bucket_dp = tmp.path().join("tx-s3-bucket/data-plane");
    std::fs::create_dir_all(&bucket_cp).unwrap();
    std::fs::create_dir_all(&bucket_dp).unwrap();

    // Create two real git repositories: one GitHub, one *git.corp.example* subdomain
    let github_repo = tmp.path().join("github-app");
    let corp_repo = tmp.path().join("corp-internal-svc");
    let corp_legacy_repo = tmp.path().join("corp-legacy-svc");
    for (dir, remote) in [
        (&github_repo, "https://github.com/org/public-app.git"),
        (&corp_repo, "git@mirror.git.corp.example:dept/internal-svc.git"),
        (&corp_legacy_repo, "https://git.corp.example/dept/legacy-svc.git"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        let st = std::process::Command::new("git")
            .current_dir(dir)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(st.success());
        let st = std::process::Command::new("git")
            .current_dir(dir)
            .args(["remote", "add", "origin", remote])
            .status()
            .unwrap();
        assert!(st.success());
    }

    // Replica A setup with shared ~/.chaosfold/sync.key equivalent
    let home_a = tmp.path().join("home-a");
    std::fs::create_dir_all(&home_a).unwrap();
    let shared_key_file = home_a.join("sync.key");
    let key = generate_key_bytes();
    write_key_file(&shared_key_file, &key, false).unwrap();

    let make_cfg = |ns_root: &std::path::Path, key_path: &std::path::Path| {
        let mut cfg = Config::default();
        let mut mounts = std::collections::BTreeMap::new();
        mounts.insert(
            "work_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_dp.to_string_lossy().to_string().into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.spaces.insert(
            "corp-work".into(),
            SpaceConfig {
                label: "Corp Work".into(),
                git_remotes: vec!["*git.corp.example*".into()],
                root_dir: ns_root.to_string_lossy().to_string().into(),
                mounts,
                sync: SyncConfig {
                    enabled: true,
                    backend: "opendal".into(),
                    interval_secs: 60,
                    encryption: SyncEncryptionMode::XChaCha20Poly1305,
                    key_file: key_path.to_string_lossy().to_string().into(),
                    opendal: OpenDalSyncConfig {
                        mount_name: "work_store".into(),
                        provider: "fs".into(),
                        root: bucket_cp.to_string_lossy().to_string().into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                data_plane: DataPlaneConfig {
                    mode: "opendal".into(),
                    mount_name: "work_store".into(),
                    root: bucket_dp.to_string_lossy().to_string().into(),
                    sync_transcripts: true,
                    transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
                    sync_tables: true,
                    encrypt_tables: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg
    };

    let ns_a_root = home_a.join("namespaces/corp-work");
    make_cfg(&ns_a_root, &shared_key_file).save(&home_a).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    // Pre-seed a historical session in default's sessions table BEFORE session_routes knew about it
    // (simulating an older *git.corp.example* chat whose cwd was recorded in default.sessions)
    store_a
        .upsert_session(
            "conv-corp-legacy",
            "antigravity",
            &corp_legacy_repo.to_string_lossy(),
            &corp_legacy_repo.to_string_lossy(),
            "personal",
        )
        .unwrap();

    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // Prepare Antigravity brain dir with 4 transcripts:
    // 1. conv-github (GitHub repo — MUST NEVER enter corp-work!)
    // 2. conv-corp-live (*git.corp.example* subdomain repo — MUST enter corp-work!)
    // 3. conv-corp-legacy (historical git.corp.example repo in default.sessions — MUST enter corp-work!)
    // 4. conv-unattributed (no hook ever ran — MUST NEVER enter corp-work!)
    let brain_dir = tmp.path().join("brain");
    let write_brain_tx = |cid: &str, text: &str| -> std::path::PathBuf {
        let p = brain_dir
            .join(cid)
            .join(".system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!(
                "{}\n{}\n",
                json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-19T08:00:00Z","content": text}),
                json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-19T08:00:05Z","content":"Ack."}),
            ),
        )
        .unwrap();
        p
    };
    let tx_github = write_brain_tx("conv-github", "GitHub open-source secret-free chat");
    let corp_live = write_brain_tx("conv-corp-live", "CORP internal architecture chat");
    let _corp_legacy = write_brain_tx("conv-corp-legacy", "CORP legacy service migration chat");
    let _tx_unattr = write_brain_tx("conv-unattributed", "Personal unattributed chat");

    // Fire SessionStart hook for conv-github in github_repo -> routes to default
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-github",
            "cwd": github_repo.to_string_lossy(),
            "transcript_path": tx_github.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &github_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Simulate conv-github later touching corp_repo in a Stop hook: sticky session route + bg guard
    // MUST block conv-github from ever being ingested into corp-work!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-github",
            "cwd": corp_repo.to_string_lossy(),
            "transcript_path": tx_github.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &corp_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Fire SessionStart + Stop hook for conv-corp-live in corp_repo -> routes to corp-work
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-corp-live",
            "cwd": corp_repo.to_string_lossy(),
            "transcript_path": corp_live.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &corp_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Run sync-local on corp-work across the entire Antigravity brain directory
    let (st, sync_local_res) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_local_res["ingested_sessions"].as_u64().unwrap() >= 1);

    // Verify corp-work ONLY has conv-corp-live and conv-corp-legacy — NEVER conv-github or conv-unattributed!
    let corp_state = state_a
        .registry
        .resolve(Some("corp-work"), None)
        .unwrap();
    let (corp_sessions, _) = corp_state
        .store
        .list_transcript_sessions(None, None, false, 50, 0)
        .unwrap();
    let corp_ids: Vec<&str> = corp_sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert!(corp_ids.contains(&"conv-corp-live"));
    assert!(corp_ids.contains(&"conv-corp-legacy"));
    assert!(!corp_ids.contains(&"conv-github"));
    assert!(!corp_ids.contains(&"conv-unattributed"));
    // Legacy CORP session preserved its fallback cwd via registry.session_cwd(), and live route cwd resolves too
    let legacy_row = corp_sessions
        .iter()
        .find(|s| s.session_id == "conv-corp-legacy")
        .unwrap();
    assert!(!legacy_row.cwd.is_empty());
    assert!(state_a.registry.session_cwd("conv-corp-live").is_some());

    // Verify /api/v1/sync/status displays OpenDAL target URL & mount branch
    let (st, sync_st) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/sync/status",
        None,
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync_st["backend"], "opendal");
    assert_eq!(sync_st["branch"], "work_store");
    assert_eq!(sync_st["encryption"], "xchacha20poly1305");

    // Run scheduled background sync -> automatically pushes BOTH encrypted Control Plane & Data Plane!
    state_a.registry.run_scheduled_syncs().await;
    // Second scheduled run with zero delta exercises no-op changed==0 path; also exercise data-plane-only schedule
    state_a.registry.run_scheduled_syncs().await;
    let mut dp_only_cfg = Config::load_or_default(&home_a);
    dp_only_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .sync
        .enabled = false;
    dp_only_cfg.save(&home_a).unwrap();
    state_a.registry.run_scheduled_syncs().await;
    // Exercise graceful non-fatal handling when scheduled data_plane sync encounters bad mount
    dp_only_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .data_plane
        .mount_name = "missing_mount".into();
    dp_only_cfg.save(&home_a).unwrap();
    state_a.registry.run_scheduled_syncs().await;
    make_cfg(&ns_a_root, &shared_key_file).save(&home_a).unwrap();

    // Also verify empty-namespaces fallback in owner_space_for_session
    let home_empty_ns = tmp.path().join("home-empty-ns");
    let st_empty = AppState::new(Arc::new(Store::open(&home_empty_ns).unwrap()), 0).unwrap();
    st_empty
        .registry
        .record_session_route("s-def", "default", &github_repo.to_string_lossy());
    assert_eq!(
        st_empty
            .registry
            .owner_space_for_session("s-def")
            .as_deref(),
        Some("default")
    );

    // Inspect bucket: zero GitHub files, all transcript & segment objects XChaCha20-Poly1305 encrypted!
    assert!(bucket_cp.join("meta/manifest.json").is_file());
    assert!(bucket_dp.join("transcripts/conv-corp-live").is_dir());
    assert!(bucket_dp.join("transcripts/conv-corp-legacy").is_dir());
    assert!(!bucket_dp.join("transcripts/conv-github").exists());
    assert!(!bucket_dp.join("transcripts/conv-unattributed").exists());
    let live_chunks: Vec<_> = std::fs::read_dir(bucket_dp.join("transcripts/conv-corp-live"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(live_chunks.len(), 1);
    let dp_wire = std::fs::read(live_chunks[0].path()).unwrap();
    assert_eq!(&dp_wire[..8], b"KENC01\0\0");

    // Spin up Replica B with the same shared sync.key & OpenDAL bucket -> scheduled sync pulls & hydrates!
    let home_b = tmp.path().join("home-b");
    std::fs::create_dir_all(&home_b).unwrap();
    let ns_b_root = home_b.join("namespaces/corp-work");
    make_cfg(&ns_b_root, &shared_key_file).save(&home_b).unwrap();
    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b, 0).unwrap();
    state_b.registry.run_scheduled_syncs().await;

    let corp_state_b = state_b
        .registry
        .resolve(Some("corp-work"), None)
        .unwrap();
    let turns_b = corp_state_b
        .store
        .read_transcript_turns("conv-corp-live", 0, 20)
        .unwrap();
    assert_eq!(turns_b.len(), 2);
    assert!(turns_b[0].content.contains("CORP internal architecture chat"));
    assert!(corp_state_b
        .store
        .read_transcript_turns("conv-github", 0, 20)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn contract_15_post_persist_cooldown_reset_written_memory_anchor_and_retraction_guard() {
    use std::io::Write;

    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let tx_file = tmp.path().join("conv-reversal.jsonl");
    std::fs::write(&tx_file, "").unwrap();

    // 1. SessionStart in no-project personal discussion mode
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let append_lines = |lines: &[Value]| {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&tx_file)
            .unwrap();
        for l in lines {
            writeln!(f, "{}", l).unwrap();
        }
    };

    // 2. Under [hooks] stop_nudge = "all", two high-density discussion turns (>=4000 chars)
    // trigger initial Stop nudge & set cooldown_until = 2 + 5 = 7
    let mut cfg_c15 = kernel_core::config::Config::load_or_default(&home);
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_c15.save(&home).unwrap();
    let big_reply = "A".repeat(2200);
    for i in 1..=2 {
        append_lines(&[
            json!({"role": "user", "content": format!("Strategy turn {}", i)}),
            json!({"role": "assistant", "content": big_reply}),
        ]);
        let (st, hook_res) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "conv-reversal",
                "cwd": "",
                "transcript_path": tx_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if i == 2 {
            assert!(hook_res["reminder"].as_str().is_some());
        }
    }
    assert_eq!(
        store
            .get_session("conv-reversal")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        7
    );

    // 3. Agent responds to Stop nudge by writing an init router + leaf memory via PUT /api/v1/memories/{key}
    for (k, is_init, parent) in [
        ("personal.arch-router", true, vec![]),
        (
            "personal.arch.realtime-transport",
            false,
            vec!["personal.arch-router"],
        ),
    ] {
        let (st, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{}", k),
            Some(json!({
                "title": k,
                "description": "Transport & realtime sync model",
                "body": "Use short-polling HTTP for live workbench updates.",
                "scope_id": "personal",
                "freshness_profile": "conceptual",
                "is_init": is_init,
                "add_parents": parent
            })),
            &[("X-Session-Id", "conv-reversal")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Archived memory upsert does NOT pollute session's recalled_conceptual_keys
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.arch.old-draft",
        Some(json!({
            "title": "Old draft",
            "status": "archived",
            "scope_id": "personal"
        })),
        &[("X-Session-Id", "conv-reversal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Verify cooldown reset + written memory anchor: cooldown_until was reset to 0 AND written keys stay anchored!
    let sess_after_write = store.get_session("conv-reversal").unwrap().unwrap();
    assert_eq!(sess_after_write.chat_nudge_cooldown_until, 0);
    assert!(sess_after_write
        .recalled_conceptual_keys
        .contains(&"personal.arch.realtime-transport".to_string()));

    // 4. Same-turn trailing assistant reply containing retraction text (after mid-turn memory_upsert,
    // with NO new user prompt) MUST NOT false-positive block!
    append_lines(&[json!({
        "role": "assistant",
        "content": "I retract my earlier draft note; the converged takeaway is already saved in memory."
    })]);
    let (st, same_turn_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(same_turn_stop["reminder"].is_null());

    // 5. Switch back to default StopNudgeMode::EditsOnly and confirm explicit retraction STILL blocks!
    // Even on a single short turn (<800 chars), Stop hook immediately blocks and names the touched memory!
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    cfg_c15.save(&home).unwrap();
    append_lines(&[
        json!({"role": "user", "content": "Isn't short polling too costly for live state sync?"}),
        json!({"role": "assistant", "content": "Agreed — I retract my earlier advice on short polling; use SSE push instead."}),
    ]);
    let (st, rev_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let reason = rev_stop["reminder"]
        .as_str()
        .expect("retraction Stop reminder");
    assert!(reason.contains("retraction/revision"));
    assert!(reason.contains("personal.arch.realtime-transport"));

    // 6. Agent patches the contradicted memory -> resets cooldown_until to 0 again, so under
    // StopNudgeMode::All a subsequent 2-turn >=2500-char deep discussion is NOT muted by stale cooldown!
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_c15.save(&home).unwrap();
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.arch.realtime-transport",
        Some(json!({
            "body": "Updated: Use SSE streaming instead of short-polling.",
            "scope_id": "personal",
            "freshness_profile": "conceptual"
        })),
        &[("X-Session-Id", "conv-reversal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let med_reply = "B".repeat(1300);
    for i in 1..=2 {
        append_lines(&[
            json!({"role": "user", "content": format!("Follow-up deep dive {}", i)}),
            json!({"role": "assistant", "content": med_reply}),
        ]);
        let (st, follow_stop) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "conv-reversal",
                "cwd": "",
                "transcript_path": tx_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if i == 2 {
            assert!(follow_stop["reminder"].as_str().is_some());
        }
    }
}
