use axum::body::Body;
use futures_util::StreamExt;
use http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn workstream_parent_todo_ownership_concurrent_dag_lock_and_sse_lag_resync() {
    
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

    // `save_recipe` MUST propagate Control Plane WAL commit failure as 500 (never fake 200)
    let wal_path = state.store.store_dir().join("ops").join("current.wal");
    let _ = std::fs::remove_file(&wal_path);
    std::fs::create_dir_all(&wal_path).unwrap();
    let (st_rcp_err, rcp_err_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "save_recipe",
            "uri": "recipe://broken/wal_check",
            "body": "SELECT 1"
        })),
        &[],
    )
    .await;
    assert_eq!(st_rcp_err, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(!rcp_err_v["error"].as_str().unwrap_or("").is_empty());
}

#[tokio::test]
async fn ws_compact_preserves_project_scope_and_unique_same_day_archives() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let (st_create, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-compact-scope",
            "title": "Compact Scope Regression",
            "goal": "Verify scope and archives survive compaction",
            "current_state": "Original pre-compaction context v1",
            "scope": "project:demo-lab"
        })),
        &[],
    )
    .await;
    assert_eq!(st_create, StatusCode::OK);
    let ws_id = created["workstream"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["workstream"]["scope_id"], "project:demo-lab");

    // First compaction on the same day archives v1 and MUST keep project:demo-lab scope
    let (st_c1, c1) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "compact",
            "slug": "ws-compact-scope",
            "current_state": "Compacted summary v2"
        })),
        &[],
    )
    .await;
    assert_eq!(st_c1, StatusCode::OK);
    assert_eq!(c1["workstream"]["scope_id"], "project:demo-lab");
    assert_eq!(c1["refs_total"], 1);

    // Second compaction on the same day MUST create a distinct archive without overwriting v1
    let (st_c2, c2) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "compact",
            "slug": "ws-compact-scope",
            "current_state": "Compacted summary v3"
        })),
        &[],
    )
    .await;
    assert_eq!(st_c2, StatusCode::OK);
    assert_eq!(c2["workstream"]["scope_id"], "project:demo-lab");
    assert_eq!(c2["refs_total"], 2);

    // Verify both distinct archives exist and original pre-compaction content is intact after replay
    let (refs, total) = state.store.search_workstream_refs(&ws_id, None, 10, 0).unwrap();
    assert_eq!(total, 2);
    let mut contents: Vec<String> = refs
        .iter()
        .map(|r| state.store.get_workstream_ref(&ws_id, &r.id).unwrap().unwrap().content_md)
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        vec![
            "Compacted summary v2".to_string(),
            "Original pre-compaction context v1".to_string(),
        ]
    );

    let doctor = state.store.doctor_verify().unwrap();
    assert!(doctor.ok, "doctor_verify failed: {:?}", doctor);
    let rebuilt_ws = state.store.get_workstream_by_id_or_slug(&ws_id).unwrap().unwrap();
    assert_eq!(rebuilt_ws.scope_id, "project:demo-lab");
}
