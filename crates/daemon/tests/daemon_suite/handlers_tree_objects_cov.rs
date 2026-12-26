use axum::body::Body;
use http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn smart_virtual_tree_classify_candidates_and_objects() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Create two scattered local folders containing files with the SAME filename `report.csv`
    let folder_a = dir.path().join("proj_a");
    let folder_b = dir.path().join("proj_b");
    fs::create_dir_all(&folder_a).unwrap();
    fs::create_dir_all(&folder_b).unwrap();
    let csv_a = folder_a.join("report.csv");
    let csv_b = folder_b.join("report.csv");
    fs::write(&csv_a, "svc,ms\nAPI,120\n").unwrap();
    fs::write(&csv_b, "svc,ms\nAUTH,150\n").unwrap();

    // Create a memory node so link_memory_ids populates graph.by_asset_uri
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/mem.lat.rule",
        Some(json!({ "title": "Rollup Rule", "description": "Telemetry rollup convention", "body": "Use primary bucket" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Register both without explicit uri -> collision-safe unique URIs (no silent clobber!)
    let (st, r_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", csv_a.display()),
            "title": "API Report",
            "virtual_path": "Analytics/Series/Latency",
            "link_memory_ids": ["mem.lat.rule"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let id_a = r_a["asset_id"].as_str().unwrap().to_string();
    let uri_a = r_a["uri"].as_str().unwrap().to_string();
    assert_eq!(r_a["descriptor"]["virtual_path"], "Analytics/Series/Latency");

    let (st, r_b) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", csv_b.display()),
            "title": "Auth Report"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let id_b = r_b["asset_id"].as_str().unwrap().to_string();
    let uri_b = r_b["uri"].as_str().unwrap().to_string();
    assert_ne!(uri_a, uri_b);
    assert_ne!(id_a, id_b);

    // Register folder_a as a directory asset to test objects listing & subpath preview
    let (st, r_dir) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", folder_a.display()),
            "title": "Proj A Dir",
            "virtual_path": "Analytics/Series"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let id_dir = r_dir["asset_id"].as_str().unwrap().to_string();

    // Secret guard on register virtual_path
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", csv_b.display()),
            "virtual_path": "Bad/AKIAIOSFODNN7EXAMPLE"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // GET /api/v1/assets/tree (with & without query params) & asset_manage(action="tree")
    let (st, tree) = call_json(&app, Method::GET, "/api/v1/assets/tree", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree["total_assets"], 3);
    assert_eq!(tree["unclassified_count"], 1);
    assert!(tree["linked_memories_by_uri"][&uri_a].is_array());
    assert!(tree["folders"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f == "Analytics/Series/Latency"));
    assert_eq!(tree["health_by_id"][&id_a]["status"], "ready");

    let (st, tree_q) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/tree?q=API&kind=raw_blob&scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_q["total_assets"], 1);

    let (st, tree_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "tree" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tree_m["total_assets"], 3);

    // Classify: validation errors + single + batch + rename_folder
    let (st, _) = call_json(&app, Method::POST, "/api/v1/assets/classify", Some(json!({})), &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "rename_folder": { "from": "  ", "to": "New" } })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "rename_folder": { "from": "Analytics", "to": "AKIAIOSFODNN7EXAMPLE" } })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "asset_id": "ast_missing", "virtual_path": "Analytics/X" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "asset_id": id_b, "virtual_path": "AKIAIOSFODNN7EXAMPLE" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Valid single & batch classify via REST + via asset_manage(action="classify")
    let (st, c1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "asset_id": id_b, "virtual_path": "Analytics/Series/CacheLatency" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c1["updated_count"], 1);

    let (st, c_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({
            "items": [{ "asset_id": id_b, "virtual_path": "Analytics/Series/CacheLatency" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c_batch["updated_count"], 1);

    let (st, c_batch_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "classify",
            "items": [{ "asset_id": id_b, "virtual_path": "Analytics/Series/CacheLatency" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c_batch_m["updated_count"], 1);

    let (st, c2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "classify",
            "rename_folder": { "from": "Analytics/Series", "to": "Research/Benchmarks" }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c2["updated_count"], 3);
    assert_eq!(
        store.get_asset(&id_a).unwrap().unwrap().descriptor.virtual_path,
        "Research/Benchmarks/Latency"
    );
    assert_eq!(
        store.get_asset(&id_dir).unwrap().unwrap().descriptor.virtual_path,
        "Research/Benchmarks"
    );
    // Physical files remain completely untouched in place!
    assert!(csv_a.is_file());
    assert!(csv_b.is_file());

    // Single shorthand via asset_manage(action="classify")
    let (st, c3) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "classify",
            "asset_id": id_b,
            "virtual_path": "Analytics/Services/Auth"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(c3["updated_count"], 1);

    // Passive Hook candidate discovery (cloud URL works even inside tempdir without tmp exclusion!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses_cand",
            "cwd": folder_a.to_string_lossy(),
            "touched_target": "cmd:python fetch.py s3://demo-bkt/events/batch.parquet",
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, cands) = call_json(&app, Method::GET, "/api/v1/assets/candidates?status=pending&limit=20", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cands["total"], 1);
    assert_eq!(cands["candidates"][0]["path"], "s3://demo-bkt/events/batch.parquet");

    let (st, cands_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "candidates" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cands_m["total"], 1);

    // Dismiss candidate via REST & asset_manage (including bad request on empty path)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/candidates/dismiss",
        Some(json!({ "path": "   " })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "dismiss_candidate" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, dis1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/candidates/dismiss",
        Some(json!({ "path": "s3://demo-bkt/events/batch.parquet" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis1["dismissed"], true);

    let (st, dis2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "dismiss_candidate", "path": "s3://demo-bkt/events/batch.parquet" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dis2["dismissed"], true);

    // Objects listing (REST + query limit + asset_manage) & subpath preview & access with subpath
    let (st, objs) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/objects?limit=10", id_dir),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(objs["count"], 1);
    assert_eq!(objs["objects"][0]["path"], "report.csv");

    let (st, _) = call_json(&app, Method::GET, "/api/v1/assets/ast_missing/objects", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/objects?prefix=../bad", id_dir),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, objs_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "list_objects", "asset_id": id_dir })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(objs_m["count"], 1);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "list_objects", "asset_id": "ast_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "list_objects", "asset_id": id_dir, "prefix": "../bad" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Access without subpath (root local dir) and with valid subpath and invalid traversal subpath
    let (st, acc_root) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": id_dir })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc_root["health"]["status"], "ready");

    let (st, acc_sub) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": id_dir, "subpath": "report.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_sub["local_path"].as_str().unwrap().ends_with("report.csv"));
    assert_eq!(acc_sub["health"]["status"], "ready");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": id_dir, "subpath": "../bad" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Content preview with ?subpath=report.csv on directory asset
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/assets/{}/content?subpath=report.csv", id_dir))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Agent-first metadata-only cloud registration (works even without daemon credentials.toml!)
    let _cloud_env_guard = crate::CLOUD_ENV_LOCK.lock().await;
    let (st, bare_cred) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "s3://no-creds-bkt/bare/" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bare_cred["status"], "credentials_required");

    let (st, agent_prefix) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": "s3://no-creds-bkt/telemetry/events/",
            "title": "Agent-Probed Cloud Events",
            "description": "Probed by agent using user token",
            "virtual_path": "Telemetry/Cloud/Events",
            "when_to_use": "Use for cloud event research",
            "object_count": 42,
            "byte_size": 102400,
            "schema": { "format": "parquet" }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(agent_prefix["status"], "ok");
    assert_eq!(agent_prefix["credentials_required_for_preview"], true);
    assert_eq!(agent_prefix["object_count"], 42);
    assert_eq!(agent_prefix["total_bytes"], 102400);

    let (st, agent_single) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": "s3://no-creds-bkt/analytics/summary.csv",
            "allow_unverified": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(agent_single["status"], "ok");
    assert_eq!(agent_single["kind"], "raw_blob");
    drop(_cloud_env_guard);
    assert_eq!(agent_single["object_count"], 1);

    // Proactive Data Discovery Hook Loop:
    // 1) Antigravity read_file (is_read_only=true -> touched_count=0!) + raw_command external signal -> PreInvocation nudge (once!)
    let (st, agy_post1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy_discover_1",
            "cwd": dir.path().to_string_lossy(),
            "tool_name": "read_file",
            "touched_target": "s3://unindexed-bkt/sales/unindexed_sales.csv",
            "is_read_only": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(agy_post1["touched_count"], 0);
    assert!(agy_post1["inject_context"].is_null());

    let (st, agy_post2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy_discover_1",
            "cwd": dir.path().to_string_lossy(),
            "tool_name": "run_command",
            "touched_target": "cmd:export S3_BUCKET=demo && python3 ...",
            "raw_command": "export S3_BUCKET=demo && python3 -c 'import os; print(os.environ[\"S3_BUCKET\"])'"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(agy_post2["inject_context"].is_null());

    // SessionStart sees pending candidates summary
    let (st, agy_start) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "agy_discover_1",
            "cwd": dir.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(agy_start["inject_context"]
        .as_str()
        .unwrap()
        .contains("Unindexed data candidates"));

    // PreInvocation delivers combined candidate + external hint nudge ONCE, then stays silent
    let (st, pre1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "agy_discover_1",
            "cwd": dir.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pre1_msg = pre1["inject_context"].as_str().unwrap();
    assert!(pre1_msg.contains("[Chaosfold Data Discovery]"));
    assert!(pre1_msg.contains("unindexed_sales.csv"));
    assert!(pre1_msg.contains("S3-Compatible Object Storage"));

    let (st, pre2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "agy_discover_1",
            "cwd": dir.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pre2["inject_context"].is_null());

    // Pure external-credential signal (0 concrete file/URL candidates -> still nudges once!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy_hint_only",
            "cwd": dir.path().to_string_lossy(),
            "tool_name": "run_command",
            "touched_target": "cmd:python3 pull.py",
            "raw_command": "python3 pull.py --use-boto3 boto3"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, pre_hint_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "agy_hint_only",
            "cwd": dir.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pre_hint_only["inject_context"]
        .as_str()
        .unwrap()
        .contains("S3-Compatible Object Storage"));

    // Chaosfold's own `chaosfold asset ...` admin commands must not self-create candidates
    let (st, self_skip) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "claude_self_skip",
            "cwd": dir.path().to_string_lossy(),
            "tool_name": "Bash",
            "touched_target": "cmd:chaosfold asset dismiss-candidate s3://self-skip/",
            "raw_command": "chaosfold asset dismiss-candidate s3://self-skip/file.csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(self_skip["inject_context"].is_null());

    // 2) Claude PostToolUse immediately injects Data Discovery nudge on cloud URL in full raw_command
    let (st, claude_post) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "claude_discover_1",
            "cwd": dir.path().to_string_lossy(),
            "tool_name": "Bash",
            "touched_target": "cmd:python fetch.py",
            "raw_command": "python fetch.py s3://fresh-bkt/metrics/daily.parquet"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(claude_post["inject_context"]
        .as_str()
        .unwrap()
        .contains("s3://fresh-bkt/metrics/daily.parquet"));

    // 3) Stop hook delivers remaining unnudged data discovery (with empty suggested folder branch too!)
    store
        .record_asset_candidate(&kernel_store::AssetCandidateInput { path: "s3://stop-bkt/raw.csv", kind_hint: "cloud_ref", ext: "csv", byte_size: 0, session_id: "stop_data_only", cwd: "", suggested_virtual_path: "" })
        .unwrap();
    let (st, stop_data) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "stop_data_only",
            "cwd": dir.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_data["reminder"]
        .as_str()
        .unwrap()
        .contains("s3://stop-bkt/raw.csv"));

    // Corrupt WAL to exercise 500 error propagation inside classify_assets_inner
    let wal_path = dir.path().join("store").join("ops").join("current.wal");
    let _ = fs::remove_file(&wal_path);
    fs::create_dir_all(&wal_path).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/classify",
        Some(json!({ "asset_id": id_a, "virtual_path": "Analytics/BrokenWal" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
}
