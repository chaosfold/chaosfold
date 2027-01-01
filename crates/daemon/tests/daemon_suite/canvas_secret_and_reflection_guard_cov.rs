use crate::handlers_cov::call_json;
use http::{Method, StatusCode};
use kernel_core::config::{Config, DataPlaneConfig, MountConfig, TranscriptEncryptionMode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::reflection::{apply_reflection_proposal, create_custom_proposal};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

#[tokio::test]
async fn p1_08_canvas_layout_secret_blocked_and_presigned_asset_url_stripped() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "demo-canvas-guard",
            "title": "Demo Canvas Guard",
            "goal": "Verify canvas SecretGuard enforcement"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "create failed: {created}");

    let fake_secret = format!("{}1234567890abcdef1234567890abcdef1234", "ghp_");
    let (st_blk, blk_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "demo-canvas-guard",
            "canvas_layout": {
                "version": 1,
                "nodes": [
                    { "id": "note_1", "kind": "note", "text": format!("api_token={}", fake_secret) }
                ]
            }
        })),
        &[],
    )
    .await;
    assert_eq!(
        st_blk,
        StatusCode::UNPROCESSABLE_ENTITY,
        "canvas_layout secret must be blocked: {blk_body}"
    );
    let ws = store
        .get_workstream_by_id_or_slug("demo-canvas-guard")
        .unwrap()
        .unwrap();
    assert!(
        !ws.canvas_layout.to_string().contains(&fake_secret),
        "secret leaked into stored canvas_layout"
    );

    // Register external HTTP asset with presigned AWS/SAS query params and embedded password
    let (st_reg, reg_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "uri": "asset://demo-lab/presigned-metrics",
            "title": "Presigned Metrics CSV",
            "source_url": "https://user:supersecret@example.com/files/metrics.csv?X-Amz-Signature=deadbeef&token=abc&page=1"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK, "register failed: {reg_body}");
    let asset = store
        .get_asset("asset://demo-lab/presigned-metrics")
        .unwrap()
        .unwrap();
    assert_eq!(
        asset.source_url,
        "https://example.com/files/metrics.csv"
    );
    assert_eq!(
        asset.provenance["source_url"],
        "https://example.com/files/metrics.csv"
    );
    assert_eq!(asset.schema["presigned"], true);
}

#[tokio::test]
async fn p1_04_metadata_only_memory_upsert_preserves_unresolved_conflict_branches() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Arc::new(Store::open(dir_a.path()).unwrap());
    let store_b = Store::open(dir_b.path()).unwrap();
    let now = now_utc_rfc3339();

    // Seed identical initial memory on both replicas via Replica A's sealed segment.
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_conflict".into(),
                key: "demo.conflict-note".into(),
                name: "demo-conflict-note".into(),
                title: "Conflict Note".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Initial desc".into(),
                body: "Version 0".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    let seg_init = store_a.seal_wal().unwrap().unwrap();
    let b_init = store_b
        .store_dir()
        .join("ops")
        .join(seg_init.parent().unwrap().file_name().unwrap())
        .join(seg_init.file_name().unwrap());
    fs::create_dir_all(b_init.parent().unwrap()).unwrap();
    fs::copy(&seg_init, &b_init).unwrap();
    store_b.ingest_remote_segments(&[b_init]).unwrap();

    // Create divergent concurrent body edits on A and B.
    let base_rev = store_a
        .memory_base_op_id("demo.conflict-note", true)
        .unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_conflict".into(),
                key: "demo.conflict-note".into(),
                name: "demo-conflict-note".into(),
                title: "Conflict Note".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Replica A desc".into(),
                body: "Replica A body".into(),
                base_op_id: base_rev.clone(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 2,
                last_updated_at: now.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_conflict".into(),
                key: "demo.conflict-note".into(),
                name: "demo-conflict-note".into(),
                title: "Conflict Note".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Replica B desc".into(),
                body: "Replica B body".into(),
                base_op_id: base_rev,
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 2,
                last_updated_at: now,
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    let seg_b = store_b.seal_wal().unwrap().unwrap();
    let a_from_b = store_a
        .store_dir()
        .join("ops")
        .join(seg_b.parent().unwrap().file_name().unwrap())
        .join(seg_b.file_name().unwrap());
    fs::create_dir_all(a_from_b.parent().unwrap()).unwrap();
    fs::copy(&seg_b, &a_from_b).unwrap();
    store_a.ingest_remote_segments(&[a_from_b]).unwrap();

    let conflicted = store_a.get_memory("demo.conflict-note").unwrap().unwrap();
    assert_eq!(conflicted.conflict_branches.len(), 1);

    let state = AppState::new(store_a.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Metadata-only upsert (`add_tags` + `add_aliases`, no body/description) MUST preserve conflict_branches.
    let (st_meta, body_meta) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.conflict-note",
        Some(json!({
            "add_tags": ["triage"],
            "add_aliases": ["conflict-alias"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_meta, StatusCode::OK, "meta upsert failed: {body_meta}");
    let after_meta = store_a.get_memory("demo.conflict-note").unwrap().unwrap();
    assert!(after_meta.tags.contains(&"triage".to_string()));
    assert!(after_meta.aliases.contains(&"conflict-alias".to_string()));
    assert_eq!(
        after_meta.conflict_branches.len(),
        1,
        "metadata-only edit must NOT erase unresolved conflict_branches"
    );

    // 2. Non-body reflection proposals (`promote_scope`, `fix_stale`) MUST also preserve conflict_branches.
    let prop_scope = create_custom_proposal(&state, ActorRef::default(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_scope".into(), title: "Promote scope".into(), rationale: "keep conflicts".into(), target_memory_key: "demo.conflict-note".into(), payload: json!({ "target_scope": "project:demo-lab" }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, ActorRef::default(), &prop_scope.id)
        .await
        .unwrap();
    let after_scope = store_a.get_memory("demo.conflict-note").unwrap().unwrap();
    assert_eq!(after_scope.scope_id, "project:demo-lab");
    assert_eq!(after_scope.conflict_branches.len(), 1);

    // 3. Explicit `resolve_conflicts: true` clears conflict_branches cleanly.
    let (st_res, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.conflict-note",
        Some(json!({ "resolve_conflicts": true })),
        &[],
    )
    .await;
    assert_eq!(st_res, StatusCode::OK);
    let resolved = store_a.get_memory("demo.conflict-note").unwrap().unwrap();
    assert!(resolved.conflict_branches.is_empty());
    assert!(store_a.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn p1_05_reflection_apply_atomic_single_batch_and_ws_cautions_safety() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "demo-atomic-ws",
            "title": "Demo Atomic WS",
            "goal": "Verify single-batch reflection apply"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let prop_ws = create_custom_proposal(&state, ActorRef::default(), kernel_daemon::reflection::CustomProposalInput { kind: "update_ws_cautions".into(), title: "Pin atomic caution".into(), rationale: "single batch".into(), target_memory_key: "ws:demo-atomic-ws".into(), payload: json!({
            "workstream_slug": "demo-atomic-ws",
            "cautions": ["Never bypass single-batch commit"]
        }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();

    // Fault-inject WAL failure: NEITHER workstream cautions NOR proposal status may be half-committed!
    let wal_path = store.store_dir().join("ops").join("current.wal");
    let saved_wal = fs::read(&wal_path).unwrap();
    fs::remove_file(&wal_path).unwrap();
    fs::create_dir(&wal_path).unwrap();

    let err = apply_reflection_proposal(&state, ActorRef::default(), &prop_ws.id).await;
    assert!(err.is_err());
    let ws_after_fail = store
        .get_workstream_by_id_or_slug("demo-atomic-ws")
        .unwrap()
        .unwrap();
    assert!(ws_after_fail.cautions.is_empty());
    assert_eq!(
        store
            .get_reflection_proposal(&prop_ws.id)
            .unwrap()
            .unwrap()
            .status,
        "pending"
    );

    // Restore WAL and apply cleanly via HTTP route -> both workstream cautions & proposal commit together!
    fs::remove_dir(&wal_path).unwrap();
    fs::write(&wal_path, saved_wal).unwrap();

    let (st_apply, apply_body) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ws.id),
        None,
        &[],
    )
    .await;
    assert_eq!(st_apply, StatusCode::OK, "apply failed: {apply_body}");
    let ws_done = store
        .get_workstream_by_id_or_slug("demo-atomic-ws")
        .unwrap()
        .unwrap();
    assert_eq!(ws_done.cautions, vec!["Never bypass single-batch commit"]);
    assert_eq!(
        store
            .get_reflection_proposal(&prop_ws.id)
            .unwrap()
            .unwrap()
            .status,
        "applied"
    );
    // Idempotent second apply under ws_write_lock returns applied cleanly
    let again = apply_reflection_proposal(&state, ActorRef::default(), &prop_ws.id)
        .await
        .unwrap();
    assert_eq!(again.status, "applied");
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn guardrail_2_data_plane_table_upload_blocked_when_sync_tables_disabled() {
    let dir = tempdir().unwrap();
    let dp_root = dir.path().join("dp_remote");
    fs::create_dir_all(&dp_root).unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "local_dp".into(),
        root: dp_root.to_string_lossy().to_string().into(),
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: false,
        encrypt_tables: false,
        ..DataPlaneConfig::default()
    };
    cfg.save(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Read-path Data Plane status stays ready (`resolve_read_data_plane`) even when `sync_tables = false`.
    let (st_dp, dp_body) = call_json(&app, Method::GET, "/api/v1/data-plane/status", None, &[]).await;
    assert_eq!(st_dp, StatusCode::OK, "dp status failed: {dp_body}");
    assert_eq!(dp_body["ready"], true);
    assert_eq!(dp_body["sync_tables"], false);

    // 2. Table commit via `/api/v1/data/manage` (`resolve_table_upload_data_plane`) stays strictly local!
    let (st, body) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/table_gate",
            "format": "csv",
            "content": "service,p99_ms\napi,42\n",
            "description": "Verify capability-gated table upload"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "data put failed: {body}");
    assert_eq!(body["remote_synced"], false);
    assert!(
        !dp_root.join("tables").exists(),
        "table upload MUST NOT create tables/ or upload files when sync_tables = false"
    );
}

#[tokio::test]
async fn p1_05_omitted_uri_on_presigned_http_asset_never_leaks_credentials() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Register presigned HTTP URL WITHOUT explicit `uri` -> derived URI must contain ZERO query/token bytes!
    let (st1, body1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": "https://user:pw@example.com/files/metrics.csv?token=demosecret123&X-Amz-Signature=deadbeef"
        })),
        &[],
    )
    .await;
    assert_eq!(st1, StatusCode::OK, "register omitted uri failed: {body1}");
    let uri1 = body1["uri"].as_str().unwrap();
    assert_eq!(uri1, "asset://example.com/files-metrics.csv");
    let raw_json1 = serde_json::to_string(&body1).unwrap();
    assert!(!raw_json1.contains("demosecret123"));
    assert!(!raw_json1.contains("deadbeef"));
    let stored1 = store.get_asset(uri1).unwrap().unwrap();
    assert_eq!(stored1.source_url, "https://example.com/files/metrics.csv");

    // 2. Re-register same file with a rotated presigned token -> reuses SAME logical URI (no hash disambiguation drift)!
    let (st2, body2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": "https://example.com/files/metrics.csv?token=rotatedsecret999&Signature=newval"
        })),
        &[],
    )
    .await;
    assert_eq!(st2, StatusCode::OK, "re-register rotated uri failed: {body2}");
    assert_eq!(body2["uri"], "asset://example.com/files-metrics.csv");
    let raw_json2 = serde_json::to_string(&body2).unwrap();
    assert!(!raw_json2.contains("rotatedsecret999"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn p1_07_session_route_index_serializes_concurrent_writes_and_handles_corruption() {
    use kernel_daemon::state::SessionRouteIndex;

    let dir = tempdir().unwrap();
    let run_dir = dir.path().join("run");
    fs::create_dir_all(&run_dir).unwrap();

    // 1. Concurrent route recording across 8 threads must never drop or roll back any entry on disk.
    let index = Arc::new(SessionRouteIndex::load(&run_dir));
    assert!(!index.corrupted_on_load());
    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for i in 0..8 {
        let idx = index.clone();
        let b = barrier.clone();
        handles.push(std::thread::spawn(move || {
            b.wait();
            idx.record(
                &format!("ses_concurrent_{i}"),
                &format!("space_{i}"),
                &format!("/Users/dev/demo-lab/p{i}"),
            );
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let reloaded = SessionRouteIndex::load(&run_dir);
    assert!(!reloaded.corrupted_on_load());
    for i in 0..8 {
        assert_eq!(
            reloaded.owner_of(&format!("ses_concurrent_{i}")).as_deref(),
            Some(format!("space_{i}").as_str()),
            "concurrent session route {i} was lost on disk"
        );
    }

    // 2. Corrupt session_routes.json on disk sets corrupted_on_load() cleanly without crashing.
    fs::write(run_dir.join("session_routes.json"), "{ invalid json").unwrap();
    let corrupt_loaded = SessionRouteIndex::load(&run_dir);
    assert!(corrupt_loaded.corrupted_on_load());
    assert!(corrupt_loaded.owner_of("ses_concurrent_0").is_none());

    // 3. Single-space mode (`cfg.spaces.is_empty()`) still allows unattributed local transcripts into default.
    let single_home = tempdir().unwrap();
    let brain_dir = single_home.path().join("brain");
    let logs_dir = brain_dir.join("ses_single_unattr").join(".system_generated").join("logs");
    fs::create_dir_all(&logs_dir).unwrap();
    fs::write(
        logs_dir.join("transcript.jsonl"),
        format!(
            "{}\n",
            json!({
                "step_index": 0,
                "source": "USER_EXPLICIT",
                "type": "USER_INPUT",
                "status": "DONE",
                "created_at": "2026-02-12T10:00:00Z",
                "content": "Single space unattributed question",
            })
        ),
    )
    .unwrap();
    let store = Arc::new(Store::open(single_home.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);
    let (st, res) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["ingested_sessions"], 1);
    assert_eq!(res["deferred_unattributed_sessions"], 0);
}
