use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn shared_cwd_parallel_subagent_child_updates_preserve_master_binding_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let shared_repo = dir.path().join("shared_rca_repo");
    fs::create_dir_all(&shared_repo).unwrap();
    let shared_cwd = fs::canonicalize(&shared_repo)
        .unwrap()
        .to_string_lossy()
        .to_string();
    let master_hdrs = [
        ("X-Kernel-Scope", "project:acme/rca"),
        ("X-Session-Id", "ses_master_rca"),
        ("X-Kernel-Cwd", shared_cwd.as_str()),
    ];

    let (st, m_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "rca-master",
            "title": "RCA Master",
            "status": "active"
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let master_id = m_res["workstream"]["id"].as_str().unwrap().to_string();

    let (st, pt_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "workstream_id": master_id,
            "title": "Parallel RCA Case 1"
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pt_id = pt_res["todo"]["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "rca-case-1",
            "title": "RCA Case 1",
            "status": "planned",
            "parent_workstream": "rca-master",
            "parent_todo_id": pt_id
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Same Master session activating child MUST keep Master bound
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "rca-case-1", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/rca"), ("X-Session-Id", "ses_master_rca")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, m_st1) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_st1["bound_workstream"]["slug"], "rca-master");

    // 2. Distinct parallel subagent sharing Master's cwd activating + closing child MUST keep Master bound
    let sub_hdrs = [
        ("X-Kernel-Scope", "project:acme/rca"),
        ("X-Session-Id", "ses_subagent_rca1"),
        ("X-Kernel-Cwd", shared_cwd.as_str()),
    ];
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "rca-case-1",
            "status": "active",
            "current_state": "Root cause isolated"
        })),
        &sub_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_cwd_hint_workstream(&shared_cwd).unwrap().unwrap().slug,
        "rca-master"
    );

    let (st, done_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "rca-case-1", "status": "completed" })),
        &sub_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done_res["synced_parent_todo"], pt_id);
    assert_eq!(store.get_todo(&pt_id).unwrap().unwrap().status, "done");

    let (st, m_st2) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_st2["bound_workstream"]["slug"], "rca-master");
    assert_eq!(
        store.get_cwd_hint_workstream(&shared_cwd).unwrap().unwrap().slug,
        "rca-master"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_linked_assets_aggregation_explicit_bind_unbind_and_replayability_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Seed raw upstream CSV, second upstream file, an external catalog file, and a skill (must be excluded/rejected)
    let raw_csv = dir.path().join("raw_events.csv");
    fs::write(&raw_csv, "service,p99_ms\nSVC-A,42.5\nSVC-B,88.0\n").unwrap();
    let raw_url = format!("file://{}", raw_csv.display());
    let (st, raw_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": raw_url, "title": "Raw Events Source" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let raw_uri = raw_reg["uri"].as_str().unwrap().to_string();

    let extra_doc = dir.path().join("extra_notes.md");
    fs::write(&extra_doc, "# Extra Research Note\n\nManual link target.").unwrap();
    let (st, extra_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", extra_doc.display()), "title": "Extra Research Note" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let extra_id = extra_reg["asset_id"].as_str().unwrap().to_string();
    let extra_uri = extra_reg["uri"].as_str().unwrap().to_string();

    let uri_upstream = dir.path().join("uri_upstream.csv");
    fs::write(&uri_upstream, "k,v\na,1\n").unwrap();
    let (st, uri_up_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", uri_upstream.display()), "title": "URI Upstream CSV" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let uri_up_uri = uri_up_reg["uri"].as_str().unwrap().to_string();

    let skill_dir = dir.path().join("ws-asset-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: ws-asset-skill\ndescription: Skill rejected from data asset links\n---\n\n# Skill\n",
    )
    .unwrap();
    let (st, skill_saved) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": skill_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let skill_uri = skill_saved["uri"].as_str().unwrap().to_string();

    // 2. Create workstream + bind session
    let hdrs = &[(kernel_core::protocol::HEADER_SESSION_ID, "ses-ws-assets")];
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-assets-demo",
            "title": "Workstream Assets Demo",
            "goal": "Verify multi-source asset aggregation and explicit bind/unbind"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let _ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 3. Publish `@ws/scores` (derived from `raw_url` via source_url AND `uri_up_uri` via exact uri) + shared dataset `@shared/demo/ref_baselines` + `@ws/demo_view` referencing both
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/scores",
            "format": "csv",
            "content": "svc,score\nSVC-A,91.2\nSVC-B,88.4\n",
            "derived_from": [raw_url, uri_up_uri, uri_up_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ref_baselines_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo/ref_baselines",
            "format": "csv",
            "content": "svc,ref_ms\nSVC-A,155.0\nSVC-B,430.0\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let view_spec = json!({
        "schema_v": 1,
        "title": "Scores vs Ref Baselines",
        "mount": "ws",
        "inputs": {
            "s": "data://ws/ws-assets-demo/scores",
            "r": "data://shared/demo/ref_baselines"
        },
        "queries": {
            "joined": {
                "sql": "SELECT s.svc, s.score, r.ref_ms FROM s LEFT JOIN r ON s.svc = r.svc"
            }
        },
        "blocks": [
            { "id": "b_h", "type": "assertion_banner", "query": "joined" },
            { "id": "b_c", "type": "chart", "query": "joined", "title": "Score Bar", "chart_type": "bar", "x_field": "svc", "y_field": "score" },
            { "id": "b_t", "type": "data_table", "query": "joined", "row_key": "svc", "columns": [{ "key": "svc", "label": "Service" }, { "key": "score", "label": "Score" }] }
        ]
    });
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/demo_view",
            "content": serde_json::to_string(&view_spec).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Validation errors on explicit link mutations (empty, missing, skill)
    for bad_target in ["   ", "ast_does_not_exist", skill_uri.as_str()] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "update",
                "slug": "ws-assets-demo",
                "add_assets": [bad_target]
            })),
            hdrs,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_target}");
    }
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "linked_assets": ["ast_does_not_exist"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Explicit bind by asset ID + duplicate bind by URI -> deduped cleanly!
    let (st, upd_bind) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "add_assets": [extra_id, extra_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(upd_bind["workstream"]["linked_asset_uris"], json!([extra_uri]));

    // 6. Both UI detail GET and CLI `ws get` return all 4 relation sources (`linked`, `workstream_data`, `view_input`, `upstream`) cleanly ordered with health & sql_table!
    let (st, detail) = call_json(&app, Method::GET, "/api/v1/workstreams/ws-assets-demo", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let linked = detail["linked_assets"].as_array().unwrap();
    assert_eq!(linked.len(), 5);
    // Rank 0: explicitly linked extra_doc
    assert_eq!(linked[0]["asset"]["uri"], extra_uri);
    assert_eq!(linked[0]["explicit"], true);
    assert_eq!(linked[0]["relations"], json!(["linked"]));
    assert_eq!(linked[0]["health"]["status"], "ready");
    // Rank 1: workstream_data + view_input (`@ws/scores`)
    assert_eq!(linked[1]["asset"]["uri"], "data://ws/ws-assets-demo/scores");
    assert_eq!(linked[1]["explicit"], false);
    assert_eq!(linked[1]["relations"], json!(["workstream_data", "view_input"]));
    assert!(linked[1]["sql_table"].as_str().unwrap().contains("scores"));
    // Rank 2: view_input (`@shared/demo/ref_baselines`)
    assert_eq!(linked[2]["asset"]["uri"], "data://shared/demo/ref_baselines");
    assert_eq!(linked[2]["relations"], json!(["view_input"]));
    // Rank 3: upstream via both `source_url` (`raw_uri`) and exact `uri` (`uri_up_uri`)
    let upstream_uris: Vec<&str> = linked[3..]
        .iter()
        .map(|x| x["asset"]["uri"].as_str().unwrap())
        .collect();
    assert!(upstream_uris.contains(&raw_uri.as_str()));
    assert!(upstream_uris.contains(&uri_up_uri.as_str()));
    assert!(linked[3..].iter().all(|x| x["relations"] == json!(["upstream"])));

    let (st, cli_get) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "ws-assets-demo" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cli_get["linked_assets"].as_array().unwrap().len(), 5);

    let (st, bound_dag) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bound_dag["workstream"]["slug"], "ws-assets-demo");

    // 7. Full replace (`linked_assets`) with duplicate + incremental unlink by ID (`remove_assets`) + stale disabled asset filtering
    let (st, repl) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "linked_assets": [extra_id, extra_uri, raw_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(repl["workstream"]["linked_asset_uris"], json!([extra_uri, raw_uri]));

    let (st, unlinked) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "remove_assets": [extra_id, "ast_missing_noop", ""]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unlinked["workstream"]["linked_asset_uris"], json!([raw_uri]));

    // Disabling a linked asset AND a view_input asset excludes both cleanly from active `linked_assets`
    for disable_id in [
        raw_reg["asset_id"].as_str().unwrap(),
        ref_baselines_put["asset_id"].as_str().unwrap(),
    ] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/manage",
            Some(json!({ "action": "disable", "asset_id": disable_id })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, after_disable) =
        call_json(&app, Method::GET, "/api/v1/workstreams/ws-assets-demo", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!after_disable["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["asset"]["uri"] == raw_uri || x["asset"]["uri"] == "data://shared/demo/ref_baselines"));

    // 8. 100% SQLite Snapshot + OpLog Replayability Parity!
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn local_only_scheduled_auto_compaction_prunes_oplog_and_preserves_replayability_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let mut cfg = store.live_config();
    cfg.sync.enabled = false;
    cfg.sync.backend = "none".into();
    cfg.sync.compact_min_segments = 2;
    cfg.sync.compact_min_interval_secs = 86_400;
    cfg.save(dir.path()).unwrap();

    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Seal 1 segment (below threshold=2): scheduled pass must be a no-op
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "local auto-compact op 1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    store.seal_wal().unwrap();
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        1
    );
    state.registry.run_scheduled_syncs().await;
    assert!(store.latest_local_snapshot().unwrap().is_none());

    // Seal 2nd segment (reaches threshold=2): scheduled pass auto-compacts locally and prunes segments
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "local auto-compact op 2" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    store.seal_wal().unwrap();
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        2
    );

    state.registry.run_scheduled_syncs().await;

    let snap1 = store
        .latest_local_snapshot()
        .unwrap()
        .expect("local-only auto-compaction must create a local snapshot");
    assert!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .is_empty(),
        "covered local OpLog segments must be pruned after auto-compaction"
    );
    let (st_sync, sync_status) = call_json(&app, Method::GET, "/api/v1/sync/status", None, &[]).await;
    assert_eq!(st_sync, StatusCode::OK);
    assert_eq!(sync_status["enabled"], false);
    assert_eq!(sync_status["last_snapshot_id"], snap1.snapshot_id);
    assert!(sync_status["last_compacted_at"].is_string());

    // Seal 2 more segments within the 24h cooldown: interval throttle prevents immediate re-compaction
    for i in 3..=4 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({ "summary": format!("local auto-compact op {}", i) })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        store.seal_wal().unwrap();
    }
    state.registry.run_scheduled_syncs().await;
    assert_eq!(
        store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        snap1.snapshot_id
    );
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        2
    );
    assert!(store.doctor_verify().unwrap().ok);

    // Wipe disposable cache/index.db and verify full lossless rebuild from auto-compacted Snapshot + 2 tail segments
    drop(app);
    drop(state);
    drop(store);
    std::fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let rebuilt = Store::open(dir.path()).unwrap();
    let events = rebuilt
        .list_timeline(None, 20, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let summaries: Vec<&str> = events.iter().map(|e| e.summary.as_str()).collect();
    for expected in [
        "local auto-compact op 1",
        "local auto-compact op 2",
        "local auto-compact op 3",
        "local auto-compact op 4",
    ] {
        assert!(
            summaries.contains(&expected),
            "rebuilt store missing '{}' in {:?}",
            expected,
            summaries
        );
    }
    assert!(rebuilt.doctor_verify().unwrap().ok);
}
