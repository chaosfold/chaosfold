use axum::body::{to_bytes, Body};
use axum::Router;
use futures_util::StreamExt;
use http::{header, Method, Request, StatusCode};
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_json(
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

    // memory_locate with X-Session-Id header AND explicit session_id in JSON body
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Root" })),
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

    // 7. Workstreams REST + workstream_manage (all 9 actions & errors)
    // status unbound without hint
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["next_hint"].as_str().unwrap().contains("Session unbound"));

    // create validation errors (secret 422, missing slug 400)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-bad",
            "goal": "https://discord.com/api/webhooks/123/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create" })),
        &[("X-Session-Id", "ses_unbound")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // create minimal workstream with ses_1 (repo_root non-empty)
    let (st, ws_created) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-alpha" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_rev = ws_created["workstream"]["revision"].as_str().unwrap().to_string();

    // Update workstream via bound session (no slug in body!) & omitted fields -> exercises existing.as_ref().map(...)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "expected_revision": ws_rev })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // OCC 409 conflict on workstream update
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "ws-alpha", "expected_revision": "stale" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Bind from ses_1 (non-empty repo_root) AND ses_cwd_only (empty repo_root -> cwd fallback)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-alpha" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-alpha" })),
        &[("X-Session-Id", "ses_cwd_only")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Create second workstream from ses_cwd_only so update/create cwd branch executes
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-beta", "goal": "Beta goal" })),
        &[("X-Session-Id", "ses_cwd_only")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Register a fresh unbound session in /repo/app and /repo/cwd-only to trigger cwd_hint in status!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_hint_repo",
            "client_name": "c",
            "cwd": "/repo/app",
            "repo_root": "/repo/app"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("X-Session-Id", "ses_hint_repo")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["cwd_hint"].is_object());
    assert!(v["next_hint"].as_str().unwrap().contains("Recent workstream"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_hint_cwd",
            "client_name": "c",
            "cwd": "/repo/cwd-only",
            "repo_root": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("X-Session-Id", "ses_hint_cwd")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["cwd_hint"].is_object());

    // bind errors: missing slug (400), unknown slug (404)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "no-such-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // list workstreams via manage & REST
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "list", "status": "active" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams?status=active", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    // add_ref & compact: errors (missing slug 400, unknown slug 404, secret 422), then valid
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "add_ref" })),
        &[("X-Session-Id", "ses_unbound")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "add_ref", "slug": "no-such-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "ws-alpha",
            "ref_content": "https://discord.com/api/webhooks/123/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // add_ref with omitted slug (resolved from bound session!) and omitted ref_name
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "add_ref", "ref_content": "auto name content" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ref_added) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "ws-alpha",
            "ref_name": "design.md",
            "ref_description": "Design notes",
            "ref_content": "Detailed architecture"
        })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ref_id = ref_added["refs"][0]["id"].as_str().unwrap().to_string();

    // compact with omitted ref_name & current_state (covers defaults!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "compact", "slug": "ws-alpha" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // search_refs & get_ref: errors + valid
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "search_refs" })),
        &[("X-Session-Id", "ses_unbound")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "search_refs", "slug": "no-such-ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "search_refs", "query": "design" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref" })),
        &[("X-Session-Id", "ses_unbound")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "slug": "no-such-ws", "ref_name": "design.md" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "slug": "ws-alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "slug": "ws-alpha", "ref_name": "missing.md" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "ref_name": "design.md" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // unknown workstream action -> 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "invalid_ws_action" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Workstream REST detail / refs / ref (404 + 200)
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/missing-ws", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/ws-alpha", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/missing-ws/refs", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/ws-alpha/refs?q=design&limit=10&offset=0",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/missing-ws/refs/r1", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/ws-alpha/refs/no-ref", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/workstreams/ws-alpha/refs/{}", ref_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 8. Todos REST + todo_manage
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/todos?workstream_id=ws_1&status=open&limit=20",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "list" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // secret 422, missing title 400, unknown action 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "https://discord.com/api/webhooks/123/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "   " })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "unknown_todo" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Create minimal todo (inherits ses_1 bound workstream + defaults)
    let (st, td) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "Open task", "status": "open" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = td["todo"]["id"].as_str().unwrap().to_string();
    let todo_rev = td["todo"]["revision"].as_str().unwrap().to_string();

    // Update todo with omitted fields (covers all existing.as_ref().map(...) closures!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "update", "id": todo_id, "expected_revision": todo_rev })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // OCC 409 conflict on todo update
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "update", "id": todo_id, "expected_revision": "stale" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    // Todo delete validation (missing id -> 400, not found -> 404, success -> 200)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": "tod_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, del_todo) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "Disposable todo" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let del_todo_id = del_todo["todo"]["id"].as_str().unwrap().to_string();
    let (st, del_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": del_todo_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(del_res["deleted"], del_todo_id);

    // Now test Hook SessionStart WITH hint_ws + open_todos + init_keys (all 3 blocks true!)
    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_hook_rich",
            "cwd": "/repo/app",
            "touched_target": null,
            "suppress_stop_nudge": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx = v["inject_context"].as_str().unwrap();
    assert!(ctx.contains("Recent workstream"));
    assert!(ctx.contains("Open todos"));
    assert!(ctx.contains("init_set"));

    // 9. Learnings REST: create (with and without session), list (with type, learning_type, source_slug), update_status
    let (st, lrn) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "Useful insight" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lrn_id = lrn["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "Sessionless insight" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, lrn_list) = call_json(
        &app,
        Method::GET,
        "/api/v1/learnings?q=Useful&status=inbox&type=observation&source_slug=ws-alpha&limit=10&offset=0",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lrn_list["total"], 1);
    assert_eq!(lrn_list["learnings"][0]["source_slug"], "ws-alpha");
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/learnings?learning_type=observation",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/learnings/{}/status", lrn_id),
        Some(json!({ "status": "promoted", "promoted_memory_ids": ["graph.root"] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 10. Timeline REST: secret 422, create with defaults & session ws, list
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "https://discord.com/api/webhooks/123/secret_token_xyz" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Shipped v1" })),
        &[("X-Session-Id", "ses_1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Sessionless milestone" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v) = call_json(&app, Method::GET, "/api/v1/timeline?limit=10", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["events"].as_array().unwrap().len(), 2);
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/timeline?workstream_id=ws_1&limit=10",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 11. Assets REST + asset_manage + asset_content (managed, local_fs, http, missing, refresh)
    let local_file = dir.path().join("sample.csv");
    fs::write(&local_file, "col1,col2\n1,2\n").unwrap();

    // register validation errors: missing source_url, nonexistent file
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "register" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "file:///nonexistent-chaosfold-path-xyz/a.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // register with omitted action, uri, title, kind -> exercises default_asset_register & derive_asset_uri
    let (st, reg1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", local_file.display()) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let derived_uri = reg1["uri"].as_str().unwrap().to_string();
    let local_ast_id = reg1["asset_id"].as_str().unwrap().to_string();

    // re-register same uri -> exercises existing.as_ref().map(|a| a.id.clone())
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", local_file.display()),
            "uri": derived_uri
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // register HTTP asset -> access returns local_path: null, content returns 501 NOT_IMPLEMENTED
    let (st, reg_http) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": "https://example.com/data.json", "uri": "asset://http/data" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let http_ast_id = reg_http["asset_id"].as_str().unwrap().to_string();

    let (st, acc_http) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": http_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_http["local_path"].is_null());

    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content", http_ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_IMPLEMENTED);

    // Seed managed blob assets (one with mime_type, one with empty mime_type -> guess_mime) + S3 asset for refresh
    let blob_hash = store.write_managed_blob(b"managed-bytes").unwrap();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            actor,
            None,
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_managed_mime".into(),
                    uri: "asset://managed/doc".into(),
                    title: "Managed Doc".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: blob_hash.clone(),
                    mime_type: "text/plain".into(),
                    byte_size: 13,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_managed_nomime".into(),
                    uri: "asset://managed/nomime".into(),
                    title: "No Mime".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: blob_hash,
                    mime_type: String::new(),
                    byte_size: 13,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_s3_ref".into(),
                    uri: "asset://s3/need-creds".into(),
                    title: "S3".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://private-bkt-no-creds/a.parquet".into(),
                    mount_name: "s3:private-bkt-no-creds".into(),
                    remote_prefix: "a.parquet".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now,
                },
            ],
        )
        .unwrap();

    // describe: not found (404), secret guard (422), valid Data Card enrichment with link_memory_ids, and partial update omitting optional fields
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "describe", "asset_id": "ast_does_not_exist" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "ast_managed_mime",
            "when_to_use": "https://discord.com/api/webhooks/12345/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, desc_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": "ast_managed_mime",
            "title": "Managed Telemetry Dataset",
            "description": "Curated 5-minute latency samples",
            "granularity": "collection",
            "when_to_use": "Use for 5-minute benchmark series",
            "not_for": "Do not use for raw archive replay",
            "aliases": ["metrics-5m", "telemetry-5m"],
            "entities": ["SVC.2002", "TelemetryClient"],
            "access_recipe": "duckdb -c \"SELECT * FROM read_parquet('*.parquet')\"",
            "coverage": "2025-01 ~ 2026-01",
            "tags": ["telemetry", "prod"],
            "derived_from": ["asset://raw/telemetry"],
            "link_memory_ids": ["graph.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(desc_ok["asset"]["descriptor"]["catalog_status"], "described");
    assert_eq!(desc_ok["asset"]["descriptor"]["granularity"], "collection");
    assert_eq!(desc_ok["linked_memories"].as_array().unwrap().len(), 1);

    // Partial describe omitting optional fields exercises existing-value fallbacks
    let (st, desc_min) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "describe", "uri": "asset://managed/doc" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(desc_min["asset"]["title"], "Managed Telemetry Dataset");

    // discover & list_assets (verify linked_memories_by_uri and needs_description_count)
    let (st, disc) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "discover", "query": "Managed" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(disc["linked_memories_by_uri"]["asset://managed/doc"].is_array());
    assert!(disc["needs_description_count"].as_u64().unwrap() >= 1);

    let (st, listed) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets?q=Managed&kind=raw_blob&limit=10",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(listed["linked_memories_by_uri"]["asset://managed/doc"].is_array());

    // access managed & missing
    let (st, acc_m) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_managed_mime" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_m["local_path"].is_string());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // asset_content: missing 404, managed with mime (immutable), managed without mime (guess_mime), local_fs (no-cache)
    let (st, _) = call_json(&app, Method::GET, "/api/v1/assets/ast_missing/content", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_managed_mime/content")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "public, max-age=31536000, immutable"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_managed_nomime/content")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/octet-stream"
    );

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/assets/{}/content", local_ast_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get(header::CACHE_CONTROL).unwrap(), "no-cache");

    // refresh: missing 404, empty source_url (refreshed:false), s3 credentials_required, valid local_fs (refreshed:true), deleted local_fs (400), unknown action (400)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_missing" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_managed_mime" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["refreshed"], false);

    {
        let _cloud_env_guard = crate::CLOUD_ENV_LOCK.lock().await;
        let (st, v) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/manage",
            Some(json!({ "action": "refresh", "asset_id": "ast_s3_ref" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v["status"], "credentials_required");
    }

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": local_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["refreshed"], true);

    // Delete local file -> refresh returns 400 and asset_content returns 404
    fs::remove_file(&local_file).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": local_ast_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/content", local_ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "unknown_asset_act" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 12. Query / Tables / Recipes (all 5 actions + errors + list_tables)
    for bad_q in [
        json!({ "action": "query_sql" }),
        json!({ "action": "query_sql", "sql": "DROP TABLE metrics" }),
        json!({ "action": "create_table" }),
        json!({ "action": "create_table", "table_name": "bad-name!", "columns": [] }),
        json!({ "action": "upsert_rows" }),
        json!({ "action": "upsert_rows", "table_name": "no_such_table", "rows": [{"a": 1}] }),
        json!({ "action": "save_recipe" }),
        json!({ "action": "unknown_q_act" }),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/query", Some(bad_q), &[]).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // create_table valid + re-create existing (hits existing asset id mapping)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "create_table",
            "table_name": "metrics",
            "columns": [
                { "name": "service", "col_type": "TEXT" },
                { "name": "val", "col_type": "REAL" }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "create_table",
            "table_name": "metrics",
            "columns": [
                { "name": "service", "col_type": "TEXT" },
                { "name": "val", "col_type": "REAL" }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "upsert_rows",
            "table_name": "metrics",
            "rows": [{ "service": "SVC-A", "val": 195.5 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["rows_upserted"], 1);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, val FROM metrics" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["row_count"], 1);

    let (st, v) = call_json(&app, Method::GET, "/api/v1/tables", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["tables"].as_array().unwrap().len(), 1);

    // save_recipe secret 422, valid with null assertions, valid with non-null assertions, list_recipes
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://bad/sec",
            "body": "https://discord.com/api/webhooks/123/secret_token_xyz"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://metrics/top",
            "body": "SELECT * FROM metrics",
            "assertions": null
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://metrics/asserted",
            "title": "Asserted",
            "tier": "assertion",
            "body": "SELECT COUNT(*) FROM metrics",
            "assertions": [{ "min_rows": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_recipes" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["recipes"].as_array().unwrap().len(), 2);

    // 13. Evals REST
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/evals?q=test&status=active&limit=10&offset=0",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn handlers_internal_error_500_paths() {
    // Phase A: Corrupt current.wal (replace with directory) -> EVERY commit_ops write handler returns 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        // Seed a workstream & local file BEFORE breaking current.wal
        let sample = dir.path().join("f.txt");
        fs::write(&sample, "hi").unwrap();
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-ok" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, todo_ok) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "create", "title": "todo-ok" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let todo_id = todo_ok["todo"]["id"].as_str().unwrap().to_string();

        let (st, lrn_ok) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({ "summary": "seed-before-wal-break" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let seeded_lrn_id = lrn_ok["id"].as_str().unwrap().to_string();

        // Replace store/ops/current.wal with a directory so append_batch fails
        let wal = dir.path().join("store").join("ops").join("current.wal");
        if wal.exists() {
            fs::remove_file(&wal).unwrap();
        }
        fs::create_dir(&wal).unwrap();

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/reflections",
            Some(json!({ "kind": "add_alias", "title": "t", "target_memory_key": "k" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::POST, "/api/v1/reflections/p1/reject", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::PUT, "/api/v1/memories/k.err", Some(json!({})), &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/feedback",
            Some(json!({ "trace_id": "t1", "outcome": "helpful" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({ "summary": "fail" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/l1/status",
            Some(json!({ "status": "promoted" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/archive-batch",
            Some(json!({ "ids": [seeded_lrn_id] })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-fail" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "add_ref", "slug": "ws-ok", "ref_content": "x" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "create", "title": "fail todo" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "delete", "id": todo_id })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({ "summary": "fail timeline" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({ "source_url": format!("file://{}", sample.display()) })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/query",
            Some(json!({ "action": "save_recipe", "uri": "recipe://fail", "body": "SELECT 1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/daily/2026-01-14",
            Some(json!({ "headline": "fail wal" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        // sync-local error path when ingest_transcript_file fails on broken WAL
        let err_brain = dir.path().join("err-brain");
        let err_conv = err_brain.join("conv-wal-err/.system_generated/logs");
        fs::create_dir_all(&err_conv).unwrap();
        fs::write(
            err_conv.join("transcript.jsonl"),
            "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-01-14T05:00:00Z\",\"content\":\"<USER_REQUEST>\\nhello\\n</USER_REQUEST>\"}\n",
        )
        .unwrap();
        let (st, sync_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/transcripts/sync-local",
            Some(json!({ "brain_dir": err_brain.to_string_lossy() })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(sync_err["ok"], false);
        assert!(!sync_err["errors"].as_array().unwrap().is_empty());

        // Replace store/ops with a file so doctor_verify fails -> 500
        let ops_dir = dir.path().join("store").join("ops");
        fs::remove_dir_all(&ops_dir).unwrap();
        fs::write(&ops_dir, "not a dir").unwrap();
        let (st, _) = call_json(&app, Method::POST, "/api/v1/doctor", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    }

    // Phase B: Drop `sessions` and `workstream_refs` tables in cache/index.db (keeping `workstreams`)
    // -> triggers 500 on delete_session, workstream_manage(bind/search_refs/get_ref), list_workstream_refs, get_workstream_ref
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let db_path = dir.path().join("cache").join("index.db");
        let sql_status = Command::new("/usr/bin/sqlite3")
            .arg(&db_path)
            .arg("DROP TABLE sessions; DROP TABLE workstream_refs; DROP TABLE daily_notes; DROP TABLE learnings;")
            .status()
            .unwrap();
        assert!(sql_status.success());

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/archive-batch",
            Some(json!({ "learning_type": "observation" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::GET, "/api/v1/daily", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        let (st, _) = call_json(&app, Method::GET, "/api/v1/daily/2026-01-14", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/sessions/register",
            Some(json!({ "session_id": "s1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::DELETE, "/api/v1/sessions/s1", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/sessions/ack",
            Some(json!({ "session_id": "s1", "reason": "drop test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "bind", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/workstreams/ws-drop-test/refs",
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/workstreams/ws-drop-test/refs/r1",
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "search_refs", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "get_ref", "slug": "ws-drop-test", "ref_name": "r1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        // Drop workstreams table too so resolve_optional_workstream_id hits its DB error branch (500)
        let sql_drop_ws = Command::new("/usr/bin/sqlite3")
            .arg(&db_path)
            .arg("DROP TABLE workstreams;")
            .status()
            .unwrap();
        assert!(sql_drop_ws.success());
        for (path, body) in [
            (
                "/api/v1/todos/manage",
                json!({ "action": "create", "title": "t", "workstream_id": "ws-drop-test" }),
            ),
            (
                "/api/v1/timeline",
                json!({ "summary": "s", "workstream_id": "ws-drop-test" }),
            ),
            (
                "/api/v1/learnings",
                json!({ "summary": "l", "workstream_id": "ws-drop-test" }),
            ),
        ] {
            let (st, _) = call_json(&app, Method::POST, path, Some(body), &[]).await;
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    // Phase C: Replace cache/index.db and cache/tables.db with directories -> EVERY read handler returns 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        let index_db = dir.path().join("cache").join("index.db");
        fs::remove_file(&index_db).unwrap();
        fs::create_dir(&index_db).unwrap();

        let tables_db = dir.path().join("cache").join("tables.db");
        fs::remove_file(&tables_db).unwrap();
        fs::create_dir(&tables_db).unwrap();

        let get_routes = [
            "/api/v1/activity",
            "/api/v1/traces",
            "/api/v1/reflections",
            "/api/v1/tables",
            "/api/v1/sessions",
            "/api/v1/memories/k1",
            "/api/v1/learnings",
            "/api/v1/learnings/lrn_missing",
            "/api/v1/workstreams",
            "/api/v1/todos",
            "/api/v1/timeline",
            "/api/v1/assets",
            "/api/v1/evals",
            "/api/v1/evals/k1",
            "/api/v1/scopes",
            "/api/v1/history/k1",
        ];
        for route in get_routes {
            let (st, _) = call_json(&app, Method::GET, route, None, &[]).await;
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {}", route);
        }

        let (st, _) = call_json(&app, Method::POST, "/api/v1/reflections/scan", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({ "action": "list" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({ "action": "run", "full_suite": true })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/locate",
            Some(json!({ "query": "hello" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::PUT, "/api/v1/memories/k1", Some(json!({})), &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    }
}

#[tokio::test]
async fn scopes_history_admin_and_eval_manage_cov() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    // Use UDS router (`require_http_auth = false`) so `/api/v1/admin/export` is mounted too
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

    // Run targeted eval via eval_manage
    let (st, run_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "run",
            "case_ids": ["ev.eu.spans"],
            "scope": "project:alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_res["passed"], 1);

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
    //    plus UDS-only /api/v1/admin/export success & 500 error paths
    let export_out = tempfile::tempdir().unwrap();
    let (st_exp_ok, exp_ok_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/admin/export",
        Some(json!({ "markdown": export_out.path() })),
        &[],
    )
    .await;
    assert_eq!(st_exp_ok, StatusCode::OK);
    assert_eq!(exp_ok_body["ok"], true);

    let export_bad_file = export_out.path().join("blocker.txt");
    fs::write(&export_bad_file, "file").unwrap();
    let (st_exp_err, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/admin/export",
        Some(json!({ "markdown": export_bad_file })),
        &[],
    )
    .await;
    assert_eq!(st_exp_err, StatusCode::INTERNAL_SERVER_ERROR);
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
        .record_asset_candidate(
            "s3://stop-bkt/raw.csv",
            "cloud_ref",
            "csv",
            0,
            "stop_data_only",
            "",
            "",
        )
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

#[tokio::test]
async fn cache_and_data_plane_endpoints() {
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig};
    use kernel_core::models::HydratedCacheEntry;
    use kernel_store::tables_db::ColumnDef;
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
        root: remote_dir.path().to_string_lossy().to_string(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: 2,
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

    // Create sync.key and a crystallized table -> sync succeeds & emits data_plane_synced
    write_key_file(
        &resolve_key_path(dir.path(), "sync.key"),
        &generate_key_bytes(),
        true,
    )
    .unwrap();
    store
        .tables_db()
        .create_table(
            "demo_tbl",
            &[ColumnDef {
                name: "k".into(),
                col_type: "TEXT".into(),
            }],
        )
        .unwrap();
    let mut row = serde_json::Map::new();
    row.insert("k".into(), json!("v1"));
    store.tables_db().upsert_rows("demo_tbl", &[row]).unwrap();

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

#[tokio::test]
async fn datafusion_catalog_cloud_hydration_materialize_and_assertions_endpoints() {
    use kernel_core::config::{Config, CredentialsFile, DataPlaneConfig, MountConfig, MountCredentials};
    use kernel_core::models::AssetDescriptor;
    use kernel_store::tables_db::ColumnDef;
    use tokio::net::TcpListener;

    // 1. Spawn a lightweight mock S3 HTTP server serving single CSV + multi-file CSV prefix (heterogeneous headers!)
    let mock_router = axum::Router::new().fallback(axum::routing::any(
        |method: Method, uri: http::Uri| async move {
            let path = uri
                .path()
                .trim_start_matches('/')
                .trim_start_matches("mock-s3")
                .trim_start_matches('/');
            let query = uri.query().unwrap_or("");
            if path.is_empty() && query.contains("list-type=2") {
                let body = if query.contains("empty_prefix") {
                    r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated></ListBucketResult>"#.to_string()
                } else if query.contains("prefix=telemetry_v1") {
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>telemetry_v1/2026-01-15.parquet</Key><LastModified>2026-01-15T00:00:00Z</LastModified><Size>2048</Size><ETag>\"pq1\"</ETag></Contents>",
                        "</ListBucketResult>"
                    ).to_string()
                } else {
                    concat!(
                        r#"<?xml version="1.0" encoding="UTF-8"?><ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>mock-s3</Name><IsTruncated>false</IsTruncated>"#,
                        "<Contents><Key>csv_dir/README.txt</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>5</Size><ETag>\"e0\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/a.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>19</Size><ETag>\"e1\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/b.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>18</Size><ETag>\"e2\"</ETag></Contents>",
                        "<Contents><Key>csv_dir/diff.csv</Key><LastModified>2026-01-01T00:00:00Z</LastModified><Size>14</Size><ETag>\"e3\"</ETag></Contents>",
                        "<CommonPrefixes><Prefix>csv_dir/sub/</Prefix></CommonPrefixes>",
                        "</ListBucketResult>"
                    ).to_string()
                };
                return axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/xml")
                    .body(Body::from(body))
                    .unwrap();
            }
            let (etag, data) = match path {
                "single.csv" | "csv_dir/a.csv" => ("\"e1\"", "service,p99_ms\nSVC-A,142.5\n"),
                "csv_dir/b.csv" => ("\"e2\"", "service,p99_ms\nSVC-B,195.0\n"),
                "csv_dir/diff.csv" => ("\"e3\"", "other,col\n1,2\n"),
                _ => {
                    return axum::response::Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::from("not found"))
                        .unwrap();
                }
            };
            let body = if method == Method::HEAD {
                Body::empty()
            } else {
                Body::from(data)
            };
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "text/csv")
                .header(header::CONTENT_LENGTH, data.len().to_string())
                .header(header::ETAG, etag)
                .body(body)
                .unwrap()
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_router).await;
    });

    let dir = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "mock_s3".into(),
        MountConfig {
            backend: "s3".into(),
            bucket: "mock-s3".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{}", mock_addr),
            ..MountConfig::default()
        },
    );
    cfg.mounts.insert(
        "telemetry_r2".into(),
        MountConfig {
            backend: "r2".into(),
            bucket: "telemetry-r2-bkt".into(),
            region: "auto".into(),
            endpoint: format!("http://{}", mock_addr),
            ..MountConfig::default()
        },
    );
    cfg.mounts.insert(
        "personal_dp".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "personal_dp".into(),
        root: dp_dir.path().to_string_lossy().to_string(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: kernel_core::config::TranscriptEncryptionMode::Unset,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: 2,
    };
    cfg.save(dir.path()).unwrap();

    let mut creds = CredentialsFile::default();
    creds.mounts.insert(
        "mock_s3".into(),
        MountCredentials {
            access_key_id: "test-access-key-id".into(),
            secret_access_key: "SKEY".into(),
            region: "us-east-1".into(),
            endpoint: format!("http://{}", mock_addr),
        },
    );
    creds.mounts.insert(
        "telemetry_r2".into(),
        MountCredentials {
            access_key_id: "R2ID".into(),
            secret_access_key: "R2KEY".into(),
            region: "auto".into(),
            endpoint: format!("http://{}", mock_addr),
        },
    );
    creds.save_secure(dir.path()).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // Unverified asset (`s3://mock-s3/telemetry_v1/` backed by `[mounts.mock_s3]`) refreshes cleanly:
    // upgrades `kind` (`external_prefix` -> `parquet_dataset`), `mount_name` (`mock_s3`), `verification_status` (`verified`),
    // and strips stale `provenance.credentials_hint`; meanwhile `s3://telemetry-r2-bkt/telemetry_v1/` backed by `[mounts.telemetry_r2]`
    // registers in `/api/v1/query/catalog` as `cloud_s3`.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_cross_refresh".into(),
                    uri: "dataset://mock-s3/telemetry-5m".into(),
                    title: "Telemetry 5m Refresh".into(),
                    description: String::new(),
                    kind: "external_prefix".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://mock-s3/telemetry_v1/".into(),
                    mount_name: "s3:mock-s3".into(),
                    remote_prefix: "telemetry_v1/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor {
                        granularity: "collection".into(),
                        catalog_status: "described".into(),
                        ..Default::default()
                    },
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "credentials_hint": "S3 credentials missing" }),
                    verification_status: "unverified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_s3_on_r2".into(),
                    uri: "dataset://telemetry-r2-bkt/telemetry-5m".into(),
                    title: "Telemetry S3-on-R2".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://telemetry-r2-bkt/telemetry_v1/".into(),
                    mount_name: "telemetry_r2".into(),
                    remote_prefix: "telemetry_v1/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 2048,
                    object_count: 1,
                    etag: "pq1".into(),
                    schema: json!({ "extension_counts": { "parquet": 1 } }),
                    descriptor: AssetDescriptor {
                        granularity: "collection".into(),
                        catalog_status: "described".into(),
                        ..Default::default()
                    },
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                // Also verify custom `kind` (`skill`) + already-`verified` status are preserved across refresh
                kernel_core::ops::OpPayload::AssetUpsert {
                    id: "ast_verified_skill_cloud".into(),
                    uri: "skill://cloud/custom".into(),
                    title: "Cloud Skill".into(),
                    description: String::new(),
                    kind: "skill".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://mock-s3/single.csv".into(),
                    mount_name: "mock_s3".into(),
                    remote_prefix: "single.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 1,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    let (st_ref, ref_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_cross_refresh" })),
        &[],
    )
    .await;
    assert_eq!(st_ref, StatusCode::OK);
    assert_eq!(ref_body["asset"]["kind"], "parquet_dataset");
    assert_eq!(ref_body["asset"]["mount_name"], "mock_s3");
    assert_eq!(ref_body["asset"]["verification_status"], "verified");
    assert_eq!(ref_body["asset"]["object_count"], 1);
    assert!(ref_body["asset"]["provenance"]["credentials_hint"].is_null());
    assert_eq!(ref_body["health"]["status"], "cloud_ready");

    let (st_ref2, ref_skill) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "asset_id": "ast_verified_skill_cloud" })),
        &[],
    )
    .await;
    assert_eq!(st_ref2, StatusCode::OK);
    assert_eq!(ref_skill["asset"]["kind"], "skill");
    assert_eq!(ref_skill["asset"]["verification_status"], "verified");

    let (st_cat0, cat0) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st_cat0, StatusCode::OK);
    assert!(cat0["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["asset_id"] == "ast_s3_on_r2" && t["source_kind"] == "cloud_s3"));

    store
        .tables_db()
        .create_table(
            "scores",
            &[
                ColumnDef {
                    name: "service".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "score".into(),
                    col_type: "REAL".into(),
                },
            ],
        )
        .unwrap();
    let mut r = serde_json::Map::new();
    r.insert("service".into(), json!("SVC-A"));
    r.insert("score".into(), json!(0.91));
    store.tables_db().upsert_rows("scores", &[r]).unwrap();

    // Register cloud single CSV, cloud CSV prefix, empty cloud prefix, missing-creds S3, and HTTP asset
    let mk_asset = |id: &str, uri: &str, title: &str, url: &str, prefix: &str, schema: Value| {
        OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: title.into(),
            kind: "raw_blob".into(),
            storage_mode: "external".into(),
            source_url: url.into(),
            mount_name: "mock_s3".into(),
            remote_prefix: prefix.into(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 20,
            object_count: 1,
            etag: "e1".into(),
            schema,
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "draft".into(),
            timestamp: now_utc_rfc3339(),
        }
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_asset(
                    "ast_s3_single",
                    "s3://mock-s3/single.csv",
                    "Cloud Single",
                    "s3://mock-s3/single.csv",
                    "single.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_s3_prefix",
                    "s3://mock-s3/csv_dir/",
                    "Cloud Prefix",
                    "s3://mock-s3/csv_dir/",
                    "csv_dir/",
                    json!({ "extension_counts": { "csv": 3 } }),
                ),
                mk_asset(
                    "ast_s3_noslash",
                    "s3://mock-s3/csv_dir",
                    "Cloud NoSlash",
                    "s3://mock-s3/csv_dir",
                    "csv_dir",
                    json!({ "extension_counts": { "csv": 1 } }),
                ),
                mk_asset(
                    "ast_s3_empty",
                    "s3://mock-s3/empty_prefix/",
                    "Cloud Empty",
                    "s3://mock-s3/empty_prefix/",
                    "empty_prefix/",
                    json!({ "extension_counts": { "csv": 1 } }),
                ),
                mk_asset(
                    "ast_s3_nocreds",
                    "s3://unauth-bkt/a.csv",
                    "Unauth S3",
                    "s3://unauth-bkt/a.csv",
                    "a.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_http_skip",
                    "https://example.com/a.csv",
                    "Http Skip",
                    "https://example.com/a.csv",
                    "a.csv",
                    json!({}),
                ),
                mk_asset(
                    "ast_missing_local",
                    "file:///nonexistent_999.csv",
                    "Missing Local",
                    "file:///nonexistent_999.csv",
                    "/nonexistent_999.csv",
                    json!({}),
                ),
                OpPayload::AssetUpsert {
                    id: "ast_missing_blob".into(),
                    uri: "dataset://crystallized/missing_blob".into(),
                    title: "Missing Blob".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "00001111222233334444555566667777".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // GET /api/v1/query/catalog + POST list_catalog
    let (st, cat) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat["catalog"].as_array().unwrap().len() >= 4);

    let (st, cat2) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "list_catalog" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cat2["catalog"].as_array().unwrap().len(), cat["catalog"].as_array().unwrap().len());

    // Explicit engine="sqlite" ok + err
    let (st, sq) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT service, score FROM scores", "engine": "sqlite" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sq["row_count"], 1);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "DROP TABLE scores", "engine": "sqlite" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // DataFusion cross-source JOIN: SQLite tables.db + L3-hydrated S3 single CSV + S3 CSV prefix (auto-filtering mismatched header diff.csv!)
    let (st, df_join) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT sc.service, sc.score, p.p99_ms FROM scores sc JOIN cloud_prefix p ON sc.service = p.service JOIN cloud_single s ON sc.service = s.service"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "df_join error: {df_join}");
    assert_eq!(df_join["row_count"], 1);
    assert_eq!(df_join["rows"][0]["p99_ms"], json!(142.5));

    // Explicit asset#subpath binding on cloud prefix (with and without trailing slash) + max_cloud_files cap
    let (st, sub_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT other, col FROM cloud_prefix",
            "assets": ["ast_s3_prefix#diff.csv"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sub_q["rows"][0]["other"], json!(1));

    let (st, sub_ns) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p99_ms FROM cloud_noslash",
            "assets": ["ast_s3_noslash#a.csv"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "sub_ns error: {sub_ns}");
    assert_eq!(sub_ns["rows"][0]["service"], json!("SVC-A"));

    let (st, cap_q) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT COUNT(*) AS n FROM cloud_prefix",
            "max_cloud_files": 1
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "cap_q error: {cap_q}");
    assert_eq!(cap_q["rows"][0]["n"], json!(1));

    // Cloud error paths: empty prefix & missing S3 credentials
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT * FROM cloud_empty" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": "SELECT * FROM unauth_s3" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Materialize endpoint: missing sql (400), bad sql (400), valid to fs data plane (200)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "materialize", "sql": "DROP TABLE scores" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT sc.service, sc.score, s.p99_ms FROM scores sc JOIN cloud_single s ON sc.service = s.service",
            "slug": "mat_scores",
            "title": "Materialized Scores",
            "derived_from": ["s3://mock-s3/single.csv"],
            "assertions": [{ "type": "min_rows", "value": 1 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mat["verification_status"], "verified");
    assert!(mat["storage_location"].as_str().unwrap().starts_with("fs://"));

    // Query the newly crystallized fs:// Data Plane Parquet dataset back through DataFusion
    let (st, q_mat_dp) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p99_ms FROM materialized_scores"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "q_mat_dp error: {q_mat_dp}");
    assert_eq!(q_mat_dp["row_count"], 1);
    assert_eq!(q_mat_dp["rows"][0]["p99_ms"], json!(142.5));

    // Preview endpoint (?preview=1): Parquet table JSON, corrupt Parquet/binary JSON fallback, and UTF-8 CSV passthrough
    let pq_local = dir.path().join("sample_preview.parquet");
    let pq_mat = kernel_data::materialize_sql_to_parquet(
        store.tables_db(),
        &[],
        "SELECT service, score FROM scores",
        10,
        10_000,
    )
    .await
    .unwrap();
    fs::write(&pq_local, &pq_mat.parquet_bytes).unwrap();
    let bin_local = dir.path().join("corrupt.bin");
    fs::write(&bin_local, b"PAR1\x00corrupt-binary").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_pq_prev".into(),
                    uri: "file:///sample_preview.parquet".into(),
                    title: "Preview Parquet".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", pq_local.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: pq_local.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: pq_mat.parquet_bytes.len() as i64,
                    object_count: 1,
                    etag: "ep".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_bin_prev".into(),
                    uri: "file:///corrupt.bin".into(),
                    title: "Corrupt Bin".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", bin_local.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: bin_local.to_string_lossy().into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 19,
                    object_count: 1,
                    etag: "eb".into(),
                    schema: json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let (st, pq_prev) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/ast_pq_prev/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pq_prev["preview_kind"], "table");
    assert_eq!(pq_prev["row_count"], 1);
    assert_eq!(pq_prev["rows"][0]["service"], "SVC-A");

    let (st, bin_prev) = call_json(
        &app,
        Method::GET,
        "/api/v1/assets/ast_bin_prev/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bin_prev["preview_kind"], "binary");

    let txt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_s3_single/content?preview=true")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(txt_resp.status(), StatusCode::OK);

    // Run assertions endpoint: error (400) & valid pass (200) & fail on asset_id (200 ok=false)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "run_assertions" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, ar) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "run_assertions",
            "target_table": "scores",
            "asset_id": mat["asset_id"],
            "assertions": [{ "type": "min_rows", "value": 99 }]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ar["ok"], false);
    assert_eq!(ar["verification_status"], "failed");

    mock_srv.abort();
}

#[tokio::test]
async fn todo_image_upload_serve_preserve_and_error_paths() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 23653).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Upload with data-URI prefix + empty filename -> defaults to "image.png"
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x01";
    let data_uri = format!("data:image/png;base64,{}", STANDARD.encode(png_bytes));
    let (st, up1) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "  ", "data_base64": data_uri })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bf1 = up1["attachment"]["blob_file"].as_str().unwrap().to_string();
    assert_eq!(up1["attachment"]["filename"], "image.png");
    assert_eq!(up1["attachment"]["mime_type"], "image/png");

    // 2. Upload raw base64 JPEG with explicit filename
    let jpg_b64 = STANDARD.encode(b"\xFF\xD8\xFF\xE0jpeg");
    let (st, up2) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "shot.jpg", "data_base64": jpg_b64 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(up2["attachment"]["filename"], "shot.jpg");
    assert_eq!(up2["attachment"]["mime_type"], "image/jpeg");

    // 3. Create todo with attachment, then update status without `attachments` -> preserves existing attachments
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Fix button overlap",
            "attachments": [up1["attachment"].clone()]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tid = created["todo"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["todo"]["attachments"].as_array().unwrap().len(), 1);

    let (st, updated) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": tid,
            "status": "done"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated["todo"]["attachments"].as_array().unwrap().len(), 1);

    // 4. Serve uploaded image + error paths on GET /api/v1/todos/images/{blob_file}
    let get_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/todos/images/{}", bf1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_ok.status(), StatusCode::OK);
    assert_eq!(
        get_ok.headers().get("content-type").unwrap(),
        "image/png"
    );
    let served_bytes = to_bytes(get_ok.into_body(), usize::MAX).await.unwrap();
    assert_eq!(served_bytes.as_ref(), png_bytes);

    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/todos/images/not-a-valid-hash.png",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/todos/images/{}.png", "e".repeat(64)),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 5. Validation & IO errors on POST /api/v1/todos/images
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": "%%%not-base64%%%" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": "" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(b"not an image") })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let huge = vec![0u8; kernel_daemon::handlers::MAX_TODO_IMAGE_BYTES + 1];
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(&huge) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

    // Replace blobs/images directory with a regular file to cover write_todo_image_blob Err -> 500
    let img_dir = state.store.data_store_dir().join("blobs").join("images");
    std::fs::remove_dir_all(&img_dir).unwrap();
    std::fs::write(&img_dir, b"file-blocks-dir").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(png_bytes) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // 6. POST /api/v1/memories/feedback with explicit `key` + `keys` & POST /api/v1/sync/compact (local_only + bad backend 400)
    let (st_fb, fb_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_cov_explicit",
            "outcome": "helpful",
            "key": "mem.one",
            "keys": ["mem.two", " "]
        })),
        &[],
    )
    .await;
    assert_eq!(st_fb, StatusCode::OK);
    assert_eq!(fb_v["ok"], true);

    let (st_comp_ok, comp_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true, "prune_now": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_ok, StatusCode::OK);
    assert_eq!(comp_v["report"]["local_only"], true);
    assert!(comp_v["status"]["last_snapshot_id"].is_string());

    // Empty body uses default SyncCompactBody cleanly; malformed JSON / wrong field type MUST fail 400 (never silently default!)
    let (st_comp_empty, _) = call_json(&app, Method::POST, "/api/v1/sync/compact", None, &[]).await;
    assert_eq!(st_comp_empty, StatusCode::OK);
    let bad_json_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/sync/compact")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"local_only":"yes"}"#))
        .unwrap();
    let bad_json_resp = app.clone().oneshot(bad_json_req).await.unwrap();
    assert_eq!(bad_json_resp.status(), StatusCode::BAD_REQUEST);
    let bad_json_bytes = to_bytes(bad_json_resp.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&bad_json_bytes).contains("invalid compact request JSON"));

    // Storage/IO failure during compact returns 500 Internal Server Error (distinct from 400 config errors)
    let sync_dir = state.store.home().join("sync");
    let _ = fs::remove_dir_all(&sync_dir);
    fs::write(&sync_dir, b"blocking-file").unwrap();
    let (st_comp_500, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_500, StatusCode::INTERNAL_SERVER_ERROR);
    fs::remove_file(&sync_dir).unwrap();
    let (st_comp_restore, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_restore, StatusCode::OK);

    // Fresh SyncRuntime reads persisted cursor state and falls back to latest_local_snapshot when cursor is absent
    let fresh_st_cursor =
        kernel_daemon::state::SyncRuntime::new(&state.store).snapshot(&state.store);
    assert!(fresh_st_cursor.last_compacted_at.is_some());
    assert!(fresh_st_cursor.last_snapshot_id.is_some());
    let _ = std::fs::remove_file(state.store.home().join("sync").join("state.json"));
    let fresh_st = kernel_daemon::state::SyncRuntime::new(&state.store).snapshot(&state.store);
    assert!(fresh_st.last_snapshot_id.is_some());

    // Auto-compaction during run_sync hits report.compacted branch (state.rs:231)
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "uncovered op for auto compact" })),
        &[],
    )
    .await;
    let auto_remote_dir = state.store.global_home().join("auto-compact-remote");
    std::fs::create_dir_all(&auto_remote_dir).unwrap();
    state.store.seal_wal().unwrap();
    let mut auto_sync_cfg = state.store.live_config();
    auto_sync_cfg.sync.enabled = true;
    auto_sync_cfg.sync.backend = "opendal".into();
    auto_sync_cfg.sync.opendal.provider = "fs".into();
    auto_sync_cfg.sync.opendal.root = auto_remote_dir.to_string_lossy().to_string();
    auto_sync_cfg.sync.compact_min_segments = 1;
    auto_sync_cfg.sync.compact_min_interval_secs = 0;
    auto_sync_cfg.save(state.store.global_home()).unwrap();
    let (st_auto_sync, auto_sync_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/now",
        Some(json!({ "force": true })),
        &[],
    )
    .await;
    assert_eq!(st_auto_sync, StatusCode::OK);
    assert_eq!(auto_sync_v["report"]["compacted"], true);
    assert!(auto_sync_v["status"]["last_compacted_at"].is_string());

    let mut bad_sync_cfg = state.store.live_config();
    bad_sync_cfg.sync.enabled = true;
    bad_sync_cfg.sync.backend = "invalid-backend".into();
    bad_sync_cfg.save(state.store.global_home()).unwrap();
    let (st_comp_err, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": false })),
        &[],
    )
    .await;
    assert_eq!(st_comp_err, StatusCode::BAD_REQUEST);

    // -------------------------------------------------------------------------
    // Inline skill bundle register, secret guard, collision URI, refresh guard, and materialize
    // -------------------------------------------------------------------------
    let skill_tmp = tempfile::TempDir::new().unwrap();
    let skill_a = skill_tmp.path().join("alpha-skill");
    std::fs::create_dir_all(skill_a.join("scripts")).unwrap();
    std::fs::write(
        skill_a.join("SKILL.md"),
        "---\nname: Alpha Skill\ndescription: Portable helper\n---\n# Alpha Skill\n",
    )
    .unwrap();
    std::fs::write(skill_a.join("scripts/run.sh"), "echo alpha\n").unwrap();

    // Register via SKILL.md file path + `inline_bundle: true` (bundles parent skill directory)
    let (st_reg_sk, reg_sk) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_a.join("SKILL.md").display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_sk, StatusCode::OK);
    assert_eq!(reg_sk["uri"], "skill://workspace/alpha-skill");
    assert_eq!(reg_sk["object_count"], 2);
    assert_eq!(
        reg_sk["descriptor"]["access_recipe"],
        "chaosfold asset access skill://workspace/alpha-skill --materialize"
    );

    // Second skill directory with same folder name `alpha-skill` at different path -> collision-safe URI
    let other_parent = skill_tmp.path().join("other");
    let skill_a2 = other_parent.join("alpha-skill");
    std::fs::create_dir_all(&skill_a2).unwrap();
    std::fs::write(skill_a2.join("SKILL.md"), "# Second Alpha\n").unwrap();
    let (st_reg_sk2, reg_sk2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_a2.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_sk2, StatusCode::OK);
    assert!(reg_sk2["uri"]
        .as_str()
        .unwrap()
        .starts_with("skill://workspace/alpha-skill-"));

    // Custom `kind: "skill"` on plain file without `schema.slug` or `detected_title`
    let plain_note = skill_tmp.path().join("custom-note.txt");
    std::fs::write(&plain_note, "plain text").unwrap();
    let (st_plain_sk, plain_sk) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", plain_note.display()),
            "kind": "skill"
        })),
        &[],
    )
    .await;
    assert_eq!(st_plain_sk, StatusCode::OK);
    assert_eq!(plain_sk["uri"], "skill://workspace/custom-note.txt");

    // `inline_bundle: true` on directory missing SKILL.md -> 400
    let non_skill_dir = skill_tmp.path().join("no-skill-md");
    std::fs::create_dir_all(&non_skill_dir).unwrap();
    let (st_bad_bundle, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", non_skill_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_bad_bundle, StatusCode::BAD_REQUEST);

    // Secret guard on inline bundle during `register` -> 422
    let secret_skill = skill_tmp.path().join("secret-skill");
    std::fs::create_dir_all(&secret_skill).unwrap();
    std::fs::write(
        secret_skill.join("SKILL.md"),
        "# Leaky\nAKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_sec_reg, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", secret_skill.display())
        })),
        &[],
    )
    .await;
    assert_eq!(st_sec_reg, StatusCode::UNPROCESSABLE_ENTITY);

    // Clean refresh on inline skill bundle -> 200, then secret guard on inline bundle during `refresh` -> 422
    let (st_clean_ref, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "refresh",
            "uri": reg_sk2["uri"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_clean_ref, StatusCode::OK);

    std::fs::write(
        skill_a2.join("SKILL.md"),
        "# Second Alpha\nAKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_sec_ref, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "refresh",
            "uri": reg_sk2["uri"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_sec_ref, StatusCode::UNPROCESSABLE_ENTITY);

    // Materialize local_fs non-skill file (both root & subpath) + managed asset + unsupported asset
    let local_dir_mat = skill_tmp.path().join("local-data-dir");
    std::fs::create_dir_all(&local_dir_mat).unwrap();
    std::fs::write(local_dir_mat.join("part.csv"), "k,v\n1,2\n").unwrap();
    let (_, reg_local_dir) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", local_dir_mat.display())
        })),
        &[],
    )
    .await;
    let (st_mat_fs1, mat_fs1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_fs1, StatusCode::OK);
    assert_eq!(mat_fs1["materialized"], false);
    let (st_mat_fs2, mat_fs2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "subpath": "part.csv",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_fs2, StatusCode::OK);
    assert!(mat_fs2["local_path"].as_str().unwrap().ends_with("part.csv"));
    let (st_nomat_fs2, nomat_fs2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "subpath": "part.csv"
        })),
        &[],
    )
    .await;
    assert_eq!(st_nomat_fs2, StatusCode::OK);
    assert!(nomat_fs2["local_path"].as_str().unwrap().ends_with("part.csv"));

    let managed_blob_sha = state.store.write_managed_blob(b"blob").unwrap();
    state
        .store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_managed_local".into(),
                uri: "asset://managed/local-blob".into(),
                title: "Managed Local".into(),
                description: String::new(),
                kind: "raw_blob".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: managed_blob_sha,
                mime_type: "text/plain".into(),
                byte_size: 4,
                object_count: 1,
                etag: String::new(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st_nomat_managed, nomat_managed) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": "ast_managed_local"
        })),
        &[],
    )
    .await;
    assert_eq!(st_nomat_managed, StatusCode::OK);
    assert!(std::path::Path::new(nomat_managed["local_path"].as_str().unwrap()).is_file());
    let (st_mat_managed, mat_managed) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": "ast_managed_local",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_managed, StatusCode::OK);
    assert_eq!(mat_managed["materialized"], true);

    // Delete original skill_a directory to simulate cross-machine offline execution
    std::fs::remove_dir_all(&skill_a).unwrap();
    std::fs::remove_dir_all(&local_dir_mat).unwrap();

    // Missing non-inline local_fs asset with `materialize: true` -> 400
    let (st_mat_unreach, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "asset_id": reg_local_dir["asset_id"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_unreach, StatusCode::BAD_REQUEST);

    // Non-local_fs HTTP asset without inline bundle with `materialize: true` -> 400
    let (_, reg_http_no_bundle) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": "https://example.com/data.csv",
            "uri": "asset://http/no-bundle"
        })),
        &[],
    )
    .await;
    let (st_mat_http_err, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": reg_http_no_bundle["uri"],
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_http_err, StatusCode::BAD_REQUEST);

    // Inspect portable skill without `materialize`: `local_path` is null + `--materialize` hint
    let (st_acc_nomat, acc_nomat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill"
        })),
        &[],
    )
    .await;
    assert_eq!(st_acc_nomat, StatusCode::OK);
    assert!(acc_nomat["local_path"].is_null());
    assert!(acc_nomat["next_hint"].as_str().unwrap().contains("--materialize"));

    // Materialize portable skill bundle -> writes cache dir, cache_hit: false then true, 404 & 400 subpaths
    let (st_mat1, mat1) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat1, StatusCode::OK);
    assert_eq!(mat1["materialized"], true);
    assert_eq!(mat1["cache_hit"], false);
    let mat_dir = std::path::PathBuf::from(mat1["local_dir"].as_str().unwrap());
    assert!(mat_dir.join("SKILL.md").is_file());
    assert!(mat_dir.join("scripts/run.sh").is_file());

    let (st_mat2, mat2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat2, StatusCode::OK);
    assert_eq!(mat2["cache_hit"], true);

    let (st_mat_404, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "subpath": "scripts/missing.sh",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_404, StatusCode::NOT_FOUND);

    let (st_mat_400, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/alpha-skill",
            "subpath": ".skill-bundle.json",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat_400, StatusCode::BAD_REQUEST);

    // -------------------------------------------------------------------------
    // Cross-host in-place skill edit inside materialized cache + refresh/re-register + RoutesSkill
    // -------------------------------------------------------------------------
    let (_, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/skill.router.mem",
        Some(json!({
            "title": "Skill Router",
            "description": "Routes portable skills",
            "body": "Skill routing table.",
            "layer": "abstract",
            "scope_id": "project:org/acme-engine"
        })),
        &[],
    )
    .await;

    // Seed portable_rel_path + project scope + custom tags/aliases on alpha-skill, and link via describe
    let skill_src_v1 = skill_tmp.path().join("scoped-skill");
    std::fs::create_dir_all(skill_src_v1.join("scripts")).unwrap();
    std::fs::write(
        skill_src_v1.join("SKILL.md"),
        "---\nname: Scoped Skill\ndescription: Initial description\n---\n# Scoped Skill\n",
    )
    .unwrap();
    std::fs::write(skill_src_v1.join("scripts/job.sh"), "echo v1\n").unwrap();

    let (st_sc_reg, sc_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_src_v1.display()),
            "inline_bundle": true,
            "scope_id": "project:org/acme-engine",
            "tags": ["skill", "acme-engine"],
            "aliases": ["scoped-skill", "incident-triage"],
            "link_memory_ids": ["skill.router.mem"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_sc_reg, StatusCode::OK);
    let sc_uri = sc_reg["uri"].as_str().unwrap().to_string();
    assert_eq!(sc_uri, "skill://workspace/scoped-skill");

    // Verify bidirectional RoutesSkill: Memory.linked_skills AND Asset.linked_memories both populated!
    let (st_rm, router_mem_v) = call_json(&app, Method::GET, "/api/v1/memories/skill.router.mem", None, &[]).await;
    assert_eq!(st_rm, StatusCode::OK);
    assert!(router_mem_v["linked_skills"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == "skill://workspace/scoped-skill"));

    let (_, sc_mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": &sc_uri,
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(sc_mat["linked_memories"][0]["key"], "skill.router.mem");
    let sc_cache_dir = std::path::PathBuf::from(sc_mat["local_dir"].as_str().unwrap());

    // Even while original `skill_src_v1` still exists (`source_missing == false`), editing `sc_cache_dir`
    // triggers `b.bundle_blake3 != prev_hash` so `refresh` picks up the modified cache copy!
    std::fs::write(sc_cache_dir.join("scripts/job.sh"), "echo v1.5\n").unwrap();
    let (st_both_ref, both_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_both_ref, StatusCode::OK);
    assert_eq!(both_ref_v["source"], "materialized_cache");

    // Delete original source dir so we simulate editing on a remote Linux host
    std::fs::remove_dir_all(&skill_src_v1).unwrap();

    // Secret guard on materialized cache edit during `refresh` -> 422
    std::fs::write(
        sc_cache_dir.join("scripts/job.sh"),
        "echo AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_cache_sec, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_cache_sec, StatusCode::UNPROCESSABLE_ENTITY);

    // Clean in-place edit in `sc_cache_dir` (removing frontmatter description to test fallback + adding new script)
    std::fs::write(sc_cache_dir.join("SKILL.md"), "# Scoped Skill v2\n").unwrap();
    std::fs::write(sc_cache_dir.join("scripts/job.sh"), "echo v2\n").unwrap();
    std::fs::write(sc_cache_dir.join("scripts/extra.sh"), "echo extra\n").unwrap();

    let (st_cache_ref, cache_ref_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_cache_ref, StatusCode::OK);
    assert_eq!(cache_ref_v["source"], "materialized_cache");
    assert_eq!(cache_ref_v["asset"]["object_count"], 3);
    assert_eq!(cache_ref_v["asset"]["scope_id"], "project:org/acme-engine");
    assert_eq!(cache_ref_v["asset"]["description"], "Initial description");
    assert!(!cache_ref_v["asset"]["source_url"]
        .as_str()
        .unwrap()
        .contains("/cache/skills/"));

    // Updating description in SKILL.md frontmatter + re-registering directly from cache dir (without --uri or --scope!)
    // preserves `project:org/acme-engine` scope, custom tags, custom aliases, and updates `.skill-bundle.json` -> immediate `cache_hit: true`!
    // Also seed `portable_rel_path` first via a legacy-style skill in cache to cover `portable_rel_path` preservation.
    state
        .store
        .commit_ops(
            ActorRef::default(),
            Some("project:org/acme-engine"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: cache_ref_v["asset"]["id"].as_str().unwrap().into(),
                uri: sc_uri.clone(),
                title: "Scoped Skill".into(),
                description: "Initial description".into(),
                kind: "skill".into(),
                storage_mode: "external".into(),
                source_url: "./skills/scoped-skill".into(),
                mount_name: "local_fs".into(),
                remote_prefix: "./skills/scoped-skill".into(),
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: 10,
                object_count: 3,
                etag: String::new(),
                schema: json!({
                    "format": "skill_bundle",
                    "portable_rel_path": "./skills/scoped-skill",
                    "inline_markdown": "# Scoped Skill v2\n"
                }),
                descriptor: serde_json::from_value(cache_ref_v["asset"]["descriptor"].clone()).unwrap(),
                current_version: "v1".into(),
                tags: vec!["skill".into(), "acme-engine".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: kernel_core::models::now_utc_rfc3339(),
            }],
        )
        .unwrap();

    std::fs::write(
        sc_cache_dir.join("SKILL.md"),
        "---\nname: Scoped Skill v2.5\ndescription: Refreshed description v2.5\n---\n# Scoped Skill v2.5\n",
    )
    .unwrap();
    let (st_ref_rel, ref_rel_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "refresh", "uri": &sc_uri })),
        &[],
    )
    .await;
    assert_eq!(st_ref_rel, StatusCode::OK);
    assert_eq!(
        ref_rel_v["asset"]["description"],
        "Refreshed description v2.5"
    );
    assert_eq!(
        ref_rel_v["asset"]["schema"]["portable_rel_path"],
        "./skills/scoped-skill"
    );

    std::fs::write(
        sc_cache_dir.join("SKILL.md"),
        "---\nname: Scoped Skill v3\ndescription: Updated description v3\n---\n# Scoped Skill v3\n",
    )
    .unwrap();
    let (st_rereg, rereg_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", sc_cache_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_rereg, StatusCode::OK);
    assert_eq!(rereg_v["uri"], sc_uri);
    assert_eq!(
        rereg_v["schema"]["portable_rel_path"],
        "./skills/scoped-skill"
    );

    // Also test brand-new skill authored directly inside `<cache>/skills/brand-new-in-cache` + `describe` `link_memory_ids`
    let brand_new_cache = state.store.cache_dir().join("skills/brand-new-in-cache");
    std::fs::create_dir_all(&brand_new_cache).unwrap();
    std::fs::write(brand_new_cache.join("SKILL.md"), "# Brand New Cache Skill\n").unwrap();
    let (st_bn, bn_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", brand_new_cache.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_bn, StatusCode::OK);
    assert_eq!(bn_v["uri"], "skill://workspace/brand-new-in-cache");
    let bn_ast = state
        .store
        .get_asset("skill://workspace/brand-new-in-cache")
        .unwrap()
        .unwrap();
    assert_eq!(bn_ast.source_url, "./skills/brand-new-in-cache");

    let (st_desc_sk, desc_sk_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "uri": &sc_uri,
            "link_memory_ids": ["skill.router.mem"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_desc_sk, StatusCode::OK);
    assert_eq!(desc_sk_v["asset"]["scope_id"], "project:org/acme-engine");
    assert_eq!(
        desc_sk_v["asset"]["tags"],
        json!(["skill", "acme-engine"])
    );
    assert_eq!(
        desc_sk_v["asset"]["descriptor"]["aliases"],
        json!(["scoped-skill", "incident-triage"])
    );

    // Subsequent `--materialize` after cache re-register is an immediate `cache_hit: true`!
    let (_, sc_mat_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": &sc_uri,
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(sc_mat_after["cache_hit"], true);
}

#[tokio::test]
async fn workstream_parent_todo_ownership_concurrent_dag_lock_and_sse_lag_resync() {
    use futures_util::StreamExt;

    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. parent_todo_id validation + reparent clearing + ownership check on child close
    let (st, m1) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "master-one", "title": "Master One" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let m1_id = m1["workstream"]["id"].as_str().unwrap().to_string();

    let (st, m2) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "master-two", "title": "Master Two" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, t_m1) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "Todo on Master One", "workstream_id": m1_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let t_m1_id = t_m1["todo"]["id"].as_str().unwrap().to_string();

    // Reject parent_todo_id when no parent_id is set
    let (st_no_parent, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "orphan-child",
            "title": "Orphan Child",
            "parent_todo_id": t_m1_id
        })),
        &[],
    )
    .await;
    assert_eq!(st_no_parent, StatusCode::BAD_REQUEST);

    // Reject parent_todo_id belonging to a DIFFERENT workstream than parent_workstream_id
    let (st_wrong_parent, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "wrong-parent-child",
            "title": "Wrong Parent Child",
            "parent_workstream_id": "master-two",
            "parent_todo_id": t_m1_id
        })),
        &[],
    )
    .await;
    assert_eq!(st_wrong_parent, StatusCode::BAD_REQUEST);

    // Valid child linked to master-one + t_m1_id succeeds
    let (st_child, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "valid-child",
            "title": "Valid Child",
            "parent_workstream_id": "master-one",
            "parent_todo_id": t_m1_id
        })),
        &[],
    )
    .await;
    assert_eq!(st_child, StatusCode::OK);

    // Reparenting valid-child to master-two automatically clears stale parent_todo_id!
    let (st_reparent, rep_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "valid-child",
            "parent_workstream_id": "master-two"
        })),
        &[],
    )
    .await;
    assert_eq!(st_reparent, StatusCode::OK);
    assert!(rep_body["workstream"]["parent_todo_id"].is_null());

    // Closing valid-child does NOT complete t_m1_id (which belongs to master-one)
    let (st_close, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "valid-child",
            "status": "completed"
        })),
        &[],
    )
    .await;
    assert_eq!(st_close, StatusCode::OK);
    assert_ne!(store.get_todo(&t_m1_id).unwrap().unwrap().status, "done");
    let _ = m1_id;
    let _ = m2;

    // 2. Concurrent opposite depends_on updates serialized by ws_write_lock never produce a cycle!
    let (st_a, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "dag-a", "title": "DAG A", "parent_workstream_id": "master-one" })),
        &[],
    )
    .await;
    assert_eq!(st_a, StatusCode::OK);
    let (st_b, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "dag-b", "title": "DAG B", "parent_workstream_id": "master-one" })),
        &[],
    )
    .await;
    assert_eq!(st_b, StatusCode::OK);

    let (r1, r2) = tokio::join!(
        call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "update", "slug": "dag-a", "depends_on": ["dag-b"] })),
            &[],
        ),
        call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "update", "slug": "dag-b", "depends_on": ["dag-a"] })),
            &[],
        ),
    );
    // Exactly one succeeds (200) and the second MUST be rejected with 400 (cycle prevented!)
    let statuses = [r1.0, r2.0];
    assert!(
        statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::BAD_REQUEST),
        "expected exactly one OK and one BAD_REQUEST on concurrent cycle race, got {statuses:?}"
    );

    // 3. SSE BroadcastStreamRecvError::Lagged emits explicit `event: resync` frame!
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/events")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    // Flood >512 events into the 512-cap broadcast channel so subscriber lags
    for i in 0..600 {
        state.emit("todo_updated", &format!("tod_{i}"), None, None);
    }
    let mut stream = sse_resp.into_body().into_data_stream();
    let frame = stream.next().await.unwrap().unwrap();
    let chunk = String::from_utf8_lossy(&frame).to_string();
    assert!(
        chunk.contains("event: resync") && chunk.contains("\"skipped\""),
        "expected SSE resync event on broadcast lag, got: {chunk}"
    );

    // 4. Todo delete enforces expected_revision / If-Match OCC (409 on stale rev, 200 on current rev)
    //    and serializes with Workstream close/cascade via ws_write_lock without losing updates!
    let (st_ws_occ, ws_occ_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "ws-occ-guard", "title": "OCC Guard WS" })),
        &[],
    )
    .await;
    assert_eq!(st_ws_occ, StatusCode::OK);
    let ws_occ_id = ws_occ_body["workstream"]["id"].as_str().unwrap().to_string();

    let (st_tod1, tod1_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Initial Todo",
            "workstream_id": ws_occ_id,
            "status": "next"
        })),
        &[],
    )
    .await;
    assert_eq!(st_tod1, StatusCode::OK);
    let tod_id = tod1_body["todo"]["id"].as_str().unwrap().to_string();
    let rev1 = tod1_body["todo"]["revision"].as_str().unwrap().to_string();

    // Update todo so revision advances to rev2
    let (st_tod2, tod2_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "update", "id": tod_id, "title": "Updated Todo Title" })),
        &[],
    )
    .await;
    assert_eq!(st_tod2, StatusCode::OK);
    let rev2 = tod2_body["todo"]["revision"].as_str().unwrap().to_string();
    assert_ne!(rev1, rev2);

    // Delete with stale revision via expected_revision -> MUST return 409 Conflict and preserve todo!
    let (st_del_stale, stale_del_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": tod_id, "expected_revision": rev1 })),
        &[],
    )
    .await;
    assert_eq!(st_del_stale, StatusCode::CONFLICT);
    assert_eq!(stale_del_body["current"]["revision"], rev2);
    assert!(state.store.get_todo(&tod_id).unwrap().is_some());

    // Delete with stale revision via If-Match header -> MUST also return 409 Conflict!
    let (st_del_ifm, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": tod_id })),
        &[("If-Match", rev1.as_str())],
    )
    .await;
    assert_eq!(st_del_ifm, StatusCode::CONFLICT);

    // Concurrent workstream close+cascade and todo title update share ws_write_lock so title update is NEVER lost
    let (st_close, _) = tokio::join!(
        call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "update",
                "slug": "ws-occ-guard",
                "status": "completed",
                "complete_open_todos": true
            })),
            &[],
        ),
        call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "update",
                "id": tod_id,
                "title": "Final Serialized Title"
            })),
            &[],
        ),
    );
    assert_eq!(st_close.0, StatusCode::OK);
    let final_tod = state.store.get_todo(&tod_id).unwrap().unwrap();
    assert_eq!(final_tod.title, "Final Serialized Title");

    // Delete with current revision succeeds (200)
    let (st_del_ok, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "delete", "id": tod_id, "expected_revision": final_tod.revision })),
        &[],
    )
    .await;
    assert_eq!(st_del_ok, StatusCode::OK);
    assert!(state.store.get_todo(&tod_id).unwrap().is_none());

    // `create_table` MUST propagate Control Plane asset registration failure as 500 (never fake 200)
    let wal_path = state.store.store_dir().join("ops").join("current.wal");
    let _ = std::fs::remove_file(&wal_path);
    std::fs::create_dir_all(&wal_path).unwrap();
    let (st_tbl_err, tbl_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "create_table",
            "table_name": "broken_wal_tbl",
            "columns": [{ "name": "k", "col_type": "TEXT" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_tbl_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(tbl_err_v["error"]
        .as_str()
        .unwrap()
        .contains("failed to register asset"));
}
