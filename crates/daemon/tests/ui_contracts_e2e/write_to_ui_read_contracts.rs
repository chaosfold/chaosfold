use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::support::call_json;

/// Real unmocked Write-to-UI-Read contract invariants:
/// 1. Captured learnings bound via session/workstream MUST appear in GET /api/v1/workstreams/{slug}
/// 2. Workstream refs MUST be ordered newest-updated first in refs_preview
/// 3. Materialized Parquet assets MUST have an executable access_recipe SQL in DataFusion catalog
/// 4. GET /api/v1/assets/{id}/content?preview=1 MUST return valid UTF-8 with zero NUL/PAR1 garbage
///    for Parquet (decoded table+json), corrupt binary (binary+json), CSV, and Markdown
/// 5. Anti-drift warnings trigger when structured-only workstream updates omit current_state or when
///    a project scope logs 3+ milestones with 0 project-scoped memories
#[tokio::test]
async fn write_to_ui_read_contracts_and_anti_drift_invariants() {
    let dir = tempdir().unwrap();
    let data_dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Register a session pinned to a project scope so drift detection activates
    let project_scope = "project:local/contract-demo";
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_contract",
            "client": "test",
            "cwd": dir.path().to_string_lossy(),
            "repo_root": dir.path().to_string_lossy(),
            "scope_id": project_scope
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let hdr = [("X-Session-Id", "ses_contract"), ("X-Scope-Id", project_scope)];

    // 1. Create workstream + add 2 refs chronologically -> newest ref MUST appear first
    let (st, ws_create) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "alpha-project",
            "title": "Alpha Project",
            "goal": "Verify end-to-end UI contracts",
            "current_state": "# Status\nInitial draft"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_create["warnings"].as_array().unwrap().is_empty());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "alpha-project",
            "ref_name": "phase1-old.md",
            "ref_description": "Old Phase 1",
            "ref_content": "# Phase 1"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "alpha-project",
            "ref_name": "phase4-newest.md",
            "ref_description": "Newest Phase 4",
            "ref_content": "# Phase 4"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Structured-only update without current_state MUST emit anti-drift warning
    let (st, ws_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "alpha-project",
            "decisions": ["Adopted embedded DataFusion"]
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ws_upd["warnings"].as_array().unwrap().is_empty());

    // Log 3 milestones in project scope with 0 project memories -> status MUST emit drift_warnings
    let ws_id = ws_create["workstream"]["id"].as_str().unwrap().to_string();
    for i in 1..=3 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({
                "summary": format!("Milestone {}", i),
                "kind": "milestone",
                "workstream_id": ws_id
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, st_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(st_res["drift_warnings"].as_array().unwrap().len(), 1);

    // Upserting a project-scoped memory MUST clear drift_warnings to empty!
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.architecture",
        Some(json!({
            "title": "Alpha Architecture",
            "description": "Durable architecture note for alpha-project",
            "body": "Verified architecture knowledge.",
            "scope_id": project_scope,
            "is_init": true
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, st_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(st_after["drift_warnings"].as_array().unwrap().is_empty());

    // 2. Capture a learning via session -> MUST appear in GET /api/v1/workstreams/alpha-project
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Always test write-to-UI-read invariants",
            "learning_type": "best-practice"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, detail) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/alpha-project",
        None,
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["refs_preview"][0]["name"], "phase4-newest.md");
    assert_eq!(detail["learnings_total"], 1);
    assert_eq!(
        detail["learnings"][0]["summary"],
        "Always test write-to-UI-read invariants"
    );
    assert_eq!(detail["timeline"].as_array().unwrap().len(), 3);

    // 3. Register CSV + Materialize Parquet -> access_recipe MUST execute verbatim against DataFusion
    let csv_path = data_dir.path().join("services.csv");
    fs::write(&csv_path, include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/services.csv"))).unwrap();
    let (st, reg_csv) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", csv_path.display()),
            "title": "Sample Services CSV",
            "virtual_path": "Analytics/Raw"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let csv_id = reg_csv["asset_id"].as_str().unwrap().to_string();

    let (st, mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": "SELECT service, SUM(requests) AS total_req FROM sample_services_csv GROUP BY service ORDER BY total_req DESC",
            "slug": "service_summary",
            "title": "Service Summary (2026-01-15)",
            "assertions": [{ "type": "min_rows", "value": 5 }]
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mat["verification_status"], "verified");
    let mat_asset_id = mat["asset_id"].as_str().unwrap().to_string();

    // Fetch Data Card's access_recipe and run it verbatim against POST /api/v1/query!
    let (st, acc) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": mat_asset_id })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let access_recipe = acc["asset"]["descriptor"]["access_recipe"]
        .as_str()
        .unwrap()
        .to_string();
    let (st, recipe_run) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({ "action": "query_sql", "sql": access_recipe })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "access_recipe failed: {}", access_recipe);
    assert_eq!(recipe_run["row_count"], 5);

    // 4. Preview safety invariants across Parquet, Binary, and CSV
    let bin_path = data_dir.path().join("blob.bin");
    fs::write(&bin_path, b"\x89PNG\r\n\x1a\n\x00\x00rawbinary").unwrap();
    let (st, reg_bin) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({
            "source_url": format!("file://{}", bin_path.display()),
            "title": "Raw Binary Blob"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bin_id = reg_bin["asset_id"].as_str().unwrap().to_string();

    for (asset_id, expected_ct) in [
        (mat_asset_id.as_str(), "application/vnd.kernel.table+json"),
        (bin_id.as_str(), "application/vnd.kernel.binary+json"),
        (csv_id.as_str(), "text/csv"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/assets/{}/content?preview=1", asset_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let ct = resp
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert!(ct.contains(expected_ct), "expected {} got {}", expected_ct, ct);
        let body = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let text = std::str::from_utf8(&body).expect("preview must be valid UTF-8");
        assert!(!text.contains('\0'), "preview must never contain NUL bytes");
        assert!(!text.starts_with("PAR1"), "preview must never dump raw Parquet magic");
    }
}
