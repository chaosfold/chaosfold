use axum::body::{to_bytes, Body};
use axum::Router;
use futures_util::StreamExt;
use http::{header, Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

pub(crate) async fn call_json(
    app: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match body {
        Some(v) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&v).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| {
        json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() })
    });
    (status, val)
}

#[tokio::test]
async fn handlers_all_routes_actions_edges_and_sse() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    let app = build_router(state.clone(), false);

    // 1. System endpoints: healthz, status, doctor, activity
    let (st, v) = call_json(&app, Method::GET, "/healthz", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "ok");
    assert_eq!(v["version"], kernel_core::branding::APP_VERSION);
    assert_eq!(v["git_sha"], kernel_core::branding::BUILD_GIT_SHA);

    let (st, v) = call_json(&app, Method::GET, "/api/v1/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["http_port"], 23653);

    let (st, v) = call_json(&app, Method::POST, "/api/v1/doctor", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ok"], true);

    let (st, _) = call_json(&app, Method::GET, "/api/v1/activity?limit=10", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    // 2. SSE stream: overflow channel (>512) to hit Lagged Err(_) => None, then emit live event
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    for i in 0..600 {
        state.emit("burst", &format!("e_{}", i), None, None);
    }
    state.emit("sse_live_ping", "ent_live", None, None);
    let mut stream = sse_resp.into_body().into_data_stream();
    let mut got_live = false;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        if text.contains("sse_live_ping") {
            got_live = true;
            break;
        }
    }
    assert!(got_live);

    // 3. Hooks BEFORE any workstream/init_keys (covers false branches of hint_ws / todos / init_keys)
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["inject_context"].as_str().unwrap().contains("Active Context"));

    // Hook Stop with 0 touched items -> reminder = None
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["reminder"].is_null());

    // Hook PostToolUse with touched_target: None, then Some
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "codex",
            "event": "post_tool_use",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["touched_count"], 0);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": "src/main.rs",
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["touched_count"], 1);

    // Hook Stop with touched > 0 & suppress_stop_nudge = true -> reminder = None
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["reminder"].is_null());

    // Hook Stop with touched > 0 & suppress_stop_nudge = false -> reminder = Some(...)
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["reminder"].as_str().unwrap().contains("modified 1 project file"));

    // Immediate follow-up Stop with suppress_stop_nudge = false must NOT loop indefinitely (while preserving touched_count non-destructively)
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "stop",
            "session_id": "ses_hook_empty",
            "cwd": "/tmp/empty-repo",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["reminder"].is_null());
    assert_eq!(v["touched_count"], 1);

    // 4. Sessions: register, list, delete
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_1",
            "client_name": "test-client",
            "cwd": "/repo/app",
            "repo_root": "/repo/app"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_cwd_only",
            "client_name": "test-client",
            "cwd": "/repo/cwd-only",
            "repo_root": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v) = call_json(&app, Method::GET, "/api/v1/sessions", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["sessions"].as_array().unwrap().len() >= 2);

    let (st, _) = call_json(&app, Method::DELETE, "/api/v1/sessions/ses_hook_empty", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    // 5. Memories: validation 400, secret 422, minimal create, full update, OCC 409, get, 404, graph overview, navigate, locate, feedback, traces
    let (st, _) = call_json(&app, Method::PUT, "/api/v1/memories/%20", Some(json!({})), &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/sec.bad",
        Some(json!({
            "body": "https://discord.com/api/webhooks/111111/secret_token_abc"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Minimal create exercises all create default closures
    let (st, m_root) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.root",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rev1 = m_root["revision"].as_str().unwrap().to_string();

    // Create child & old nodes for graph edges
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.child",
        Some(json!({ "title": "Child", "description": "Child node" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.old",
        Some(json!({ "title": "Old", "description": "Old node" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Update with omitted fields exercises all existing.as_ref().map(...) closures + matching If-Match + X-Session-Id
    let (st, m_root2) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.root",
        Some(json!({})),
        &[
            ("If-Match", &format!("\"{}\"", rev1)),
            ("X-Session-Id", "ses_1"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rev2 = m_root2["revision"].as_str().unwrap().to_string();

    // Update with all sets & edges (including invalid edge kinds ignored)
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.root",
        Some(json!({
            "title": "Root Node",
            "description": "Root graph summary",
            "body": "Root detailed body",
            "is_init": true,
            "add_aliases": ["root-a", "root-b"],
            "remove_aliases": ["root-b"],
            "add_tags": ["t1", "t2"],
            "remove_tags": ["t2"],
            "add_related_files": ["src/lib.rs"],
            "add_related_symbols": ["run_daemon"],
            "source_learning_ids": ["DL-1"],
            "add_edges": [
                { "kind": "load_next", "dst": "graph.child" },
                { "kind": "load_next", "dst": "graph.dangling" },
                { "kind": "related", "dst": "graph.child" },
                { "kind": "related", "dst": "graph.dangling" },
                { "kind": "supersedes", "dst": "graph.old" },
                { "kind": "supersedes", "dst": "graph.dangling" },
                { "kind": "governs_asset", "dst": "asset://local/doc" },
                { "kind": "routes_skill", "dst": "skill://local/deploy" },
                { "kind": "invalid_edge_kind", "dst": "graph.child" }
            ],
            "remove_edges": [
                { "kind": "related", "dst": "graph.old" },
                { "kind": "invalid_edge_kind", "dst": "graph.old" }
            ],
            "expected_revision": rev2
        })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // OCC 409 conflict via expected_revision
    let (st, v) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/graph.root",
        Some(json!({ "description": "stale", "expected_revision": "bad-rev" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["error"], "revision_conflict");

    // memory_get hit (with linked_assets & linked_skills) & 404 miss
    let (st, v) = call_json(&app, Method::GET, "/api/v1/memories/graph.root", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["linked_assets"].as_array().unwrap().len(), 1);
    assert_eq!(v["linked_skills"].as_array().unwrap().len(), 1);

    let (st, _) = call_json(&app, Method::GET, "/api/v1/memories/does.not.exist", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // graph_overview covers load_next (including auto-bootstrapped personal.root -> graph.root), related, supersedes edges
    let (st, v) = call_json(&app, Method::GET, "/api/v1/graph/overview", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["edges"].as_array().unwrap().len(), 4);

    // memory_navigate with X-Session-Id header AND explicit session_id in JSON body
    let (st, nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "depth": 1 })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trace_id = nav["trace_id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "depth": 0, "session_id": "ses_explicit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // memory_locate with X-Session-Id header (linking to trace_id) AND explicit session_id in JSON body
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Root", "trace_id": trace_id })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Root", "session_id": "ses_explicit" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // memory_feedback missed & helpful
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_id, "outcome": "missed", "notes": "gap" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["next_hint"].as_str().unwrap().contains("Missed recall"));

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_id, "outcome": "helpful" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["next_hint"], "Feedback recorded.");

    let (st, _) = call_json(&app, Method::GET, "/api/v1/traces?limit=10", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    // 6. Reflections REST + reflection_manage
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/reflections?status=pending&limit=20",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(&app, Method::POST, "/api/v1/reflections/scan", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    // Secret guard on create_reflection -> 422
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "https://discord.com/api/webhooks/999/secret_token_xyz",
            "target_memory_key": "graph.root"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // create_reflection with null payload -> 200, then reject via REST
    let (st, prp_null) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Null payload prop",
            "target_memory_key": "graph.root",
            "payload": null
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let prp_null_id = prp_null["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/reject", prp_null_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // apply_reflection error on nonexistent proposal -> 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/prp_missing/apply",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // reflection_manage: list, scan, propose validation errors, propose valid, apply missing/valid, reject missing/valid, unknown
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "list", "status": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "scan" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    for bad_propose in [
        json!({ "action": "propose" }),
        json!({ "action": "propose", "kind": "add_alias" }),
        json!({ "action": "propose", "kind": "add_alias", "title": "t" }),
        json!({ "action": "apply" }),
        json!({ "action": "reject" }),
        json!({ "action": "unknown_act" }),
    ] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/reflections/manage",
            Some(bad_propose),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    let (st, prp_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "propose",
            "kind": "add_alias",
            "title": "Manage alias",
            "target_memory_key": "graph.root"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pm_id = prp_m["proposal"]["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({ "action": "reject", "id": pm_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    crate::handlers_ws_todos_routes_cov::run_handlers_ws_todos_routes(&app).await;
    crate::handlers_assets_query_routes_cov::run_handlers_assets_query_routes(&app, &dir, &store).await;
}
