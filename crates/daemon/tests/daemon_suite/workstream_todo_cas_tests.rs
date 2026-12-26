//! Permanent regression tests for workstream & todo CAS hardening:
//! - P2-07: `workstreams.revision` includes canonical `scope_id` and recomputes on `ScopeMerged` (live == rebuilt parity).
//! - P1-06: `todo_manage` and `workstream_manage` enforce implicit CAS & explicit 409 conflict checks (including cascade todos).

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn post_json(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[test]
fn p2_07_workstream_revision_includes_scope_and_recomputes_on_scope_merge_with_parity() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let mk_ws = |scope_ts: &str| OpPayload::WorkstreamUpsert {
        id: "ws_scope_rev".into(),
        slug: "demo-scope-rev".into(),
        title: "Demo Scope Rev".into(),
        status: "active".into(),
        goal: "Test scope in revision".into(),
        current_state: "Running".into(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: scope_ts.into(),
    };

    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![mk_ws("2026-02-12T10:00:00Z")],
        )
        .unwrap();
    let ws_before = store
        .get_workstream_by_id_or_slug("demo-scope-rev")
        .unwrap()
        .unwrap();
    assert_eq!(ws_before.scope_id, "project:demo-lab");

    // ScopeMerged redirects project:demo-lab -> project:team-alpha -> workstream revision MUST change!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::ScopeMerged {
                from_scope: "project:demo-lab".into(),
                to_scope: "project:team-alpha".into(),
                timestamp: "2026-02-12T10:05:00Z".into(),
            }],
        )
        .unwrap();
    let ws_after = store
        .get_workstream_by_id_or_slug("demo-scope-rev")
        .unwrap()
        .unwrap();
    assert_eq!(ws_after.scope_id, "project:team-alpha");
    assert_ne!(
        ws_before.revision, ws_after.revision,
        "workstream revision must change when canonical scope_id changes"
    );

    // Cold rebuild doctor_verify must agree 100% on the recomputed revision!
    let report = store.doctor_verify().unwrap();
    assert!(report.ok, "doctor_verify failed after ScopeMerged: {:?}", report);
}

#[tokio::test]
async fn p1_06_workstream_and_todo_handlers_enforce_cas_and_scope_revision_fencing() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let (st, created_ws) = post_json(
        &app,
        "/api/v1/workstreams/manage",
        json!({
            "action": "create",
            "slug": "cas-ws",
            "title": "CAS Workstream",
            "scope": "project:demo-lab"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rev1 = created_ws["workstream"]["revision"].as_str().unwrap().to_string();

    // Moving scope alone MUST bump workstream revision (P2-07), invalidating stale rev1!
    let (st, moved_ws) = post_json(
        &app,
        "/api/v1/workstreams/manage",
        json!({
            "action": "update",
            "slug": "cas-ws",
            "scope": "project:team-alpha",
            "expected_revision": rev1
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rev2 = moved_ws["workstream"]["revision"].as_str().unwrap().to_string();
    assert_ne!(rev1, rev2);

    // Reusing stale rev1 after scope-only move MUST return 409 Conflict!
    let (st, conflict_ws) = post_json(
        &app,
        "/api/v1/workstreams/manage",
        json!({
            "action": "update",
            "slug": "cas-ws",
            "current_state": "stale overwrite",
            "expected_revision": rev1
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(conflict_ws["error"], "revision_conflict");

    // Create a linked Todo and verify both implicit CAS update and explicit stale revision rejection.
    let (st, created_todo) = post_json(
        &app,
        "/api/v1/todos/manage",
        json!({
            "action": "create",
            "title": "CAS Todo",
            "workstream_id": "cas-ws",
            "scope": "project:team-alpha"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = created_todo["todo"]["id"].as_str().unwrap().to_string();
    let todo_rev1 = created_todo["todo"]["revision"].as_str().unwrap().to_string();

    // Update todo without explicit revision (implicit CAS) succeeds and bumps revision.
    let (st, updated_todo) = post_json(
        &app,
        "/api/v1/todos/manage",
        json!({
            "action": "update",
            "id": todo_id,
            "description": "Updated description"
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_rev2 = updated_todo["todo"]["revision"].as_str().unwrap().to_string();
    assert_ne!(todo_rev1, todo_rev2);

    // Closing workstream with complete_open_todos cascades todo completion atomically under CAS.
    let (st, closed_ws) = post_json(
        &app,
        "/api/v1/workstreams/manage",
        json!({
            "action": "update",
            "slug": "cas-ws",
            "status": "done",
            "complete_open_todos": true
        }),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(closed_ws["completed_todos_count"], 1);
    assert_eq!(store.get_todo(&todo_id).unwrap().unwrap().status, "done");

    // Stale todo_rev1 MUST fail with 409 Conflict.
    let (st, conflict_todo) = post_json(
        &app,
        "/api/v1/todos/manage",
        json!({
            "action": "update",
            "id": todo_id,
            "title": "Stale Todo Title",
            "expected_revision": todo_rev1
        }),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(conflict_todo["error"], "revision_conflict");
}
