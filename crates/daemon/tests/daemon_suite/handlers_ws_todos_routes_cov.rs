use http::{Method, StatusCode};
use serde_json::json;
use crate::handlers_cov::call_json;

pub(crate) async fn run_handlers_ws_todos_routes(app: &axum::Router) {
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
}

#[tokio::test]
async fn wave2a_activity_summary_removed_swimlane_and_s4_06_authoritative_sse() {
    let dir = tempfile::tempdir().unwrap();
    let store = std::sync::Arc::new(kernel_store::Store::open(dir.path()).unwrap());
    let state = kernel_daemon::state::AppState::new(store, 23659).unwrap();
    let mut sse_rx = state.events_tx.subscribe();
    let app = kernel_daemon::router::build_router(state.clone(), false);
    let hdr = [("X-Session-Id", "ses_act_http")];

    // Create two master parents and one child workstream (passing legacy ignored `stage` must stay 200 OK)
    let (st, p1) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "master-old", "title": "Old Master", "stage": "Ignored" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let old_parent_id = p1["workstream"]["id"].as_str().unwrap().to_string();

    let (st, p2) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "master-new", "title": "New Master" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let new_parent_id = p2["workstream"]["id"].as_str().unwrap().to_string();

    let (st, child) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "child-act",
            "title": "Child Stream",
            "parent": "master-old",
            "stage": "Discovery"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let child_id = child["workstream"]["id"].as_str().unwrap().to_string();

    // Create a todo on child-act so closing with complete_open_todos triggers authoritative todo_updated SSE
    let (st, todo_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Cascaded child todo",
            "workstream_id": child_id
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = todo_resp["todo"]["id"].as_str().unwrap().to_string();

    // Legacy `stage` field in POST /api/v1/timeline is ignored (200 OK)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({
            "summary": "Milestone with legacy stage field",
            "stage": "Verification",
            "workstream_id": child_id
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Swimlane route & manage action are removed; detail exposes `activity_summary` without `swimlane`
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/child-act/swimlane", None, &hdr).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "swimlane", "slug": "child-act" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, detail) = call_json(&app, Method::GET, "/api/v1/workstreams/child-act", None, &hdr).await;
    assert_eq!(st, StatusCode::OK);
    assert!(detail.get("swimlane").is_none());
    assert_eq!(detail["activity_summary"]["workstream_id"], child_id);
    assert_eq!(detail["activity_summary"]["event_count"], 1);
    assert_eq!(detail["activity_summary"]["milestone_count"], 1);

    // Drain prior SSE events before testing S4_06 reparent + cascade todo completion
    while sse_rx.try_recv().is_ok() {}

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "child-act",
            "parent": "master-new",
            "status": "done",
            "complete_open_todos": true
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let mut events = Vec::new();
    while let Ok(ev) = sse_rx.try_recv() {
        events.push(ev);
    }
    let ws_ev_ids: Vec<&str> = events
        .iter()
        .filter(|e| e.event_type == "workstream_updated")
        .map(|e| e.entity_id.as_str())
        .collect();
    assert!(ws_ev_ids.contains(&child_id.as_str()));
    assert!(
        ws_ev_ids.contains(&old_parent_id.as_str()),
        "S4_06: reparent must notify PREVIOUS parent workstream: {ws_ev_ids:?}"
    );
    assert!(
        ws_ev_ids.contains(&new_parent_id.as_str()),
        "S4_06: reparent must notify NEW parent workstream: {ws_ev_ids:?}"
    );
    let todo_evs: Vec<_> = events
        .iter()
        .filter(|e| e.event_type == "todo_updated")
        .collect();
    assert_eq!(todo_evs.len(), 1);
    assert_eq!(
        todo_evs[0].entity_id, todo_id,
        "S4_06: todo_updated MUST carry actual todo id, never ws_id"
    );
    assert_eq!(
        todo_evs[0].workstream_id.as_deref(),
        Some(child_id.as_str())
    );
    let committed_todo = state.store.get_todo(&todo_id).unwrap().unwrap();
    assert_eq!(
        todo_evs[0].revision.as_deref(),
        Some(committed_todo.revision.as_str()),
        "S4_06: todo_updated MUST carry exact committed todo revision"
    );

    // Explicit new stage_transition writes are rejected with 400 Bad Request
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({
            "kind": "stage_transition",
            "summary": "Should be rejected",
            "workstream_id": "child-act"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Detach-only reparent (parent: "") notifies previous parent once without duplicate self event
    while sse_rx.try_recv().is_ok() {}
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "child-act",
            "parent": ""
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut detach_events = Vec::new();
    while let Ok(ev) = sse_rx.try_recv() {
        detach_events.push(ev);
    }
    let detach_ws_ids: Vec<&str> = detach_events
        .iter()
        .filter(|e| e.event_type == "workstream_updated")
        .map(|e| e.entity_id.as_str())
        .collect();
    assert_eq!(detach_ws_ids.iter().filter(|&&id| id == child_id).count(), 1);
    assert_eq!(detach_ws_ids.iter().filter(|&&id| id == new_parent_id).count(), 1);
}
