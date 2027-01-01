use http::{Method, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn sync_endpoints_and_background_loop_cov() {
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    fs::create_dir_all(&bare).unwrap();
    let init_out = std::process::Command::new("git")
        .current_dir(&bare)
        .args(["init", "--bare", "-q"])
        .output()
        .unwrap();
    assert!(init_out.status.success());

    let home = dir.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Disabled status & sync_now error (covers Err path in SyncRuntime::run_sync & handler)
    let (st, v) = call_json(&app, Method::GET, "/api/v1/sync/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["enabled"], false);

    let (st, err_v) = call_json(&app, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(err_v["error"].as_str().unwrap().contains("disabled"));

    // 2. Enable Git sync in config.toml dynamically and write an op
    let mut cfg = kernel_core::config::Config::load_or_default(&home);
    cfg.sync.enabled = true;
    cfg.sync.backend = "git".into();
    cfg.sync.interval_secs = 1;
    cfg.sync.git.url = bare.to_string_lossy().to_string();
    cfg.save(&home).unwrap();
    kernel_sync::crypto::write_key_file(
        &home.join("sync.key"),
        &kernel_sync::crypto::generate_key_bytes(),
        true,
    )
    .unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TimelineAppend {
                id: "tl_sync_cov".into(),
                timestamp: now_utc_rfc3339(),
                workstream_id: None,
                todo_id: None,
                kind: "milestone".into(),
                summary: "Daemon sync test".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();

    let mut rx = state.events_tx.subscribe();
    let (st, ok_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/now",
        Some(json!({ "force": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_v["report"]["pushed_segments"], 1);
    let ev = rx.try_recv().unwrap();
    assert_eq!(ev.event_type, "sync_completed");

    // Empty body uses default_sync_force = true and hits NothingToPush cleanly
    let (st, ok_v2) = call_json(&app, Method::POST, "/api/v1/sync/now", Some(json!({})), &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_v2["report"]["pushed_segments"], 0);

    // Snapshot now reflects updated status
    let (st, st_v) = call_json(&app, Method::GET, "/api/v1/sync/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(st_v["enabled"], true);
    assert_eq!(st_v["total_pushes"], 1);

    // 3. Background sync_task in run_daemon_with_shutdown executes at least 1 enabled tick & exits cleanly
    drop(app);
    drop(rx);
    drop(state);
    drop(store);
    let (tx, rx_shut) = tokio::sync::oneshot::channel::<()>();
    let daemon_home = home.clone();
    let handle = tokio::spawn(async move {
        kernel_daemon::run_daemon_with_shutdown(&daemon_home, Some(0), None, async move {
            let _ = rx_shut.await;
        })
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let _ = tx.send(());
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn hook_stop_correlates_mcp_persistence_and_prevents_infinite_loops() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Register global-plugin Antigravity MCP session (plugin cwd != active project cwd)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_agy_mcp_1",
            "client_name": "antigravity",
            "scope_id": "project:local/chaosfold-plugin",
            "cwd": "/plugins/chaosfold",
            "repo_root": "/plugins/chaosfold"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Host hook fires PostToolUse under Antigravity conversationId
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-conv-1",
            "cwd": "/workspace/Chaosfold",
            "touched_target": "cmd:git status",
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["touched_count"], 1);

    // 3. Agent persists via MCP workstream_manage / timeline_log using ses_agy_mcp_1
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Persisted progress via MCP" })),
        &[("X-Session-Id", "ses_agy_mcp_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Host Stop hook under conversationId now sees 0 pending touches and emits no reminder
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-conv-1",
            "cwd": "/workspace/Chaosfold",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["reminder"].is_null());
    assert_eq!(v["touched_count"], 0);

    // 5. If a new edit is NOT persisted, Stop nudges ONCE and clears pending touches
    //    so a host omitting `continuationActive` can never trap the agent in an infinite loop
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-conv-1",
            "cwd": "/workspace/Chaosfold",
            "touched_target": "src/lib.rs",
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["touched_count"], 1);

    let (st, v1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-conv-1",
            "cwd": "/workspace/Chaosfold",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v1["reminder"].as_str().unwrap().contains("modified 1 project file"));

    let (st, v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-conv-1",
            "cwd": "/workspace/Chaosfold",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v2["reminder"].is_null());
    assert_eq!(v2["touched_count"], 1);
}

#[tokio::test]
async fn cache_and_data_plane_endpoints() {
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig};
    use kernel_core::models::HydratedCacheEntry;
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};

    let remote_dir = tempdir().unwrap();
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let app = build_router(state, false);

    // Seed L3 cache entry directly to exercise /api/v1/cache/{status,pin,prune}
    let rel = "ab/cd/test.bin";
    let full = store.hydrated_cache_dir().join(rel);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(&full, b"hello_cache").unwrap();
    store
        .upsert_hydrated_cache_entry(&HydratedCacheEntry {
            cache_key: "ck_1".into(),
            asset_id: "ast_cache_1".into(),
            source_url: "s3://bkt/a.csv".into(),
            bucket: "bkt".into(),
            object_key: "a.csv".into(),
            etag: "e1".into(),
            rel_path: rel.into(),
            byte_size: 11,
            pinned: false,
            created_at: "2026-01-18T00:00:00Z".into(),
            last_accessed_at: "2026-01-18T00:00:00Z".into(),
        })
        .unwrap();

    let (st, c_st) = call_json(&app, Method::GET, "/api/v1/cache/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c_st["entry_count"], 1);
    assert_eq!(c_st["used_bytes"], 11);

    // Empty target rejected with 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/cache/pin",
        Some(json!({ "target": "   ", "pinned": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Pin then unpin then force-prune
    let (st, pinned) = call_json(
        &app,
        Method::POST,
        "/api/v1/cache/pin",
        Some(json!({ "target": "ast_cache_1", "pinned": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pinned["updated"], 1);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/cache/pin",
        Some(json!({ "target": "ck_1", "pinned": false })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, pruned) = call_json(
        &app,
        Method::POST,
        "/api/v1/cache/prune",
        Some(json!({ "force_unpinned": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pruned["evicted_entries"], 1);
    assert_eq!(pruned["freed_bytes"], 11);

    // Default local data-plane status & no-op sync
    let (st, dp_st) = call_json(&app, Method::GET, "/api/v1/data-plane/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dp_st["configured"], false);

    let (st, dp_noop) = call_json(&app, Method::POST, "/api/v1/data-plane/sync", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dp_noop["report"]["skipped"], true);

    // Seed a local managed Parquet dataset before enabling OpenDAL Data Plane so sync sweeps it!
    let (st_put, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/demo_tbl",
            "format": "csv",
            "content": "k\nv1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put, StatusCode::OK);

    // Configure fs-backed personal data plane, verify fail-closed error without sync.key, then succeed!
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        MountConfig {
            backend: "fs".into(),
            bucket: "demo-storage".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "personal_storage".into(),
        root: remote_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: Some(2),
            ..Default::default()
    };
    cfg.save(dir.path()).unwrap();

    // Missing sync.key returns 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data-plane/sync",
        Some(json!({ "sync_transcripts": true, "sync_tables": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create sync.key -> sync sweeps the local Parquet dataset & pushes under sync_tables=true
    write_key_file(
        &resolve_key_path(dir.path(), &"sync.key".into()).unwrap(),
        &generate_key_bytes(),
        true,
    )
    .unwrap();

    let (st, dp_sync) = call_json(
        &app,
        Method::POST,
        "/api/v1/data-plane/sync",
        Some(json!({ "sync_transcripts": true, "sync_tables": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dp_sync["ok"], true);
    assert_eq!(dp_sync["report"]["tables_pushed"], 1);
    assert_eq!(dp_sync["status"]["ready"], true);
}
