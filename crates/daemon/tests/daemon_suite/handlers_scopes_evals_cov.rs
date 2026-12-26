use http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn scopes_history_admin_and_eval_manage_cov() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    // Use UDS router (`require_http_auth = false`) for direct endpoint coverage
    let app = build_router(state.clone(), false);

    // 1. Register a session with X-Kernel-Scope -> exercises scope_from_headers & resolve_active_scope session fallback
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({ "session_id": "ses_scoped", "cwd": "/tmp/a", "scope_id": "project:alpha" })),
        &[("X-Kernel-Scope", "project:alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Scoped writes via explicit scope_id/scope fields & session-derived scope fallback
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.rule",
        Some(json!({
            "title": "Alpha Rule",
            "description": "Use MetricsApi fetch_spans with window_v2 for EU spans.",
            "body": "Always fetch EU 1min spans with MetricsApi fetch_spans window=window_v2.",
            "scope_id": "project:alpha",
            "is_init": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Write via X-Kernel-Scope header & unknown session fallback
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.from-header",
        Some(json!({ "title": "Header Scoped", "description": "From X-Kernel-Scope header" })),
        &[("X-Kernel-Scope", "project:alpha")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_memory("alpha.from-header").unwrap().unwrap().scope_id,
        "project:alpha"
    );

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.missing-sess",
        Some(json!({ "title": "Unknown Session", "description": "Falls back to default scope" })),
        &[("X-Session-Id", "ses_does_not_exist")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Scoped GET reads across every REST list route
    for route in [
        "/api/v1/activity?scope=project:alpha",
        "/api/v1/reflections?scope=project:alpha",
        "/api/v1/learnings?scope=project:alpha",
        "/api/v1/workstreams?scope=project:alpha",
        "/api/v1/todos?scope=project:alpha",
        "/api/v1/timeline?scope=project:alpha",
        "/api/v1/assets?scope=project:alpha",
        "/api/v1/evals?scope=project:alpha",
    ] {
        let (st, _) = call_json(&app, Method::GET, route, None, &[]).await;
        assert_eq!(st, StatusCode::OK, "GET {}", route);
    }

    // Write via session scope fallback (no X-Kernel-Scope header, no scope_id in body)
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.from-session",
        Some(json!({
            "title": "Session Scoped Memory",
            "description": "Inherited from session scope"
        })),
        &[("X-Session-Id", "ses_scoped")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_memory("alpha.from-session").unwrap().unwrap().scope_id,
        "project:alpha"
    );

    // Write beta-scoped memory, learning, workstream, todo
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/beta.rule",
        Some(json!({
            "title": "Beta Rule",
            "description": "Only belongs to project beta",
            "scope_id": "project:beta"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "Beta learning", "scope_id": "project:beta" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-beta", "title": "Beta WS", "scope": "project:beta" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "Beta todo", "scope": "project:beta" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Graph overview with ?scope=project:alpha filters out project:beta node (hits continue branch!)
    let (st, ov) = call_json(
        &app,
        Method::GET,
        "/api/v1/graph/overview?scope=project:alpha",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let keys: Vec<&str> = ov["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n["key"].as_str())
        .collect();
    assert!(keys.contains(&"alpha.rule"));
    assert!(!keys.contains(&"beta.rule"));

    // 4. List scopes & merge_scope (400 invalid + 200 valid)
    let (st, sc) = call_json(&app, Method::GET, "/api/v1/scopes", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sc["scopes"].as_array().unwrap().len() >= 2);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/scopes/merge",
        Some(json!({ "from_scope": "project:beta", "to_scope": "project:beta" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, mv) = call_json(
        &app,
        Method::POST,
        "/api/v1/scopes/merge",
        Some(json!({ "from_scope": "project:beta", "to_scope": "project:alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mv["ok"], true);

    // 5. Entity history endpoint
    let (st, hist) = call_json(
        &app,
        Method::GET,
        "/api/v1/history/alpha.rule?limit=10",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!hist["history"].as_array().unwrap().is_empty());

    // 7. GET /api/v1/evals/{case_id} (404) & POST /api/v1/evals/manage (every action & error)
    let (st, _) = call_json(&app, Method::GET, "/api/v1/evals/missing.case", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "bogus" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "get" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "record" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "update", "case_id": "nonexistent.case" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "record", "case_id": "ev.noq", "question": "   " })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Secret guard 422 on eval_manage
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "ev.secret",
            "question": "What webhook?",
            "answer": "https://discord.com/api/webhooks/12345/secret_xyz_token"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Record valid eval case
    let (st, rec) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "ev.eu.spans",
            "description": "EU 1min rule",
            "question": "Which source for EU 1min spans?",
            "answer": "Use MetricsApi fetch_spans with window_v2.",
            "required_facts": ["MetricsApi fetch_spans", "window_v2"],
            "forbidden_facts": ["unverified csv dump"],
            "source_memory_ids": ["alpha.rule"],
            "tags": ["telemetry"],
            "scope": "project:alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rec["eval_case"]["case_id"], "ev.eu.spans");

    // Get via REST and via eval_manage
    let (st, got) = call_json(&app, Method::GET, "/api/v1/evals/ev.eu.spans", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["eval_case"]["case_id"], "ev.eu.spans");

    let (st, got2) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "get", "case_id": "ev.eu.spans" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got2["eval_case"]["case_id"], "ev.eu.spans");

    // Update omitting optional fields -> exercises existing-value fallback & answer_history retirement + retire_claims
    let (st, upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "ev.eu.spans",
            "required_facts": ["MetricsApi fetch_spans", "window_v2"],
            "retire_status": "incorrect",
            "retire_claims": ["use legacy legacy_feed archive", "use legacy legacy_feed archive", "  "]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(upd["eval_case"]["answer_history"].as_array().unwrap().len(), 1);

    // Second update without retire_status -> covers default "superseded" closure
    let (st, upd2) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "ev.eu.spans",
            "required_facts": ["MetricsApi fetch_spans", "window_v2"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(upd2["eval_case"]["answer_history"].as_array().unwrap().len(), 2);

    // `run` action is rejected cleanly (removed heuristic runner; evals are recorded/queried explicitly)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "run",
            "case_id": "ev.eu.spans",
            "scope": "project:alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Seed an eval_run via OpPayload::EvalRunAppend to confirm `latest_runs` read path remains intact
    store
        .commit_ops(
            kernel_core::ops::ActorRef {
                kind: "system".into(),
                client: "eval".into(),
                session_id: None,
            },
            Some("project:alpha"),
            vec![kernel_core::ops::OpPayload::EvalRunAppend {
                run_id: "evr_cov_1".into(),
                case_id: "ev.eu.spans".into(),
                verdict: "pass".into(),
                trace_id: "trc_cov_1".into(),
                summary: json!({"case_id": "ev.eu.spans", "verdict": "pass"}),
                ran_at: "2026-01-23T00:00:00Z".into(),
            }],
        )
        .unwrap();

    // List via eval_manage
    let (st, list_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "list", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list_res["total"], 1);
    assert!(!list_res["latest_runs"].as_array().unwrap().is_empty());

    // 8. Hook with empty cwd and no scope_id -> falls back to DEFAULT_SCOPE_ID
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_empty_cwd",
            "cwd": "",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 9. Fault-injection for commit_ops errors in eval_manage record and asset_manage describe,
    //    and confirm removed legacy /api/v1/admin/export is no longer mounted
    let export_out = tempfile::tempdir().unwrap();
    let (st_exp_removed, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/admin/export",
        Some(json!({ "markdown": export_out.path() })),
        &[],
    )
    .await;
    assert!(matches!(
        st_exp_removed,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
    ));
    let (st, reg_wal) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "https://example.com/wal-test.csv", "uri": "asset://wal/test" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let wal_asset_id = reg_wal["asset_id"].as_str().unwrap().to_string();

    let wal = dir.path().join("store").join("ops").join("current.wal");
    if wal.exists() {
        fs::remove_file(&wal).unwrap();
    }
    fs::create_dir(&wal).unwrap();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "ev.fail.wal",
            "question": "Will WAL fail?"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": wal_asset_id,
            "when_to_use": "Should fail on broken WAL"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
}
