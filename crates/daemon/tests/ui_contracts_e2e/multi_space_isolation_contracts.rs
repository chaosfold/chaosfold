use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use crate::support::call_json;

#[tokio::test]
async fn contract_multi_namespace_strict_isolation_routing_transcripts_and_split_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let global_home = tmp.path().join("cf-home");
    let corp_root = tmp.path().join("corp-vault");
    let analytics_mem = tmp.path().join("analytics-mem");
    let analytics_data = tmp.path().join("analytics-data");
    let corp_repo = tmp.path().join("repos/platform-eng-svc");
    let analytics_dir = tmp.path().join("repos/analytics-lab");
    std::fs::create_dir_all(&global_home).unwrap();
    std::fs::create_dir_all(&corp_repo).unwrap();
    std::fs::create_dir_all(&analytics_dir).unwrap();

    // Create a real git repo for corp_repo with a git.example.com/platform-eng remote
    std::process::Command::new("git")
        .current_dir(&corp_repo)
        .arg("init")
        .output()
        .unwrap();
    std::process::Command::new("git")
        .current_dir(&corp_repo)
        .args(["remote", "add", "origin", "git@git.example.com:platform-eng/engine.git"])
        .output()
        .unwrap();

    let mut cfg = kernel_core::config::Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "personal-bkt".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );

    let mut corp = kernel_core::config::SpaceConfig::default();
    corp.label = "Platform Eng".into();
    corp.root_dir = corp_root.to_string_lossy().to_string().into();
    corp.git_remotes = vec!["git.example.com/platform-eng".into()];
    cfg.spaces.insert("corp".into(), corp);

    let mut analytics = kernel_core::config::SpaceConfig::default();
    analytics.label = "Analytics Split".into();
    analytics.memory_dir = analytics_mem.to_string_lossy().to_string().into();
    analytics.data_dir = analytics_data.to_string_lossy().to_string().into();
    analytics.paths = vec![format!("{}/**", analytics_dir.display())];
    cfg.spaces.insert("analytics".into(), analytics);
    cfg.save(&global_home).unwrap();

    // Centralized credentials.toml: personal mount ONLY visible to default
    let mut creds = kernel_core::config::CredentialsFile::default();
    creds.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "personal-access-key-id".into(),
            secret_access_key: "personal-secret-access-key".into(),
            region: "us-east-1".into(),
            endpoint: String::new(),
        },
    );
    creds.save_secure(&global_home).unwrap();

    let store = Arc::new(Store::open(&global_home).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. GET /api/v1/spaces lists default + corp + analytics; legacy /api/v1/namespaces alias is removed
    let (st, sp_list) = call_json(&app, Method::GET, "/api/v1/spaces", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_list["active_space"], "default");
    assert_eq!(sp_list["spaces"].as_array().unwrap().len(), 3);
    let (st_alias, _) = call_json(&app, Method::GET, "/api/v1/namespaces", None, &[]).await;
    assert_eq!(st_alias, StatusCode::NOT_FOUND);

    // 2. Explicit unknown space MUST fail with 404 (both X-Kernel-Space and X-Kernel-Space)
    let (st, err_404) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Space", "nonexistent")],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(err_404["error"].as_str().unwrap().contains("nonexistent"));

    // 3. Write distinct memories via default, X-Kernel-Space (legacy alias): corp, ?space=analytics / ?ns=analytics, and X-Kernel-Cwd auto-route
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/def.only",
        Some(json!({ "title": "Default Secret", "description": "personal only", "body": "default body" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/corp.only",
        Some(json!({ "title": "Corp Secret", "description": "corp only", "body": "corp body" })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Auto-route via X-Kernel-Cwd matching corp git_remote prefix
    let corp_cwd = corp_repo.to_string_lossy().to_string();
    let (st, corp_status) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Cwd", &corp_cwd)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_status["space"], "corp");
    assert_eq!(corp_status["counts"]["memories"], 2); // auto-bootstrapped personal.root + corp.only

    // Query-param routing (?space=analytics) for split memory_dir / data_dir; legacy ?ns= is ignored
    let (st_sp, analytics_status) = call_json(&app, Method::GET, "/api/v1/status?space=analytics", None, &[]).await;
    assert_eq!(st_sp, StatusCode::OK);
    assert_eq!(analytics_status["space"], "analytics");
    assert_eq!(analytics_status["memory_dir"], analytics_mem.to_string_lossy().as_ref());
    assert_eq!(analytics_status["data_dir"], analytics_data.to_string_lossy().as_ref());
    let (st_ns, ns_ignored) = call_json(&app, Method::GET, "/api/v1/status?ns=analytics", None, &[]).await;
    assert_eq!(st_ns, StatusCode::OK);
    assert_eq!(ns_ignored["space"], "default");

    // Put a managed Parquet dataset ONLY in analytics (lands in analytics_data/store/blobs, never creates tables.db)
    let (st, put_an) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_samples",
            "format": "csv",
            "content": "service\nSVC-A\n"
        })),
        &[("X-Kernel-Space", "analytics")],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "analytics data put failed: {put_an}");
    assert!(!analytics_data.join("cache/tables.db").exists());
    assert!(analytics_data.join("store/blobs").exists());

    // Strict 100% isolation assertions across memories and SQL catalogs
    let (st, _) = call_json(&app, Method::GET, "/api/v1/memories/corp.only", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/def.only",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, def_cat) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(def_cat["catalog"].as_array().unwrap().is_empty());
    let (st, analytics_cat) = call_json(
        &app,
        Method::GET,
        "/api/v1/query/catalog",
        None,
        &[("X-Kernel-Space", "analytics")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(analytics_cat["catalog"].as_array().unwrap().len(), 1);

    // 4. Independent SSE streams: mutation in corp does NOT fire on default's events_tx
    let mut def_rx = state.events_tx.subscribe();
    let corp_state = state.registry.resolve(Some("corp"), None).unwrap();
    let mut corp_rx = corp_state.events_tx.subscribe();
    assert!(corp_state.store.live_credentials().find_mount("personal_storage", "").is_none());
    assert!(state.store.live_credentials().find_mount("personal_storage", "").is_some());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Corp milestone" })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(corp_rx.try_recv().is_ok());
    assert!(def_rx.try_recv().is_err());

    // 5. Hook routing + Layer 0 sync-local strict transcript leak guard
    let brain_dir = tmp.path().join("agy-brain");
    let make_transcript = |cid: &str, text: &str| {
        let dir = brain_dir.join(cid).join(".system_generated/logs");
        std::fs::create_dir_all(&dir).unwrap();
        let line = json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-01-19T05:00:00Z",
            "content": text,
        });
        std::fs::write(dir.join("transcript.jsonl"), format!("{}\n", line)).unwrap();
    };
    make_transcript("cid_corp_1", "Confidential corp architecture decision");
    make_transcript("cid_def_1", "Personal weekend journal");
    make_transcript("cid_unattributed", "Legacy unattributed session");

    // Register cid_corp_1 via hook under corp namespace (exercises active namespace banner + session_routes.json)
    let (st, hook_out) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "cid_corp_1",
            "cwd": corp_cwd,
        })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_out["inject_context"]
        .as_str()
        .unwrap()
        .contains("Active space: `corp`"));

    // Register cid_def_1 in default (and cover empty + duplicate record_session_route branches)
    state.registry.record_session_route("", "default", "");
    state.registry.record_session_route("cid_def_1", "default", "/tmp");
    state.registry.record_session_route("cid_def_1", "default", "/tmp");

    // Also create a session directly in store without session_routes entry to cover fallback scan
    corp_state
        .store
        .upsert_session("cid_corp_direct", "cli", &corp_cwd, &corp_cwd, "personal")
        .unwrap();
    assert_eq!(
        state.registry.owner_space_for_session("cid_corp_direct").as_deref(),
        Some("corp")
    );
    assert_eq!(state.registry.global_home(), global_home.as_path());

    // sync-local on corp MUST ONLY ingest cid_corp_1 (skips cid_def_1 AND cid_unattributed!)
    let (st, corp_sync) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_sync["ingested_sessions"], 1);
    assert_eq!(corp_sync["skipped"], 2);

    // sync-local on default MUST skip cid_corp_1 AND defer cid_unattributed in multi-space mode (P1-07)
    let (st, def_sync) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(def_sync["ingested_sessions"], 1);
    assert_eq!(def_sync["skipped"], 2);
    assert_eq!(def_sync["deferred_unattributed_sessions"], 1);

    // 6. Independent doctor + seal_all_wals + run_scheduled_syncs + path-change hot reload + overlap 400
    let (st, corp_doc) = call_json(
        &app,
        Method::POST,
        "/api/v1/doctor",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_doc["ok"], true);
    state.registry.seal_all_wals();
    state.registry.run_scheduled_syncs().await;

    // Enabling sync on an already-loaded space works cleanly without changing its storage layout,
    // exercising the enabled-namespace branch in `run_scheduled_syncs` (fails gracefully with empty git url).
    cfg.spaces.get_mut("corp").unwrap().sync.enabled = true;
    cfg.spaces.get_mut("corp").unwrap().sync.backend = "git".into();
    cfg.save(&global_home).unwrap();
    state.registry.run_scheduled_syncs().await;

    // R12-P0-01: Mutating `root_dir` / `memory_dir` / `data_dir` on an already-loaded space MUST
    // fail closed with HTTP 409 Conflict instead of opening a second concurrent `Store` writer.
    let corp_root_v2 = tmp.path().join("corp-vault-v2");
    cfg.spaces.get_mut("corp").unwrap().root_dir = corp_root_v2.to_string_lossy().to_string().into();
    cfg.save(&global_home).unwrap();
    let (conflict_status, conflict_msg) = state
        .registry
        .resolve(Some("corp"), None)
        .err()
        .expect("live storage layout change must fail closed with 409 Conflict");
    assert_eq!(conflict_status, StatusCode::CONFLICT);
    assert!(conflict_msg.contains("restart daemon"));

    // Overlapping layout in config.toml returns HTTP 400
    cfg.spaces.get_mut("corp").unwrap().root_dir = analytics_mem.to_string_lossy().to_string().into();
    cfg.save(&global_home).unwrap();
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Regression contract: Antigravity no-project hook (`workspacePaths: []`) MUST NOT inherit
    // plugin install dir; registers cleanly with empty cwd/repo_root and `personal` scope.
    let no_proj_input = kernel_hooks::parse_host_hook_stdin(
        kernel_hooks::HostKind::Antigravity,
        kernel_hooks::HookEventKind::SessionStart,
        r#"{"conversationId":"agy-no-project-contract","workspacePaths":[]}"#,
    );
    assert_eq!(no_proj_input.cwd, "");
    let (st, hook_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(serde_json::to_value(&no_proj_input).unwrap()),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_res["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("Active scope: `personal`"));
    let (st, st_after) = call_json(&app, Method::GET, "/api/v1/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let sess = st_after["active_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == "agy-no-project-contract")
        .expect("no-project session registered");
    assert_eq!(sess["cwd"], "");
    assert_eq!(sess["repo_root"], "");
    assert_eq!(sess["scope_id"], "personal");
    assert!(sess["bound_workstream_id"].is_null());
}
