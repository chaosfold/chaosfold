use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use crate::support::call_json;

#[tokio::test]
async fn data_view_linkage_scaffold_role_hook_and_put_batch_e2e() {
    
    

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let ws_cwd = dir.path().join("repo");
    fs::create_dir_all(&ws_cwd).unwrap();
    let cwd_str = ws_cwd.to_string_lossy().to_string();
    let sid = "ses_linkage_e2e";

    // Register active hook session & create + bind workstream
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": sid,
            "client_name": "claude-code",
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let hdrs: &[(&str, &str)] = &[
        ("X-Session-Id", sid),
        ("X-Kernel-Cwd", &cwd_str),
        ("X-Kernel-Scope", "project:acme/bench"),
    ];
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "perf-bench",
            "title": "Latency Benchmark",
            "goal": "Compare service configs"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. `--role` validation, `intermediate`/`raw` silence, role inheritance on v2, and `deliverable` hint
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bad_role",
            "format": "csv",
            "content": "k,v\nA,1\n",
            "role": "invalid_role"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, raw_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/grid_sweep",
            "format": "csv",
            "content": "cfg,ms\nc1,10.2\nc2,14.5\n",
            "role": "raw"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(raw_put["role"], "intermediate");
    assert!(raw_put["next_hint"].is_null());

    // v2 update without explicit role inherits `intermediate` and stays quiet
    let (st, raw_put_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/grid_sweep",
            "format": "csv",
            "content": "cfg,ms\nc1,9.8\nc2,14.1\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(raw_put_v2["role"], "intermediate");
    assert!(raw_put_v2["next_hint"].is_null());

    // Untagged plain lookup table (`role` omitted) does NOT trigger Stop hook unlinked-view nudge
    let (st, lookup_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/raw_lookup",
            "format": "csv",
            "pk": ["ticket"],
            "content": "ticket,status,priority\nT-1,open,P0\nT-2,open,P1\nT-3,done,P1\nT-4,blocked,P2\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lookup_hint = lookup_put["next_hint"].as_str().unwrap();
    assert!(lookup_hint.contains("DataTableExplorer"));
    assert!(!lookup_hint.contains("| chaosfold view put"));

    let (st, stop_untagged) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": sid,
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_untagged["reminder"].is_null());

    // Pure categorical table scaffold auto-generates GROUP BY COUNT(*) hbar chart + runs cleanly
    let (st, cat_scaf) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "targets": ["@ws/raw_lookup"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat_scaf["design_guidance"].as_str().unwrap().contains("visual-first"));
    assert!(cat_scaf["spec"]["queries"]["raw_lookup_dist"].is_object());

    // Raw 0-chart SELECT * view emits non-blocking VISUAL_RAW_TABLE_SHELL warning on both put & saved_check
    let raw_shell_spec = json!({
        "schema_v": 1,
        "title": "Raw Lookup Shell",
        "mount": "ws",
        "inputs": { "raw_lookup": "data://ws/perf-bench/raw_lookup" },
        "queries": { "raw_lookup": { "sql": "SELECT * FROM raw_lookup" } },
        "blocks": [{
            "id": "tbl",
            "type": "data_table",
            "query": "raw_lookup",
            "row_key": "ticket",
            "default_collapsed": true,
            "columns": [
                { "key": "ticket", "label": "Ticket" },
                { "key": "status", "label": "Status" }
            ]
        }]
    });
    let (st, shell_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/raw_shell_warn_test",
            "content": serde_json::to_string(&raw_shell_spec).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(shell_put["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "VISUAL_RAW_TABLE_SHELL"));
    let (st, shell_chk) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@ws/raw_shell_warn_test" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(shell_chk["ok"], true);
    assert!(shell_chk["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["code"] == "VISUAL_RAW_TABLE_SHELL"));
    // Listing `@ws` views under bound workstream scopes strictly to `view://ws/<bound_slug>/`
    let (st, ws_ls) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls", "target": "@ws" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_ls["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["uri"] == "view://ws/perf-bench/raw_shell_warn_test"));

    // Deliverable table produces domain-agnostic scaffold hint (without blind pipe) and populates `ws status` + one-shot Stop hook
    let (st, deliv_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bench_summary",
            "format": "csv",
            "pk": ["service"],
            "content": "service,p95_ms,error_rate\napi,42.5,0.01\nworker,18.2,0.002\n",
            "role": "deliverable"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let deliv_hint = deliv_put["next_hint"].as_str().unwrap();
    assert!(deliv_hint.contains("chaosfold view scaffold @ws/bench_summary --mount ws"));
    assert!(deliv_hint.contains("chaosfold view put @ws/bench_summary_view --mount ws --file <spec.json>"));
    assert!(!deliv_hint.contains("| chaosfold view put"));
    assert!(deliv_hint.contains("chaosfold view scaffold"));

    let (st, ws_st) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        ws_st["unlinked_session_datasets"],
        json!(["data://ws/perf-bench/bench_summary"])
    );

    // Stop hook emits one-shot domain-agnostic reminder; 2nd Stop hook stays silent
    let (st, stop1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": sid,
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rem1 = stop1["reminder"].as_str().unwrap();
    assert!(rem1.contains("chaosfold view scaffold @ws/bench_summary --mount ws"));
    assert!(rem1.contains("--role intermediate"));
    assert!(!rem1.contains("| chaosfold view put"));

    let (st, stop2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": sid,
            "cwd": cwd_str,
            "scope_id": "project:acme/bench"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop2["reminder"].is_null());

    crate::data_view_scaffold_batch_contracts::run_data_view_scaffold_batch(&app, &store, &state, &dir, &cwd_str, sid, hdrs).await;
}
