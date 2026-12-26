use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::{json, Value};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn wave1_scope_merge_redirects_http_reads_and_asset_handlers_emit_canonical_id() {
    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let mut sse_rx = state.events_tx.subscribe();
    let app = build_router(state.clone(), false);

    // 1. Seed a workstream in `project:legacy-lab`, then merge `project:legacy-lab -> project:demo-lab`
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:legacy-lab"),
            vec![OpPayload::WorkstreamUpsert {
                id: "ws_redir_1".into(),
                slug: "redir-ws".into(),
                title: "Redirected WS".into(),
                status: "active".into(),
                goal: "verify scope redirect reads".into(),
                current_state: "active".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-02-01T10:00:00Z".into(),
            }],
        )
        .unwrap();

    let (st, merge_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/scopes/merge",
        &[],
        Some(json!({ "from_scope": "project:legacy-lab", "to_scope": "project:demo-lab" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "merge_scope resp: {merge_resp}");
    assert_eq!(merge_resp["to_scope"], "project:demo-lab");

    // Subsequent reads querying the OLD merged scope must transparently resolve to `project:demo-lab`!
    let (st, list_resp) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams?scope=project:legacy-lab",
        &[],
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let items = list_resp["workstreams"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["id"], "ws_redir_1");
    assert_eq!(items[0]["scope_id"], "project:demo-lab");

    // 2. Seed an existing asset with a lexicographically small ID (`ast_000_canon`), then register/put/save
    // on the same URI and verify HTTP response + SSE event both emit `ast_000_canon`!
    let local_file = tmp.path().join("sample.txt");
    fs::write(&local_file, "service_metrics sample").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_000_canon".into(),
                uri: "data://shared/demo/canon".into(),
                title: "Existing Canon".into(),
                description: "d".into(),
                kind: "raw_blob".into(),
                storage_mode: "external".into(),
                source_url: local_file.to_string_lossy().to_string(),
                mount_name: "local_fs".into(),
                remote_prefix: local_file.to_string_lossy().to_string(),
                local_blob_sha256: String::new(),
                mime_type: "text/plain".into(),
                byte_size: 22,
                object_count: 1,
                etag: "e0".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T10:00:00Z".into(),
            }],
        )
        .unwrap();

    // Drain any prior SSE events
    while sse_rx.try_recv().is_ok() {}

    let (st, reg_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        &[],
        Some(json!({
            "action": "register",
            "source_url": local_file.to_string_lossy().to_string(),
            "uri": "data://shared/demo/canon",
            "title": "Re-registered Canon"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "asset register failed: {reg_resp}");
    assert_eq!(reg_resp["asset_id"], "ast_000_canon");

    let ev = sse_rx.try_recv().expect("expected asset_registered SSE event");
    assert_eq!(ev.event_type, "asset_registered");
    assert_eq!(ev.entity_id, "ast_000_canon");

    // 3. `data put` on an existing URI with canonical ID `ast_000_data` must emit `ast_000_data`
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_000_data".into(),
                uri: "data://shared/team-alpha/service_metrics".into(),
                title: "Metrics".into(),
                description: "d".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 64,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [{
                        "publication_id": "pub_mr_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "blake3": "deadbeef",
                        "local_blob_sha256": "deadbeef"
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T10:00:00Z".into(),
            }],
        )
        .unwrap();
    while sse_rx.try_recv().is_ok() {}

    let (st, put_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        &[],
        Some(json!({
            "action": "put",
            "target": "data://shared/team-alpha/service_metrics",
            "format": "json",
            "content": "[{\"svc\":\"api\",\"p99_ms\":42}]"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "data put failed: {put_resp}");
    assert_eq!(put_resp["asset_id"], "ast_000_data");
    let ev2 = sse_rx.try_recv().expect("expected data put asset_registered SSE event");
    assert_eq!(ev2.event_type, "asset_registered");
    assert_eq!(ev2.entity_id, "ast_000_data");

    // 4. `skill save` on an existing skill URI with canonical ID `ast_000_skill` must emit `ast_000_skill`
    let skill_dir = tmp.path().join("demo-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Demo skill\n---\n# Demo\n",
    )
    .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_000_skill".into(),
                uri: "skill://workspace/demo-skill".into(),
                title: "Demo Skill".into(),
                description: "d".into(),
                kind: "skill".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "control_plane".into(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: 32,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec!["skill".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T10:00:00Z".into(),
            }],
        )
        .unwrap();
    while sse_rx.try_recv().is_ok() {}

    let (st, save_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        &[],
        Some(json!({
            "action": "save",
            "path": skill_dir.to_string_lossy().to_string(),
            "slug": "demo-skill"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "skill save failed: {save_resp}");
    assert_eq!(save_resp["skill_id"], "ast_000_skill");
    let ev3 = sse_rx.try_recv().expect("expected skill save asset_registered SSE event");
    assert_eq!(ev3.event_type, "asset_registered");
    assert_eq!(ev3.entity_id, "ast_000_skill");
}
