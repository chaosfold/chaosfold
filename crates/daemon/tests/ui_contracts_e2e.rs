use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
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
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = if let Some(val) = body {
        b.header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(&val).unwrap()))
            .unwrap()
    } else {
        b.body(Body::empty()).unwrap()
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 10 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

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
    fs::write(&csv_path, include_str!("../../../fixtures/services.csv")).unwrap();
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

/// Regression contract test covering retrieval, eval, workstream, and discovery invariants:
/// - Eval discoverability (memory_get.linked_evals, memory_locate evals, eval_manage list filtering/pagination)
/// - Eval run by case_id/case_ids/source_memory_id (key & ULID) + update preserving diagnostics + lifting 200 cap
/// - Workstream read-only `get`, `status` with `slug`, cross-ws `get_ref` by `ref_id`, KWIC snippets, `cwd` scope
/// - Path `/` tokenization in `memory_locate`, full-body `lrn_*` lookup via `memory_get` & `GET /api/v1/learnings/{id}`
/// - Data Discovery exclusions (`.codex`, `.claude`, `.chaosfold`) + read-only shell Stop hook + unknown-client watermark clearing
#[tokio::test]
async fn retrieval_eval_workstream_discovery_regression_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let scope = "project:local/audit-demo";
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_audit",
            "client_name": "antigravity",
            "cwd": dir.path().to_string_lossy(),
            "repo_root": dir.path().to_string_lossy(),
            "scope_id": scope
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let hdr = [("X-Session-Id", "ses_audit"), ("X-Scope-Id", scope)];

    // Seed memory containing a `/` path so path tokenization is exercised end-to-end
    let (st, mem_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha-service.workspace-decoupling",
        Some(json!({
            "title": "AlphaService Config Migration",
            "description": "Standalone AlphaService deployment rules",
            "body": "Legacy path /Users/demo/workspace/project/alpha-service/legacy is archived; use standard deploy branch.",
            "scope_id": scope,
            "is_init": true
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mem_ulid = mem_res["memory"]["id"].as_str().unwrap().to_string();

    // P0: Record an eval case with rich diagnostics.recall_surface
    let (st, ev_rec) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "alphaservice-deploy-branch-policy",
            "question": "How should agents handle deployment branches for AlphaService?",
            "description": "AlphaService deployment rule regression check",
            "answer": "Use standard deploy branch.",
            "required_facts": ["use standard deploy branch"],
            "source_memory_ids": ["alpha-service.workspace-decoupling"],
            "diagnostics": {
                "recall_surface": {
                    "expected_memory_ids": ["alpha-service.workspace-decoupling"],
                    "max_depth": 1
                }
            },
            "tags": ["alpha-service"],
            "scope": scope
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let eval_ulid = ev_rec["eval_case"]["id"].as_str().unwrap().to_string();

    // P0: Update eval WITHOUT passing diagnostics -> MUST preserve diagnostics.recall_surface!
    let (st, ev_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "alphaservice-deploy-branch-policy",
            "answer": "Use standard deploy branch; no auto-switching.",
            "required_facts": ["use standard deploy branch"],
            "retire_claims": ["must auto switch branch"]
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        ev_upd["eval_case"]["diagnostics"]["recall_surface"]["expected_memory_ids"][0],
        "alpha-service.workspace-decoupling"
    );

    // P0: memory_get MUST return reverse `linked_evals`
    let (st, mem_get) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/alpha-service.workspace-decoupling",
        None,
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_get["linked_evals"].as_array().unwrap().len(), 1);
    assert_eq!(
        mem_get["linked_evals"][0]["case_id"],
        "alphaservice-deploy-branch-policy"
    );

    // P0: eval_manage(list) & GET /api/v1/evals support query, source_memory_id (key & ULID), tag, pagination & filter rejections
    for body in [
        json!({ "action": "list", "query": "deployment", "scope": "all" }),
        json!({ "action": "list", "source_memory_id": "alpha-service.workspace-decoupling", "scope": "all" }),
        json!({ "action": "list", "source_memory_id": mem_ulid, "tag": "alpha-service", "limit": 10, "offset": 0, "scope": "all" }),
    ] {
        let (st, list_res) = call_json(&app, Method::POST, "/api/v1/evals/manage", Some(body), &hdr).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(list_res["total"], 1);
        assert_eq!(list_res["truncated"], false);
        assert_eq!(
            list_res["eval_cases"][0]["case_id"],
            "alphaservice-deploy-branch-policy"
        );
    }
    let (st, get_evals_res) = call_json(
        &app,
        Method::GET,
        "/api/v1/evals?tag=alpha-service&source_memory_id=alpha-service.workspace-decoupling&scope=all",
        None,
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(get_evals_res["total"], 1);
    for empty_body in [
        json!({ "action": "list", "status": "retired", "scope": "all" }),
        json!({ "action": "list", "tag": "nonexistent-tag", "scope": "all" }),
        json!({ "action": "list", "source_memory_id": "unknown.memory.key", "scope": "all" }),
        json!({ "action": "list", "query": "definitely_absent_term_xyz", "scope": "all" }),
    ] {
        let (st, empty_res) = call_json(&app, Method::POST, "/api/v1/evals/manage", Some(empty_body), &hdr).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(empty_res["total"], 0);
    }

    // P0: eval_manage(run) matches singular case_id (including dedup with case_ids), case_ids (slug & ULID), source_memory_id (key & ULID), and full_suite
    for body in [
        json!({ "action": "run", "case_id": "alphaservice-deploy-branch-policy", "scope": "all" }),
        json!({ "action": "run", "case_id": "alphaservice-deploy-branch-policy", "case_ids": ["alphaservice-deploy-branch-policy"], "scope": "all" }),
        json!({ "action": "run", "case_ids": [eval_ulid], "scope": "all" }),
        json!({ "action": "run", "source_memory_id": "alpha-service.workspace-decoupling", "scope": "all" }),
        json!({ "action": "run", "source_memory_id": mem_ulid, "scope": "all" }),
        json!({ "action": "run", "full_suite": true, "scope": "all" }),
    ] {
        let (st, run_res) = call_json(&app, Method::POST, "/api/v1/evals/manage", Some(body), &hdr).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(run_res["total"], 1);
        assert_eq!(run_res["total_available"], 1);
        assert_eq!(run_res["passed"], 1);
    }

    // P0 + P2: memory_locate splits `/` path queries AND surfaces eval_case hits in related_evidence
    let (st, loc_path) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "workspace/project AlphaService",
            "scopes": ["all"],
            "scope": "all"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!loc_path["hits"].as_array().unwrap().is_empty());
    assert!(
        loc_path["diagnostics"]["term_doc_freq"]["project"].as_u64().unwrap_or(0) >= 1,
        "workspace/project should split `/` into indexed sub-tokens"
    );
    let (st, loc_eval) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "deployment AlphaService",
            "scopes": ["evals"],
            "scope": "all"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_eval["related_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["entity_type"] == "eval_case"
            && h["title"] == "alphaservice-deploy-branch-policy"));

    // P1: Workstream read-only `get`, `status` with `slug`, cross-ws `get_ref` by `ref_id`, KWIC snippets, & `cwd` scope
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-bound-main",
            "title": "Bound Main",
            "goal": "Primary bound workstream",
            "current_state": "# Main\nActive primary workstream."
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-other-inspect",
            "title": "Other Inspectable",
            "goal": "Generic pipeline audit goal",
            "current_state": "Intro section.\n\nDeep body mention: unique_kwic_marker_worktree appears right here in current_state."
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Re-bind session back to ws-bound-main
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "ws-bound-main" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, add_ref) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "add_ref",
            "slug": "ws-other-inspect",
            "ref_name": "notes.md",
            "ref_description": "Inspection notes",
            "ref_content": "Secret cross-workstream ref content."
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let other_ref_id = add_ref["refs"][0]["id"].as_str().unwrap().to_string();

    // Read-only `get` & `status` with `slug` MUST inspect ws-other-inspect WITHOUT rebinding ws-bound-main!
    let (st, ws_get) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "ws-other-inspect" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_get["read_only"], true);
    assert_eq!(ws_get["workstream"]["slug"], "ws-other-inspect");

    let (st, ws_st_slug) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "ws-other-inspect" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st_slug["read_only"], true);
    assert_eq!(ws_st_slug["workstream"]["slug"], "ws-other-inspect");

    // Verify session is STILL bound to ws-bound-main, and test `cwd` scope resolution
    let (st, ws_st_cur) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "cwd": dir.path().to_string_lossy() })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st_cur["bound_workstream"]["slug"], "ws-bound-main");

    // Read-only `get` without slug falls back to bound workstream; missing/unbound error paths return 400/404
    let (st, ws_get_bound) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_get_bound["workstream"]["slug"], "ws-bound-main");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get" })),
        &[("x-session-id", "ses_unbound_audit")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "missing-ws-slug" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "missing-ws-slug" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "ref_name": "ref_missing_id" })),
        &[("x-session-id", "ses_unbound_audit")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Cross-workstream `get_ref` by `ref_id` alone (no slug, while bound to ws-bound-main)
    let (st, cross_ref) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get_ref", "ref_name": other_ref_id })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cross_ref["workstream_slug"], "ws-other-inspect");
    assert_eq!(cross_ref["ref"]["content_md"], "Secret cross-workstream ref content.");

    // KWIC snippet on workstream hit MUST show the matched current_state window, NOT static goal!
    let (st, loc_kwic) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "unique_kwic_marker_worktree",
            "scopes": ["workstreams"],
            "scope": "all"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_hit = loc_kwic["related_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["entity_type"] == "workstream" && h["workstream_slug"] == "ws-other-inspect")
        .expect("expected workstream KWIC hit");
    assert!(
        ws_hit["snippet"]
            .as_str()
            .unwrap()
            .contains("unique_kwic_marker_worktree"),
        "expected KWIC snippet from current_state, got: {}",
        ws_hit["snippet"]
    );

    // P2: Full-body learning fetch via BOTH GET /api/v1/learnings/{id} AND GET /api/v1/memories/{lrn_id}
    let (st, lrn_create) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Short summary",
            "details": "Full untruncated learning body exceeding 220 characters.",
            "why_reusable": "High-value audit finding"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lrn_id = lrn_create["id"].as_str().unwrap().to_string();

    let (st, lrn_direct) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/learnings/{}", lrn_id),
        None,
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        lrn_direct["learning"]["details"],
        "Full untruncated learning body exceeding 220 characters."
    );
    let (st, lrn_via_mem) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/memories/{}", lrn_id),
        None,
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(lrn_via_mem["entity_type"], "learning");
    assert_eq!(
        lrn_via_mem["learning"]["details"],
        "Full untruncated learning body exceeding 220 characters."
    );
    let (st, _) = call_json(&app, Method::GET, "/api/v1/learnings/lrn_missing", None, &hdr).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // P2: Data Discovery excludes `.codex`, `.claude`, `.chaosfold`
    let noisy_dir = tempdir().unwrap();
    for rel in [
        ".codex/config.json",
        ".claude/settings.json",
        ".chaosfold/evals/case.json",
    ] {
        let p = noisy_dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, "{}").unwrap();
        assert!(
            kernel_daemon::candidates::evaluate_data_candidate(p.to_str().unwrap(), false).is_none(),
            "noisy path {} must be excluded from data candidates",
            rel
        );
    }

    // P2: Read-only shell hook does NOT increment touched_count, and eval_manage(update) clears dirty hook session
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "agy-conv-audit",
            "cwd": "/tmp/other-worktree"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ro_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-conv-audit",
            "cwd": "/tmp/other-worktree",
            "touched_target": "cmd:git status && ls -la",
            "raw_command": "git status && ls -la",
            "is_read_only": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ro_res["touched_count"], 0);

    let (st, rw_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-conv-audit",
            "cwd": "/tmp/other-worktree",
            "touched_target": "/tmp/other-worktree/README.md",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rw_res["touched_count"], 1);

    // Calling eval_manage(update) from the correlated Antigravity MCP session clears dirty hook touches!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "update",
            "case_id": "alphaservice-deploy-branch-policy",
            "answer": "Updated again."
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stop_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-conv-audit",
            "cwd": "/tmp/other-worktree"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stop_res["touched_count"], 0);
    assert!(stop_res["reminder"].is_null());

    // Register & describe an asset with X-Session-Id to cover mark_session_persisted on asset_manage(register|describe)
    let sample_csv = dir.path().join("audit_sample.csv");
    fs::write(&sample_csv, "k,v\na,1\n").unwrap();
    let (st, reg_ast) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", sample_csv.display()),
            "title": "Audit Sample CSV"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ast_id = reg_ast["asset_id"].as_str().unwrap().to_string();
    let (st, desc_ast) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": ast_id,
            "description": "Audit CSV summary",
            "when_to_use": "Use for coverage audit"
        })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(desc_ast["status"], "ok");

    // Verify idempotent session heartbeat re-register emits ZERO spurious SSE events while metadata changes DO emit
    let mut sse_rx = state.events_tx.subscribe();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_sse_dedup",
            "client_name": "antigravity",
            "scope_id": scope,
            "cwd": "/tmp/ws-one",
            "repo_root": "/tmp/ws-one"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ev1 = sse_rx.try_recv().expect("first register must emit session_started");
    assert_eq!(ev1.event_type, "session_started");

    // Identical heartbeat re-register -> MUST NOT emit spurious SSE event
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_sse_dedup",
            "client_name": "antigravity",
            "scope_id": scope,
            "cwd": "/tmp/ws-one",
            "repo_root": "/tmp/ws-one"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        sse_rx.try_recv().is_err(),
        "idempotent session heartbeat must not broadcast spurious session_started SSE"
    );

    // Metadata change (cwd changed) -> MUST emit session_started
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/register",
        Some(json!({
            "session_id": "ses_sse_dedup",
            "client_name": "antigravity",
            "scope_id": scope,
            "cwd": "/tmp/ws-two",
            "repo_root": "/tmp/ws-two"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ev2 = sse_rx.try_recv().expect("changed session metadata must emit session_started");
    assert_eq!(ev2.event_type, "session_started");
}

#[tokio::test]
async fn daily_write_to_ui_and_date_locate_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let mut sse_rx = state.events_tx.subscribe();
    let app = build_router(state.clone(), false);

    // 1. Seed a workstream & timeline milestone on 2026-01-14 (local +02:00)
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "daily-e2e-ws",
            "title": "Daily E2E WS",
            "goal": "Validate episodic daily indexing",
            "current_state": "Working on Wednesday cache architecture"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::TimelineAppend {
                id: format!("tml_{}", kernel_core::models::new_ulid()),
                timestamp: "2026-01-14T05:00:00Z".into(),
                workstream_id: Some(ws_id.clone()),
                todo_id: None,
                kind: "milestone".into(),
                summary: "Wednesday cache milestone".into(),
                details: "Decided on LRU eviction".into(),
                files: vec![],
                commit_sha: "deadbee".into(),
                metadata: json!({}),
            }],
        )
        .unwrap();

    // 2. Write Daily Note via PUT /api/v1/daily/2026-01-14 + verify partial update preserves headline
    let (st, note_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({
            "headline": "Wednesday Cache Decisions",
            "summary": "Finalized LRU cache policy.",
            "user_notes": "Synced with team.",
            "highlights": ["Cache v2"],
            "tags": ["cache"],
            "tz_offset": 120
        })),
        &[("X-Kernel-Cwd", "/tmp/daily-ws")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(note_res["note"]["headline"], "Wednesday Cache Decisions");

    // Partial update (only user_notes) preserves headline, summary, highlights, tags
    let (st, note_res2) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({
            "user_notes": "Synced with team + reviewed benchmarks.",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(note_res2["note"]["headline"], "Wednesday Cache Decisions");
    assert_eq!(
        note_res2["note"]["user_notes"],
        "Synced with team + reviewed benchmarks."
    );
    let mut saw_daily_sse = false;
    while let Ok(ev) = sse_rx.try_recv() {
        if ev.event_type == "daily_note_updated" && ev.entity_id == "2026-01-14" {
            saw_daily_sse = true;
        }
    }
    assert!(saw_daily_sse, "expected daily_note_updated SSE event");

    // Partial update (only headline, omitting user_notes) preserves existing user_notes
    let (st, note_res3) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({ "headline": "Wednesday Cache Decisions" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        note_res3["note"]["user_notes"],
        "Synced with team + reviewed benchmarks."
    );

    // Exercise resolve_antigravity_brain_dir directly (override, home fallback, default ".")
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(Some(" /custom/brain "), Some("/home/u")),
        std::path::PathBuf::from("/custom/brain")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(Some("  "), Some("/home/u")),
        std::path::PathBuf::from("/home/u/.gemini/antigravity/brain")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_antigravity_brain_dir(None, None),
        std::path::PathBuf::from("./.gemini/antigravity/brain")
    );

    // Validation & secret-guard error paths on PUT /api/v1/daily/{date}
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/not-a-date",
        Some(json!({ "headline": "bad" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-13..2026-01-14",
        Some(json!({ "headline": "range rejected" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-01-14",
        Some(json!({ "user_notes": "leaked sk-1234567890abcdefghijklmnop" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Sync local Antigravity transcripts (valid conv, non-dir file, unreadable/error file, missing dir, repeat skip)
    let brain_dir = dir.path().join("agy-brain");
    fs::create_dir_all(&brain_dir).unwrap();
    fs::write(brain_dir.join("stray-file.txt"), "ignore me").unwrap();
    let conv_dir = brain_dir.join("conv-e2e-wed/.system_generated/logs");
    fs::create_dir_all(&conv_dir).unwrap();
    let conv_file = conv_dir.join("transcript.jsonl");
    fs::write(
        &conv_file,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-14T05:10:00Z","content":"<USER_REQUEST>\nLast Wednesday cache discussion about LRU eviction\n</USER_REQUEST>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-14T05:11:00Z","content":"Let us adopt LRU eviction."})
        ),
    )
    .unwrap();
    let conv_dir2 = brain_dir.join("conv-e2e-thu/.system_generated/logs");
    fs::create_dir_all(&conv_dir2).unwrap();
    fs::write(
        conv_dir2.join("transcript.jsonl"),
        format!(
            "{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-15T05:10:00Z","content":"<USER_REQUEST>\nThursday follow-up\n</USER_REQUEST>"})
        ),
    )
    .unwrap();
    // Register active session metadata for conv-e2e-wed so sync_local_transcripts links cwd & ws
    store
        .upsert_session(
            "conv-e2e-wed",
            "antigravity",
            "/workspace/daily",
            "/workspace/daily",
            "personal",
        )
        .unwrap();
    store
        .bind_session_workstream("conv-e2e-wed", &ws_id, Some("/workspace/daily"))
        .unwrap();

    let (st, sync1) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync1["ok"], true);
    assert_eq!(sync1["scanned"], 2);
    assert_eq!(sync1["ingested_sessions"], 2);
    assert!(sync1["new_turns"].as_u64().unwrap() >= 3);

    // Re-running sync-local is idempotent (skipped == 2, ingested_sessions == 0)
    let (st, sync2) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync2["skipped"], 2);
    assert_eq!(sync2["ingested_sessions"], 0);

    // Hook background transcript ingest: nonexistent path (safe no-op) + real file (ingests + emits SSE)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-bg-missing",
            "cwd": "/workspace/daily",
            "transcript_path": dir.path().join("does-not-exist.jsonl").to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let bg_file = dir.path().join("bg-hook-transcript.jsonl");
    fs::write(
        &bg_file,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-16T05:10:00Z","content":"<USER_REQUEST>\nBackground hook archived question\n</USER_REQUEST>"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-16T05:11:00Z","content":"Archived cleanly."})
        ),
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-bg-live",
            "cwd": "/workspace/daily",
            "transcript_path": bg_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut bg_ingested = false;
    for _ in 0..40 {
        if store.get_transcript_session("conv-bg-live").ok().flatten().is_some() {
            bg_ingested = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(bg_ingested, "expected background hook transcript ingest to complete");

    // Missing brain_dir returns ok with scanned=0 cleanly
    let (st, sync_missing) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": dir.path().join("no-such-brain").to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync_missing["scanned"], 0);

    // 4. Verify GET /api/v1/daily (days + from/to + bad date) and GET /api/v1/daily/{date}
    let (st, list_default) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?days=30&tz_offset=120&scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_default["days"].is_array());

    let (st, list_range) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?from=2026-01-13&to=2026-01-15&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_range["days"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["date"] == "2026-01-14" && d["session_count"].as_u64().unwrap() >= 1));

    let (st, list_from_only) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily?from=2026-01-14&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(list_from_only["days"].is_array());

    let (st, _) = call_json(&app, Method::GET, "/api/v1/daily?from=bad-date", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, detail) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily/2026-01-14?tz_offset=120&scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["weekday"], "Wed");
    assert_eq!(detail["note"]["headline"], "Wednesday Cache Decisions");
    assert_eq!(detail["sessions"].as_array().unwrap().len(), 1);
    assert!(detail["sessions"][0]["preview"]
        .as_str()
        .unwrap()
        .contains("LRU eviction"));

    let (st, detail_range) = call_json(
        &app,
        Method::GET,
        "/api/v1/daily/2026-01-14?to=2026-01-15&tz_offset=120",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail_range["to_date"], "2026-01-15");

    let (st, _) = call_json(&app, Method::GET, "/api/v1/daily/invalid-date", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Verify POST /api/v1/memories/locate supports from/to local calendar dates + error path
    let (st, loc_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "LRU eviction",
            "scopes": ["transcripts"],
            "from": "2026-01-14",
            "to": "2026-01-14",
            "tz_offset": 120
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!loc_ok["related_evidence"].as_array().unwrap().is_empty());

    let (st, loc_miss) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "LRU eviction",
            "scopes": ["transcripts"],
            "from": "2026-01-06",
            "to": "2026-01-08",
            "tz_offset": 120
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_miss["related_evidence"].as_array().unwrap().is_empty());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "2026-01-14" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "to": "2026-01-18" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "  ", "to": "  " })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "LRU", "from": "bad-date" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn pure_cli_hooks_integration_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Setup workspace A with a bound hook session & workstream, and workspace B with NO workstream
    let repo_a = dir.path().join("repo_a");
    let repo_b = dir.path().join("repo_b");
    fs::create_dir_all(&repo_a).unwrap();
    fs::create_dir_all(&repo_b).unwrap();
    let repo_a_str = repo_a.to_string_lossy().to_string();
    let repo_b_str = repo_b.to_string_lossy().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_repo_a",
            "cwd": repo_a_str,
            "scope_id": "project:repo_a"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ws_a) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-repo-a",
            "title": "Repo A Workstream",
            "goal": "Isolate Repo A"
        })),
        &[("X-Kernel-Cwd", &repo_a_str), ("X-Kernel-Scope", "project:repo_a")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_a_id = ws_a["workstream"]["id"].as_str().unwrap().to_string();
    assert!(ws_a_id.starts_with("ws_"));

    // 2. Per-workspace session isolation: CLI write from repo_b (no X-Session-Id) MUST NOT inherit ws-repo-a!
    let (st, tml_b) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Repo B independent note" })),
        &[("X-Kernel-Cwd", &repo_b_str), ("X-Kernel-Scope", "project:repo_b")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tml_b_id = tml_b["id"].as_str().unwrap().to_string();
    let events_all = store
        .list_timeline(None, 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let ev_b = events_all.iter().find(|e| e.id == tml_b_id).unwrap();
    assert!(ev_b.workstream_id.is_none());

    // Even if default:personal was somehow bound to ws-repo-a (whose repo_refs = [repo_a]),
    // a CLI call from repo_b with scope personal MUST be guarded by workstream_matches_cwd!
    store
        .bind_session_workstream("default:personal", &ws_a_id, Some(&repo_a_str))
        .unwrap();
    let (st, tml_guarded) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Cross-repo guarded event" })),
        &[("X-Kernel-Cwd", &repo_b_str), ("X-Kernel-Scope", "personal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tml_guarded_id = tml_guarded["id"].as_str().unwrap().to_string();
    let events_after_guard = store
        .list_timeline(None, 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert!(events_after_guard
        .iter()
        .find(|e| e.id == tml_guarded_id)
        .unwrap()
        .workstream_id
        .is_none());

    // Cross-topic escape valves inside repo_a (which IS bound to ws-repo-a!):
    // (a) no_workstream: true detaches even inside repo_a
    let (st, tml_nowork) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Detached personal thought", "no_workstream": true })),
        &[("X-Kernel-Cwd", &repo_a_str), ("X-Kernel-Scope", "project:repo_a")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tml_nowork_id = tml_nowork["id"].as_str().unwrap().to_string();
    // (b) scope_id: "personal" routes to personal scope & detaches workstream automatically
    let (st, tml_personal) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Personal strategy insight", "scope_id": "personal" })),
        &[("X-Kernel-Cwd", &repo_a_str), ("X-Kernel-Scope", "project:repo_a")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tml_personal_id = tml_personal["id"].as_str().unwrap().to_string();

    let events_after_escape = store
        .list_timeline(None, 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert!(events_after_escape
        .iter()
        .find(|e| e.id == tml_nowork_id)
        .unwrap()
        .workstream_id
        .is_none());
    let ev_pers = events_after_escape
        .iter()
        .find(|e| e.id == tml_personal_id)
        .unwrap();
    assert_eq!(ev_pers.scope_id, "personal");
    assert!(ev_pers.workstream_id.is_none());

    // Learning with scope_id: "personal" inside repo_a also detaches source_workstream_id
    let (st, lrn_pers) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Personal cross-project learning",
            "scope_id": "personal"
        })),
        &[("X-Kernel-Cwd", &repo_a_str), ("X-Kernel-Scope", "project:repo_a")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lrn_pers_id = lrn_pers["id"].as_str().unwrap().to_string();
    let fetched_lrn_pers = store.get_learning(&lrn_pers_id).unwrap().unwrap();
    assert!(fetched_lrn_pers.source_workstream_id.is_none());
    assert_eq!(fetched_lrn_pers.scope_id, "personal");

    // 3. Workstream slug resolution + 404 guard + clear_workstream across todo/timeline/learning
    let (st, todo_by_slug) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Slug-resolved todo",
            "workstream_id": "ws-repo-a",
            "priority": 1
        })),
        &[("X-Kernel-Scope", "project:repo_a")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = todo_by_slug["todo"]["id"].as_str().unwrap().to_string();
    assert_eq!(todo_by_slug["todo"]["workstream_id"], ws_a_id);

    // Listing todos by slug resolves to real ws_id, and unmatched id falls back cleanly
    let (st, todo_list) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "list",
            "workstream_id": "ws-repo-a",
            "scope": "all"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(todo_list["todos"].as_array().unwrap().len(), 1);
    let (st, todo_list_unmatched) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "list",
            "workstream_id": "ws_unmatched_raw_id",
            "scope": "all"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(todo_list_unmatched["todos"].as_array().unwrap().is_empty());

    // clear_workstream clears workstream_id back to null
    let (st, todo_cleared) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": todo_id,
            "clear_workstream": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(todo_cleared["todo"]["workstream_id"].is_null());

    // Timeline & Learning resolve slug -> real ws_id, and reject unknown slug with 404
    let (st, tml_slug) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Timeline via slug", "workstream_id": "ws-repo-a" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tml_slug_id = tml_slug["id"].as_str().unwrap().to_string();
    let all_ev = store
        .list_timeline(None, 50, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert_eq!(
        all_ev
            .iter()
            .find(|e| e.id == tml_slug_id)
            .unwrap()
            .workstream_id
            .as_deref(),
        Some(ws_a_id.as_str())
    );

    let (st, lrn_slug) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({ "summary": "Inbox rule to promote", "workstream_id": "ws-repo-a" })),
        &[("X-Kernel-Cwd", &repo_a_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lrn_slug_id = lrn_slug["id"].as_str().unwrap().to_string();
    let lrn_rec = store.get_learning(&lrn_slug_id).unwrap().unwrap();
    assert_eq!(lrn_rec.source_workstream_id.as_deref(), Some(ws_a_id.as_str()));
    assert_eq!(lrn_rec.source_slug, "ws-repo-a");
    assert_eq!(lrn_rec.status, "inbox");

    for (path, body) in [
        (
            "/api/v1/todos/manage",
            json!({ "action": "create", "title": "Bad ws", "workstream_id": "does-not-exist" }),
        ),
        (
            "/api/v1/timeline",
            json!({ "summary": "Bad ws", "workstream_id": "does-not-exist" }),
        ),
        (
            "/api/v1/learnings",
            json!({ "summary": "Bad ws", "workstream_id": "does-not-exist" }),
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, path, Some(body), &[]).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "expected 404 for {path}");
    }

    // 4. SessionStart injects Recent workstream hint + Pending Inbox learnings count;
    //    also verify workstream_manage(status) via X-Kernel-Cwd & empty repo_refs fallback.
    let (st, ss_inbox) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_inbox_check",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_ctx = ss_inbox["inject_context"].as_str().unwrap();
    assert!(ss_ctx.contains("Recent workstream for this folder: `ws-repo-a`"));
    assert!(ss_ctx.contains("Pending Inbox learnings:"));
    assert!(ss_ctx.contains("- CLI workflow:"));

    // Workstream without repo_refs matches any cwd (workstream_matches_cwd empty-refs branch)
    let (st, ws_norepos) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-no-repos",
            "title": "Repo-agnostic WS"
        })),
        &[("X-Kernel-Scope", "project:repo_agnostic")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_norepos["workstream"]["repo_refs"].as_array().unwrap().is_empty());
    let ws_norepos_id = ws_norepos["workstream"]["id"].as_str().unwrap().to_string();
    store
        .bind_session_workstream("ses_inbox_check", &ws_norepos_id, None)
        .unwrap();
    let (st, st_norepos) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("X-Kernel-Cwd", &repo_a_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(st_norepos["bound_workstream"]["slug"], "ws-no-repos");

    // 4b. Post-compaction / resume `SessionStart` MUST prioritize `session.bound_workstream_id`
    //     over `cwd_hint` (both in multi-workstream repos AND in No-Project `cwd: ""` sessions),
    //     while never leaking bound workstreams onto synthetic `hook-...` fallback session IDs.
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Post-compaction bound todo",
            "workstream_id": "ws-no-repos",
            "priority": 1
        })),
        &[("X-Kernel-Scope", "project:repo_agnostic")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ss_compact_repo) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_inbox_check",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let compact_repo_ctx = ss_compact_repo["inject_context"].as_str().unwrap();
    assert!(compact_repo_ctx.contains(
        "Bound workstream (run `chaosfold ws status` to restore full state/next_steps): `ws-no-repos`"
    ));
    assert!(!compact_repo_ctx.contains("Recent workstream for this folder"));
    assert!(compact_repo_ctx.contains("Post-compaction bound todo"));
    assert!(compact_repo_ctx.contains("- CLI workflow:"));

    let (st, ss_compact_nop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "codex",
            "event": "session_start",
            "session_id": "ses_inbox_check",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let compact_nop_ctx = ss_compact_nop["inject_context"].as_str().unwrap();
    assert!(compact_nop_ctx.contains("Bound workstream"));
    assert!(compact_nop_ctx.contains("`ws-no-repos`"));
    assert!(compact_nop_ctx.contains("Post-compaction bound todo"));
    assert!(compact_nop_ctx.contains("- CLI workflow:"));

    store
        .upsert_session("hook-claude-code-default", "claude-code", "", "", "personal")
        .unwrap();
    store
        .bind_session_workstream("hook-claude-code-default", &ws_norepos_id, None)
        .unwrap();
    let (st, ss_fallback_sid) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "hook-claude-code-default",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!ss_fallback_sid["inject_context"]
        .as_str()
        .unwrap()
        .contains("Bound workstream"));

    let (st, promoted_mem) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.promoted-rule",
        Some(json!({
            "title": "Promoted Rule",
            "description": "Promoted atomically from Inbox",
            "body": "Always resolve slugs.",
            "scope_id": "project:repo_a",
            "promote_learning_ids": [lrn_slug_id, "   "]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(promoted_mem["memory"]["source_learning_ids"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v.as_str() == Some(lrn_slug_id.as_str())));
    let lrn_after_promote = store.get_learning(&lrn_slug_id).unwrap().unwrap();
    assert_eq!(lrn_after_promote.status, "promoted");
    assert_eq!(
        lrn_after_promote.promoted_memory_ids,
        vec!["demo.promoted-rule".to_string()]
    );

    // 5. PostToolUse ToolTouchKind routing (None vs Exploration 1..4 silent vs 5th fires vs Mutation)
    // ToolTouchKind::None (e.g., chaosfold control-plane heredoc command) MUST NOT increment touched or exploration
    let (st, pt_none) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str,
            "touched_target": "cmd:chaosfold ws update --json-stdin <<'EOF'\n{}\nEOF",
            "is_read_only": false,
            "touch_kind": "none"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pt_none["touched_count"], 0);

    // 4 Exploration events -> Stop stays completely silent
    for i in 0..4 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "post_tool_use",
                "session_id": "ses_touch_kinds",
                "cwd": repo_a_str,
                "touched_target": format!("cmd:python3 -c 'print({i})'"),
                "is_read_only": false,
                "touch_kind": "exploration"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, stop_exp4) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_exp4["reminder"].is_null());

    // 5th Exploration event -> Stop emits exploration reminder & clears counter
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str,
            "touched_target": "cmd:curl -s http://127.0.0.1:23653/healthz",
            "is_read_only": false,
            "touch_kind": "exploration"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Default StopNudgeMode::EditsOnly keeps read-only exploration commands silent on Stop
    let (st, stop_exp5_silent) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        stop_exp5_silent["reminder"].is_null(),
        "default edits_only mode must not emit exploration Stop reminders"
    );

    // Enabling [hooks] stop_nudge = "all" activates exploration/diagnostic Stop nudges
    let mut strict_cfg = kernel_core::config::Config::load_or_default(dir.path());
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    strict_cfg.save(dir.path()).unwrap();

    let (st, stop_exp5) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_touch_kinds",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_exp5["reminder"]
        .as_str()
        .unwrap()
        .contains("Ran 5 exploration/diagnostic command(s)"));

    // StopNudgeMode::Off silences even file-mutation reminders while still tracking touches
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::Off;
    strict_cfg.save(dir.path()).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_off_mode",
            "cwd": repo_a_str,
            "touched_target": "src/off.rs",
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stop_off) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses_off_mode",
            "cwd": repo_a_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop_off["reminder"].is_null());
    assert_eq!(stop_off["touched_count"], 1);

    // Restore EditsOnly briefly to confirm 3-turn casual discussion stays silent by default
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    strict_cfg.save(dir.path()).unwrap();
    for _ in 1..=3 {
        let (st, stop_casual) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "codex",
                "event": "stop",
                "session_id": "ses_casual_default",
                "cwd": repo_b_str,
                "turn_chars": 1200
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(stop_casual["reminder"].is_null());
    }

    // Re-enable StopNudgeMode::All for the deep-discussion density & fallback checks below
    strict_cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    strict_cfg.save(dir.path()).unwrap();

    // Mutation event + POST /api/v1/sessions/ack clears touched before Stop
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses_ack_test",
            "cwd": repo_b_str,
            "touched_target": "src/main.rs",
            "is_read_only": false,
            "touch_kind": "mutation"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, ack_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "reason": "casual Q&A" })),
        &[("X-Kernel-Cwd", &repo_b_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_res["ok"], true);
    assert!(ack_res["acknowledged_sessions"].as_u64().unwrap() >= 1);

    // Empty body POST /api/v1/sessions/ack with explicit X-Session-Id also succeeds
    let (st, ack_empty) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        None,
        &[("X-Session-Id", "ses_ack_test")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_empty["ok"], true);

    // 6. 0-tool discussion density trigger (3 turns & >=2500 chars) + 5-turn cooldown + turn_chars fallback
    let chat_file = dir.path().join("chat_density.jsonl");
    fs::write(&chat_file, "").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_chat_density",
            "cwd": repo_b_str,
            "transcript_path": chat_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let chunk_text = "x".repeat(950);
    for turn_idx in 1..=3 {
        let mut f = fs::OpenOptions::new().append(true).open(&chat_file).unwrap();
        use std::io::Write as _;
        writeln!(
            f,
            "{}",
            json!({"step_index": turn_idx, "type": "PLANNER_RESPONSE", "created_at": "2026-01-18T12:00:00Z", "content": chunk_text})
        )
        .unwrap();
        let (st, stop_v) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "ses_chat_density",
                "cwd": repo_b_str
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if turn_idx < 3 {
            assert!(stop_v["reminder"].is_null(), "turn {turn_idx} should stay silent");
        } else {
            assert!(stop_v["reminder"]
                .as_str()
                .unwrap()
                .contains("3 substantial discussion turns"));
        }
    }

    // Next 3 turns (chat_total = 4, 5, 6 < cooldown_until = 8) MUST stay silent even with >=3000 chars!
    for turn_idx in 4..=6 {
        let mut f = fs::OpenOptions::new().append(true).open(&chat_file).unwrap();
        use std::io::Write as _;
        writeln!(
            f,
            "{}",
            json!({"step_index": turn_idx, "type": "PLANNER_RESPONSE", "created_at": "2026-01-18T12:01:00Z", "content": "y".repeat(1200)})
        )
        .unwrap();
        let (st, stop_cd) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "ses_chat_density",
                "cwd": repo_b_str
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(stop_cd["reminder"].is_null(), "cooldown turn {turn_idx} must stay silent");
    }

    // Fallback when no transcript file exists: turn_chars drives the 0-tool discussion trigger
    for turn_idx in 1..=3 {
        let (st, stop_fb) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "codex",
                "event": "stop",
                "session_id": "ses_chat_fallback",
                "cwd": repo_b_str,
                "turn_chars": 1000
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if turn_idx == 3 {
            assert!(stop_fb["reminder"]
                .as_str()
                .unwrap()
                .contains("3 substantial discussion turns"));
        }
    }

    // 7. Memory related_files removal, scope-preserving reflection apply, and dream complete clearing touches
    let (st, m_rf) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.promoted-rule",
        Some(json!({
            "add_related_files": [".archive/dead.md", "crates/daemon/src/handlers.rs"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_rf["memory"]["related_files"].as_array().unwrap().len(), 2);

    let (st, m_rf_clean) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/demo.promoted-rule",
        Some(json!({
            "remove_related_files": [".archive/dead.md"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        m_rf_clean["memory"]["related_files"],
        json!(["crates/daemon/src/handlers.rs"])
    );

    // Applying a reflection proposal to a project-scoped memory MUST preserve its project scope
    let (st, prp_created) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections",
        Some(json!({
            "kind": "add_alias",
            "title": "Add alias preserving project scope",
            "target_memory_key": "demo.promoted-rule",
            "payload": { "aliases": ["promoted-alias"] }
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let prp_id = prp_created["proposal"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prp_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let after_apply = store.get_memory("demo.promoted-rule").unwrap().unwrap();
    assert_eq!(after_apply.scope_id, "project:repo_a");

    // dream_manage(complete) clears dirty touches for X-Kernel-Cwd sessions
    store.record_session_touch("ses_repo_a", "scratch.json").unwrap();
    let (st, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "antigravity" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "complete", "run_id": run_id, "proposals": [], "notes": "done" })),
        &[("X-Kernel-Cwd", &repo_a_str)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(store.get_session("ses_repo_a").unwrap().unwrap().touched_files.is_empty());
}

#[tokio::test]
async fn contract_multi_namespace_strict_isolation_routing_transcripts_and_split_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let global_home = tmp.path().join("cf-home");
    let corp_root = tmp.path().join("corp-vault");
    let analytics_mem = tmp.path().join("analytics-mem");
    let analytics_data = tmp.path().join("analytics-data");
    let corp_repo = tmp.path().join("repos/platform-eng-svc");
    let analytics_dir = tmp.path().join("repos/analytics-lab");
    std::fs::create_dir_all(&global_home).unwrap();
    std::fs::create_dir_all(&corp_repo).unwrap();
    std::fs::create_dir_all(&analytics_dir).unwrap();

    // Create a real git repo for corp_repo with a git.example.com/platform-eng remote
    std::process::Command::new("git")
        .current_dir(&corp_repo)
        .arg("init")
        .output()
        .unwrap();
    std::process::Command::new("git")
        .current_dir(&corp_repo)
        .args(["remote", "add", "origin", "git@git.example.com:platform-eng/engine.git"])
        .output()
        .unwrap();

    let mut cfg = kernel_core::config::Config::default();
    cfg.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountConfig {
            backend: "s3".into(),
            bucket: "personal-bkt".into(),
            region: "us-east-1".into(),
            access_mode: "read_write".into(),
            ..kernel_core::config::MountConfig::default()
        },
    );

    let mut corp = kernel_core::config::SpaceConfig::default();
    corp.label = "Platform Eng".into();
    corp.root_dir = corp_root.to_string_lossy().to_string();
    corp.git_remotes = vec!["git.example.com/platform-eng".into()];
    cfg.spaces.insert("corp".into(), corp);

    let mut analytics = kernel_core::config::SpaceConfig::default();
    analytics.label = "Analytics Split".into();
    analytics.memory_dir = analytics_mem.to_string_lossy().to_string();
    analytics.data_dir = analytics_data.to_string_lossy().to_string();
    analytics.paths = vec![format!("{}/**", analytics_dir.display())];
    cfg.spaces.insert("analytics".into(), analytics);
    cfg.save(&global_home).unwrap();

    // Centralized credentials.toml: personal mount ONLY visible to default
    let mut creds = kernel_core::config::CredentialsFile::default();
    creds.mounts.insert(
        "personal_storage".into(),
        kernel_core::config::MountCredentials {
            access_key_id: "personal-access-key-id".into(),
            secret_access_key: "personal-secret-access-key".into(),
            region: "us-east-1".into(),
            endpoint: String::new(),
        },
    );
    creds.save_secure(&global_home).unwrap();

    let store = Arc::new(Store::open(&global_home).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. GET /api/v1/spaces (and legacy /api/v1/namespaces alias) lists default + corp + analytics
    let (st, sp_list) = call_json(&app, Method::GET, "/api/v1/spaces", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_list["active_space"], "default");
    assert_eq!(sp_list["spaces"].as_array().unwrap().len(), 3);
    let (st_alias, ns_list) = call_json(&app, Method::GET, "/api/v1/namespaces", None, &[]).await;
    assert_eq!(st_alias, StatusCode::OK);
    assert_eq!(ns_list["active_space"], "default");

    // 2. Explicit unknown space MUST fail with 404 (both X-Kernel-Space and X-Kernel-Space)
    let (st, err_404) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Space", "nonexistent")],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(err_404["error"].as_str().unwrap().contains("nonexistent"));

    // 3. Write distinct memories via default, X-Kernel-Space (legacy alias): corp, ?space=analytics / ?ns=analytics, and X-Kernel-Cwd auto-route
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/def.only",
        Some(json!({ "title": "Default Secret", "description": "personal only", "body": "default body" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/corp.only",
        Some(json!({ "title": "Corp Secret", "description": "corp only", "body": "corp body" })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Auto-route via X-Kernel-Cwd matching corp git_remote prefix
    let corp_cwd = corp_repo.to_string_lossy().to_string();
    let (st, corp_status) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Cwd", &corp_cwd)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_status["space"], "corp");
    assert_eq!(corp_status["counts"]["memories"], 2); // auto-bootstrapped personal.root + corp.only

    // Query-param routing (?space=analytics and legacy ?ns=analytics) for split memory_dir / data_dir
    let (st_sp, sp_status) = call_json(&app, Method::GET, "/api/v1/status?space=analytics", None, &[]).await;
    assert_eq!(st_sp, StatusCode::OK);
    assert_eq!(sp_status["space"], "analytics");
    let (st, analytics_status) = call_json(&app, Method::GET, "/api/v1/status?ns=analytics", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(analytics_status["space"], "analytics");
    assert_eq!(analytics_status["memory_dir"], analytics_mem.to_string_lossy().as_ref());
    assert_eq!(analytics_status["data_dir"], analytics_data.to_string_lossy().as_ref());

    // Create a SQL table ONLY in analytics (lands in analytics_data/cache/tables.db)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "create_table",
            "table_name": "service_samples",
            "columns": [{ "name": "service", "col_type": "TEXT" }]
        })),
        &[("X-Kernel-Space", "analytics")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(analytics_data.join("cache/tables.db").exists());

    // Strict 100% isolation assertions across memories and SQL catalogs
    let (st, _) = call_json(&app, Method::GET, "/api/v1/memories/corp.only", None, &[]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/def.only",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, def_cat) = call_json(&app, Method::GET, "/api/v1/query/catalog", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(def_cat["catalog"].as_array().unwrap().is_empty());
    let (st, analytics_cat) = call_json(
        &app,
        Method::GET,
        "/api/v1/query/catalog",
        None,
        &[("X-Kernel-Space", "analytics")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(analytics_cat["catalog"].as_array().unwrap().len(), 1);

    // 4. Independent SSE streams: mutation in corp does NOT fire on default's events_tx
    let mut def_rx = state.events_tx.subscribe();
    let corp_state = state.registry.resolve(Some("corp"), None).unwrap();
    let mut corp_rx = corp_state.events_tx.subscribe();
    assert!(corp_state.store.live_credentials().find_mount("personal_storage", "").is_none());
    assert!(state.store.live_credentials().find_mount("personal_storage", "").is_some());

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "Corp milestone" })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(corp_rx.try_recv().is_ok());
    assert!(def_rx.try_recv().is_err());

    // 5. Hook routing + Layer 0 sync-local strict transcript leak guard
    let brain_dir = tmp.path().join("agy-brain");
    let make_transcript = |cid: &str, text: &str| {
        let dir = brain_dir.join(cid).join(".system_generated/logs");
        std::fs::create_dir_all(&dir).unwrap();
        let line = json!({
            "step_index": 0,
            "source": "USER_EXPLICIT",
            "type": "USER_INPUT",
            "status": "DONE",
            "created_at": "2026-01-19T05:00:00Z",
            "content": text,
        });
        std::fs::write(dir.join("transcript.jsonl"), format!("{}\n", line)).unwrap();
    };
    make_transcript("cid_corp_1", "Confidential corp architecture decision");
    make_transcript("cid_def_1", "Personal weekend journal");
    make_transcript("cid_unattributed", "Legacy unattributed session");

    // Register cid_corp_1 via hook under corp namespace (exercises active namespace banner + session_routes.json)
    let (st, hook_out) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "cid_corp_1",
            "cwd": corp_cwd,
        })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_out["inject_context"]
        .as_str()
        .unwrap()
        .contains("Active space: `corp`"));

    // Register cid_def_1 in default (and cover empty + duplicate record_session_route branches)
    state.registry.record_session_route("", "default", "");
    state.registry.record_session_route("cid_def_1", "default", "/tmp");
    state.registry.record_session_route("cid_def_1", "default", "/tmp");

    // Also create a session directly in store without session_routes entry to cover fallback scan
    corp_state
        .store
        .upsert_session("cid_corp_direct", "cli", &corp_cwd, &corp_cwd, "personal")
        .unwrap();
    assert_eq!(
        state.registry.owner_space_for_session("cid_corp_direct").as_deref(),
        Some("corp")
    );
    assert_eq!(state.registry.global_home(), global_home.as_path());

    // sync-local on corp MUST ONLY ingest cid_corp_1 (skips cid_def_1 AND cid_unattributed!)
    let (st, corp_sync) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_sync["ingested_sessions"], 1);
    assert_eq!(corp_sync["skipped"], 2);

    // sync-local on default MUST skip cid_corp_1 (only ingests cid_def_1 + cid_unattributed)
    let (st, def_sync) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(def_sync["ingested_sessions"], 2);
    assert_eq!(def_sync["skipped"], 1);

    // 6. Independent doctor + seal_all_wals + run_scheduled_syncs + path-change hot reload + overlap 400
    let (st, corp_doc) = call_json(
        &app,
        Method::POST,
        "/api/v1/doctor",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_doc["ok"], true);
    state.registry.seal_all_wals();
    state.registry.run_scheduled_syncs().await;

    // Hot-reload namespace when its memory_dir changes in config.toml
    let corp_root_v2 = tmp.path().join("corp-vault-v2");
    cfg.spaces.get_mut("corp").unwrap().root_dir = corp_root_v2.to_string_lossy().to_string();
    cfg.spaces.get_mut("corp").unwrap().sync.enabled = true;
    cfg.spaces.get_mut("corp").unwrap().sync.backend = "git".into();
    cfg.save(&global_home).unwrap();
    let reloaded_corp = state.registry.resolve(Some("corp"), None).unwrap();
    assert_eq!(reloaded_corp.store.home(), corp_root_v2.as_path());
    // Exercises enabled-namespace branch in run_scheduled_syncs (fails gracefully with empty git url)
    state.registry.run_scheduled_syncs().await;

    // Overlapping layout in config.toml returns HTTP 400
    cfg.spaces.get_mut("corp").unwrap().root_dir = analytics_mem.to_string_lossy().to_string();
    cfg.save(&global_home).unwrap();
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/status",
        None,
        &[("X-Kernel-Space", "corp")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Regression contract: Antigravity no-project hook (`workspacePaths: []`) MUST NOT inherit
    // plugin install dir; registers cleanly with empty cwd/repo_root and `personal` scope.
    let no_proj_input = kernel_hooks::parse_host_hook_stdin(
        kernel_hooks::HostKind::Antigravity,
        kernel_hooks::HookEventKind::SessionStart,
        r#"{"conversationId":"agy-no-project-contract","workspacePaths":[]}"#,
    );
    assert_eq!(no_proj_input.cwd, "");
    let (st, hook_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(serde_json::to_value(&no_proj_input).unwrap()),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_res["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("Active scope: `personal`"));
    let (st, st_after) = call_json(&app, Method::GET, "/api/v1/status", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let sess = st_after["active_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == "agy-no-project-contract")
        .expect("no-project session registered");
    assert_eq!(sess["cwd"], "");
    assert_eq!(sess["repo_root"], "");
    assert_eq!(sess["scope_id"], "personal");
    assert!(sess["bound_workstream_id"].is_null());
}

#[tokio::test]
async fn hook_engine_graph_connectivity_and_deep_discussion_contracts() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Memory Graph connectivity: init root + island warning + 400 invalid parent + atomic --parent/--load-next/--related + /api/v1/memories/orphans
    let (st, root_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router",
        Some(json!({
            "title": "Personal Router",
            "description": "Root conceptual router",
            "body": "Routes conceptual models",
            "scope_id": "personal",
            "layer": "abstract",
            "is_init": true,
            "freshness_profile": "conceptual"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(root_res["graph_connectivity"]["reachable_from_init"], true);
    assert!(root_res["graph_connectivity"]["warning"].is_null());
    let root_id = root_res["id"].as_str().unwrap().to_string();

    let (st, island_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.floating",
        Some(json!({
            "title": "Floating Model",
            "description": "Standalone conceptual framework",
            "body": "Detailed framework notes",
            "scope_id": "personal",
            "freshness_profile": "conceptual",
            "is_init": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(island_res["graph_connectivity"]["reachable_from_init"], false);
    assert!(island_res["graph_connectivity"]["warning"]
        .as_str()
        .unwrap()
        .contains("--parent"));

    // GET /api/v1/memories/orphans (with & without ?scope=) and /api/v1/graph/overview report the island
    let (st, orphans_res) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/orphans?scope=all",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(orphans_res["unreachable_count"], 1);
    assert_eq!(orphans_res["orphans"][0]["key"], "personal.floating");

    let (st, ov_res) = call_json(&app, Method::GET, "/api/v1/graph/overview", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov_res["unreachable_count"], 1);
    assert_eq!(ov_res["unreachable_keys"][0], "personal.floating");

    // Nonexistent parent MUST fail with HTTP 400 (never create dangling edge!)
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.floating",
        Some(json!({ "add_parents": ["nonexistent.router"] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Attach via parent ID (resolves id_to_key!) + add_load_next + add_related atomically
    let (st, attached_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.floating",
        Some(json!({
            "add_parents": [root_id],
            "add_load_next": ["personal.leaf-note"],
            "add_related": ["personal.router"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(attached_res["graph_connectivity"]["reachable_from_init"], true);
    assert!(attached_res["graph_connectivity"]["warning"].is_null());

    // Add a second island so SessionStart & DreamPacket orphan_nodes can assert it
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.second-island",
        Some(json!({
            "title": "Second Island",
            "description": "Unattached node for health checks",
            "body": "Body",
            "scope_id": "personal",
            "is_init": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Worktree SessionStart + First-Mutation Unbound Nudge (no-ws & with-ws) + --no-workstream guard + Non-destructive Stop
    let wt_empty = dir.path().join("wt-no-ws");
    fs::create_dir_all(&wt_empty).unwrap();
    let wt_empty_s = wt_empty.to_string_lossy().to_string();

    // First edit on repo with NO active workstreams (Claude host emits nudge on PostToolUse)
    let (st, post_no_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "claude-no-ws",
            "cwd": wt_empty_s,
            "scope_id": "project:acme/empty-repo",
            "touched_target": format!("{}/src/lib.rs", wt_empty_s),
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(post_no_ws["inject_context"]
        .as_str()
        .unwrap()
        .contains("No active workstream found"));
    // Second edit must NOT repeat the one-shot nudge
    let (st, post_repeat) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "claude-no-ws",
            "cwd": wt_empty_s,
            "scope_id": "project:acme/empty-repo",
            "touched_target": format!("{}/src/main.rs", wt_empty_s),
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(post_repeat["inject_context"].is_null());

    // Now test REAL git repo + sibling git worktree sharing remote `project:github.com/acme/engine`
    let wt_main = dir.path().join("wt-main");
    let wt_feature = dir.path().join("wt-feature");
    fs::create_dir_all(&wt_main).unwrap();
    let run_git = |cwd: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .current_dir(cwd)
            .args(args)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&wt_main, &["init"]);
    run_git(&wt_main, &["config", "user.email", "test@example.com"]);
    run_git(&wt_main, &["config", "user.name", "Test"]);
    run_git(
        &wt_main,
        &["remote", "add", "origin", "https://github.com/acme/engine.git"],
    );
    fs::write(wt_main.join("README.md"), "# Engine\n").unwrap();
    run_git(&wt_main, &["add", "README.md"]);
    run_git(&wt_main, &["commit", "-m", "init"]);
    run_git(
        &wt_main,
        &[
            "worktree",
            "add",
            "-b",
            "feat-hooks",
            wt_feature.to_str().unwrap(),
        ],
    );
    let wt_main_s = wt_main.to_string_lossy().to_string();
    let wt_feature_s = wt_feature.to_string_lossy().to_string();

    let (st, ws_main) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "feature-engine",
            "title": "Feature Engine",
            "goal": "Ship core engine"
        })),
        &[("X-Kernel-Cwd", &wt_main_s)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_main_id = ws_main["workstream"]["id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Finish engine hook verification",
            "workstream_id": ws_main_id,
            "priority": 1
        })),
        &[("X-Kernel-Scope", "project:github.com/acme/engine")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "P0 urgent engine blocker",
            "workstream_id": ws_main_id,
            "priority": 0
        })),
        &[("X-Kernel-Scope", "project:github.com/acme/engine")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // SessionStart from fresh sibling worktree (auto-resolves scope from shared git remote!)
    let (st, ss_wt) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx = ss_wt["inject_context"].as_str().unwrap();
    assert!(ctx.contains("Session: `agy-wt-1`"));
    assert!(ctx.contains("Active workstreams for this repo/scope"));
    assert!(ctx.contains("feature-engine"));
    assert!(ctx.contains("Finish engine hook verification"));
    assert!(ctx.contains("Unreachable memory islands: 1"));

    // First repo edit in Antigravity -> PostToolUse records touch -> PreInvocation emits one-shot unbound nudge listing `feature-engine`!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s,
            "touched_target": format!("{}/src/engine.rs", wt_feature_s),
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, pre_nudge) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pre_nudge["inject_context"]
        .as_str()
        .unwrap()
        .contains("`feature-engine`"));

    // Calling timeline --no-workstream while project edits exist MUST emit warning and NOT wipe touches!
    let (st, tml_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({
            "summary": "Personal ops note during project edit",
            "scope_id": "personal",
            "no_workstream": true
        })),
        &[("X-Session-Id", "agy-wt-1"), ("X-Kernel-Cwd", &wt_feature_s)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(tml_warn["warning"]
        .as_str()
        .unwrap()
        .contains("Project file edits remain unpersisted"));

    // First Stop emits unbound project reminder WITHOUT wiping touched_files; second Stop does not loop; new edit re-arms!
    let (st, stop1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stop1["touched_count"], 1);
    assert!(stop1["reminder"]
        .as_str()
        .unwrap()
        .contains("without a bound Workstream"));
    // Second Stop right away: touched_count is STILL 1 (non-destructive!) and reminder is None (anti-loop!)
    let (st, stop2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stop2["touched_count"], 1);
    assert!(stop2["reminder"].is_null());

    // Bind agy-wt-1 to feature-engine, edit another file, verify Stop emits the bound-workstream reminder
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "feature-engine" })),
        &[("X-Session-Id", "agy-wt-1"), ("X-Kernel-Cwd", &wt_feature_s)],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s,
            "touched_target": format!("{}/src/engine2.rs", wt_feature_s),
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, stop3) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-wt-1",
            "cwd": wt_feature_s
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(stop3["reminder"]
        .as_str()
        .unwrap()
        .contains("modified 2 item(s) since last persistence"));

    // 3. No-Project Deep Discussion + exploration ∈ [1..4] dead-zone fix + Recall→Extend + ack_sessions fallback & 0-match warning
    let (st, ack_zero) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "session_id": "nonexistent-sid", "reason": "test" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_zero["acknowledged_sessions"], 0);
    assert!(ack_zero["warning"].as_str().unwrap().contains("--session-id"));

    // SessionStart from non-project path "/" normalizes to cwd="" & scope="personal"
    let (st, ss_np) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "agy-deep-chat",
            "cwd": "/"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_np["inject_context"]
        .as_str()
        .unwrap()
        .contains("Active scope: `personal`"));

    // Record 2 exploration calls (previously trapped in the permanent exploration ∈ [1..4] dead zone!)
    for _ in 0..2 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "post_tool_use",
                "session_id": "agy-deep-chat",
                "cwd": "",
                "touched_target": "cmd:chaosfold locate",
                "touch_kind": "exploration",
                "is_read_only": false
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Recall conceptual memory via BOTH memory_locate and memory_get (with X-Kernel-Cwd: "/" no-project fallback!)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Floating Model", "scopes": ["memories"] })),
        &[("X-Kernel-Cwd", "/")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, mem_get_res) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.floating",
        None,
        &[("X-Session-Id", "agy-deep-chat")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mem_get_res["reachable_from_init"], true);

    // 2 turns totaling 2,600 chars with exploration=2 + recalled conceptual memory:
    // under strict StopNudgeMode::All, Recall→Extend Stop fires!
    let mut cfg_all = kernel_core::config::Config::load_or_default(dir.path());
    cfg_all.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_all.save(dir.path()).unwrap();
    let (st, s_turn1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-deep-chat",
            "cwd": "",
            "turn_chars": 1300
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(s_turn1["reminder"].is_null());

    let (st, s_turn2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-deep-chat",
            "cwd": "",
            "turn_chars": 1300
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let rem = s_turn2["reminder"].as_str().unwrap();
    assert!(rem.contains("Recalled conceptual memory: personal.floating"));
    assert!(rem.contains("session: `agy-deep-chat`"));

    // Ack from cwd="/" with explicit nonexistent session_id MUST return 0 + warning (never clobbering active sessions!)
    let (st, ack_miss_with_cwd) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "session_id": "missing-despite-cwd", "reason": "test" })),
        &[("X-Kernel-Cwd", "/")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_miss_with_cwd["acknowledged_sessions"], 0);
    assert!(ack_miss_with_cwd["warning"]
        .as_str()
        .unwrap()
        .contains("--session-id"));

    // Regression contract: when transcript_path is first observed on Turn 1 Stop
    // (absent on SessionStart), Turn 1 dialogue MUST be measured from offset 0 (never skipped as EOF)!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "agy-late-tp",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let late_tp = dir.path().join("late_transcript.jsonl");
    let turn1_prose = "Deep architectural discussion turn one analyzing memory graph reachability and recall loops. ".repeat(16);
    let turn2_prose = "Deep architectural discussion turn two refining worktree session binding and non-destructive stop gates. ".repeat(16);
    std::fs::write(
        &late_tp,
        format!(
            "{}\n{}\n",
            json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-19T06:00:00Z","content":"Turn 1 question"}),
            json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-19T06:00:10Z","content": turn1_prose}),
        ),
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.floating",
        None,
        &[("X-Session-Id", "agy-late-tp")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, late_stop1) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-late-tp",
            "cwd": "",
            "transcript_path": late_tp.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(late_stop1["reminder"].is_null());
    let late_sess1 = store.get_session("agy-late-tp").unwrap().unwrap();
    assert!(
        late_sess1.chat_chars_since_persist >= 1200,
        "Turn 1 dialogue must not be swallowed when transcript_path first appears on Stop (got {})",
        late_sess1.chat_chars_since_persist
    );
    // Append Turn 2 -> total >= 2500 chars with recalled conceptual memory -> Recall→Extend Stop FIRES!
    let mut existing_tp = std::fs::read_to_string(&late_tp).unwrap();
    existing_tp.push_str(&format!(
        "{}\n{}\n",
        json!({"step_index":2,"type":"USER_INPUT","created_at":"2026-01-19T06:01:00Z","content":"Turn 2 question"}),
        json!({"step_index":3,"type":"PLANNER_RESPONSE","created_at":"2026-01-19T06:01:10Z","content": turn2_prose}),
    ));
    std::fs::write(&late_tp, existing_tp).unwrap();
    let (st, late_stop2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "agy-late-tp",
            "cwd": "",
            "transcript_path": late_tp.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(late_stop2["reminder"]
        .as_str()
        .unwrap()
        .contains("Recalled conceptual memory: personal.floating"));

    // Ack targeting ONLY `agy-late-tp` from cwd="/" MUST return 1 and NOT touch `agy-deep-chat`!
    let (st, ack_one) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "session_id": "agy-late-tp", "reason": "single target" })),
        &[("X-Kernel-Cwd", "/")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ack_one["acknowledged_sessions"], 1);

    // Ack from cwd="/" (no --session-id) still matches active personal no-project sessions!
    let (st, ack_ok) = call_json(
        &app,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "reason": "done" })),
        &[("X-Kernel-Cwd", "/")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ack_ok["acknowledged_sessions"].as_u64().unwrap() >= 1);
    assert!(ack_ok.get("warning").is_none());

    // 4. DreamPacket surfaces enriched deep-discussion unpersisted_sessions + orphan_nodes
    let deep_file = dir.path().join("dream_deep.jsonl");
    let big_prose = "Structured system reliability framework balancing capacity budgets, failover margins, and rollout rollback checkpoints. ".repeat(35);
    std::fs::write(
        &deep_file,
        format!(
            "{}\n{}\n",
            json!({"role":"user","timestamp":"2026-01-19T06:00:00Z","content":"Let us refine our capacity budgeting framework."}),
            json!({"role":"assistant","timestamp":"2026-01-19T06:01:00Z","content": big_prose}),
        ),
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": deep_file.to_string_lossy(),
            "host": "generic",
            "session_id": "agy-deep-chat",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, dream_prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let gather = &dream_prep["packet"]["gather"];
    assert_eq!(gather["unpersisted_sessions"][0]["session_id"], "agy-deep-chat");
    assert_eq!(gather["unpersisted_sessions"][0]["deep_discussion"], true);
    assert!(gather["unpersisted_sessions"][0]["total_chars"].as_i64().unwrap() >= 3500);
    assert!(gather["unpersisted_sessions"][0]["first_user_preview"]
        .as_str()
        .unwrap()
        .contains("capacity budgeting"));
    assert_eq!(gather["orphan_nodes"][0]["key"], "personal.second-island");
}

#[tokio::test]
async fn contract_14_corp_wildcard_namespace_opendal_cp_dp_encrypted_sync_and_github_transcript_isolation(
) {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, OpenDalSyncConfig, SpaceConfig, SyncConfig,
        SyncEncryptionMode, TranscriptEncryptionMode,
    };
    use kernel_sync::crypto::{generate_key_bytes, write_key_file};

    let tmp = tempdir().unwrap();
    let bucket_cp = tmp.path().join("tx-s3-bucket/control-plane");
    let bucket_dp = tmp.path().join("tx-s3-bucket/data-plane");
    std::fs::create_dir_all(&bucket_cp).unwrap();
    std::fs::create_dir_all(&bucket_dp).unwrap();

    // Create two real git repositories: one GitHub, one *git.corp.example* subdomain
    let github_repo = tmp.path().join("github-app");
    let corp_repo = tmp.path().join("corp-internal-svc");
    let corp_legacy_repo = tmp.path().join("corp-legacy-svc");
    for (dir, remote) in [
        (&github_repo, "https://github.com/org/public-app.git"),
        (&corp_repo, "git@mirror.git.corp.example:dept/internal-svc.git"),
        (&corp_legacy_repo, "https://git.corp.example/dept/legacy-svc.git"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        let st = std::process::Command::new("git")
            .current_dir(dir)
            .args(["init", "-q"])
            .status()
            .unwrap();
        assert!(st.success());
        let st = std::process::Command::new("git")
            .current_dir(dir)
            .args(["remote", "add", "origin", remote])
            .status()
            .unwrap();
        assert!(st.success());
    }

    // Replica A setup with shared ~/.chaosfold/sync.key equivalent
    let home_a = tmp.path().join("home-a");
    std::fs::create_dir_all(&home_a).unwrap();
    let shared_key_file = home_a.join("sync.key");
    let key = generate_key_bytes();
    write_key_file(&shared_key_file, &key, false).unwrap();

    let make_cfg = |ns_root: &std::path::Path, key_path: &std::path::Path| {
        let mut cfg = Config::default();
        let mut mounts = std::collections::BTreeMap::new();
        mounts.insert(
            "work_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_dp.to_string_lossy().to_string(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.spaces.insert(
            "corp-work".into(),
            SpaceConfig {
                label: "Corp Work".into(),
                git_remotes: vec!["*git.corp.example*".into()],
                root_dir: ns_root.to_string_lossy().to_string(),
                mounts,
                sync: SyncConfig {
                    enabled: true,
                    backend: "opendal".into(),
                    interval_secs: 60,
                    encryption: SyncEncryptionMode::XChaCha20Poly1305,
                    key_file: key_path.to_string_lossy().to_string(),
                    opendal: OpenDalSyncConfig {
                        mount_name: "work_store".into(),
                        provider: "fs".into(),
                        root: bucket_cp.to_string_lossy().to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                data_plane: DataPlaneConfig {
                    mode: "opendal".into(),
                    mount_name: "work_store".into(),
                    root: bucket_dp.to_string_lossy().to_string(),
                    sync_transcripts: true,
                    transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
                    sync_tables: true,
                    encrypt_tables: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg
    };

    let ns_a_root = home_a.join("namespaces/corp-work");
    make_cfg(&ns_a_root, &shared_key_file).save(&home_a).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    // Pre-seed a historical session in default's sessions table BEFORE session_routes knew about it
    // (simulating an older *git.corp.example* chat whose cwd was recorded in default.sessions)
    store_a
        .upsert_session(
            "conv-corp-legacy",
            "antigravity",
            &corp_legacy_repo.to_string_lossy(),
            &corp_legacy_repo.to_string_lossy(),
            "personal",
        )
        .unwrap();

    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // Prepare Antigravity brain dir with 4 transcripts:
    // 1. conv-github (GitHub repo — MUST NEVER enter corp-work!)
    // 2. conv-corp-live (*git.corp.example* subdomain repo — MUST enter corp-work!)
    // 3. conv-corp-legacy (historical git.corp.example repo in default.sessions — MUST enter corp-work!)
    // 4. conv-unattributed (no hook ever ran — MUST NEVER enter corp-work!)
    let brain_dir = tmp.path().join("brain");
    let write_brain_tx = |cid: &str, text: &str| -> std::path::PathBuf {
        let p = brain_dir
            .join(cid)
            .join(".system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(
            &p,
            format!(
                "{}\n{}\n",
                json!({"step_index":0,"type":"USER_INPUT","created_at":"2026-01-19T08:00:00Z","content": text}),
                json!({"step_index":1,"type":"PLANNER_RESPONSE","created_at":"2026-01-19T08:00:05Z","content":"Ack."}),
            ),
        )
        .unwrap();
        p
    };
    let tx_github = write_brain_tx("conv-github", "GitHub open-source secret-free chat");
    let corp_live = write_brain_tx("conv-corp-live", "CORP internal architecture chat");
    let _corp_legacy = write_brain_tx("conv-corp-legacy", "CORP legacy service migration chat");
    let _tx_unattr = write_brain_tx("conv-unattributed", "Personal unattributed chat");

    // Fire SessionStart hook for conv-github in github_repo -> routes to default
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-github",
            "cwd": github_repo.to_string_lossy(),
            "transcript_path": tx_github.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &github_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Simulate conv-github later touching corp_repo in a Stop hook: sticky session route + bg guard
    // MUST block conv-github from ever being ingested into corp-work!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-github",
            "cwd": corp_repo.to_string_lossy(),
            "transcript_path": tx_github.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &corp_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Fire SessionStart + Stop hook for conv-corp-live in corp_repo -> routes to corp-work
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-corp-live",
            "cwd": corp_repo.to_string_lossy(),
            "transcript_path": corp_live.to_string_lossy()
        })),
        &[("X-Kernel-Cwd", &corp_repo.to_string_lossy())],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Run sync-local on corp-work across the entire Antigravity brain directory
    let (st, sync_local_res) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({ "brain_dir": brain_dir.to_string_lossy() })),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_local_res["ingested_sessions"].as_u64().unwrap() >= 1);

    // Verify corp-work ONLY has conv-corp-live and conv-corp-legacy — NEVER conv-github or conv-unattributed!
    let corp_state = state_a
        .registry
        .resolve(Some("corp-work"), None)
        .unwrap();
    let (corp_sessions, _) = corp_state
        .store
        .list_transcript_sessions(None, None, false, 50, 0)
        .unwrap();
    let corp_ids: Vec<&str> = corp_sessions.iter().map(|s| s.session_id.as_str()).collect();
    assert!(corp_ids.contains(&"conv-corp-live"));
    assert!(corp_ids.contains(&"conv-corp-legacy"));
    assert!(!corp_ids.contains(&"conv-github"));
    assert!(!corp_ids.contains(&"conv-unattributed"));
    // Legacy CORP session preserved its fallback cwd via registry.session_cwd(), and live route cwd resolves too
    let legacy_row = corp_sessions
        .iter()
        .find(|s| s.session_id == "conv-corp-legacy")
        .unwrap();
    assert!(!legacy_row.cwd.is_empty());
    assert!(state_a.registry.session_cwd("conv-corp-live").is_some());

    // Verify /api/v1/sync/status displays OpenDAL target URL & mount branch
    let (st, sync_st) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/sync/status",
        None,
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sync_st["backend"], "opendal");
    assert_eq!(sync_st["branch"], "work_store");
    assert_eq!(sync_st["encryption"], "xchacha20poly1305");

    // Run scheduled background sync -> automatically pushes BOTH encrypted Control Plane & Data Plane!
    state_a.registry.run_scheduled_syncs().await;
    // Second scheduled run with zero delta exercises no-op changed==0 path; also exercise data-plane-only schedule
    state_a.registry.run_scheduled_syncs().await;
    let mut dp_only_cfg = Config::load_or_default(&home_a);
    dp_only_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .sync
        .enabled = false;
    dp_only_cfg.save(&home_a).unwrap();
    state_a.registry.run_scheduled_syncs().await;
    // Exercise graceful non-fatal handling when scheduled data_plane sync encounters bad mount
    dp_only_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .data_plane
        .mount_name = "missing_mount".into();
    dp_only_cfg.save(&home_a).unwrap();
    state_a.registry.run_scheduled_syncs().await;
    make_cfg(&ns_a_root, &shared_key_file).save(&home_a).unwrap();

    // Also verify empty-namespaces fallback in owner_space_for_session
    let home_empty_ns = tmp.path().join("home-empty-ns");
    let st_empty = AppState::new(Arc::new(Store::open(&home_empty_ns).unwrap()), 0).unwrap();
    st_empty
        .registry
        .record_session_route("s-def", "default", &github_repo.to_string_lossy());
    assert_eq!(
        st_empty
            .registry
            .owner_space_for_session("s-def")
            .as_deref(),
        Some("default")
    );

    // Inspect bucket: zero GitHub files, all transcript & segment objects XChaCha20-Poly1305 encrypted!
    assert!(bucket_cp.join("meta/manifest.json").is_file());
    assert!(bucket_dp.join("transcripts/conv-corp-live").is_dir());
    assert!(bucket_dp.join("transcripts/conv-corp-legacy").is_dir());
    assert!(!bucket_dp.join("transcripts/conv-github").exists());
    assert!(!bucket_dp.join("transcripts/conv-unattributed").exists());
    let live_chunks: Vec<_> = std::fs::read_dir(bucket_dp.join("transcripts/conv-corp-live"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert_eq!(live_chunks.len(), 1);
    let dp_wire = std::fs::read(live_chunks[0].path()).unwrap();
    assert_eq!(&dp_wire[..8], b"KENC01\0\0");

    // Spin up Replica B with the same shared sync.key & OpenDAL bucket -> scheduled sync pulls & hydrates!
    let home_b = tmp.path().join("home-b");
    std::fs::create_dir_all(&home_b).unwrap();
    let ns_b_root = home_b.join("namespaces/corp-work");
    make_cfg(&ns_b_root, &shared_key_file).save(&home_b).unwrap();
    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b, 0).unwrap();
    state_b.registry.run_scheduled_syncs().await;

    let corp_state_b = state_b
        .registry
        .resolve(Some("corp-work"), None)
        .unwrap();
    let turns_b = corp_state_b
        .store
        .read_transcript_turns("conv-corp-live", 0, 20)
        .unwrap();
    assert_eq!(turns_b.len(), 2);
    assert!(turns_b[0].content.contains("CORP internal architecture chat"));
    assert!(corp_state_b
        .store
        .read_transcript_turns("conv-github", 0, 20)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn contract_15_post_persist_cooldown_reset_written_memory_anchor_and_retraction_guard() {
    use std::io::Write;

    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let tx_file = tmp.path().join("conv-reversal.jsonl");
    std::fs::write(&tx_file, "").unwrap();

    // 1. SessionStart in no-project personal discussion mode
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let append_lines = |lines: &[Value]| {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&tx_file)
            .unwrap();
        for l in lines {
            writeln!(f, "{}", l).unwrap();
        }
    };

    // 2. Under [hooks] stop_nudge = "all", two high-density discussion turns (>=4000 chars)
    // trigger initial Stop nudge & set cooldown_until = 2 + 5 = 7
    let mut cfg_c15 = kernel_core::config::Config::load_or_default(&home);
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_c15.save(&home).unwrap();
    let big_reply = "A".repeat(2200);
    for i in 1..=2 {
        append_lines(&[
            json!({"role": "user", "content": format!("Strategy turn {}", i)}),
            json!({"role": "assistant", "content": big_reply}),
        ]);
        let (st, hook_res) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "conv-reversal",
                "cwd": "",
                "transcript_path": tx_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if i == 2 {
            assert!(hook_res["reminder"].as_str().is_some());
        }
    }
    assert_eq!(
        store
            .get_session("conv-reversal")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        7
    );

    // 3. Agent responds to Stop nudge by writing an init router + leaf memory via PUT /api/v1/memories/{key}
    for (k, is_init, parent) in [
        ("personal.arch-router", true, vec![]),
        (
            "personal.arch.realtime-transport",
            false,
            vec!["personal.arch-router"],
        ),
    ] {
        let (st, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{}", k),
            Some(json!({
                "title": k,
                "description": "Transport & realtime sync model",
                "body": "Use short-polling HTTP for live workbench updates.",
                "scope_id": "personal",
                "freshness_profile": "conceptual",
                "is_init": is_init,
                "add_parents": parent
            })),
            &[("X-Session-Id", "conv-reversal")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Archived memory upsert does NOT pollute session's recalled_conceptual_keys
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.arch.old-draft",
        Some(json!({
            "title": "Old draft",
            "status": "archived",
            "scope_id": "personal"
        })),
        &[("X-Session-Id", "conv-reversal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Verify cooldown reset + written memory anchor: cooldown_until was reset to 0 AND written keys stay anchored!
    let sess_after_write = store.get_session("conv-reversal").unwrap().unwrap();
    assert_eq!(sess_after_write.chat_nudge_cooldown_until, 0);
    assert!(sess_after_write
        .recalled_conceptual_keys
        .contains(&"personal.arch.realtime-transport".to_string()));

    // 4. Same-turn trailing assistant reply containing retraction text (after mid-turn memory_upsert,
    // with NO new user prompt) MUST NOT false-positive block!
    append_lines(&[json!({
        "role": "assistant",
        "content": "I retract my earlier draft note; the converged takeaway is already saved in memory."
    })]);
    let (st, same_turn_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(same_turn_stop["reminder"].is_null());

    // 5. Switch back to default StopNudgeMode::EditsOnly and confirm explicit retraction STILL blocks!
    // Even on a single short turn (<800 chars), Stop hook immediately blocks and names the touched memory!
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    cfg_c15.save(&home).unwrap();
    append_lines(&[
        json!({"role": "user", "content": "Isn't short polling too costly for live state sync?"}),
        json!({"role": "assistant", "content": "Agreed — I retract my earlier advice on short polling; use SSE push instead."}),
    ]);
    let (st, rev_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "conv-reversal",
            "cwd": "",
            "transcript_path": tx_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let reason = rev_stop["reminder"]
        .as_str()
        .expect("retraction Stop reminder");
    assert!(reason.contains("retraction/revision"));
    assert!(reason.contains("personal.arch.realtime-transport"));

    // 6. Agent patches the contradicted memory -> resets cooldown_until to 0 again, so under
    // StopNudgeMode::All a subsequent 2-turn >=2500-char deep discussion is NOT muted by stale cooldown!
    cfg_c15.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_c15.save(&home).unwrap();
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.arch.realtime-transport",
        Some(json!({
            "body": "Updated: Use SSE streaming instead of short-polling.",
            "scope_id": "personal",
            "freshness_profile": "conceptual"
        })),
        &[("X-Session-Id", "conv-reversal")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let med_reply = "B".repeat(1300);
    for i in 1..=2 {
        append_lines(&[
            json!({"role": "user", "content": format!("Follow-up deep dive {}", i)}),
            json!({"role": "assistant", "content": med_reply}),
        ]);
        let (st, follow_stop) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": "antigravity",
                "event": "stop",
                "session_id": "conv-reversal",
                "cwd": "",
                "transcript_path": tx_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        if i == 2 {
            assert!(follow_stop["reminder"].as_str().is_some());
        }
    }
}

#[tokio::test]
async fn e2e_codex_and_claude_layer0_sync_and_namespace_isolation() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, OpenDalSyncConfig, SpaceConfig, SyncConfig,
        SyncEncryptionMode, TranscriptEncryptionMode,
    };

    // 1. Unit-verify Codex & Claude directory resolvers across override, CODEX_HOME, HOME, and None
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(
            Some(" /custom/codex "),
            Some("/ch"),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/codex")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(
            Some("  "),
            Some(" /custom/ch "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/ch/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(None, Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.codex/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_codex_sessions_dir(None, None, None),
        std::path::PathBuf::from("./.codex/sessions")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(
            Some(" /custom/claude "),
            Some("/ignored"),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/claude")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(
            Some(" "),
            Some(" /custom/claude-cfg "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/claude-cfg/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(None, Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.claude/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_claude_projects_dir(None, None, None),
        std::path::PathBuf::from("./.claude/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(
            Some(" /custom/cursor "),
            Some("/h")
        ),
        std::path::PathBuf::from("/custom/cursor")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(Some(" "), Some("/h")),
        std::path::PathBuf::from("/h/.cursor/projects")
    );
    assert_eq!(
        kernel_daemon::daily_handlers::resolve_cursor_projects_dir(None, None),
        std::path::PathBuf::from("./.cursor/projects")
    );

    // 2. Two-replica setup (Replica A -> S3 bucket -> Replica B) with default + strict corp-work
    let tmp = tempfile::tempdir().unwrap();
    let bucket_def_cp = tmp.path().join("s3-def/cp");
    let bucket_def_dp = tmp.path().join("s3-def/dp");
    let bucket_corp_cp = tmp.path().join("s3-corp/cp");
    let bucket_corp_dp = tmp.path().join("s3-corp/dp");
    for d in [&bucket_def_cp, &bucket_def_dp, &bucket_corp_cp, &bucket_corp_dp] {
        std::fs::create_dir_all(d).unwrap();
    }

    let corp_live_repo = tmp.path().join("repos/corp-live");
    let pub_live_repo = tmp.path().join("repos/pub-live");
    for (dir, remote) in [
        (&corp_live_repo, "git@git.corp.example:team/internal.git"),
        (&pub_live_repo, "https://github.com/org/public.git"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir)
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["remote", "add", "origin", remote])
            .current_dir(dir)
            .status()
            .unwrap();
    }

    let key_file = tmp.path().join("shared.key");
    let key_bytes = kernel_sync::crypto::generate_key_bytes();
    kernel_sync::crypto::write_key_file(&key_file, &key_bytes, false).unwrap();

    let make_cfg = |ns_root: &std::path::Path| -> Config {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "personal_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_def_dp.to_string_lossy().to_string(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.sync = SyncConfig {
            enabled: true,
            backend: "opendal".into(),
            interval_secs: 60,
            encryption: SyncEncryptionMode::XChaCha20Poly1305,
            key_file: key_file.to_string_lossy().to_string(),
            opendal: OpenDalSyncConfig {
                mount_name: "personal_store".into(),
                provider: "fs".into(),
                root: bucket_def_cp.to_string_lossy().to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_store".into(),
            root: bucket_def_dp.to_string_lossy().to_string(),
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            sync_tables: true,
            ..Default::default()
        };

        let mut corp_mounts = std::collections::BTreeMap::new();
        corp_mounts.insert(
            "corp_store".into(),
            MountConfig {
                backend: "fs".into(),
                root: bucket_corp_dp.to_string_lossy().to_string(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.spaces.insert(
            "corp-work".into(),
            SpaceConfig {
                label: "Corp Work".into(),
                git_remotes: vec!["*git.corp.example*".into()],
                root_dir: ns_root.to_string_lossy().to_string(),
                mounts: corp_mounts,
                sync: SyncConfig {
                    enabled: true,
                    backend: "opendal".into(),
                    encryption: SyncEncryptionMode::XChaCha20Poly1305,
                    key_file: key_file.to_string_lossy().to_string(),
                    opendal: OpenDalSyncConfig {
                        mount_name: "corp_store".into(),
                        provider: "fs".into(),
                        root: bucket_corp_cp.to_string_lossy().to_string(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
                data_plane: DataPlaneConfig {
                    mode: "opendal".into(),
                    mount_name: "corp_store".into(),
                    root: bucket_corp_dp.to_string_lossy().to_string(),
                    sync_transcripts: true,
                    transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
                    sync_tables: true,
                    encrypt_tables: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        cfg
    };

    let home_a = tmp.path().join("mac-a-chaosfold");
    let home_b = tmp.path().join("mac-b-chaosfold");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&home_b).unwrap();
    make_cfg(&home_a.join("ns/corp")).save(&home_a).unwrap();
    make_cfg(&home_b.join("ns/corp")).save(&home_b).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    let state_a = AppState::new(store_a, 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b, 0).unwrap();
    let app_b = build_router(state_b, false);

    // 3. Populate fake user HOME for Mac A containing Codex & Claude transcripts
    let fake_user_home = tmp.path().join("fake-user-home");
    let codex_day_dir = fake_user_home.join(".codex/sessions/2026/01/20");
    let claude_pub_dir = fake_user_home.join(".claude/projects/-Users-dev-pub");
    let claude_corp_dir = fake_user_home.join(".claude/projects/-Users-dev-corp");
    std::fs::create_dir_all(&codex_day_dir).unwrap();
    std::fs::create_dir_all(&claude_pub_dir).unwrap();
    std::fs::create_dir_all(&claude_corp_dir).unwrap();
    // Non-jsonl file should be ignored cleanly
    std::fs::write(codex_day_dir.join("notes.txt"), "ignore me").unwrap();

    // Codex public architecture comparison in a DELETED directory (still has github repository_url + synthetic AGENTS.md frame)
    let cdx_pub_file =
        codex_day_dir.join("rollout-2026-01-16T06-27-00-cdx-pub-arch.jsonl");
    std::fs::write(
        &cdx_pub_file,
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({
                "type": "session_meta",
                "payload": {
                    "session_id": "cdx-pub-arch",
                    "cwd": "/deleted/demo-app",
                    "git": { "repository_url": "https://github.com/example/demo-app.git" }
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /deleted/demo-app\n\n<INSTRUCTIONS>\nalways obey"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 2,
                "timestamp": "2026-01-16T06:28:00Z",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Compare EngineA, EngineB, and EngineC storage architecture differences"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 3,
                "timestamp": "2026-01-16T06:29:00Z",
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "EngineA focuses on Append-Only Logs, EngineB on column segments, and EngineC on snapshot checkpoints."}]
                }
            }),
        ),
    )
    .unwrap();

    // Codex internal *git.corp.example* session in a DELETED directory -> MUST route strictly to corp-work!
    let cdx_corp_file = codex_day_dir.join("rollout-2026-01-20T06-30-00-cdx-corp-secret.jsonl");
    std::fs::write(
        &cdx_corp_file,
        format!(
            "{}\n{}\n{}\n",
            json!({
                "type": "session_meta",
                "payload": {
                    "id": "cdx-corp-secret",
                    "cwd": "/deleted/corp/DemoWorkerSvc",
                    "git": { "repository_url": "git@git.corp.example:demo-user/DemoWorkerSvc.git" }
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Audit internal gateway cluster configuration"}]
                }
            }),
            json!({
                "type": "response_item",
                "ordinal": 2,
                "payload": {
                    "type": "message",
                    "role": "assistant",
                    "phase": "final_answer",
                    "content": [{"type": "output_text", "text": "Verified internal gateway node health status."}]
                }
            }),
        ),
    )
    .unwrap();

    // Codex fallback filename stem (rollout without session_id + non-rollout bare stem + malformed first line)
    let cdx_fallback_file =
        codex_day_dir.join("rollout-2026-01-20T06-35-00-cdx-stem-fallback.jsonl");
    std::fs::write(
        &cdx_fallback_file,
        format!(
            "not-json\n{}\n{}\n",
            json!({"type": "session_meta", "payload": {}}),
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Fallback stem user turn"}]
                }
            }),
        ),
    )
    .unwrap();
    let cdx_bare_file = codex_day_dir.join("bare-codex.jsonl");
    std::fs::write(
        &cdx_bare_file,
        format!(
            "{}\n",
            json!({
                "type": "response_item",
                "ordinal": 1,
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [{"type": "input_text", "text": "Bare codex turn"}]
                }
            }),
        ),
    )
    .unwrap();

    // Claude Code public vs *git.corp.example* transcripts
    std::fs::write(
        claude_pub_dir.join("claude-pub-1.jsonl"),
        format!(
            "not-json\n{}\n{}\n{}\n",
            json!({ "type": "system", "sessionId": "claude-pub-1" }),
            json!({
                "type": "user",
                "sessionId": "claude-pub-1",
                "cwd": pub_live_repo.to_string_lossy(),
                "message": { "role": "user", "content": "Claude public question" }
            }),
            json!({
                "type": "assistant",
                "sessionId": "claude-pub-1",
                "message": { "role": "assistant", "content": [{"type": "text", "text": "Claude public answer"}] }
            }),
        ),
    )
    .unwrap();
    std::fs::write(
        claude_corp_dir.join("claude-corp-stem.jsonl"),
        format!(
            "{}\n{}\n",
            json!({
                "type": "user",
                "cwd": corp_live_repo.to_string_lossy(),
                "message": { "role": "user", "content": "Claude internal corp question" }
            }),
            json!({
                "type": "assistant",
                "message": { "role": "assistant", "content": [{"type": "text", "text": "Claude internal corp answer"}] }
            }),
        ),
    )
    .unwrap();

    // 4. Populate Cursor transcripts (empty-window, terminals cwd, hyphenated git.corp.example slug, & Shell working_directory)
    let cursor_root = fake_user_home.join(".cursor/projects");
    std::fs::create_dir_all(&cursor_root).unwrap();
    std::fs::write(cursor_root.join(".agent-data-cleanup-2025-12-26"), "x").unwrap();
    std::fs::create_dir_all(cursor_root.join("no-transcripts-proj/canvases")).unwrap();

    // 4a. empty-window with nested subagents/ ignored -> default space
    let cur_empty = cursor_root.join("empty-window/agent-transcripts/cur-empty-1");
    std::fs::create_dir_all(cur_empty.join("subagents")).unwrap();
    std::fs::write(
        cur_empty.join("subagents/cur-sub-ignored.jsonl"),
        format!(
            "{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>sub</user_query>"}]}})
        ),
    )
    .unwrap();
    std::fs::write(
        cur_empty.join("cur-empty-1.jsonl"),
        format!(
            "not-json\n{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<timestamp>Wed</timestamp>\n<user_query>\nCursor empty window note\n</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor empty window reply."}]}}),
        ),
    )
    .unwrap();

    // 4b. Cursor public project resolved via terminals/*.txt cwd frontmatter -> default space
    let cur_pub_proj = cursor_root.join("pub-custom-slug");
    std::fs::create_dir_all(cur_pub_proj.join("terminals/sub")).unwrap();
    std::fs::write(cur_pub_proj.join("terminals/0.txt"), "---\npid: 1\ncwd: \"\"\n---\n").unwrap();
    std::fs::write(
        cur_pub_proj.join("terminals/1.txt"),
        format!("---\npid: 2\ncwd: \"{}\"\n---\n", pub_live_repo.to_string_lossy()),
    )
    .unwrap();
    let cur_pub_at = cur_pub_proj.join("agent-transcripts/cur-pub-term");
    std::fs::create_dir_all(&cur_pub_at).unwrap();
    std::fs::write(
        cur_pub_at.join("cur-pub-term.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor public repo question</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor public repo answer."}]}}),
        ),
    )
    .unwrap();

    // 4c. Cursor internal *git.corp.example* repo resolved via hyphenated existing slug (`corp-live`) -> corp-work!
    let corp_slug = corp_live_repo
        .to_string_lossy()
        .trim_start_matches('/')
        .replace('/', "-");
    let cur_corp_slug_at = cursor_root.join(&corp_slug).join("agent-transcripts/cur-corp-slug");
    std::fs::create_dir_all(&cur_corp_slug_at).unwrap();
    std::fs::write(
        cur_corp_slug_at.join("cur-corp-slug.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor internal corp slug</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [{"type": "text", "text": "Cursor internal corp slug answer."}]}}),
        ),
    )
    .unwrap();

    // 4d. Cursor numeric slug (`1700000000000`) resolved via Shell tool_use working_directory -> corp-work!
    let cur_corp_wd_at = cursor_root.join("1700000000000/agent-transcripts");
    std::fs::create_dir_all(&cur_corp_wd_at).unwrap();
    std::fs::write(
        cur_corp_wd_at.join("cur-corp-wd.jsonl"),
        format!(
            "{}\n{}\n",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Cursor internal corp shell</user_query>"}]}}),
            json!({"role": "assistant", "message": {"content": [
                {"type": "text", "text": "Checked internal repo."},
                {"type": "tool_use", "name": "Shell", "input": {"command": "git status", "working_directory": corp_live_repo.to_string_lossy()}}
            ]}}),
        ),
    )
    .unwrap();

    // Also verify Cursor live hook SessionStart + PostToolUse mid-session nudge via /api/v1/hooks
    let (st_cur_start, cur_start_out) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "session_start",
            "session_id": "cur-live-hook-1",
            "cwd": pub_live_repo.to_string_lossy(),
        })),
        &[],
    )
    .await;
    assert_eq!(st_cur_start, StatusCode::OK);
    assert!(cur_start_out["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("- CLI workflow:"));
    let (st_cur_post, cur_post_out) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "post_tool_use",
            "session_id": "cur-live-hook-1",
            "cwd": pub_live_repo.to_string_lossy(),
            "tool_name": "Write",
            "touched_target": "src/new_feature.rs",
            "touch_kind": "mutation",
            "is_read_only": false,
        })),
        &[],
    )
    .await;
    assert_eq!(st_cur_post, StatusCode::OK);
    assert!(cur_post_out["inject_context"]
        .as_str()
        .unwrap_or("")
        .contains("First repo file edit detected without a bound Workstream"));

    // 4e. sync-local on corp-work MUST ingest ONLY cdx-corp-secret + claude-corp-stem + cur-corp-slug + cur-corp-wd (4 of 10)
    let (st, corp_sync) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "codex_sessions_dir": fake_user_home.join(".codex/sessions").to_string_lossy(),
            "claude_projects_dir": fake_user_home.join(".claude/projects").to_string_lossy(),
            "cursor_projects_dir": cursor_root.to_string_lossy(),
        })),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(corp_sync["scanned"], 10);
    assert_eq!(corp_sync["ingested_sessions"], 4);
    assert_eq!(corp_sync["skipped"], 6);

    // Non-existent codex_sessions_dir & cursor_projects_dir are handled gracefully with scanned == 0
    let (st_missing, missing_sync) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "codex_sessions_dir": tmp.path().join("no-such-codex-dir").to_string_lossy(),
            "cursor_projects_dir": tmp.path().join("no-such-cursor-dir").to_string_lossy(),
        })),
        &[],
    )
    .await;
    assert_eq!(st_missing, StatusCode::OK);
    assert_eq!(missing_sync["scanned"], 0);

    // 5. Default sync-local with NO overrides (using fake HOME) scans Antigravity + Codex + Claude + Cursor
    // and ingests ONLY the 6 non-corp transcripts, strictly skipping the 4 corp sessions!
    let def_sync = kernel_daemon::daily_handlers::run_sync_local_transcripts(
        &state_a,
        &axum::http::HeaderMap::new(),
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody::default(),
        Some(fake_user_home.to_string_lossy().as_ref()),
        None,
        None,
    );
    assert_eq!(def_sync["scanned"], 10);
    assert_eq!(def_sync["ingested_sessions"], 6);
    assert_eq!(def_sync["skipped"], 4);

    // 6. Single `POST /api/v1/sync/now` on Mac A pushes Control Plane ops AND encrypted Layer 0 chunks;
    //    Single `POST /api/v1/sync/now` on Mac B pulls Control Plane ops AND hydrates Layer 0 turns!
    let (st, sync_a) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_a["data_plane"]["transcripts_pushed"].as_u64().unwrap_or(0) >= 4);

    let (st, sync_b) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(sync_b["data_plane"]["transcripts_hydrated"].as_u64().unwrap_or(0) >= 4);

    // Node B reads decrypted Codex architecture comparison session with synthetic AGENTS.md stripped!
    let (st, read_b) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/cdx-pub-arch",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let turns = read_b["turns"].as_array().expect("turns array");
    assert_eq!(turns.len(), 2);
    assert!(turns[0]["content"]
        .as_str()
        .unwrap_or("")
        .contains("Compare EngineA"));
    assert!(turns[1]["content"]
        .as_str()
        .unwrap_or("")
        .contains("Append-Only Logs"));

    // Confirm cdx-corp-secret & cur-corp-slug NEVER leaked to Mac B's default store, while cur-pub-term DID sync!
    let (st_cur_pub, read_cur_pub) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/cur-pub-term",
        None,
        &[],
    )
    .await;
    assert_eq!(st_cur_pub, StatusCode::OK);
    assert_eq!(read_cur_pub["session"]["host"], "cursor");
    assert_eq!(
        read_cur_pub["turns"][0]["content"],
        "Cursor public repo question"
    );

    for secret_sid in ["cdx-corp-secret", "cur-corp-slug", "cur-corp-wd"] {
        let (st_leak, _) = call_json(
            &app_b,
            Method::GET,
            &format!("/api/v1/transcripts/{}", secret_sid),
            None,
            &[],
        )
        .await;
        assert_eq!(st_leak, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn memory_activation_piggyback_ranking_dream_and_two_replica_sync_convergence() {
    use kernel_core::config::{Config, OpenDalSyncConfig, SyncConfig, SyncEncryptionMode};

    let tmp = tempdir().unwrap();
    let cp_bucket = tmp.path().join("cp-sync-bucket");
    std::fs::create_dir_all(&cp_bucket).unwrap();

    let make_sync_cfg = || {
        let mut cfg = Config::default();
        cfg.sync = SyncConfig {
            enabled: true,
            backend: "opendal".into(),
            encryption: SyncEncryptionMode::None,
            opendal: OpenDalSyncConfig {
                provider: "fs".into(),
                root: cp_bucket.to_string_lossy().to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        cfg
    };

    let home_a = tmp.path().join("rep-a");
    let home_b = tmp.path().join("rep-b");
    std::fs::create_dir_all(&home_a).unwrap();
    std::fs::create_dir_all(&home_b).unwrap();
    make_sync_cfg().save(&home_a).unwrap();
    make_sync_cfg().save(&home_b).unwrap();

    let store_a = Arc::new(Store::open(&home_a).unwrap());
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    let store_b = Arc::new(Store::open(&home_b).unwrap());
    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    // 1. Seed graph on Replica A: init router -> level-1 router -> 2 level-2 leaf memories + 1 file-anchored landmine
    for (key, title, is_init, parents, files) in [
        ("analytics.root", "Analytics Root", true, vec![], vec![]),
        ("analytics.mid", "Analytics Mid Router", false, vec!["analytics.root"], vec![]),
        (
            "analytics.cold-alpha",
            "Simulation Execution Rule Alpha",
            false,
            vec!["analytics.mid"],
            vec![],
        ),
        (
            "analytics.hot-zeta",
            "Simulation Execution Rule Zeta",
            false,
            vec!["analytics.mid"],
            vec![],
        ),
        (
            "analytics.file-landmine",
            "Loader Landmine Guard",
            false,
            vec!["analytics.mid"],
            vec!["src/simulation/loader.py"],
        ),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::PUT,
            &format!("/api/v1/memories/{}", key),
            Some(json!({
                "title": title,
                "layer": if is_init || key == "analytics.mid" { "abstract" } else { "detailed" },
                "status": "active",
                "is_init": is_init,
                "freshness_profile": "conceptual",
                "description": format!("{} shared simulation execution policy", title),
                "body": format!("# {}\nShared simulation execution policy.", title),
                "add_parents": parents,
                "add_related_files": files,
                "scope_id": "personal"
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // Bare init_set navigate must NOT append noisy RecallTraceUpsert ops
    let traces_before = store_a.list_recall_traces(50).unwrap().len();
    let (st, init_nav) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": [], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_nav["nodes"][0]["key"], "analytics.root");
    assert_eq!(store_a.list_recall_traces(50).unwrap().len(), traces_before);

    // 2. Web UI GET (no X-Kernel-Client) does NOT buffer citations; CLI GET (X-Kernel-Client: kernel-cli) buffers with 0 WAL writes
    store_a.seal_wal().unwrap();
    assert_eq!(store_a.wal_op_count(), 0);
    let (st, web_get) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/memories/analytics.hot-zeta",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(web_get["activation_score"].as_f64().unwrap() > 0.0);
    assert_eq!(state_a.citations.pending_count(), 0);

    // CLI GET twice on the same UTC day -> buffered once, 0 WAL writes until piggyback flush!
    for _ in 0..2 {
        let (st, _) = call_json(
            &app_a,
            Method::GET,
            "/api/v1/memories/analytics.hot-zeta",
            None,
            &[("X-Kernel-Client", "kernel-cli")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    assert_eq!(state_a.citations.pending_count(), 1);
    assert_eq!(store_a.wal_op_count(), 0);

    // Background-style sync_now(force=false) MUST NOT flush idle citations when WAL is clean!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/sync/now",
        Some(json!({ "force": false })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 1);
    assert_eq!(store_a.wal_op_count(), 0);

    // Also CLI-read analytics.file-landmine once today so two depth-2 nodes reach >=3 citation days
    let (st, _) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/memories/analytics.file-landmine",
        None,
        &[("X-Kernel-Client", "kernel-cli")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 2);

    // Piggyback flush via POST /api/v1/sessions/ack -> flushes citation batch into OpLog!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/sessions/ack",
        Some(json!({ "reason": "read-only check" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(state_a.citations.pending_count(), 0);
    assert_eq!(store_a.wal_op_count(), 1);
    assert_eq!(
        store_a.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        1
    );

    // Add historical distinct-day citations so analytics.hot-zeta (4d) & analytics.file-landmine (3d) sort in /chaosfold-dream
    for (past_day, keys) in [
        ("2026-01-06", vec!["analytics.hot-zeta", "analytics.file-landmine"]),
        ("2026-01-08", vec!["analytics.hot-zeta"]),
        ("2026-01-11", vec!["analytics.hot-zeta", "analytics.file-landmine"]),
    ] {
        store_a
            .commit_ops(
                kernel_core::ops::ActorRef::default(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::RecallTraceUpsert {
                    trace_id: format!("trc_hist_{}", past_day),
                    session_id: None,
                    question: String::new(),
                    step: Some(json!({ "kind": "get_batch", "day": past_day, "keys": keys })),
                    outcome: None,
                    notes: None,
                    missing_target: None,
                    timestamp: format!("{}T12:00:00Z", past_day),
                }],
            )
            .unwrap();
    }
    assert_eq!(
        store_a.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        4
    );

    // 3. Verify SessionStart injects Recent hot memories (72h), navigate orders hot-zeta before cold-alpha,
    //    locate boosts hot-zeta while preserving exact file-landmine priority, and /chaosfold-dream surfaces high_citation_deep_nodes!
    let (st, hook_start) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses-act-1",
            "cwd": tmp.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let injected = hook_start["inject_context"].as_str().unwrap_or("");
    assert!(injected.contains("Recent hot memories (72h"));
    assert!(injected.contains("`analytics.hot-zeta`"));

    let (st, mid_nav) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["analytics.mid"], "depth": 1, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mid_nav["nodes"][1]["key"], "analytics.hot-zeta");
    assert_eq!(mid_nav["nodes"][1]["citation_days"], 4);

    // Equal text query -> hot-zeta outranks cold-alpha; exact file anchor -> file-landmine STILL #1!
    let (st, loc_kw) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "shared simulation execution policy", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_kw["hits"][0]["key"], "analytics.hot-zeta");

    let (st, loc_file) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({
            "query": "shared simulation execution policy",
            "file": "src/simulation/loader.py",
            "scope": "all"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_file["hits"][0]["key"], "analytics.file-landmine");

    // Dream prepare surfaces analytics.hot-zeta (depth 2, citation_days 3) in high_citation_deep_nodes
    let (st, dream_prep) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let deep_nodes = dream_prep["packet"]["gather"]["high_citation_deep_nodes"]
        .as_array()
        .expect("high_citation_deep_nodes array");
    assert!(deep_nodes.iter().any(|n| n["key"] == "analytics.hot-zeta" && n["depth_from_init"] == 2));

    // 4. Multi-replica sync convergence: sync A -> B, then BOTH A & B cite analytics.hot-zeta on the same day,
    //    AND B logs `stale` feedback on analytics.cold-alpha before syncing in both orders!
    let (st, _) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store_b.graph().nodes_by_key["analytics.hot-zeta"].citation_days,
        4
    );

    // Replica B cites analytics.hot-zeta on the SAME UTC day via CLI GET + Stop hook flush, AND marks cold-alpha stale
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/memories/analytics.hot-zeta",
        None,
        &[("X-Kernel-Client", "kernel-cli")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, nav_b) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["analytics.cold-alpha"], "depth": 0, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let trace_b = nav_b["trace_id"].as_str().unwrap().to_string();
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({ "trace_id": trace_b, "outcome": "stale", "notes": "outdated alpha" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-b",
            "cwd": tmp.path().to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Bidirectional sync (B pushes, A pulls) -> same-day citation from B deduplicates cleanly (citation_days stays 3!)
    let (st, _) = call_json(&app_b, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(&app_a, Method::POST, "/api/v1/sync/now", None, &[]).await;
    assert_eq!(st, StatusCode::OK);

    let ga = store_a.graph();
    let gb = store_b.graph();
    assert_eq!(ga.nodes_by_key["analytics.hot-zeta"].citation_days, 4);
    assert_eq!(gb.nodes_by_key["analytics.hot-zeta"].citation_days, 4);
    assert_eq!(
        ga.nodes_by_key["analytics.cold-alpha"].activation_score,
        gb.nodes_by_key["analytics.cold-alpha"].activation_score
    );

    // Golden Invariant (`chaosfold doctor`) passes on both replicas
    for app in [&app_a, &app_b] {
        let (st, doc) = call_json(app, Method::POST, "/api/v1/doctor", None, &[]).await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(doc["ok"], true, "doctor report failed: {}", doc);
    }
}

#[tokio::test]
async fn cursor_remote_ssh_detection_git_probe_fail_closed_and_remote_blob_purge_e2e() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, SpaceConfig, SyncConfig, SyncEncryptionMode,
        TranscriptEncryptionMode,
    };
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempdir().unwrap();
    let home_dir = tmp.path().join("cf-home");
    let dp_bucket = tmp.path().join("dp-bucket");
    let work_space_dir = tmp.path().join("spaces/corp-work");
    std::fs::create_dir_all(&home_dir).unwrap();
    std::fs::create_dir_all(&dp_bucket).unwrap();
    std::fs::create_dir_all(&work_space_dir).unwrap();

    let mut cfg = Config::default();
    cfg.sync = SyncConfig {
        enabled: false,
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: "sync.key".into(),
        ..Default::default()
    };
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            root: dp_bucket.to_string_lossy().to_string(),
            access_mode: "read_write".into(),
            ..MountConfig::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "local_dp".into(),
        root: dp_bucket.to_string_lossy().to_string(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: false,
        encrypt_tables: false,
        max_cache_gb: 2,
    };
    cfg.spaces.insert(
        "corp-work".into(),
        SpaceConfig {
            label: "Corp Work".into(),
            priority: 10,
            git_remotes: vec!["*git.corp.example*".into()],
            paths: vec![],
            root_dir: work_space_dir.to_string_lossy().to_string(),
            ..Default::default()
        },
    );
    cfg.save(&home_dir).unwrap();
    write_key_file(
        &resolve_key_path(&home_dir, "sync.key"),
        &generate_key_bytes(),
        true,
    )
    .unwrap();

    // Create mock SSH script early (before concurrent test forks) so kernel never hits transient ETXTBSY on first spawn
    let ssh_log = tmp.path().join("ssh-calls.log");
    let mock_ssh = tmp.path().join("mock-ssh.sh");
    std::fs::write(
        &mock_ssh,
        format!(
            "#!/bin/sh\nif [ \"$1\" = '--warmup' ]; then exit 0; fi\necho \"$*\" >> '{}'\ncase \"$*\" in\n  *devbox1.corp.example*|*devbox2.corp.example*)\n    echo 'https://git.corp.example/acme-web/CheckoutApp.git'\n    exit 0\n    ;;\n  *offline.corp.example*)\n    exit 255\n    ;;\n  *)\n    sleep 8\n    exit 0\n    ;;\nesac\n",
            ssh_log.to_string_lossy()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&mock_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Warm up one synchronous execve so macOS EndpointSecurity/kernel validates the script before timed probes.
    let warmup_st = std::process::Command::new(&mock_ssh)
        .arg("--warmup")
        .status()
        .expect("warmup mock_ssh exec");
    assert!(warmup_st.success());

    let default_store = Arc::new(Store::open(&home_dir).unwrap());
    let default_state = AppState::new(default_store, 0).unwrap();
    let app = build_router(default_state.clone(), false);

    // Build fake Cursor home with macOS `Library/Application Support/Cursor/User`
    let fake_home = tmp.path().join("fake-mac-home");
    let cursor_projects = fake_home.join(".cursor/projects");
    let cursor_user = fake_home.join("Library/Application Support/Cursor/User");
    std::fs::create_dir_all(&cursor_projects).unwrap();
    std::fs::create_dir_all(cursor_user.join("globalStorage")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-corp")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-root")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-json")).unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-no-file")).unwrap();

    // Seed workspaceStorage entries (covering `%2B`, `.code-workspace`, root `/` skip, local-exists skip, invalid %ZZ, & unsafe ssh tokens)
    let existing_local_dir = tmp.path().join("existing-local-only");
    std::fs::create_dir_all(&existing_local_dir).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-corp/workspace.json"),
        json!({
            "workspace": "vscode-remote://ssh-remote%2Broot%40devbox2.corp.example%3A2222/srv/workspace/CheckoutApp/CheckoutApp.code-workspace"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-root/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2Bplainhost/"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-json/workspace.json"),
        "not-valid-json",
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-auth")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-auth/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%ZZ/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-host")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-host/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2B-badhost/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-empty-obj")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-empty-obj/workspace.json"),
        "{}",
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-user")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-user/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2B-baduser@goodhost/data/x"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(cursor_user.join("workspaceStorage/ws-bad-port")).unwrap();
    std::fs::write(
        cursor_user.join("workspaceStorage/ws-bad-port/workspace.json"),
        json!({
            "folder": "vscode-remote://ssh-remote%2Bgoodhost:notaport/data/x"
        })
        .to_string(),
    )
    .unwrap();

    // Seed `globalStorage/state.vscdb` with `composerHeaders`
    let vscdb_path = cursor_user.join("globalStorage/state.vscdb");
    {
        let conn = rusqlite::Connection::open(&vscdb_path).unwrap();
        conn.execute(
            "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, value TEXT)",
            [],
        )
        .unwrap();
        let hex_corp = hex::encode(
            json!({"hostName": "devbox1.corp.example", "user": "root", "port": 2222})
                .to_string(),
        );
        let hex_alt_host_key = hex::encode(json!({"host": "offline.corp.example"}).to_string());
        let hex_bad_host = hex::encode(json!({"hostName": "-unsafe"}).to_string());
        let hex_not_json = hex::encode("plain-not-json");
        let rows = vec![
            ("cur-bad-json", "not-json".to_string()),
            ("cur-empty-path", json!({"workspaceIdentifier": {"uri": {"scheme": "file", "path": ""}}}).to_string()),
            (
                "cur-bad-hex-host",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_bad_host),
                            "path": "/data/x"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-local-pub",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "file",
                            "path": tmp.path().join("pub-repo").to_string_lossy()
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-corp-1",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-corp-2",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-offline",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_alt_host_key),
                            "path": "/data/workspace/OfflineRepo"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-timeout",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_not_json),
                            "path": "/data/workspace/SlowRepo"
                        }
                    }
                })
                .to_string(),
            ),
            (
                "cur-ssh-empty-path",
                json!({
                    "workspaceIdentifier": {
                        "uri": {
                            "scheme": "vscode-remote",
                            "authority": format!("ssh-remote+{}", hex_corp),
                            "path": ""
                        }
                    }
                })
                .to_string(),
            ),
        ];
        for (cid, val) in rows {
            conn.execute(
                "INSERT INTO composerHeaders (composerId, value) VALUES (?1, ?2)",
                [cid, val.as_str()],
            )
            .unwrap();
        }
    }

    // Write transcript files under `empty-window/agent-transcripts/` (including `cur-ws-fallback` not in composerHeaders & `cur-unmatched-local`)
    let make_cursor_jsonl = |dir: &std::path::Path, sid: &str, text: &str, wd: Option<&str>| {
        let sdir = dir.join(sid);
        std::fs::create_dir_all(&sdir).unwrap();
        let line = match wd {
            Some(w) => json!({
                "role": "assistant",
                "message": {"content": [
                    {"type": "text", "text": text},
                    {"type": "tool_use", "name": "Shell", "input": {"working_directory": w}}
                ]}
            }),
            None => json!({
                "role": "user",
                "message": {"content": [{"type": "text", "text": format!("<user_query>{}</user_query>", text)}]}
            }),
        };
        std::fs::write(sdir.join(format!("{}.jsonl", sid)), format!("{}\n", line)).unwrap();
    };
    let ew_at = cursor_projects.join("empty-window/agent-transcripts");
    make_cursor_jsonl(&ew_at, "cur-local-pub", "Local public session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-corp-1", "Remote corp session 1", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-corp-2", "Remote corp session 2 (hits SSH probe cache)", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-offline", "Remote offline session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-timeout", "Remote hanging session", None);
    make_cursor_jsonl(&ew_at, "cur-ssh-empty-path", "Remote empty path session", None);
    make_cursor_jsonl(
        &ew_at,
        "cur-ws-fallback",
        "Remote fallback via workspaceStorage prefix",
        Some("/srv/workspace/CheckoutApp/sub"),
    );
    make_cursor_jsonl(
        &ew_at,
        "cur-unmatched-path",
        "Unmatched non-remote path",
        Some("/nonexistent-unmatched-local-dir"),
    );
    make_cursor_jsonl(
        &ew_at,
        "cur-existing-local-fallback",
        "Existing local dir skips remote prefix match",
        Some(existing_local_dir.to_str().unwrap()),
    );

    // 0a. Single-space (`default`-only, ZERO `[spaces.*]` configured) + `cursor_ssh_probe == false`:
    // Neither live Cursor hooks (`SessionStart` / `Stop`) NOR `sync-local` may upload ANY Remote-SSH Layer 0 into `default`!
    let single_home = tempdir().unwrap();
    let single_store = Arc::new(Store::open(single_home.path()).unwrap());
    let single_state = AppState::new(single_store.clone(), 0).unwrap();
    let single_app = build_router(single_state.clone(), false);
    let corp1_tp = ew_at.join("cur-ssh-corp-1/cur-ssh-corp-1.jsonl").to_string_lossy().to_string();
    let ws_fb_tp = ew_at.join("cur-ws-fallback/cur-ws-fallback.jsonl").to_string_lossy().to_string();
    let local_tp = ew_at.join("cur-local-pub/cur-local-pub.jsonl").to_string_lossy().to_string();
    for hook_body in [
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ws-fallback", "cwd": "", "transcript_path": ws_fb_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-ws-prefix-cwd", "cwd": "/srv/workspace/CheckoutApp/sub", "transcript_path": ws_fb_tp}),
        json!({"host": "cursor", "event": "stop", "session_id": "cur-vscode-uri", "cwd": "vscode-remote://ssh-remote+devbox1/data/repo", "transcript_path": corp1_tp}),
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-local-pub", "cwd": tmp.path().join("pub-repo").to_string_lossy(), "transcript_path": local_tp}),
        json!({"host": "cursor", "event": "session_start", "session_id": "cur-empty-nopath", "cwd": "", "transcript_path": "/tmp/not-cursor/projects/a.jsonl"}),
    ] {
        let (st_h, _) = call_json(&single_app, Method::POST, "/api/v1/hooks", Some(hook_body), &[]).await;
        assert_eq!(st_h, StatusCode::OK);
    }
    assert!(single_state.registry.verified_route_space_for_session("cur-empty-nopath").is_none());
    assert!(single_state.registry.verified_route_space_for_session("cur-ssh-corp-1").is_none());
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(single_store.read_transcript_turns("cur-local-pub", 0, 10).unwrap().len() >= 1);
    assert!(single_store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().is_empty());
    assert!(single_store.read_transcript_turns("cur-ws-fallback", 0, 10).unwrap().is_empty());

    let (st_single_sync, single_sync) = call_json(
        &single_app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 500
        })),
        &[],
    )
    .await;
    assert_eq!(st_single_sync, StatusCode::OK);
    assert_eq!(single_sync["deferred_remote_sessions"], 6);
    assert!(single_store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().is_empty());
    assert!(!ssh_log.exists());

    // 0b. Multi-space default `cfg.transcripts.cursor_ssh_probe == false` -> NEVER spawns `ssh` (`!ssh_log.exists()`), ingests 3 local sessions, and blocks all 6 Remote-SSH sessions!
    let (st_probe_off, sync_probe_off) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 500
        })),
        &[],
    )
    .await;
    assert_eq!(st_probe_off, StatusCode::OK);
    assert_eq!(sync_probe_off["ingested_sessions"], 3);
    assert_eq!(sync_probe_off["deferred_remote_sessions"], 6);
    assert!(!ssh_log.exists());

    // Enable `cursor_ssh_probe = true` in config.toml for the remaining SSH probe tests
    cfg.transcripts.cursor_ssh_probe = true;
    cfg.save(&home_dir).unwrap();

    // Security regression: HTTP POST /api/v1/transcripts/sync-local MUST ignore caller-supplied `ssh_bin`
    // and never execute arbitrary binaries on the host even when `cursor_ssh_probe = true`.
    let (st_http_sec, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/sync-local",
        Some(json!({
            "cursor_projects_dir": cursor_projects.to_string_lossy(),
            "cursor_user_dir": cursor_user.to_string_lossy(),
            "ssh_bin": mock_ssh.to_string_lossy(),
            "ssh_timeout_ms": 50
        })),
        &[],
    )
    .await;
    assert_eq!(st_http_sec, StatusCode::OK);
    assert!(!ssh_log.exists(), "HTTP ssh_bin must never execute caller-controlled binaries");

    // 1. Test missing ssh_bin via internal test helper (all 6 remote sessions defer fail-closed and NEVER leak into default!)
    let empty_hdrs = axum::http::HeaderMap::new();
    let sync_no_ssh = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            cursor_user_dir: Some(cursor_user.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(40),
            ..Default::default()
        },
        None,
        None,
        None,
        "/nonexistent-cf-ssh-bin",
    );
    assert_eq!(sync_no_ssh["ingested_sessions"], 0); // 3 local sessions were already ingested in step 0b!
    assert_eq!(sync_no_ssh["deferred_remote_sessions"], 6);

    // 2. Sync on `default` with real mock_ssh -> corp sessions route to `corp-work` (skipped on default), offline + timeout + empty-path defer fail-closed!
    let mock_ssh_str = mock_ssh.to_string_lossy().to_string();
    let sync_def = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(3000),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_def["deferred_remote_sessions"], 3); // cur-ssh-offline + cur-ssh-timeout + cur-ssh-empty-path

    // Verify SSH dedup cache & disk persistence: cur-ssh-corp-1 and cur-ssh-corp-2 share (devbox1, /srv/workspace/CheckoutApp/services/DemoWorkerSvc), so devbox1 was called ONLY ONCE and persisted to `run/ssh_probe_cache.json`!
    assert!(home_dir.join("run/ssh_probe_cache.json").is_file());
    let log_text = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_text.lines().filter(|l| l.contains("devbox1.corp.example")).count(), 1);
    assert_eq!(log_text.lines().filter(|l| l.contains("devbox2.corp.example")).count(), 1);
    assert_eq!(log_text.lines().filter(|l| l.contains("offline.corp.example")).count(), 1);

    // 3. Sync on `corp-work` -> ingests all 3 corp Remote-SSH sessions (`cur-ssh-corp-1`, `cur-ssh-corp-2`, `cur-ws-fallback`)
    // via `owner_space_for_session` pre-probe short-circuit AND skips `offline.corp.example` via negative host cooldown TTL!
    let corp_state_for_sync = default_state.registry.resolve(Some("corp-work"), None).unwrap();
    let sync_corp = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &corp_state_for_sync,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(3000),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_corp["ingested_sessions"], 3);
    let log_after_corp = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_after_corp.lines().filter(|l| l.contains("devbox1.corp.example")).count(), 1);
    assert_eq!(log_after_corp.lines().filter(|l| l.contains("offline.corp.example")).count(), 1);

    // Turning `cursor_ssh_probe` OFF even after `cur-ssh-corp-1` was routed MUST block new turns in BOTH `sync-local` and `Stop` hooks on ALL spaces;
    // turning it back ON allows verified `Stop` hook on `corp-work` to archive the new turn!
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(ew_at.join("cur-ssh-corp-1/cur-ssh-corp-1.jsonl"))
            .unwrap();
        writeln!(
            f,
            "{}",
            json!({"role": "user", "message": {"content": [{"type": "text", "text": "<user_query>Second remote turn</user_query>"}]}})
        )
        .unwrap();
    }
    cfg.transcripts.cursor_ssh_probe = false;
    cfg.save(&home_dir).unwrap();
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp})),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    let sync_corp_off = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &corp_state_for_sync,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    assert_eq!(sync_corp_off["ingested_sessions"], 0);
    assert_eq!(sync_corp_off["deferred_remote_sessions"], 6);

    cfg.transcripts.cursor_ssh_probe = true;
    cfg.save(&home_dir).unwrap();
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({"host": "cursor", "event": "stop", "session_id": "cur-ssh-corp-1", "cwd": "/srv/workspace/CheckoutApp/services/DemoWorkerSvc", "transcript_path": corp1_tp})),
        &[("X-Kernel-Space", "corp-work")],
    )
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let corp_state = default_state.registry.resolve(Some("corp-work"), None).unwrap();
    assert_eq!(corp_state.store.read_transcript_turns("cur-ssh-corp-1", 0, 10).unwrap().len(), 2);

    // Passing `ssh_negative_ttl_ms: 0` expires the negative host cooldown and allows `offline.corp.example` to retry!
    let _ = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &default_state,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(50),
            ssh_negative_ttl_ms: Some(0),
            ..Default::default()
        },
        None,
        None,
        None,
        &mock_ssh_str,
    );
    let log_after_retry = std::fs::read_to_string(&ssh_log).unwrap();
    assert_eq!(log_after_retry.lines().filter(|l| l.contains("offline.corp.example")).count(), 2);

    // Verify disk `run/ssh_probe_cache.json` reload across a fresh daemon home without spawning `ssh`!
    let restart_home = tempdir().unwrap();
    let restart_work_dir = restart_home.path().join("work-sp");
    let mut restart_cfg = cfg.clone();
    restart_cfg
        .spaces
        .get_mut("corp-work")
        .unwrap()
        .root_dir = restart_work_dir.to_string_lossy().to_string();
    restart_cfg.save(restart_home.path()).unwrap();
    std::fs::create_dir_all(restart_home.path().join("run")).unwrap();
    let disk_cache_json = std::fs::read_to_string(home_dir.join("run/ssh_probe_cache.json"))
        .unwrap()
        .replace(&*mock_ssh.to_string_lossy(), "/nonexistent-disk-cached-ssh");
    std::fs::write(
        restart_home.path().join("run/ssh_probe_cache.json"),
        disk_cache_json,
    )
    .unwrap();
    let restart_store = Arc::new(Store::open(restart_home.path()).unwrap());
    let restart_state = AppState::new(restart_store, 0).unwrap();
    let restart_corp = restart_state.registry.resolve(Some("corp-work"), None).unwrap();
    let sync_disk_hit = kernel_daemon::daily_handlers::run_sync_local_transcripts_with_ssh_bin(
        &restart_corp,
        &empty_hdrs,
        kernel_daemon::daily_handlers::SyncLocalTranscriptsBody {
            cursor_projects_dir: Some(cursor_projects.to_string_lossy().to_string()),
            cursor_user_dir: Some(cursor_user.to_string_lossy().to_string()),
            ssh_timeout_ms: Some(40),
            ..Default::default()
        },
        None,
        None,
        None,
        "/nonexistent-disk-cached-ssh",
    );
    assert_eq!(sync_disk_hit["ingested_sessions"], 3);

    // 4. Push `default` transcripts to OpenDAL Data Plane, then DELETE `cur-local-pub` -> verifies remote `.enc` blob is deleted from Data Plane AND re-sync never re-ingests it!
    let (st_dp, dp_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data-plane/sync",
        Some(json!({ "sync_transcripts": true, "sync_tables": false })),
        &[],
    )
    .await;
    assert_eq!(st_dp, StatusCode::OK);
    assert!(dp_res["report"]["transcripts_pushed"].as_u64().unwrap_or(0) >= 2);
    assert!(dp_bucket.join("transcripts/cur-local-pub").is_dir());

    let (st_purge, purge_res) = call_json(
        &app,
        Method::DELETE,
        "/api/v1/transcripts/cur-local-pub",
        None,
        &[],
    )
    .await;
    assert_eq!(st_purge, StatusCode::OK);
    assert_eq!(purge_res["removed_blobs"], 1);
    assert_eq!(purge_res["removed_remote_blobs"], 1);
    // Remote `.enc` file inside `dp_bucket/transcripts/cur-local-pub` is physically gone!
    let rem_entries: Vec<_> = std::fs::read_dir(dp_bucket.join("transcripts/cur-local-pub"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .collect();
    assert!(rem_entries.is_empty());

    // Also test `purge_transcript_session_with_remote` when Data Plane is unavailable:
    // durable `transcript_remote_objects` survives index.db wipe rebuild and reports unresolved_remote_blobs = 1!
    let unavail_dir = tempdir().unwrap();
    let mut bad_cfg = Config::default();
    bad_cfg.data_plane.mode = "opendal".into();
    bad_cfg.data_plane.mount_name = "missing_mount".into();
    bad_cfg.save(unavail_dir.path()).unwrap();
    let unavail_store = Store::open(unavail_dir.path()).unwrap();
    unavail_store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            None,
            vec![kernel_core::ops::OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "unavail_s1".into(),
                chunk_id: "chk0".into(),
                destination_id: "dest0000".into(),
                remote_key: "transcripts/unavail_s1/chk0.jsonl.zst.enc".into(),
                blake3_hash: "h".into(),
                encrypted: true,
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let unavail_rep = kernel_daemon::data_plane::purge_transcript_session_with_remote(
        &unavail_store,
        "unavail_s1",
        kernel_core::ops::ActorRef::default(),
    )
    .await
    .unwrap();
    assert_eq!(unavail_rep.removed_remote_blobs, 0);
    assert_eq!(unavail_rep.unresolved_remote_blobs, 1);
    assert_eq!(
        unavail_store
            .list_transcript_remote_objects("unavail_s1")
            .unwrap()
            .len(),
        1
    );
    drop(unavail_store);
    for entry in std::fs::read_dir(unavail_dir.path().join("cache"))
        .unwrap()
        .flatten()
    {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let unavail_rebuilt = Store::open(unavail_dir.path()).unwrap();
    assert_eq!(
        unavail_rebuilt
            .list_transcript_remote_objects("unavail_s1")
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn todo_open_before_done_ordering_edit_and_delete_contract() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);
    let (st_ws, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "todo-ux-contract",
            "title": "Todo UX Contract"
        })),
        &[],
    )
    .await;
    assert_eq!(st_ws, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // Create a completed P0 Todo and an open P2 Todo
    let (_, t_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Completed P0 Todo",
            "priority": 0,
            "status": "done",
            "workstream_id": ws_id
        })),
        &[],
    )
    .await;
    let done_id = t_done["todo"]["id"].as_str().unwrap().to_string();

    let (_, t_open) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Open P2 Todo",
            "priority": 2,
            "status": "inbox",
            "workstream_id": ws_id
        })),
        &[],
    )
    .await;
    let open_id = t_open["todo"]["id"].as_str().unwrap().to_string();

    // Contract 1: Open P2 Todo appears BEFORE Done P0 Todo in `/api/v1/workstreams/{slug}` and `/api/v1/todos`
    let (st_det, det) = call_json(&app, Method::GET, "/api/v1/workstreams/todo-ux-contract", None, &[]).await;
    assert_eq!(st_det, StatusCode::OK);
    let todos = det["todos"].as_array().unwrap();
    assert_eq!(todos.len(), 2);
    assert_eq!(todos[0]["id"], open_id);
    assert_eq!(todos[1]["id"], done_id);

    // Contract 2: Inline edit (`action: "update"`) updates title, description, and priority
    let (st_upd, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": open_id,
            "title": "Edited Open P1 Todo",
            "description": "Updated todo notes",
            "priority": 1
        })),
        &[],
    )
    .await;
    assert_eq!(st_upd, StatusCode::OK);

    // Contract 3: Delete (`action: "delete"`) removes the completed Todo from read endpoints
    let (st_del, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "delete",
            "id": done_id
        })),
        &[],
    )
    .await;
    assert_eq!(st_del, StatusCode::OK);

    let (_, det_after) = call_json(&app, Method::GET, "/api/v1/workstreams/todo-ux-contract", None, &[]).await;
    let todos_after = det_after["todos"].as_array().unwrap();
    assert_eq!(todos_after.len(), 1);
    assert_eq!(todos_after[0]["id"], open_id);
    assert_eq!(todos_after[0]["title"], "Edited Open P1 Todo");
    assert_eq!(todos_after[0]["description"], "Updated todo notes");
    assert_eq!(todos_after[0]["priority"], 1);
}

#[tokio::test]
async fn cross_replica_todo_image_data_plane_push_and_on_demand_hydration_without_asset_list_pollution() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    use kernel_core::config::{Config, DataPlaneConfig, MountConfig, SyncEncryptionMode, TranscriptEncryptionMode};
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};

    let dp_bucket = tempdir().unwrap();
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let key = generate_key_bytes();

    let mk_cfg = || {
        let mut cfg = Config::default();
        cfg.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        cfg.mounts.insert(
            "s3_mock".into(),
            MountConfig {
                backend: "fs".into(),
                bucket: "todo-img-bucket".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "s3_mock".into(),
            root: dp_bucket.path().to_string_lossy().to_string(),
            mount_sentinel: String::new(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::Unset,
            sync_tables: false,
            encrypt_tables: false,
            max_cache_gb: 2,
        };
        cfg
    };
    mk_cfg().save(home_a.path()).unwrap();
    mk_cfg().save(home_b.path()).unwrap();
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key, true).unwrap();
    write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &key, true).unwrap();

    let app_a = build_router(AppState::new(Arc::new(Store::open(home_a.path()).unwrap()), 0).unwrap(), false);
    let app_b = build_router(AppState::new(Arc::new(Store::open(home_b.path()).unwrap()), 0).unwrap(), false);

    let png_1x1: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];

    // 1. Upload PNG on Replica A -> pushes encrypted blob to Data Plane immediately without creating any Asset!
    let (st_up, up_res) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({
            "filename": "cross-mac.png",
            "data_base64": STANDARD.encode(png_1x1)
        })),
        &[],
    )
    .await;
    assert_eq!(st_up, StatusCode::OK);
    let blob_file = up_res["attachment"]["blob_file"].as_str().unwrap().to_string();
    assert!(dp_bucket.path().join(format!("todo_images/{}.enc", blob_file)).is_file());

    let (_, assets_a) = call_json(&app_a, Method::GET, "/api/v1/assets", None, &[]).await;
    assert_eq!(assets_a["assets"].as_array().unwrap().len(), 0);

    // 2. Replica B fetches GET /api/v1/todos/images/{blob_file} with empty local cache -> hydrates on demand & serves exact PNG bytes!
    let req_b = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/v1/todos/images/{}", blob_file))
        .body(Body::empty())
        .unwrap();
    let resp_b = app_b.clone().oneshot(req_b).await.unwrap();
    assert_eq!(resp_b.status(), StatusCode::OK);
    assert_eq!(resp_b.headers()["content-type"], "image/png");
    let body_b = to_bytes(resp_b.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(&body_b[..], png_1x1);
}

#[tokio::test]
async fn contract_16_three_tier_topology_hygiene_session_start_redlines_rebalance_and_auto_dream_ladder(
) {
    use kernel_core::config::Config;
    use kernel_core::models::EdgeKind;
    use kernel_core::ops::{ActorRef, OpPayload};

    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Cold-Start Auto-Bootstrap Root across personal, project:github.com/org/alpha, and fallback project:---
    let (st, p_boot) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.first-leaf",
        Some(json!({
            "title": "Check Remote Main Before Editing",
            "description": "Always fetch and check origin/main + sibling worktrees before starting implementation.",
            "body": "Fetch origin/main first.",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p_boot["graph_connectivity"]["reachable_from_init"], true);

    let (st, proj_boot) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.deploy-guard",
        Some(json!({
            "title": "Alpha Deploy Guardrail",
            "description": "Verify migrations before touching deploy scripts.",
            "scope_id": "project:github.com/org/alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(proj_boot["graph_connectivity"]["reachable_from_init"], true);

    let (st, fallback_boot) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/anon.note",
        Some(json!({
            "title": "Anon Scope Note",
            "scope_id": "project:---"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fallback_boot["graph_connectivity"]["reachable_from_init"], true);

    // Verify `is_init: true` normalizes `layer` to "abstract"
    let (st, norm_init) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.custom-init",
        Some(json!({
            "title": "Custom Init",
            "layer": "detailed",
            "is_init": true,
            "scope_id": "project:github.com/org/alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(norm_init["memory"]["layer"], "abstract");

    // 2. Silent Auto-Rehome:
    // (a) Passing a `detailed` leaf (`personal.first-leaf`) as `--parent` rehomes under `personal.root` + `related`
    let (st, rehomed_leaf) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.second-leaf",
        Some(json!({
            "title": "Second Sibling Leaf",
            "description": "Peer leaf that tried to attach under first-leaf.",
            "scope_id": "personal",
            "add_parents": ["personal.first-leaf"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        rehomed_leaf["graph_connectivity"]["rehomed_parents"][0]["from"],
        "personal.first-leaf"
    );
    assert_eq!(
        rehomed_leaf["graph_connectivity"]["rehomed_parents"][0]["to"],
        json!(["personal.root"])
    );

    // (b) Passing a floating `detailed` island leaf as `--parent` attaches BOTH to `personal.root`!
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.floating-leaf",
        Some(json!({
            "title": "Floating Leaf",
            "scope_id": "personal",
            "freshness_profile": "conceptual"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, rehomed_float) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.child-of-floating",
        Some(json!({
            "title": "Child of Floating",
            "scope_id": "personal",
            "add_parents": ["personal.floating-leaf"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rehomed_float["graph_connectivity"]["reachable_from_init"], true);

    // (c) Sub-router (`abstract`, `!is_init`) under a Depth 1 router flattens to Depth 1 under `personal.root`;
    //     sub-router under an unattached `abstract` router (`d0_roots.is_empty()`) attaches directly.
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.topic-a",
        Some(json!({
            "title": "Topic A Router",
            "description": "Topic A core principle.",
            "layer": "abstract",
            "scope_id": "personal",
            "add_parents": ["personal.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, sub_flat) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.topic-b",
        Some(json!({
            "title": "Topic B Router",
            "layer": "abstract",
            "scope_id": "personal",
            "add_parents": ["personal.topic-a"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        sub_flat["graph_connectivity"]["rehomed_parents"][0]["to"],
        json!(["personal.root"])
    );

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.detached-router",
        Some(json!({
            "title": "Detached Router",
            "layer": "abstract",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, sub_direct) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.sub-of-detached",
        Some(json!({
            "title": "Sub of Detached",
            "layer": "abstract",
            "scope_id": "personal",
            "add_parents": ["personal.detached-router"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        sub_direct["graph_connectivity"]["rehomed_parents"]
            .as_array()
            .unwrap()
            .len(),
        0
    );

    // 3. Static `<= 8`-line `SessionStart` Working Redlines slot & zero mid-session memory guardrail noise
    // Seed description-fallback project redline (`alpha-desc.working-redlines`) + bullet-list project redline + 7-line personal redlines
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha-desc.working-redlines",
        Some(json!({
            "title": "Alpha Description-Fallback Redline",
            "description": "Run alpha schema check before deploy.",
            "body": "# Heading Only\n\n   ",
            "scope_id": "project:github.com/org/alpha",
            "add_parents": ["alpha.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/alpha.working-redlines",
        Some(json!({
            "title": "Alpha Working Redlines",
            "description": "Alpha bullets",
            "body": "# Alpha Redlines\n- Verify migrations before deploy\n-   \n* Keep API backward-compatible",
            "scope_id": "project:github.com/org/alpha",
            "add_parents": ["alpha.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.working-redlines",
        Some(json!({
            "title": "Personal Working Redlines",
            "description": "Cross-project habits",
            "body": "- Check origin/main and sibling worktrees before coding\n- Keep commit messages concise and code comments in English\n- Run full test suite before opening pull requests\n- Rule 4\n- Rule 5\n- Rule 6 (9th overall — truncated by <=8 cap!)",
            "scope_id": "personal",
            "add_parents": ["personal.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3a. `SessionStart` injects project + personal working-redlines capped strictly at 8 bullets
    let (st, ss_hook) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses-redlines-1",
            "cwd": "",
            "scope_id": "project:github.com/org/alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_ctx = ss_hook["inject_context"].as_str().unwrap();
    assert!(ss_ctx.contains("- Working redlines:"));
    assert!(ss_ctx.contains("• Run alpha schema check before deploy."));
    assert!(ss_ctx.contains("• Verify migrations before deploy"));
    assert!(ss_ctx.contains("• Check origin/main and sibling worktrees before coding"));
    assert!(ss_ctx.contains("• Rule 5"));
    assert!(!ss_ctx.contains("Rule 6"));

    // 3b. `ws create`, `ws bind`, `UserPromptSubmit`, `PostToolUse`, and `PreInvocation` emit no memory guardrail noise
    let (st, ws_create) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "alpha-feat",
            "title": "Alpha Feature",
            "goal": "Ship alpha",
            "scope": "project:github.com/org/alpha"
        })),
        &[
            ("X-Session-Id", "ses-ws-1"),
            ("X-Kernel-Scope", "project:github.com/org/alpha"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_create["warnings"].as_array().unwrap().is_empty());

    let (st, ws_bind) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "bind", "slug": "alpha-feat" })),
        &[
            ("X-Session-Id", "ses-ws-1"),
            ("X-Kernel-Scope", "project:github.com/org/alpha"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_bind.get("warnings").is_none());

    let (st, ups_hook) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "user_prompt_submit",
            "session_id": "ses-claude-1",
            "cwd": "",
            "scope_id": "project:github.com/org/alpha"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ups_hook["inject_context"].is_null());

    let (_, agy_tool) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "post_tool_use",
            "session_id": "ses-ws-1",
            "cwd": "",
            "scope_id": "project:github.com/org/alpha",
            "touched_target": "scripts/deploy.yaml",
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert!(agy_tool["inject_context"].is_null());

    let (_, agy_pre) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "ses-ws-1",
            "cwd": "",
            "scope_id": "project:github.com/org/alpha"
        })),
        &[],
    )
    .await;
    assert!(agy_pre["inject_context"].is_null());

    // 4. Stop-hook `format_recalled_memory_hint` covers router + attached leaf + unattached leaf
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses-recall-hints",
            "cwd": ""
        })),
        &[],
    )
    .await;
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.attached-conceptual",
        Some(json!({
            "title": "Attached Conceptual Leaf",
            "scope_id": "personal",
            "freshness_profile": "conceptual",
            "add_parents": ["personal.root"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.unattached-conceptual",
        Some(json!({
            "title": "Unattached Conceptual Leaf",
            "scope_id": "personal",
            "freshness_profile": "conceptual"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for key in [
        "personal.root",
        "personal.attached-conceptual",
        "personal.unattached-conceptual",
    ] {
        let _ = call_json(
            &app,
            Method::GET,
            &format!("/api/v1/memories/{}", key),
            None,
            &[("X-Session-Id", "ses-recall-hints")],
        )
        .await;
    }
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-recall-hints",
            "cwd": "",
            "turn_chars": 1500
        })),
        &[],
    )
    .await;
    // Enable strict StopNudgeMode::All to assert recalled-memory hints on 2-turn deep discussion
    let mut cfg_hints = Config::load_or_default(home.path());
    cfg_hints.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_hints.save(home.path()).unwrap();
    let (_, stop_hints) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-recall-hints",
            "cwd": "",
            "turn_chars": 1500
        })),
        &[],
    )
    .await;
    let hint_txt = stop_hints["reminder"].as_str().unwrap();
    assert!(hint_txt.contains("personal.root (router:"));
    assert!(hint_txt.contains("personal.attached-conceptual (leaf: update in place, or attach peer under `personal.root`"));
    assert!(hint_txt.contains("personal.unattached-conceptual (leaf: update in place)"));

    // 5. `POST /api/v1/memories/rebalance`: `apply_plan` validation errors, dry_run, commit + update existing router + supersedes
    let (st_e1, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "groups": [{ "router_key": "", "parent_root_key": "personal.root", "title": "Bad", "description": "Bad" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_e1, StatusCode::BAD_REQUEST);

    let (st_e2, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "groups": [{ "router_key": "personal.git-ops", "parent_root_key": "missing.root", "title": "Git", "description": "Git" }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_e2, StatusCode::BAD_REQUEST);

    let (st_dry, dry_plan) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({
            "dry_run": true,
            "groups": [{
                "router_key": "personal.git-ops",
                "parent_root_key": "personal.root",
                "title": "Git Worktree & Branch Guardrails",
                "description": "Always sync origin/main and inspect sibling worktrees before coding.",
                "member_keys": ["personal.first-leaf", "personal.second-leaf", "personal.git-ops", "missing.leaf"],
                "supersede_pairs": [["personal.second-leaf", "personal.first-leaf"], ["missing.a", "missing.b"]]
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_dry, StatusCode::OK);
    assert_eq!(dry_plan["dry_run"], true);
    assert_eq!(dry_plan["members_moved"], 2);
    assert_eq!(dry_plan["supersedes_added"], 1);

    // Commit plan (creates `personal.git-ops`), then re-apply to exercise `existing.is_some()` branch!
    for _ in 0..2 {
        let (st_ok, applied) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/rebalance",
            Some(json!({
                "dry_run": false,
                "groups": [{
                    "router_key": "personal.git-ops",
                    "parent_root_key": "personal.root",
                    "title": "Git Worktree & Branch Guardrails",
                    "description": "Always sync origin/main and inspect sibling worktrees before coding.",
                    "member_keys": ["personal.first-leaf", "personal.second-leaf"],
                    "supersede_pairs": [["personal.second-leaf", "personal.first-leaf"]]
                }]
            })),
            &[],
        )
        .await;
        assert_eq!(st_ok, StatusCode::OK);
        assert_eq!(applied["mode"], "apply_plan");
    }

    // Verify `memory_get` & `memory_locate` surface `governing_routers` and `superseded_by`!
    let (_, get_first) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.first-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(
        get_first["governing_routers"][0]["key"],
        "personal.git-ops"
    );
    assert_eq!(get_first["superseded_by"], json!(["personal.second-leaf"]));

    let (_, loc_first) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "Check Remote Main", "scopes": ["memories"] })),
        &[],
    )
    .await;
    assert_eq!(
        loc_first["hits"][0]["governing_routers"][0]["key"],
        "personal.git-ops"
    );
    assert_eq!(
        loc_first["hits"][0]["superseded_by"],
        json!(["personal.second-leaf"])
    );

    // 6. `POST /api/v1/memories/rebalance` physical `flatten` mode:
    // Seed raw legacy OpPayloads:
    // - `detailed` hub with 5 children (`legacy.hub` -> `legacy.h0..h4`) -> promoted to `abstract`
    // - leaf-only `is_init=true, detailed` node (`legacy.leaf-init`) in `personal` -> demoted under `personal.root`
    // - multi-hop diamond chain under `personal.root` (`chain.a` + `chain.a2` -> `chain.b` -> `chain.c`) AND floating chain (`float.a` -> `float.b`)
    let now = kernel_core::models::now_utc_rfc3339();
    let mk_node = |id: &str, key: &str, layer: &str, is_init: bool, rec: i64| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: key.into(),
        layer: layer.into(),
        status: "active".into(),
        is_init,
        freshness_profile: "workflow".into(),
        description: format!("Desc for {}", key),
        body: "Body".into(),
        base_op_id: String::new(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: rec,
        last_updated_at: now.clone(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };
    let mut legacy_ops = vec![
        mk_node("lh", "legacy.hub", "detailed", false, 4),
        mk_node("lli", "legacy.leaf-init", "detailed", true, 1),
        mk_node("ca1", "chain.a1", "detailed", false, 1),
        mk_node("ca2", "chain.a2", "detailed", false, 1),
        mk_node("cb", "chain.b", "detailed", false, 1),
        mk_node("cc", "chain.c", "detailed", false, 1),
        mk_node("fa", "float.a", "detailed", false, 1),
        mk_node("fb", "float.b", "detailed", false, 1),
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "legacy.hub".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.a1".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.a2".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.a1".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.b".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.a2".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.b".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "chain.b".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "chain.c".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "float.a".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "float.b".into(),
        },
    ];
    for i in 0..5 {
        let hk = format!("legacy.h{}", i);
        legacy_ops.push(mk_node(&format!("lh_{}", i), &hk, "detailed", false, 3));
        legacy_ops.push(OpPayload::MemorySetAdd {
            memory_id: format!("lh_{}", i),
            field: kernel_core::models::MemorySetField::WhenCues,
            value: "stage:plan_to_exec".into(),
        });
        legacy_ops.push(OpPayload::EdgeAdd {
            src_id: "legacy.hub".into(),
            kind: EdgeKind::LoadNext,
            dst_id: hk,
        });
    }
    // Also add 24 more flat leaves under `personal.root` so `personal.root` exceeds 25 flat leaves!
    for i in 0..24 {
        let fk = format!("personal.flat-leaf-{:02}", i);
        legacy_ops.push(mk_node(&format!("pfl_{}", i), &fk, "detailed", false, 1));
        legacy_ops.push(OpPayload::EdgeAdd {
            src_id: "personal.root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: fk,
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), legacy_ops)
        .unwrap();
    // Sole leaf-only `is_init` node in its own scope MUST NOT be demoted (`alt_root == None`)!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:solo-init"),
            vec![mk_node("solo1", "solo.only-init", "detailed", true, 1)],
        )
        .unwrap();

    let (st_fdry, f_dry) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({ "dry_run": true, "scope": "personal" })),
        &[],
    )
    .await;
    assert_eq!(st_fdry, StatusCode::OK);
    assert_eq!(f_dry["mode"], "flatten");
    assert!(f_dry["promoted_routers"]
        .as_array()
        .unwrap()
        .contains(&json!("legacy.hub")));
    assert!(f_dry["demoted_inits"]
        .as_array()
        .unwrap()
        .contains(&json!("legacy.leaf-init")));

    let (st_fexec, f_exec) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/rebalance",
        Some(json!({ "dry_run": false, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_fexec, StatusCode::OK);
    assert!(f_exec["rehomed_edges"].as_u64().unwrap() >= 4);
    assert!(!f_exec["demoted_inits"]
        .as_array()
        .unwrap()
        .contains(&json!("solo.only-init")));

    // Navigate on `personal.root` (depth=1) folds cold tail (>20 leaves) unless `include_all_children: true`!
    let (_, nav_folded) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["personal.root"], "depth": 1 })),
        &[],
    )
    .await;
    assert!(nav_folded["folded_cold_count"].as_u64().unwrap() > 0);
    assert_eq!(nav_folded["nodes"].as_array().unwrap().len(), 21);

    let (_, nav_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({
            "start_ids": ["personal.root"],
            "depth": 1,
            "include_all_children": true
        })),
        &[],
    )
    .await;
    assert_eq!(nav_all["folded_cold_count"], 0);
    assert!(nav_all["nodes"].as_array().unwrap().len() > 26);

    // 7. `dream_manage` `"probe"` & `"prepare"` overloaded_routers detection (with zero crowded_when_cues or graduation_candidates noise)
    let (st_prb, prb) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "probe" })),
        &[],
    )
    .await;
    assert_eq!(st_prb, StatusCode::OK);
    assert!(prb["runners"].is_array());

    let (st_prep, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-funnel" })),
        &[],
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let g_pkt = &prep["packet"]["gather"];
    assert!(!g_pkt["overloaded_routers"].as_array().unwrap().is_empty());
    assert!(g_pkt.get("crowded_when_cues").is_none());
    assert!(g_pkt.get("graduation_candidates").is_none());

    // Abort lease so Stop-hook AutoDream ladder is unblocked!
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let (st_abt, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "abort", "run_id": run_id, "notes": "done" })),
        &[],
    )
    .await;
    assert_eq!(st_abt, StatusCode::OK);

    // 8. 3-Tier AutoDream Stop-Hook Execution Ladder:
    // Default StopNudgeMode::EditsOnly keeps DesktopStopMicroTaxonomy silent (no noisy chat bubbles).
    let mut cfg_quiet = Config::load_or_default(home.path());
    cfg_quiet.hooks.stop_nudge = kernel_core::config::StopNudgeMode::EditsOnly;
    cfg_quiet.save(home.path()).unwrap();
    let (_, desktop_stop_quiet) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-desktop-tax-quiet",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(desktop_stop_quiet["reminder"].is_null());

    // Tier 2 (StopNudgeMode::All + `headless_runner = ""`) -> emits `< 2KB` `DesktopStopMicroTaxonomy` on Stop!
    let mut cfg_tier2 = Config::load_or_default(home.path());
    cfg_tier2.hooks.stop_nudge = kernel_core::config::StopNudgeMode::All;
    cfg_tier2.save(home.path()).unwrap();
    let (_, desktop_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-desktop-tax",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    let tax_rem = desktop_stop["reminder"].as_str().unwrap();
    assert!(tax_rem.contains("[Chaosfold Micro-Taxonomy]"));
    assert!(tax_rem.len() < 2000);

    // Tier 1 (`headless_runner = "<mock_script>"`) -> spawns silent background consolidation runner
    // EVEN when `stop_nudge = "off"`!
    let marker = home.path().join("bg-runner-fired.txt");
    let mock_claude = home.path().join("mock-claude");
    std::fs::write(
        &mock_claude,
        format!("#!/bin/sh\necho \"$@\" > \"{}\"\n", marker.display()),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&mock_claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut cfg = Config::load_or_default(home.path());
    cfg.hooks.stop_nudge = kernel_core::config::StopNudgeMode::Off;
    cfg.dream.headless_runner = mock_claude.to_string_lossy().to_string();
    cfg.save(home.path()).unwrap();

    let (_, bg_stop) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-bg-runner",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(bg_stop["reminder"].is_null());
    // Second Stop within 24h hits `__bg_dream__` dedup cooldown without spawning duplicate process
    let (_, bg_stop2) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "stop",
            "session_id": "ses-bg-runner-2",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert!(bg_stop2["reminder"].is_null());
    for _ in 0..400 {
        if marker.is_file() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(marker.is_file());
}

#[tokio::test]
async fn contract_17_workstream_cautions_pending_corrections_and_dream_curation_loop() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Create active workstream with initial caution, then exercise remove_cautions + >5 cap warning
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "etl-rollup-stream",
            "title": "ETL Rollup Pipeline Research",
            "goal": "Validate ETL regional rollup alignment",
            "add_cautions": ["- Obsolete pitfall to remove"],
            "scope": "project:github.com/org/analytics"
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        created["workstream"]["cautions"],
        json!(["Obsolete pitfall to remove"])
    );

    let (st, capped) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "etl-rollup-stream",
            "remove_cautions": ["obsolete pitfall"],
            "add_cautions": [
                "   ",
                "-   ",
                "Caution 1 (dropped when 6th added)",
                "Caution 2: Region-09 missing 2023Q1 rows",
                "Caution 3: Align log timestamps to UTC",
                "Caution 4: Exclude corrupted batches",
                "Caution 5: Verify partition calendar",
                "Caution 6: UniqueTokenCautionSix"
            ]
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(capped["workstream"]["cautions"].as_array().unwrap().len(), 5);
    assert_eq!(
        capped["workstream"]["cautions"][0],
        "Caution 2: Region-09 missing 2023Q1 rows"
    );
    assert!(capped["warnings"][0]
        .as_str()
        .unwrap()
        .contains("Workstream cautions capped at 5"));

    // Verify FTS indexes workstream cautions (`chaosfold locate --scope workstreams`)
    let (st_loc, loc) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "UniqueTokenCautionSix", "scopes": ["workstreams"] })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;
    assert_eq!(st_loc, StatusCode::OK);
    assert_eq!(loc["related_evidence"][0]["workstream_slug"], "etl-rollup-stream");

    // 2. Capture negative-feedback correction on active workstream + pitfall on a completed workstream
    let (st_lrn, lrn_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Include retry backoff budget, never zero-delay default",
            "details": "User corrected zero-delay assumption in ETL rollup",
            "learning_type": "correction",
            "workstream_id": "etl-rollup-stream"
        })),
        &[
            ("X-Session-Id", "ses-etl-1"),
            ("X-Kernel-Scope", "project:github.com/org/analytics"),
        ],
    )
    .await;
    assert_eq!(st_lrn, StatusCode::OK);
    let lrn_id = lrn_res["id"].as_str().unwrap().to_string();

    let (st_part, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "partial-etl-stream",
            "title": "Partial Slots ETL Stream",
            "status": "active",
            "add_cautions": ["Existing caution 1"],
            "scope": "project:github.com/org/analytics"
        })),
        &[("X-Session-Id", "ses-part-1")],
    )
    .await;
    assert_eq!(st_part, StatusCode::OK);
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Run cargo clean after deploy",
            "learning_type": "correction",
            "workstream_id": "partial-etl-stream"
        })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;

    let (st_done, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "done-etl-stream",
            "title": "Completed ETL Stream",
            "status": "completed",
            "scope": "project:github.com/org/analytics"
        })),
        &[("X-Session-Id", "ses-done-1")],
    )
    .await;
    assert_eq!(st_done, StatusCode::OK);
    let _ = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Promote completed-stream pitfall to domain router",
            "learning_type": "pitfall",
            "workstream_id": "done-etl-stream"
        })),
        &[("X-Kernel-Scope", "project:github.com/org/analytics")],
    )
    .await;

    // 3. Zero-latency bridge BEFORE `chaosfold dream` runs: detail, get, status, bind, and SessionStart/UserPromptSubmit
    let (st_det, det) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/etl-rollup-stream",
        None,
        &[],
    )
    .await;
    assert_eq!(st_det, StatusCode::OK);
    assert_eq!(det["pending_corrections"].as_array().unwrap().len(), 1);

    for body in [
        json!({ "action": "get", "slug": "etl-rollup-stream" }),
        json!({ "action": "status", "slug": "etl-rollup-stream" }),
        json!({ "action": "bind", "slug": "etl-rollup-stream" }),
        json!({ "action": "status" }),
    ] {
        let (st_m, res_m) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(body),
            &[
                ("X-Session-Id", "ses-etl-2"),
                ("X-Kernel-Scope", "project:github.com/org/analytics"),
            ],
        )
        .await;
        assert_eq!(st_m, StatusCode::OK);
        assert_eq!(res_m["pending_corrections"].as_array().unwrap().len(), 1);
    }

    let (st_h, hk) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-etl-2",
            "cwd": "",
            "scope_id": "project:github.com/org/analytics"
        })),
        &[],
    )
    .await;
    assert_eq!(st_h, StatusCode::OK);
    let ctx = hk["inject_context"].as_str().unwrap();
    assert!(ctx.contains("- Workstream cautions (`etl-rollup-stream`):"));
    assert!(ctx.contains("• Caution 2: Region-09 missing 2023Q1 rows"));
    assert!(ctx.contains("• [unreviewed] Include retry backoff budget, never zero-delay default"));

    // Mid-session PreInvocation and UserPromptSubmit do NOT repeat workstream cautions
    for (host, ev) in [("antigravity", "pre_invocation"), ("claude", "user_prompt_submit")] {
        let (_, pre_hk) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": host,
                "event": ev,
                "session_id": "ses-etl-2",
                "cwd": "",
                "scope_id": "project:github.com/org/analytics"
            })),
            &[],
        )
        .await;
        assert!(pre_hk["inject_context"].is_null());
    }

    // 4. Ingest Layer 0 transcript turn with user_correction bound to `etl-rollup-stream`
    let tr_file = home.path().join("etl-session.jsonl");
    std::fs::write(
        &tr_file,
        concat!(
            "{\"type\":\"user\",\"timestamp\":\"2026-01-21T12:00:00Z\",\"message\":{\"content\":\"Run ETL rollup\"}}\n",
            "{\"type\":\"user\",\"timestamp\":\"2026-01-21T12:01:00Z\",\"message\":{\"content\":\"That's wrong, always align log timestamps to UTC instead of local timezones!\"}}\n"
        ),
    )
    .unwrap();
    let (st_ing, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/transcripts/ingest",
        Some(json!({
            "path": tr_file.to_string_lossy(),
            "host": "claude",
            "session_id": "ses-etl-2",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st_ing, StatusCode::OK);

    // 5. `dream_manage` prepare surfaces `workstream_correction_candidates` for both active & completed streams,
    //    and `complete` + `reflect apply` curates `update_ws_cautions` & auto-promotes `source_learning_ids`!
    let (st_prep, prep) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-ws-cautions" })),
        &[],
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let cands = prep["packet"]["gather"]["workstream_correction_candidates"]
        .as_array()
        .unwrap();
    let active_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "etl-rollup-stream")
        .unwrap();
    assert_eq!(active_cand["status"], "active");
    assert_eq!(active_cand["caution_slots_used"], 5);
    assert_eq!(active_cand["caution_slots_max"], 5);
    assert_eq!(active_cand["caution_slots_full"], true);
    assert!(active_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("All 5/5 caution slots are full"));
    assert!(active_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("cautions[0]"));
    assert!(!active_cand["inbox_corrections"].as_array().unwrap().is_empty());
    assert!(!active_cand["correction_turn_refs"].as_array().unwrap().is_empty());

    let partial_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "partial-etl-stream")
        .unwrap();
    assert_eq!(partial_cand["status"], "active");
    assert_eq!(partial_cand["caution_slots_used"], 1);
    assert_eq!(partial_cand["caution_slots_full"], false);
    assert!(partial_cand["guidance"]
        .as_str()
        .unwrap()
        .contains("NEVER bury a correction in another item's tail"));

    let done_cand = cands
        .iter()
        .find(|c| c["workstream_slug"] == "done-etl-stream")
        .unwrap();
    assert_eq!(done_cand["status"], "completed");

    let (st_cmp, cmp) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({
            "action": "complete",
            "run_id": run_id,
            "proposals": [
                {
                    "kind": "update_ws_cautions",
                    "title": "Missing target ws error test",
                    "target_memory_key": "ws:nonexistent-ws",
                    "payload": {}
                },
                {
                    "kind": "update_ws_cautions",
                    "title": "Missing cautions array error test",
                    "target_memory_key": "ws:etl-rollup-stream",
                    "payload": { "workstream_slug": "etl-rollup-stream" }
                },
                {
                    "kind": "update_ws_cautions",
                    "title": "Curate ETL Rollup Workstream Cautions",
                    "rationale": "Distilled from user retry & UTC timestamp corrections",
                    "target_memory_key": "ws:etl-rollup-stream",
                    "payload": {
                        "workstream_slug": "etl-rollup-stream",
                        "cautions": [
                            "Start Region-09 rollups from 2023-05 (2023Q1 rows missing)",
                            "Include retry backoff budget, never zero-delay default",
                            "Align log timestamps by UTC day"
                        ]
                    },
                    "source_learning_ids": [lrn_id],
                    "source_turn_refs": ["ses-etl-2#1"]
                }
            ]
        })),
        &[],
    )
    .await;
    assert_eq!(st_cmp, StatusCode::OK);
    let pids = cmp["proposal_ids"].as_array().unwrap();
    assert_eq!(pids.len(), 3);

    // Error paths: missing workstream & missing cautions array
    for bad_pid in [&pids[0], &pids[1]] {
        let (st_bad, _) = call_json(
            &app,
            Method::POST,
            &format!("/api/v1/reflections/{}/apply", bad_pid.as_str().unwrap()),
            None,
            &[],
        )
        .await;
        assert_eq!(st_bad, StatusCode::BAD_REQUEST);
    }

    // Valid apply updates `etl-rollup-stream` cautions, preserves project scope, and promotes `lrn_id`!
    let (st_app, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", pids[2].as_str().unwrap()),
        None,
        &[],
    )
    .await;
    assert_eq!(st_app, StatusCode::OK);

    let (_, det_after) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/etl-rollup-stream",
        None,
        &[],
    )
    .await;
    assert_eq!(
        det_after["workstream"]["scope_id"],
        "project:github.com/org/analytics"
    );
    assert_eq!(
        det_after["workstream"]["cautions"],
        json!([
            "Start Region-09 rollups from 2023-05 (2023Q1 rows missing)",
            "Include retry backoff budget, never zero-delay default",
            "Align log timestamps by UTC day"
        ])
    );
    assert!(det_after["pending_corrections"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn e2e_contract_portable_skill_bundle_materializes_and_executes_offline() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state.clone(), false);

    let src_tmp = tempdir().unwrap();
    let skill_dir = src_tmp.path().join("portable-runner");
    std::fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    std::fs::create_dir_all(skill_dir.join("references")).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: portable-runner\ndescription: Cross-host skill bundle execution test\n---\n\n# Portable Runner\nRun `scripts/verify.sh`.\n",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("scripts/verify.sh"),
        "#!/bin/sh\ncat \"$(dirname \"$0\")/../references/payload.txt\"\n",
    )
    .unwrap();
    std::fs::write(
        skill_dir.join("references/payload.txt"),
        "SKILL_BUNDLE_OK\n",
    )
    .unwrap();

    let (st_reg, reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg, StatusCode::OK);
    let ast_id = reg["asset_id"].as_str().unwrap().to_string();
    assert_eq!(reg["uri"], "skill://workspace/portable-runner");
    assert_eq!(reg["object_count"], 3);

    // Remove the original skill directory completely to simulate running on another machine
    drop(src_tmp);

    // 1. UI tree & health stay `ready`
    let (st_list, list_v) = call_json(&app, Method::GET, "/api/v1/assets?kind=skill", None, &[]).await;
    assert_eq!(st_list, StatusCode::OK);
    assert_eq!(list_v["health_by_id"][&ast_id]["status"], "ready");

    // 2. UI Browse Files (`GET /api/v1/assets/{id}/objects`) & Preview (`GET /api/v1/assets/{id}/content`) work offline
    let (st_objs, objs_v) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/assets/{}/objects", ast_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st_objs, StatusCode::OK);
    assert_eq!(objs_v["count"], 3);

    let preview_md = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/assets/{}/content?preview=1", ast_id))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(preview_md.status(), StatusCode::OK);
    let md_bytes = axum::body::to_bytes(preview_md.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&md_bytes).contains("# Portable Runner"));

    // 3. `chaosfold asset access <uri> --materialize` unpacks into `<space_cache>/skills/portable-runner` and sets +x
    let (st_mat, mat_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "access",
            "uri": "skill://workspace/portable-runner",
            "materialize": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK);
    assert_eq!(mat_v["materialized"], true);
    assert_eq!(mat_v["cache_hit"], false);
    let local_dir = std::path::PathBuf::from(mat_v["local_dir"].as_str().unwrap());
    assert!(local_dir.starts_with(state.store.cache_dir().join("skills")));

    let out = std::process::Command::new(local_dir.join("scripts/verify.sh"))
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "SKILL_BUNDLE_OK\n");
}

#[tokio::test]
async fn web_ui_all_scopes_contract_returns_project_memories_and_evals_when_personal_is_empty() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);
    let project_scope = "project:git.corp.example/acme-web/checkout-app";

    // Seed memories & eval case ONLY in project_scope (`personal` remains 100% empty)
    let (st_r, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/checkout-app.architecture",
        Some(json!({
            "title": "CheckoutApp Architecture Router",
            "description": "Root router for AcmeWeb CheckoutApp memories",
            "body": "Always check canary topology before rollout.",
            "layer": "abstract",
            "is_init": true,
            "scope_id": project_scope
        })),
        &[],
    )
    .await;
    assert_eq!(st_r, StatusCode::OK);

    let (st_c, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/checkout-app.deploy-safety",
        Some(json!({
            "title": "CheckoutApp Deploy Safety",
            "description": "Canary rollout timeout guardrails",
            "body": "Set rollout_timeout_ms before canary promotion.",
            "layer": "detailed",
            "scope_id": project_scope,
            "add_parents": ["checkout-app.architecture"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_c, StatusCode::OK);

    let (st_ev, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "EVAL-CHECKOUT_APP-DEPLOY",
            "question": "canary rollout timeout",
            "answer": "Set rollout_timeout_ms",
            "required_facts": ["rollout_timeout_ms"],
            "source_memory_ids": ["checkout-app.deploy-safety"],
            "scope": project_scope
        })),
        &[],
    )
    .await;
    assert_eq!(st_ev, StatusCode::OK);

    // 1. Web UI `All scopes`: graph/overview, navigate(scope="all"), locate(scope="all"), and evals run(scope="all") all match
    let (st_ov_all, ov_all) = call_json(&app, Method::GET, "/api/v1/graph/overview", None, &[]).await;
    assert_eq!(st_ov_all, StatusCode::OK);
    assert_eq!(ov_all["init_keys"], json!(["checkout-app.architecture"]));
    assert_eq!(ov_all["nodes"].as_array().unwrap().len(), 2);

    let (st_nav_all, nav_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": [], "depth": 0, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_nav_all, StatusCode::OK);
    assert_eq!(nav_all["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(nav_all["nodes"][0]["key"], "checkout-app.architecture");

    let (st_loc_all, loc_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "rollout_timeout_ms", "scopes": ["all"], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_loc_all, StatusCode::OK);
    assert_eq!(loc_all["hits"].as_array().unwrap().len(), 1);
    assert_eq!(loc_all["hits"][0]["key"], "checkout-app.deploy-safety");

    let (st_run_all, run_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "run", "full_suite": true, "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_run_all, StatusCode::OK);
    assert_eq!(run_all["total"], 1);

    // 2. Web UI explicit `personal` scope filter accurately reports 0 init_keys & 0 nodes
    let (st_ov_pers, ov_pers) = call_json(
        &app,
        Method::GET,
        "/api/v1/graph/overview?scope=personal",
        None,
        &[],
    )
    .await;
    assert_eq!(st_ov_pers, StatusCode::OK);
    assert_eq!(ov_pers["init_keys"], json!([]));
    assert_eq!(ov_pers["nodes"], json!([]));

    // 3. Agent CLI with X-Kernel-Scope header and no body `scope` preserves layered [project, personal] view
    let (st_cli_nav, cli_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": [], "depth": 0 })),
        &[("X-Kernel-Scope", project_scope)],
    )
    .await;
    assert_eq!(st_cli_nav, StatusCode::OK);
    assert_eq!(cli_nav["nodes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn e2e_contract_long_session_graph_delta_nudge_across_hosts_without_self_echo() {
    let home = tempdir().unwrap();
    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);

    // Seed router + initial child in `personal` scope
    let _ = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/service.architecture-router",
        Some(json!({
            "title": "Service Architecture Router",
            "description": "Abstract router for service design & rollout",
            "body": "Root router.",
            "layer": "abstract",
            "is_init": true,
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    let _ = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/service.rollout-plan",
        Some(json!({
            "title": "Rollout Plan v1",
            "description": "Initial deployment plan",
            "body": "Start with staging cluster.",
            "layer": "detailed",
            "scope_id": "personal",
            "add_parents": ["service.architecture-router"]
        })),
        &[],
    )
    .await;

    // 1. Start 3 concurrent long sessions across Antigravity, Claude Code, and Cursor
    for (host, sid) in [
        ("antigravity", "ses-agy-long"),
        ("claude", "ses-claude-long"),
        ("cursor", "ses-cursor-long"),
    ] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/hooks",
            Some(json!({
                "host": host,
                "event": "session_start",
                "session_id": sid,
                "cwd": ""
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Agent runs `chaosfold navigate`, `chaosfold locate`, and `chaosfold memory get` in each session
        let (st_nav, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/navigate",
            Some(json!({ "start_ids": [], "depth": 0, "session_id": sid })),
            &[("X-Session-Id", sid)],
        )
        .await;
        assert_eq!(st_nav, StatusCode::OK);

        let (st_loc, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/locate",
            Some(json!({ "query": "Rollout", "session_id": sid })),
            &[("X-Session-Id", sid)],
        )
        .await;
        assert_eq!(st_loc, StatusCode::OK);

        let (st_get, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/memories/service.rollout-plan",
            None,
            &[("X-Session-Id", sid), ("X-Kernel-Client", "kernel-cli")],
        )
        .await;
        assert_eq!(st_get, StatusCode::OK);
    }

    // 2. Session `ses-agy-long` writes its OWN child memory -> ZERO self-echo on `ses-agy-long`,
    //    while `ses-claude-long` and `ses-cursor-long` DO see it as an external router addition!
    let (st_self, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/service.design.cache_a",
        Some(json!({
            "title": "CacheA Design",
            "description": "Added by ses-agy-long",
            "body": "Details",
            "layer": "detailed",
            "scope_id": "personal",
            "add_parents": ["service.architecture-router"]
        })),
        &[("X-Session-Id", "ses-agy-long")],
    )
    .await;
    assert_eq!(st_self, StatusCode::OK);

    let (_, agy_no_echo) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "ses-agy-long",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert!(agy_no_echo["inject_context"].is_null());

    // 3. Another external session updates `service.rollout-plan` and adds `cache_b`
    let _ = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/service.rollout-plan",
        Some(json!({
            "title": "Rollout Plan v2",
            "description": "Updated externally",
            "body": "Updated deployment plan.",
            "scope_id": "personal"
        })),
        &[("X-Session-Id", "ses-external")],
    )
    .await;
    let _ = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/service.design.cache_b",
        Some(json!({
            "title": "CacheB Design",
            "description": "Added externally",
            "body": "Shard routing details.",
            "layer": "detailed",
            "scope_id": "personal",
            "add_parents": ["service.architecture-router"]
        })),
        &[("X-Session-Id", "ses-external")],
    )
    .await;

    // Antigravity (`pre_invocation`) receives external drift + cache_b (NOT its own cache_a), ONCE
    let (_, agy_delta) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "ses-agy-long",
            "cwd": ""
        })),
        &[],
    )
    .await;
    let agy_txt = agy_delta["inject_context"].as_str().unwrap();
    assert!(agy_txt.contains("[Chaosfold Graph Delta]"));
    assert!(agy_txt.contains("`service.rollout-plan`"));
    assert!(agy_txt.contains("`service.design.cache_b`"));
    assert!(!agy_txt.contains("`service.design.cache_a`"));

    let (_, agy_silent) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "pre_invocation",
            "session_id": "ses-agy-long",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert!(agy_silent["inject_context"].is_null());

    // Claude (`user_prompt_submit`) receives external drift + BOTH cache_a & cache_b, ONCE
    let (_, claude_delta) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "user_prompt_submit",
            "session_id": "ses-claude-long",
            "cwd": ""
        })),
        &[],
    )
    .await;
    let claude_txt = claude_delta["inject_context"].as_str().unwrap();
    assert!(claude_txt.contains("`service.rollout-plan`"));
    assert!(claude_txt.contains("`service.design.cache_a`"));
    assert!(claude_txt.contains("`service.design.cache_b`"));

    // Subsequent PostToolUse on Claude in the same turn sees watermark already advanced -> null!
    let (_, claude_post) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses-claude-long",
            "cwd": "",
            "tool_name": "Read",
            "is_read_only": true
        })),
        &[],
    )
    .await;
    assert!(claude_post["inject_context"].is_null());

    // Cursor (`post_tool_use`) delivers the delta on first tool call and stays silent afterward
    let (_, cursor_delta) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "post_tool_use",
            "session_id": "ses-cursor-long",
            "cwd": "",
            "tool_name": "ReadFile",
            "is_read_only": true
        })),
        &[],
    )
    .await;
    let cursor_txt = cursor_delta["inject_context"].as_str().unwrap();
    assert!(cursor_txt.contains("[Chaosfold Graph Delta]"));
    assert!(cursor_txt.contains("`service.design.cache_b`"));

    let (_, cursor_silent) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "cursor",
            "event": "post_tool_use",
            "session_id": "ses-cursor-long",
            "cwd": "",
            "tool_name": "ReadFile",
            "is_read_only": true
        })),
        &[],
    )
    .await;
    assert!(cursor_silent["inject_context"].is_null());
}

#[tokio::test]
async fn contract_skill_and_asset_lifecycle_visibility_and_guardrail() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let app = build_router(state, false);

    let sk_dir = dir.path().join("legacy-ops-sop");
    fs::create_dir_all(&sk_dir).unwrap();
    fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: legacy-ops-sop\ndescription: Superseded alpha SOP\n---\n# Legacy Alpha SOP\n",
    )
    .unwrap();

    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/analytics.alpha-router",
        Some(json!({
            "title": "Analytics Primary Router",
            "layer": "abstract",
            "is_init": true,
            "description": "Governs reliability engineering SOPs",
            "body": "Router"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, saved) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": sk_dir.to_string_lossy(),
            "link_memory_ids": ["analytics.alpha-router"]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved["slug"], "legacy-ops-sop");

    // Materialize to local cache, then deprecate -> must purge local cache, hide from default UI list & memory routing, and block `use` with 409!
    let (st, mat) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "legacy-ops-sop" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mat_dir = std::path::PathBuf::from(mat["local_dir"].as_str().unwrap());
    assert!(mat_dir.exists());

    let (st, dep) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "deprecate",
            "target": "legacy-ops-sop",
            "reason": "Consolidated into service-reliability-sops",
            "replaced_by": "skill://workspace/service-reliability-sops"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dep["lifecycle_status"], "deprecated");
    assert_eq!(dep["cache_purged"], true);
    assert!(!mat_dir.exists());

    // Default Skills Studio read hides deprecated skill; `include_inactive: true` exposes full deprecation metadata
    let (_, ui_default) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(ui_default["total"], 0);

    let (_, ui_inactive) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "list", "scope": "all", "include_inactive": true })),
        &[],
    )
    .await;
    assert_eq!(ui_inactive["total"], 1);
    assert_eq!(ui_inactive["skills"][0]["status"], "deprecated");
    assert_eq!(
        ui_inactive["skills"][0]["replaced_by"],
        "skill://workspace/service-reliability-sops"
    );

    let (st, blocked) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "use", "target": "legacy-ops-sop" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(blocked["error"]
        .as_str()
        .unwrap()
        .contains("skill://workspace/service-reliability-sops"));
}

#[tokio::test]
async fn dynamic_view_v1_end_to_end_contracts_pre_commit_gates_and_browser_escape_hatch() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let uds_app = build_router(state.clone(), false);
    let tcp_app = build_router(state.clone(), true);
    let token = state.auth_token.clone();
    let bearer = format!("Bearer {}", token);
    let cookie = format!("other=1; wb_auth={}", token);

    // 1. Create workstream & register session
    let (st, ws_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "service-reliability",
            "title": "Service Reliability",
            "goal": "Systematic SLO monitoring",
            "scope": "project:local/demo-lab"
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let _ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 2. Schema endpoint (plain + example) & unknown action
    let (st, sch_plain) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "schema" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sch_plain.get("example").is_none());

    let (st, sch_ex) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "schema", "example": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(sch_ex.get("example").is_some());

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "unknown_op" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. Seed shared datasets (`@shared/...` defaults to `"personal"` scope even with project cwd!)
    //    Also verify crystallization hint triggers at >=3 versions, >=5 rows, >=4 cols, 0 linked views.
    let csv_v1 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,160.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let csv_v2 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,162.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let csv_v3 = "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n";
    let mut last_put = Value::Null;
    for payload in [csv_v1, csv_v2, csv_v3] {
        let (st, res) = call_json(
            &uds_app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/service_bounds",
                "format": "csv",
                "content": payload
            })),
            &[(kernel_core::protocol::HEADER_CWD, dir.path().to_str().unwrap())],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        last_put = res;
    }
    assert!(last_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("0 linked views"));
    let bounds_asset = store.get_asset("data://shared/ops/service_bounds").unwrap().unwrap();
    assert_eq!(bounds_asset.scope_id, "personal");

    let now_ts = chrono::Utc::now().to_rfc3339();
    let metrics_csv = format!(
        "service,p99_ms,metric_ts\nSVC-A,150.0,{0}\nSVC-B,450.0,{0}\nSVC-C,170.0,{0}\nSVC-D,185.0,{0}\n",
        now_ts
    );
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": metrics_csv
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Also seed a structured_json doc, a project-scoped dataset, a disabled dataset, and an unhydrated remote stub
    let json_doc_file = dir.path().join("cfg.json");
    fs::write(&json_doc_file, "{\"alpha\":1}").unwrap();
    let (st, json_doc_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/cfg_doc",
            "path": json_doc_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(json_doc_put["next_hint"].is_null());

    let (st, priv_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/secret/proj_only",
            "scope": "project:secret/other",
            "format": "csv",
            "content": "k,v\nA,1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(priv_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("linked_views is empty"));
    assert!(priv_put["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/secret/proj_only --mount nav"));
    let _priv_id = priv_put["asset_id"].as_str().unwrap();

    let (st, dis_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/disabled_tbl",
            "format": "csv",
            "content": "k,v\nA,1\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "asset_id": dis_put["asset_id"],
            "reason": "paused"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_remote_unhydrated".into(),
                uri: "data://shared/ops/remote_telemetry".into(),
                title: "Remote Telemetry".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "s3://bkt/k.parquet".into(),
                mount_name: "s3".into(),
                remote_prefix: "artifacts/k.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 100,
                object_count: 1,
                etag: "deadbeef".into(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: now_ts.clone(),
            }],
        )
        .unwrap();

    // 4. Error & edge-case coverage on `put`, `check`, `ls`, `get`
    for (bad_body, expected_status) in [
        (json!({ "action": "put" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "bad://uri" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "mount": "bad" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "path": "/no/such/spec.json" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put", "target": "@shared/ops/v", "content": "{bad" }), StatusCode::UNPROCESSABLE_ENTITY),
        (json!({ "action": "put", "target": "view://ws/missing_ws/v", "content": serde_json::to_string(&sch_ex["example"]).unwrap() }), StatusCode::NOT_FOUND),
        (json!({ "action": "ls", "mount": "floating" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "ls", "target": "bad://uri" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "get" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "get", "target": "@shared/ops/missing_v" }), StatusCode::NOT_FOUND),
        (json!({ "action": "check", "target": "bad://uri", "content": "{}" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "check", "content": "{bad" }), StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let (st, _) = call_json(&uds_app, Method::POST, "/api/v1/views/manage", Some(bad_body), &[]).await;
        assert_eq!(st, expected_status);
    }

    // Input resolution diagnostics (invalid URI, missing, disabled, scope-forbidden, json-doc, unhydrated)
    let bad_inputs_spec = json!({
        "schema_v": 1,
        "inputs": {
            "i_bad": "http://bad",
            "i_miss": "data://shared/ops/does_not_exist",
            "i_dis": "data://shared/ops/disabled_tbl",
            "i_priv": "data://shared/secret/proj_only",
            "i_json": "data://shared/ops/cfg_doc",
            "i_rem": "data://shared/ops/remote_telemetry"
        },
        "queries": { "main": { "sql": "SELECT 1 AS k" } },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, bad_in_rep) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/ops/test_in",
            "content": serde_json::to_string(&bad_inputs_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_in_rep["error_count"], 6);

    // Put blocked when error assertion fails on initial publish (`ASSERTION_FAILED_ON_PUT`) or secret detected
    let failing_v1_spec = json!({
        "schema_v": 1,
        "inputs": { "v": "data://shared/ops/service_bounds" },
        "queries": {
            "main": {
                "sql": "SELECT service FROM v WHERE 1 = 0",
                "assertions": [{ "id": "must_have_rows", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, fail_put_rep) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "content": serde_json::to_string(&failing_v1_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(fail_put_rep["diagnostics"][0]["code"], "ASSERTION_FAILED_ON_PUT");

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "title": "sk-abcdefghijklmnopqrstuvwxyz123456",
            "content": serde_json::to_string(&failing_v1_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // 5. Publish real Service SLO Monitor (`@shared/ops/slo_monitor`) + Draft check + Peer duplicate warning
    let monitor_spec = json!({
        "schema_v": 1,
        "title": "Service SLO Monitor",
        "description": "LEFT JOIN monitor with base_coverage",
        "inputs": {
            "v": "data://shared/ops/service_bounds",
            "q": "data://shared/ops/live_metrics"
        },
        "queries": {
            "main": {
                "sql": "SELECT v.service, v.name, q.p99_ms, v.lower_bound, v.upper_bound, ROUND((q.p99_ms - v.lower_bound) / v.lower_bound, 4) AS vs_low_pct, CASE WHEN q.p99_ms IS NULL THEN 'MISSING_METRIC' WHEN q.p99_ms < v.lower_bound THEN 'BELOW_TARGET' WHEN q.p99_ms > v.upper_bound THEN 'ABOVE_TARGET' ELSE 'NOMINAL_ZONE' END AS signal, q.metric_ts FROM v LEFT JOIN q ON v.service = q.service",
                "base_coverage": { "input": "v" },
                "assertions": [
                    { "id": "min5", "severity": "error", "rule": { "type": "min_rows", "value": 5 } }
                ]
            }
        },
        "blocks": [
            { "id": "health", "type": "assertion_banner", "query": "main" },
            { "id": "kpis", "type": "kpi_strip", "query": "main", "items": [
                { "label": "Missing Telemetry", "agg": "count_where", "column": "signal", "eq": "MISSING_METRIC", "tone": "amber" }
            ]},
            { "id": "grid", "type": "data_table", "query": "main", "row_key": "service",
              "columns": [
                  { "key": "service", "label": "Service", "format": "mono" },
                  { "key": "vs_low_pct", "label": "Vs Low", "format": "percent:1" },
                  { "key": "signal", "label": "Signal", "format": "badge" }
              ]
            },
            {
                "id": "composed_p99",
                "type": "chart",
                "query": "main",
                "title": "Latency vs Target Band",
                "span": 1,
                "x_field": "service",
                "layers": [
                    { "kind": "bar", "y_field": "p99_ms", "color_by_sign": true },
                    { "kind": "line", "y_field": "lower_bound", "tone": "indigo", "style": "dashed" }
                ],
                "ref_lines": [{ "value": 150.0, "label": "Ref 150", "tone": "amber", "style": "dotted" }],
                "regions": [{ "y_min": 140.0, "y_max": 220.0, "label": "Target Band", "tone": "emerald" }],
                "sub_pane": {
                    "title": "SLO Target Gap",
                    "layers": [{ "kind": "bar", "y_field": "vs_low_pct", "color_by_sign": true }]
                }
            },
            {
                "id": "gap_hbar",
                "type": "chart",
                "query": "main",
                "title": "Gap HBar",
                "span": 1,
                "chart_type": "hbar",
                "x_field": "service",
                "y_field": "vs_low_pct",
                "color_by_sign": true
            }
        ]
    });
    let spec_file = dir.path().join("monitor_spec.json");
    fs::write(&spec_file, serde_json::to_string_pretty(&monitor_spec).unwrap()).unwrap();

    let (st, draft_ok) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "path": spec_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(draft_ok["mode"], "draft_check");

    let (st, put_v1) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "path": spec_file.to_string_lossy()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let view_id = put_v1["view"]["id"].as_str().unwrap().to_string();
    assert_eq!(put_v1["view"]["version"], 1);

    // Evolve 6 times to cover bounded 5-version history trimming + title/description/mount overrides
    for idx in 2..=6 {
        let (st, up) = call_json(
            &uds_app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "put",
                "target": "@shared/ops/slo_monitor",
                "title": format!("Service SLO Monitor r{}", idx),
                "description": "Updated desc",
                "mount": "nav",
                "path": spec_file.to_string_lossy()
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(up["view"]["version"], idx);
    }

    // Scope ownership guard: trying to overwrite `personal` view from `project:other` returns 403
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/slo_monitor",
            "scope": "project:other/intruder",
            "path": spec_file.to_string_lossy()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Hard cross-mount mirror guard: mirroring exact `{service_bounds, telemetry}` to `@ws/board` returns 422 `CROSS_MOUNT_MIRROR_VIEW`
    let (st, mirror_block) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board",
            "content": serde_json::to_string(&monitor_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(mirror_block["diagnostics"][0]["code"], "CROSS_MOUNT_MIRROR_VIEW");
    assert!(mirror_block["diagnostics"][0]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view classify"));

    // Distinct input set (`{service_bounds, telemetry, board_extra}`) sharing primary input emits `DUPLICATE_PRIMARY_INPUT_VIEW` warning + binds to `@ws/board`
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board_extra",
            "format": "csv",
            "content": "service,note\nSVC-A,core\n"
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let mut ws_board_spec = monitor_spec.clone();
    ws_board_spec["inputs"]["z_extra"] = json!("data://ws/service-reliability/board_extra");
    let (st, ws_view_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/board",
            "content": serde_json::to_string(&ws_board_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_view_put["warnings"][0]["code"], "DUPLICATE_PRIMARY_INPUT_VIEW");

    // Reverse cross-mount mirror guard: mirroring `@ws/board`'s exact 3-input set into `@shared/*` also returns 422 `CROSS_MOUNT_MIRROR_VIEW`
    let (st, rev_mirror_block) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/board_dup",
            "content": serde_json::to_string(&ws_board_spec).unwrap()
        })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        rev_mirror_block["diagnostics"][0]["code"],
        "CROSS_MOUNT_MIRROR_VIEW"
    );
    assert!(rev_mirror_block["diagnostics"][0]["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view deprecate"));

    // Verify `ws status`, `getWorkstreamDetail`, `locate` (`entity_type == "view"`), `ls`, `get`, `check`, and `/api/v1/views/run`
    // Single-entity linkage: `@shared/ops/slo_monitor` (created while bound to `service-reliability`) AND `@ws/board` both surface in `active_views`!
    let (st, ws_det) = call_json(&uds_app, Method::GET, "/api/v1/workstreams/service-reliability", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_det["active_views"].as_array().unwrap().len(), 2);

    let (st, ws_st) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st["active_views"].as_array().unwrap().len(), 2);
    assert_eq!(ws_st["nav_views"].as_array().unwrap().len(), 1);
    assert_eq!(
        ws_st["nav_views"][0]["shorthand"],
        "@shared/ops/slo_monitor"
    );
    assert_eq!(ws_st["nav_views"][0]["health_status"], "passed");

    let (st, ws_slug_st) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "service-reliability" })),
        &[("x-session-id", "ses_view_e2e")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_slug_st["active_views"].as_array().unwrap().len(), 2);
    assert_eq!(ws_slug_st["nav_views"].as_array().unwrap().len(), 1);

    let (st, hook_start) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "antigravity",
            "event": "session_start",
            "session_id": "ses_view_e2e",
            "cwd": dir.path().to_str().unwrap(),
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_start["inject_context"]
        .as_str()
        .unwrap()
        .contains("`@shared/ops/slo_monitor` (passed)"));

    let (st, loc_views) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "SLO Target Monitor", "scopes": ["views"], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_views["related_evidence"]
        .as_array()
        .unwrap()
        .iter()
        .any(|h| h["entity_type"] == "view"));

    for ls_body in [
        json!({ "action": "ls" }),
        json!({ "action": "ls", "mount": "nav" }),
        json!({ "action": "ls", "mount": "ws", "target": "@ws" }),
        json!({ "action": "ls", "target": "@shared/ops" }),
        json!({ "action": "ls", "target": "view://shared/ops/slo_monitor" }),
        json!({ "action": "ls", "target": "@ws/board", "workstream": "service-reliability" }),
    ] {
        let (st, ls_res) = call_json(&uds_app, Method::POST, "/api/v1/views/manage", Some(ls_body), &[]).await;
        assert_eq!(st, StatusCode::OK);
        assert!(ls_res["total"].as_u64().unwrap() >= 1);
    }

    let (st, get_by_id) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": view_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(get_by_id["provenance"]["versions"].as_array().unwrap().len(), 5);

    let (st, saved_chk) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops/slo_monitor" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(saved_chk["mode"], "saved_check");

    let (st, run_q) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fslo_monitor",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_q["passed"], true);
    assert_eq!(run_q["spec"]["blocks"][3]["chart_type"], "composed");
    assert_eq!(run_q["spec"]["blocks"][3]["span"], 1);
    assert_eq!(run_q["spec"]["blocks"][4]["chart_type"], "hbar");

    let (st, run_id) = call_json(
        &uds_app,
        Method::GET,
        &format!("/api/v1/views/{}/run", view_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_id["uri"], "view://shared/ops/slo_monitor");

    // 6. `chaosfold data put` Pre-Commit Hard Gate (422 on numeric degradation, missing column, and assertion regression!)
    // 6a. Numeric -> String degradation (`p99_ms` has '150ms') -> 422 DATASET_NUMERIC_DEGRADATION
    let (st, deg_err) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": "service,p99_ms,metric_ts\nSVC-A,150ms,2026-01-23T00:00:00Z\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(deg_err["code"], "DATASET_NUMERIC_DEGRADATION");

    // 6b. Breaking column rename (`lower_bound` -> `min_bound` dropping `lower_bound`) -> 422 LINKED_VIEW_BROKEN
    let (st, brk_col) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,min_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(brk_col["code"], "LINKED_VIEW_BROKEN");

    // 6c. Assertion regression (`service_bounds` drops to 2 rows violating `min5`) -> 422 LINKED_VIEW_ASSERTION_REGRESSION
    let (st, brk_ass) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(brk_ass["code"], "LINKED_VIEW_ASSERTION_REGRESSION");

    // 6d. Valid update updates `linked_views` cleanly!
    let (st, good_q_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/live_metrics",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,148.5,{0}\nSVC-B,452.0,{0}\nSVC-C,171.0,{0}\nSVC-D,185.0,{0}\n", now_ts)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(good_q_put["linked_views"].as_array().unwrap().len(), 2);
    let q_hint = good_q_put["next_hint"].as_str().unwrap();
    assert!(q_hint.contains("Referenced by view(s)"));
    assert!(q_hint.contains("@shared/ops/slo_monitor"));
    assert!(q_hint.contains("@ws/board"));
    assert!(q_hint.contains("chaosfold view check"));

    // 7. Lifecycle: disable -> conflict on run -> enable -> green deprecate -> staleness failure -> CLI deprecate blocked (422) -> Browser-only `archive_broken`!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "@ws/board", "workstream": "service-reliability", "reason": "temp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=%40ws%2Fboard&workstream=service-reliability",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "enable", "target": "@ws/board", "workstream": "service-reliability" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, dep_ok) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "deprecate",
            "target": "@ws/board",
            "workstream": "service-reliability",
            "reason": "promoted to shared",
            "replaced_by": "view://shared/ops/slo_monitor"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dep_ok["verification_status"], "deprecated");

    // Publish a tight-freshness view (`max_hours: 0.0006` = 2.16s, seeded at age 1.4s -> green now, stale after 850ms)
    let fresh_now = (chrono::Utc::now() - chrono::Duration::milliseconds(1400)).to_rfc3339();
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\n", fresh_now)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let ephemeral_spec = json!({
        "schema_v": 1,
        "inputs": { "q": "data://shared/ops/ephemeral_telemetry" },
        "queries": {
            "main": {
                "sql": "SELECT service, metric_ts FROM q",
                "assertions": [
                    { "id": "tight_ttl", "severity": "error", "rule": { "type": "freshness_max_hours", "column": "metric_ts", "max_hours": 0.0006 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, ttl_put_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ttl_monitor",
            "content": serde_json::to_string(&ephemeral_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK, "ttl_monitor put failed: {}", ttl_put_res);

    tokio::time::sleep(std::time::Duration::from_millis(850)).await;

    // CLI `deprecate` MUST be blocked with 422 VIEW_CURRENTLY_FAILING!
    let (st, dep_blocked) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "deprecate", "target": "@shared/ops/ttl_monitor" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(dep_blocked["code"], "VIEW_CURRENTLY_FAILING");

    // Updating `ephemeral_telemetry` with another already-stale timestamp while `ttl_monitor` was ALREADY red
    // is NOT a Green->Red regression: it saves cleanly and records `status: "failed"` on `linked_views`!
    let still_stale_ts = (chrono::Utc::now() - chrono::Duration::seconds(10)).to_rfc3339();
    let (st, stale_upd) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\nSVC-B,{}\n", still_stale_ts, still_stale_ts)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stale_upd["linked_views"][0]["status"], "failed");

    // UDS caller (even forging Origin + Cookie!) MUST get 403 FORBIDDEN on `archive_broken`!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "archive_broken", "target": "@shared/ops/ttl_monitor" })),
        &[
            ("host", "127.0.0.1:23653"),
            ("origin", "http://127.0.0.1:23653"),
            ("cookie", &cookie),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // TCP caller with Bearer token only (CLI/API script, no browser cookie+origin) MUST also get 403 FORBIDDEN!
    let (st, _) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "archive_broken", "target": "@shared/ops/ttl_monitor" })),
        &[
            ("host", "127.0.0.1:23653"),
            ("authorization", &bearer),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Real Browser UI request over TCP (`Host` + allowed `Origin` + valid `wb_auth` Cookie) SUCCEEDS!
    let (st, arch_ok) = call_json(
        &tcp_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "archive_broken",
            "target": "@shared/ops/ttl_monitor",
            "reason": "Human retired stale experimental monitor"
        })),
        &[
            ("host", "127.0.0.1:23653"),
            ("origin", "http://127.0.0.1:23653"),
            ("cookie", &cookie),
        ],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(arch_ok["verification_status"], "archived");
    assert!(arch_ok["archived_snapshot_uri"]
        .as_str()
        .unwrap()
        .contains("#archived-"));

    // Re-creating `@shared/ops/ttl_monitor` after human archive resets cleanly to v1 without old `tight_ttl` ratchet!
    let relaxed_spec = json!({
        "schema_v": 1,
        "inputs": { "q": "data://shared/ops/ephemeral_telemetry" },
        "queries": {
            "main": {
                "sql": "SELECT service, metric_ts FROM q",
                "assertions": [
                    { "id": "min1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }
                ]
            }
        },
        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
    });
    let (st, reborn) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ttl_monitor",
            "content": serde_json::to_string(&relaxed_spec).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reborn["view"]["version"], 1);

    // 8. Exhaustive error/edge contracts: `include_inactive`, `locate` zero-match, draft/saved `check` errors,
    //    `put` input/compile/assertion errors, unhydrated remote sibling (`pending_hydration`), disabled sibling (`LINKED_VIEW_BROKEN`),
    //    and forward-compatible skip on unknown `schema_v` recipe rows!
    let (st, ls_inact) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls", "include_inactive": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ls_inact["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|it| it["uri"].as_str().unwrap().contains("#archived-")));

    let (st, loc_nomatch) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "zzz_unmatched_view_token_999", "scopes": ["views"], "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(loc_nomatch["related_evidence"].as_array().unwrap().is_empty());

    // Error paths on `run_view_query`, `check`, `put`, and `disable`
    let (st, _) = call_json(&uds_app, Method::GET, "/api/v1/views/run", None, &[]).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fnope",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": "bad_uri_no_ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "path": "/nonexistent/draft_view.json" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "bad_uri_no_ws" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@ws/board", "workstream": "service-reliability" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT); // deprecated -> inactive!
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "target": "@shared/ops/slo_monitor",
            "scope": "personal",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": { "main": { "sql": "SELECT missing_col FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // `put` with missing input dataset (L1078), SQL compile error (L1105), and warn+error assertion failure (L1127)
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_in",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/nonexistent_ds" },
                "queries": { "main": { "sql": "SELECT 1 FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_sql",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": { "main": { "sql": "SELECT missing_col FROM v" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/bad_assert",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "v": "data://shared/ops/service_bounds" },
                "queries": {
                    "main": {
                        "sql": "SELECT service FROM v",
                        "assertions": [
                            { "id": "ok_warn", "severity": "warn", "rule": { "type": "min_rows", "value": 999 } },
                            { "id": "fail_err", "severity": "error", "rule": { "type": "min_rows", "value": 999 } }
                        ]
                    }
                },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "disable", "target": "view://shared/ops/nope" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Seed unhydrated remote sibling assets (`structured_dataset` + `structured_json`, with blake3 / local_blob / etag fallbacks)
    // and verify `pending_hydration` on `chaosfold data put` + forward-compatible skip on tampered/future `view_v1` rows!
    use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
    use kernel_core::ops::{ActorRef, OpPayload};
    let ts_now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_rem_1".into(),
                    uri: "data://shared/ops/remote_telemetry".into(),
                    title: "Remote Telemetry".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://b/telemetry.parquet".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "artifacts/telemetry.parquet".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 100,
                    object_count: 1,
                    etag: "etag_fallback_1234".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "version": "v1", "blake3": "b3_remote_telemetry_hash_1234567890" },
                            { "version": "v2", "blake3": "", "local_blob_sha256": "missing_local_sha" },
                            { "version": "v3", "blake3": "" }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_rem_json".into(),
                    uri: "data://shared/ops/remote_doc".into(),
                    title: "Remote Doc".into(),
                    description: String::new(),
                    kind: "structured_json".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://b/doc.json".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "artifacts/doc.json".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: 50,
                    object_count: 1,
                    etag: "etag_json_123456".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                // View binding unhydrated `remote_telemetry@v1`, `remote_telemetry@v2`, `remote_telemetry` (v3), `remote_doc`, missing dataset, and invalid URI
                OpPayload::RecipeUpsert {
                    id: "rcp_unhydrated_sib".into(),
                    uri: "view://shared/ops/telemetry_cross".into(),
                    title: "Telemetry Cross".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: serde_json::to_string(&json!({
                        "schema_v": 1,
                        "inputs": {
                            "q": "data://shared/ops/ephemeral_telemetry",
                            "fx1": "data://shared/ops/remote_telemetry@v1",
                            "fx2": "data://shared/ops/remote_telemetry@v2",
                            "fx3": "data://shared/ops/remote_telemetry",
                            "doc": "data://shared/ops/remote_doc",
                            "miss": "data://shared/ops/not_synced_yet",
                            "bad": "not_a_valid_data_uri"
                        },
                        "queries": { "main": { "sql": "SELECT service FROM q" } },
                        "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
                    }))
                    .unwrap(),
                    input_assets: vec!["data://shared/ops/ephemeral_telemetry".into()],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_now.clone(),
                },
                // Forward-compatible future `schema_v: 99` row in `view_v1`
                OpPayload::RecipeUpsert {
                    id: "rcp_future_v99".into(),
                    uri: "view://shared/ops/future_v99".into(),
                    title: "Future Spec".into(),
                    description: String::new(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: "{\"schema_v\": 99}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_now,
                },
            ],
        )
        .unwrap();

    // Executing future_v99 returns 422 validation error cleanly
    let (st, _) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Ffuture_v99",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Updating `ephemeral_telemetry` skips `future_v99` and marks `telemetry_cross` as `pending_hydration`!
    let fresh_final = chrono::Utc::now().to_rfc3339();
    let (st, pending_res) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/ephemeral_telemetry",
            "format": "csv",
            "content": format!("service,metric_ts\nSVC-A,{}\n", fresh_final)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(pending_res["linked_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|lv| lv["uri"] == "view://shared/ops/telemetry_cross" && lv["status"] == "pending_hydration"));

    // Also test sibling dataset disabled while local (`422 LINKED_VIEW_BROKEN` from `resolve_view_inputs`) + asset without blake3 in provenance (`etag` fallback)
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "disable",
            "target": "data://shared/ops/live_metrics",
            "uri": "data://shared/ops/live_metrics",
            "id": "data://shared/ops/live_metrics",
            "reason": "maintenance"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Running `val_monitor` while its `telemetry` input is disabled returns 422 (`INACTIVE_INPUT_DATASET`)
    let (st, run_disabled_in) = call_json(
        &uds_app,
        Method::GET,
        "/api/v1/views/run?target=view%3A%2F%2Fshared%2Fops%2Fslo_monitor",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(run_disabled_in["diagnostics"][0]["code"], "INACTIVE_INPUT_DATASET");

    // Out-of-order cross-device sync: view arrives before its dataset exists (`existing_asset.is_none()`), then `chaosfold data put` validates & activates it!
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_synced_ahead".into(),
                uri: "view://shared/ops/late_ds_monitor".into(),
                title: "Late DS Monitor".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: serde_json::to_string(&json!({
                    "schema_v": 1,
                    "inputs": { "d": "data://shared/ops/late_arriving_ds" },
                    "queries": {
                        "main": {
                            "sql": "SELECT service FROM d",
                            "assertions": [{ "id": "m1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }]
                        }
                    },
                    "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
                }))
                .unwrap(),
                input_assets: vec!["data://shared/ops/late_arriving_ds".into()],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, late_put) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/late_arriving_ds",
            "format": "csv",
            "content": "service\nSVC-F\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(late_put["linked_views"][0]["status"], "passed");

    let (st, sib_brk) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/service_bounds",
            "format": "csv",
            "content": "service,name,lower_bound,upper_bound\nSVC-A,Gateway,165.0,210.0\nSVC-B,AuthEdge,380.0,440.0\nSVC-C,SearchIndex,150.0,195.0\nSVC-D,CacheProxy,170.0,220.0\nSVC-E,WorkerPool,450.0,560.0\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(sib_brk["code"], "LINKED_VIEW_BROKEN");

    // Seed a local dataset whose `provenance.versions` lacks `blake3` -> `asset_blake3_for_version` falls back to `etag`!
    let existing_ephem = store.get_asset("data://shared/ops/ephemeral_telemetry").unwrap().unwrap();
    store
        .commit_ops(
            ActorRef { kind: "test".into(), client: "sync".into(), session_id: None },
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_legacy_etag".into(),
                uri: "data://shared/ops/legacy_etag_ds".into(),
                title: "Legacy Etag DS".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: existing_ephem.local_blob_sha256,
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: existing_ephem.byte_size,
                object_count: 1,
                etag: "legacy_etag_hash".into(),
                schema: existing_ephem.schema,
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({ "versions": [{ "version": "v1", "blake3": "" }] }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &uds_app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "check",
            "content": serde_json::to_string(&json!({
                "schema_v": 1,
                "inputs": { "l": "data://shared/ops/legacy_etag_ds" },
                "queries": { "main": { "sql": "SELECT service FROM l" } },
                "blocks": [{ "id": "b", "type": "assertion_banner", "query": "main" }]
            })).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
}

#[tokio::test]
async fn all_api_handlers_preserve_sqlite_snapshot_and_oplog_replayability() {
    let dir = tempdir().unwrap();
    let skill_src = tempdir().unwrap();
    fs::write(
        skill_src.path().join("SKILL.md"),
        "---\nname: replay-guard-skill\ndescription: Verify skill control plane replay\n---\n# Skill\n",
    )
    .unwrap();

    let pre_wipe_digests = {
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state.clone(), false);
        let scope = "project:local/replay-e2e";
        let hdr = [("X-Session-Id", "ses_replay_e2e"), ("X-Scope-Id", scope)];

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/sessions/register",
            Some(json!({
                "session_id": "ses_replay_e2e",
                "client": "test",
                "cwd": dir.path().to_string_lossy(),
                "repo_root": dir.path().to_string_lossy(),
                "scope_id": scope,
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // 1. Workstream + Ref + Todo + Memory Graph + Learning + Timeline + Skill + Data + View + Eval + Daily
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "create",
                "slug": "replay-guard-ws",
                "title": "Replay Guard WS",
                "goal": "Ensure zero unreplayable SQLite state",
                "current_state": "# Status\nPhase 1",
                "add_cautions": ["All persistent state must flow through OpLog + Snapshot"],
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "add_ref",
                "slug": "replay-guard-ws",
                "ref_name": "spec.md",
                "ref_description": "Replayability spec",
                "ref_content": "# Spec\nSnapshot + Tail OpLog == Live SQLite",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, td_created) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "create",
                "workstream": "replay-guard-ws",
                "title": "Add schema classification guard",
                "priority": 1,
                "status": "active",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let todo_id = td_created["todo"]["id"].as_str().unwrap().to_string();

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/memories/replay.router",
            Some(json!({
                "key": "replay.router",
                "title": "Replay Router",
                "layer": "abstract",
                "is_init": true,
                "description": "Router for replay guard tests",
                "body": "## Overview\nRoutes to leaf rules.",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/memories/replay.leaf-invariant",
            Some(json!({
                "key": "replay.leaf-invariant",
                "title": "SQLite Replayability Invariant",
                "layer": "procedural",
                "add_parents": ["replay.router"],
                "description": "Never bypass OpLog for persistent SQLite tables",
                "body": "Always wire OpPayload + SnapshotRecord for persistent Control Plane tables.",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "learning_type": "correction",
                "summary": "Direct conn.execute on Control Plane tables -> lost on schema upgrade",
                "details": "Use commit_ops + SnapshotRecord",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({
                "workstream": "replay-guard-ws",
                "kind": "milestone",
                "summary": "Verified replay guard",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/skills/manage",
            Some(json!({
                "action": "save",
                "path": skill_src.path().to_string_lossy(),
                "slug": "replay-guard-skill",
                "link_memory_ids": ["replay.router"],
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": "@ws/metrics",
                "workstream": "replay-guard-ws",
                "format": "csv",
                "content": "metric,val\ncoverage,100\n",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/views/manage",
            Some(json!({
                "action": "put",
                "target": "@ws/metrics_monitor",
                "workstream": "replay-guard-ws",
                "content": serde_json::to_string(&json!({
                    "schema_v": 1,
                    "mount": "ws",
                    "inputs": { "m": "data://ws/replay-guard-ws/metrics" },
                    "queries": {
                        "main": {
                            "sql": "SELECT metric, val FROM m",
                            "assertions": [{ "id": "min1", "severity": "error", "rule": { "type": "min_rows", "value": 1 } }]
                        }
                    },
                    "blocks": [{
                        "id": "tbl",
                        "type": "data_table",
                        "query": "main",
                        "row_key": "metric",
                        "columns": [
                            { "key": "metric", "label": "Metric", "format": "mono" },
                            { "key": "val", "label": "Value", "format": "number:0" }
                        ]
                    }]
                })).unwrap(),
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/views/run?target=view%3A%2F%2Fws%2Freplay-guard-ws%2Fmetrics_monitor",
            None,
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({
                "action": "record",
                "case_id": "eval.replay.guard",
                "question": "SQLite Replayability Invariant",
                "description": "Verify eval case & run survive snapshot + tail replay",
                "answer": "Wire OpPayload + SnapshotRecord",
                "source_memory_ids": ["replay.leaf-invariant"],
                "status": "active",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, ev_run_1) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({
                "action": "run",
                "case_ids": ["eval.replay.guard"],
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ev_run_1["total"], 1);

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/daily/2026-01-23",
            Some(json!({
                "headline": "Shipped SQLite Replayability Gate",
                "summary": "Verified across all handlers",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        // Gate check #1: live DB matches pure OpLog replay before compaction
        let doc_pre = store.doctor_verify().unwrap();
        assert!(
            doc_pre.ok,
            "pre-compact doctor mismatches: count={:?} content={:?}",
            doc_pre.count_mismatches, doc_pre.content_mismatches
        );

        // 2. Compact into chunked snapshot (pruning covered segments), then execute post-snapshot tail + WAL handler mutations!
        store.compact_local(0, true).unwrap();

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({
                "action": "put",
                "target": "@ws/metrics",
                "workstream": "replay-guard-ws",
                "format": "csv",
                "content": "metric,val\ncoverage,100\ne2e_gates,3\n",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        store.seal_wal().unwrap(); // Sealed post-snapshot tail segment

        // Unsealed WAL mutations via handlers (`todo update` + second `eval run`)
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "update",
                "id": todo_id,
                "status": "done",
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({
                "action": "run",
                "case_ids": ["eval.replay.guard"],
            })),
            &hdr,
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let doc_post = store.doctor_verify().unwrap();
        assert!(
            doc_post.ok,
            "post-compact doctor mismatches: count={:?} content={:?}",
            doc_post.count_mismatches, doc_post.content_mismatches
        );

        let conn = store.open_read_conn().unwrap();
        kernel_store::compute_control_plane_digests(&conn, true).unwrap()
    };

    // 3. Physically delete `cache/index.db` (simulating SQLITE_SCHEMA_VERSION bump) and reopen Store!
    fs::remove_dir_all(dir.path().join("cache")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    let reopened_doc = reopened.doctor_verify().unwrap();
    assert!(reopened_doc.ok);
    assert_eq!(reopened.latest_eval_runs(10).unwrap().len(), 1);
    assert_eq!(reopened.table_counts().unwrap()["eval_runs"], 2);

    let reopened_conn = reopened.open_read_conn().unwrap();
    let post_wipe_digests =
        kernel_store::compute_control_plane_digests(&reopened_conn, true).unwrap();
    assert_eq!(pre_wipe_digests, post_wipe_digests);
}

#[tokio::test]
async fn contract_cross_replica_zero_local_blobs_full_ui_parity_and_edge_branches() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, SyncEncryptionMode, TranscriptEncryptionMode,
    };
    use kernel_core::models::{now_utc_rfc3339, AssetDescriptor, AssetRecord};
    use kernel_core::ops::{ActorRef, OpPayload};
    use kernel_daemon::asset_store::{table_snapshot_to_preview, inspect_unified_asset_health};
    use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
    use kernel_store::tables_db::ColumnDef;
    use kernel_store::OpLogManager;
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};

    let home_a = tempdir().unwrap();
    let remote_dp = tempdir().unwrap();

    let make_dp_cfg = |tx_enc: TranscriptEncryptionMode, tbl_enc: bool, dp_enabled: bool| {
        let mut cfg = Config::default();
        if dp_enabled {
            cfg.mounts.insert(
                "personal_storage".into(),
                MountConfig {
                    backend: "fs".into(),
                    access_mode: "read_write".into(),
                    ..MountConfig::default()
                },
            );
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "personal_storage".into(),
                root: remote_dp.path().to_string_lossy().to_string(),
                mount_sentinel: String::new(),
                share_sync_opendal: false,
                sync_transcripts: true,
                transcript_encryption: tx_enc,
                sync_tables: true,
                encrypt_tables: tbl_enc,
                max_cache_gb: 2,
            };
        }
        cfg.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        cfg
    };

    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key_bytes, true).unwrap();
    // 0. First push encrypted crystallized table `enc_ledger` while `encrypt_tables=true`
    //    (monotonic encryption keeps `enc_ledger` encrypted while later plaintext datasets stay plaintext!)
    make_dp_cfg(TranscriptEncryptionMode::XChaCha20Poly1305, true, true)
        .save(home_a.path())
        .unwrap();

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    store_a
        .tables_db()
        .create_table(
            "enc_ledger",
            &[ColumnDef {
                name: "k".into(),
                col_type: "TEXT".into(),
            }],
        )
        .unwrap();
    let mut er = serde_json::Map::new();
    er.insert("k".into(), json!("secret_row"));
    store_a.tables_db().upsert_rows("enc_ledger", &[er]).unwrap();
    let dp_rep_0 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(dp_rep_0.tables_pushed, 1);

    make_dp_cfg(TranscriptEncryptionMode::XChaCha20Poly1305, false, true)
        .save(home_a.path())
        .unwrap();

    let rep_a_id = store_a.replica().replica_id;
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // 1. Author `data://shared/inventory/demo_inventory_latest` (Parquet) + `data://shared/inventory/config.json` (JSON doc) on Replica A
    let now_str = now_utc_rfc3339();
    let (st, put_inventory) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_inventory_latest",
            "format": "csv",
            "content": "service,replicas,base_ms\nSVC-A,100,120.0\nSVC-B,200,45.5\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let inventory_id = put_inventory["asset_id"].as_str().unwrap().to_string();

    let (st, _put_telemetry) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,125.0,{0}\nSVC-B,46.0,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, put_jdoc) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/config_doc",
            "format": "json-doc",
            "content": "{\"threshold_band\":0.05}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let jdoc_id = put_jdoc["asset_id"].as_str().unwrap().to_string();

    // 2. Materialize `dataset://crystallized/demo_summary` (`fs://...` Data Plane Parquet)
    let (st, mat_sum) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "demo_summary",
            "sql": "SELECT service, replicas FROM shared_inventory_demo_inventory_latest ORDER BY service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cryst_ds_id = mat_sum["asset_id"].as_str().unwrap().to_string();

    // 3. Create active `chaosfold view` joining `demo_inventory_latest` + `demo_telemetry`
    let view_spec = json!({
        "schema_v": 1,
        "inputs": {
            "inventory": "data://shared/inventory/demo_inventory_latest",
            "telemetry": "data://shared/inventory/demo_telemetry"
        },
        "queries": {
            "main": {
                "sql": "SELECT h.service, h.replicas, q.p99_ms FROM inventory h LEFT JOIN telemetry q ON h.service = q.service",
                "base_coverage": { "input": "inventory" },
                "assertions": [
                    { "id": "pos_ms", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE p99_ms IS NULL OR p99_ms <= 0", "op": "==", "value": 0 } }
                ]
            }
        },
        "blocks": [
            { "id": "b1", "type": "assertion_banner", "query": "main" },
            { "id": "t1", "type": "data_table", "query": "main", "row_key": ["service"], "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99 Latency" }] }
        ]
    });
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://shared/inventory/inventory_monitor",
            "content": view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Create `tables.db` table `service_inventory`, plus ingest 2 transcript sessions (one with missing local `.zst` to test resilient push)
    store_a
        .tables_db()
        .create_table(
            "service_inventory",
            &[
                ColumnDef {
                    name: "service".into(),
                    col_type: "TEXT".into(),
                },
                ColumnDef {
                    name: "requests".into(),
                    col_type: "INTEGER".into(),
                },
            ],
        )
        .unwrap();
    let mut r1 = serde_json::Map::new();
    r1.insert("service".into(), json!("svc_a"));
    r1.insert("requests".into(), json!(10));
    let mut r2 = serde_json::Map::new();
    r2.insert("service".into(), json!("svc_b"));
    r2.insert("requests".into(), json!(20));
    store_a.tables_db().upsert_rows("service_inventory", &[r1, r2]).unwrap();

    let tx_file_ok = home_a.path().join("tx_ok.jsonl");
    fs::write(
        &tx_file_ok,
        "{\"role\":\"user\",\"content\":\"Check demo inventory\"}\n{\"role\":\"assistant\",\"content\":\"7 rows verified\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(
            &tx_file_ok,
            "generic",
            Some("ses_tx_ok"),
            None,
            "",
            "",
            ActorRef::default(),
        )
        .unwrap();

    let tx_file_gone = home_a.path().join("tx_gone.jsonl");
    fs::write(
        &tx_file_gone,
        "{\"role\":\"user\",\"content\":\"Ephemeral local chunk\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(
            &tx_file_gone,
            "generic",
            Some("ses_tx_gone"),
            None,
            "",
            "",
            ActorRef::default(),
        )
        .unwrap();
    for ch in store_a.list_transcript_chunks_for_sync().unwrap() {
        if ch.session_id == "ses_tx_gone" {
            let _ = fs::remove_file(store_a.data_store_dir().join(&ch.blob_rel_path));
        }
    }

    // `sync_data_plane` skips the missing `ses_tx_gone` chunk without aborting, pushing `ses_tx_ok` and `service_inventory`!
    let dp_rep_1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(dp_rep_1
        .notes
        .iter()
        .any(|n| n.contains("missing on disk; skipped push")));
    assert_eq!(dp_rep_1.transcripts_pushed, 1);
    assert!(dp_rep_1.tables_pushed >= 1);

    // Also push a plaintext transcript session `ses_tx_plain` while keeping `encrypt_tables=false`
    make_dp_cfg(TranscriptEncryptionMode::None, false, true)
        .save(home_a.path())
        .unwrap();

    let tx_file_plain = home_a.path().join("tx_plain.jsonl");
    fs::write(
        &tx_file_plain,
        "{\"role\":\"user\",\"content\":\"Plaintext transcript turn\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(
            &tx_file_plain,
            "generic",
            Some("ses_tx_plain"),
            None,
            "",
            "",
            ActorRef::default(),
        )
        .unwrap();
    let dp_rep_2 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    // Both `ses_tx_plain` and `ses_tx_ok` are uploaded under the newly configured `.jsonl.zst` encoding
    assert_eq!(dp_rep_2.transcripts_pushed, 2);

    // Seed unsynced managed assets (from Replica A with label, Replica A without label, and local missing) + Replica-A-only `local_fs` file
    let only_on_a = home_a.path().join("only_on_a.csv");
    fs::write(&only_on_a, "c1\n1\n").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_unsynced_labeled".into(),
                    uri: "asset://managed/unsynced-labeled".into(),
                    title: "Unsynced Labeled".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "deadbeef".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id, "source_device_label": "Node-A" }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unsynced_nolabel".into(),
                    uri: "asset://managed/unsynced-nolabel".into(),
                    title: "Unsynced NoLabel".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "beadfeed".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_local_fs_a".into(),
                    uri: "asset://local/only-on-a".into(),
                    title: "Only On A".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", only_on_a.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: only_on_a.to_string_lossy().to_string(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 5,
                    object_count: 1,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
            ],
        )
        .unwrap();

    // Test local `table://crystallized/service_inventory` hit on Replica A (where `tables.db` already has `service_inventory`)
    let ledger_tbl_ast = store_a
        .get_asset("table://crystallized/service_inventory")
        .unwrap()
        .unwrap();
    let ledger_tbl_id = ledger_tbl_ast.id.clone();
    let enc_tbl_id = store_a
        .get_asset("table://crystallized/enc_ledger")
        .unwrap()
        .unwrap()
        .id;
    let (st, a_tbl_prev) = call_json(
        &app_a,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", ledger_tbl_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(a_tbl_prev["preview_kind"], "table");
    assert_eq!(a_tbl_prev["total_rows"], 2);
    let trunc_prev = table_snapshot_to_preview(
        &store_a.tables_db().export_table_snapshot("service_inventory").unwrap(),
        1,
    );
    assert_eq!(trunc_prev["truncated"], true);
    assert_eq!(trunc_prev["row_count"], 1);
    assert_eq!(
        inspect_unified_asset_health(
            &store_a,
            &store_a.live_config(),
            &store_a.live_credentials(),
            &ledger_tbl_ast
        )
        .status,
        "ready"
    );

    // 5. Replicate ONLY Control Plane OpLog to fresh Replica B (ZERO `store/blobs/`, ZERO `tables.db`, ZERO `cache/`)
    let home_b = tempdir().unwrap();
    make_dp_cfg(TranscriptEncryptionMode::Unset, false, true)
        .save(home_b.path())
        .unwrap();
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    for env in ops_a {
        store_b
            .commit_ops(ActorRef::default(), Some(&env.scope_id), vec![env.payload])
            .unwrap();
    }
    // Also insert a same-replica missing managed asset + broken crystallized table keys to cover all diagnostic arms
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_same_rep_missing".into(),
                    uri: "asset://managed/same-rep-missing".into(),
                    title: "Missing Local".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "cafebabe".repeat(8),
                    mime_type: String::new(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_tbl_nokey".into(),
                    uri: "table://crystallized/no_key".into(),
                    title: "no_key".into(),
                    description: String::new(),
                    kind: "crystallized_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/json".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_missing".into(),
                    uri: "dataset://crystallized/missing_remote".into(),
                    title: "missing_remote".into(),
                    description: String::new(),
                    kind: "crystallized_parquet".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://gone/no_such.parquet".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "crystallized/no_such.parquet".into(),
                    local_blob_sha256: "11112222".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_csv".into(),
                    uri: "asset://dp/extra_csv".into(),
                    title: "extra_csv".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://dp/extra/notes.csv".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "extra/notes.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 8,
                    object_count: 1,
                    etag: "ecsv".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_bin".into(),
                    uri: "asset://dp/extra_bin".into(),
                    title: "extra_bin".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://dp/extra/raw.dat".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "extra/raw.dat".into(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 4,
                    object_count: 1,
                    etag: "ebin".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
            ],
        )
        .unwrap();
    fs::create_dir_all(remote_dp.path().join("extra")).unwrap();
    fs::write(remote_dp.path().join("extra/notes.csv"), "a,b\n1,2\n").unwrap();
    fs::write(remote_dp.path().join("extra/raw.dat"), [0xff, 0x00, 0xfe, 0x01]).unwrap();

    // Remove `mime_type` on `jdoc` in Replica B to also exercise `.json` fallback_mime_for_path
    let mut jdoc_no_mime = store_b.get_asset(&jdoc_id).unwrap().unwrap();
    jdoc_no_mime.mime_type = String::new();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some(&jdoc_no_mime.scope_id),
            vec![OpPayload::AssetUpsert {
                id: jdoc_no_mime.id,
                uri: jdoc_no_mime.uri,
                title: jdoc_no_mime.title,
                description: jdoc_no_mime.description,
                kind: jdoc_no_mime.kind,
                storage_mode: jdoc_no_mime.storage_mode,
                source_url: jdoc_no_mime.source_url,
                mount_name: jdoc_no_mime.mount_name,
                remote_prefix: jdoc_no_mime.remote_prefix,
                local_blob_sha256: jdoc_no_mime.local_blob_sha256,
                mime_type: String::new(),
                byte_size: jdoc_no_mime.byte_size,
                object_count: jdoc_no_mime.object_count,
                etag: jdoc_no_mime.etag,
                schema: jdoc_no_mime.schema,
                descriptor: jdoc_no_mime.descriptor,
                current_version: jdoc_no_mime.current_version,
                tags: jdoc_no_mime.tags,
                derived_from: jdoc_no_mime.derived_from,
                provenance: jdoc_no_mime.provenance,
                verification_status: jdoc_no_mime.verification_status,
                timestamp: now_str.clone(),
            }],
        )
        .unwrap();

    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    // 6. Verify unified health on Replica B BEFORE hydration (no false-positive `ready`!)
    let (st, b_assets) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_assets["health_by_id"][&inventory_id]["status"], "cloud_ready");
    assert_eq!(b_assets["health_by_id"]["ast_unsynced_labeled"]["status"], "other_device");
    assert!(b_assets["health_by_id"]["ast_unsynced_labeled"]["detail"]
        .as_str()
        .unwrap()
        .contains("Node-A"));
    assert_eq!(b_assets["health_by_id"]["ast_unsynced_nolabel"]["status"], "other_device");
    assert_eq!(b_assets["health_by_id"]["ast_same_rep_missing"]["status"], "missing");

    // 7. Verify `access` before hydration NEVER returns dead non-existent paths!
    let (st, acc_pre) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_pre["local_path"].is_null());
    assert!(acc_pre["next_hint"].as_str().unwrap().contains("--materialize"));

    let (st, acc_lfs_missing) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_local_fs_a", "subpath": "sub.csv" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_lfs_missing["local_path"].is_null());

    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_local_fs_a", "subpath": "sub.csv", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_same_rep_missing", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 8. Cold-cache `chaosfold view` pre-commit gate on Replica B MUST hydrate sibling `demo_inventory_latest` and block corrupt `demo_telemetry`!
    let (st, bad_telemetry) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,-5.0,{0}\nSVC-B,46.0,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_telemetry["code"], "LINKED_VIEW_ASSERTION_REGRESSION");

    // Valid telemetry update on Replica B passes and live-refreshes `inventory_monitor`!
    let (st, good_telemetry) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,130.0,{0}\nSVC-B,47.5,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(good_telemetry["linked_views"][0]["status"], "passed");

    // 9. Exact screenshot reproduction: `GET /api/v1/assets/{inventory_id}/content?preview=1` on Replica B (with empty `store/blobs/`)!
    // Clear staged views cache first to prove `asset_content` itself hydrates from Data Plane cleanly
    let _ = fs::remove_dir_all(store_b.hydrated_cache_dir());
    let mut inventory_no_mime = store_b.get_asset(&inventory_id).unwrap().unwrap();
    inventory_no_mime.mime_type = String::new();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some(&inventory_no_mime.scope_id),
            vec![OpPayload::AssetUpsert {
                id: inventory_no_mime.id,
                uri: inventory_no_mime.uri,
                title: inventory_no_mime.title,
                description: inventory_no_mime.description,
                kind: inventory_no_mime.kind,
                storage_mode: inventory_no_mime.storage_mode,
                source_url: inventory_no_mime.source_url,
                mount_name: inventory_no_mime.mount_name,
                remote_prefix: inventory_no_mime.remote_prefix,
                local_blob_sha256: inventory_no_mime.local_blob_sha256,
                mime_type: String::new(),
                byte_size: inventory_no_mime.byte_size,
                object_count: inventory_no_mime.object_count,
                etag: inventory_no_mime.etag,
                schema: inventory_no_mime.schema,
                descriptor: inventory_no_mime.descriptor,
                current_version: inventory_no_mime.current_version,
                tags: inventory_no_mime.tags,
                derived_from: inventory_no_mime.derived_from,
                provenance: inventory_no_mime.provenance,
                verification_status: inventory_no_mime.verification_status,
                timestamp: now_str.clone(),
            }],
        )
        .unwrap();

    let (st, prev_inventory) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", inventory_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_inventory["preview_kind"], "table");
    assert_eq!(prev_inventory["row_count"], 2);
    assert_eq!(prev_inventory["rows"][0]["service"], "SVC-A");

    // Once staged in `cache/hydrated/views/`, health reports `ready` and `access (materialize:false)` returns the verified staged file!
    let (st, b_assets_after) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_assets_after["health_by_id"][&inventory_id]["status"], "ready");

    let (st, acc_staged) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(std::path::Path::new(acc_staged["local_path"].as_str().unwrap()).is_file());

    let (st, acc_mat_data) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id, "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc_mat_data["materialized"], true);
    assert_eq!(acc_mat_data["cache_hit"], true);

    // Invalid `data://` version on `content` (404) & `access --materialize` (400), plus `jdoc` preview
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?subpath=v999", inventory_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": inventory_id, "subpath": "v999", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, prev_jdoc) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", jdoc_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_jdoc["threshold_band"], 0.05);
    let (st, acc_staged_jdoc) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": jdoc_id })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(acc_staged_jdoc["local_path"]
        .as_str()
        .unwrap()
        .ends_with(".json"));

    // 10. `dataset://crystallized/demo_summary`, `fs://` CSV/bin, missing managed, and `table://crystallized/...` preview + materialize!
    let (st, prev_cryst_ds) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", cryst_ds_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_cryst_ds["preview_kind"], "table");
    assert_eq!(prev_cryst_ds["row_count"], 2);

    let (st, acc_cryst_ds) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": cryst_ds_id, "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(std::path::Path::new(acc_cryst_ds["local_path"].as_str().unwrap()).is_file());

    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_missing/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_fs_missing", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_same_rep_missing/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_csv/content",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, bin_v) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_fs_bin/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bin_v["preview_kind"], "binary");

    // `table://crystallized/` error & success paths: no_key (404), Data Plane disabled (404), encrypted without key (404),
    // plaintext `service_inventory` preview (`?preview=1`) + raw JSON (`?preview=0`) + `access --materialize`, and encrypted with key + hash mismatch!
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_tbl_nokey/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    make_dp_cfg(TranscriptEncryptionMode::Unset, false, false)
        .save(home_b.path())
        .unwrap();
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", ledger_tbl_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Transcript session while Data Plane is disabled -> graceful empty `turns: []`
    let (st, tx_dp_off) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/transcripts/ses_tx_ok",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_dp_off["turns"].as_array().unwrap().len(), 0);

    // Re-enable Data Plane with `Unset` transcript encryption -> `enc_ledger` fails without `sync.key`, `service_inventory` succeeds!
    make_dp_cfg(TranscriptEncryptionMode::Unset, false, true)
        .save(home_b.path())
        .unwrap();
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", enc_tbl_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, b_tbl_raw) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content", ledger_tbl_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_tbl_raw["rows"].as_array().unwrap().len(), 2);

    let (st, acc_tbl_mat) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": ledger_tbl_id, "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(std::path::Path::new(acc_tbl_mat["local_path"].as_str().unwrap()).is_file());

    // Transcript while `Unset` -> empty; switch to `XChaCha20Poly1305` without key -> empty; with wrong key -> empty; with right key -> hydrates turns!
    let (st, tx_unset) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_unset["turns"].as_array().unwrap().len(), 0);

    make_dp_cfg(TranscriptEncryptionMode::XChaCha20Poly1305, true, true)
        .save(home_b.path())
        .unwrap();
    let (st, tx_nokey) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_nokey["turns"].as_array().unwrap().len(), 0);

    let wrong_key = generate_key_bytes();
    write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &wrong_key, true).unwrap();
    let (st, tx_badkey) = call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_badkey["turns"].as_array().unwrap().len(), 0);

    // Provision real `sync.key`: encrypted `enc_ledger` AND `ses_tx_ok` hydrate on demand!
    write_key_file(&resolve_key_path(home_b.path(), "sync.key"), &key_bytes, true).unwrap();
    let (st, b_enc_prev) = call_json(
        &app_b,
        Method::GET,
        &format!("/api/v1/assets/{}/content?preview=1", enc_tbl_id),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_enc_prev["preview_kind"], "table");
    assert_eq!(b_enc_prev["rows"][0]["k"], "secret_row");

    // Also test 64-char `table_snapshot_blake3` mismatch rejection on `table://crystallized/`
    let mut enc_ast = store_b.get_asset(&enc_tbl_id).unwrap().unwrap();
    let mut bad_prov = enc_ast.provenance.as_object().cloned().unwrap();
    bad_prov.insert("table_name".into(), json!("bad_hash_tbl"));
    bad_prov.insert("table_snapshot_blake3".into(), json!("0".repeat(64)));
    enc_ast.provenance = Value::Object(bad_prov);
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_tbl_badhash".into(),
                uri: "table://crystallized/bad_hash_tbl".into(),
                title: "bad_hash_tbl".into(),
                description: String::new(),
                kind: "crystallized_table".into(),
                storage_mode: "managed".into(),
                source_url: enc_ast.source_url,
                mount_name: enc_ast.mount_name,
                remote_prefix: enc_ast.remote_prefix,
                local_blob_sha256: String::new(),
                mime_type: "application/json".into(),
                byte_size: enc_ast.byte_size,
                object_count: 1,
                etag: "bad".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: enc_ast.provenance,
                verification_status: "verified".into(),
                timestamp: now_str,
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &app_b,
        Method::GET,
        "/api/v1/assets/ast_tbl_badhash/content?preview=1",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Missing remote transcript chunk (`ses_tx_gone`) degrades gracefully, while `ses_tx_ok` hydrates all 2 turns on demand!
    let (st, tx_gone_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_gone", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_gone_res["turns"].as_array().unwrap().len(), 0);

    let (st, tx_ok_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_ok_res["turns"].as_array().unwrap().len(), 2);

    // Second read hits already-indexed local SQLite turns cleanly (`pending.is_empty()`)
    let (st, tx_ok_cached) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_ok", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_ok_cached["turns"].as_array().unwrap().len(), 2);

    // Switch to `TranscriptEncryptionMode::None` and verify plaintext `ses_tx_plain` hydrates on demand too,
    // while a corrupt remote plaintext chunk (`ses_tx_gone`) is rejected cleanly without crashing!
    make_dp_cfg(TranscriptEncryptionMode::None, false, true)
        .save(home_b.path())
        .unwrap();
    for ch in store_b.list_transcript_chunks_for_sync().unwrap() {
        if ch.session_id == "ses_tx_gone" {
            let short_h: String = ch.blake3_hash.chars().take(16).collect();
            let dir = remote_dp.path().join("transcripts/ses_tx_gone");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join(format!("{}-{}.jsonl.zst", ch.chunk_id, short_h)),
                b"corrupt-zst",
            )
            .unwrap();
        }
    }
    let (st, tx_corrupt_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_gone", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_corrupt_res["turns"].as_array().unwrap().len(), 0);

    let (st, tx_plain_res) =
        call_json(&app_b, Method::GET, "/api/v1/transcripts/ses_tx_plain", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(tx_plain_res["turns"].as_array().unwrap().len(), 1);

    // Also verify external `fs://` health (`NotCloud` fallthrough) and unknown-format HTTP `access --materialize` (`infer_asset_format == None`)
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_fs_ext_ref".into(),
                    uri: "asset://ext/fs-ref".into(),
                    title: "ext_fs_ref".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "fs://ext/sample.csv".into(),
                    mount_name: "ext_fs".into(),
                    remote_prefix: "sample.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unknown_http".into(),
                    uri: "asset://ext/unknown-bin".into(),
                    title: "unknown_bin".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "https://example.com/unknown.bin".into(),
                    mount_name: "http".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/octet-stream".into(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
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
    let (st, b_ext_list) = call_json(&app_b, Method::GET, "/api/v1/assets?limit=100", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_ext_list["health_by_id"]["ast_fs_ext_ref"]["status"], "ready");
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "access", "asset_id": "ast_unknown_http", "materialize": true })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let _ = AssetRecord {
        id: String::new(),
        scope_id: String::new(),
        uri: String::new(),
        title: String::new(),
        description: String::new(),
        kind: String::new(),
        storage_mode: String::new(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: String::new(),
        byte_size: 0,
        object_count: 0,
        etag: String::new(),
        schema: Value::Null,
        descriptor: AssetDescriptor::default(),
        current_version: String::new(),
        tags: vec![],
        derived_from: vec![],
        provenance: Value::Null,
        verification_status: String::new(),
        revision: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    };
}

#[tokio::test]
async fn contract_workstream_mark_done_reopen_cancel_open_todos_and_session_hint_hygiene() {
    let _tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(_tmp.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);
    let repo_dir = _tmp.path().join("close-ws-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let repo_str = std::fs::canonicalize(&repo_dir)
        .unwrap()
        .to_string_lossy()
        .to_string();

    store
        .upsert_session(
            "ses-close-flow",
            "antigravity",
            &repo_str,
            &repo_str,
            "project:acme/close-ws",
        )
        .unwrap();

    // 1. Create workstream bound to `ses-close-flow` and seed 2 open todos + 1 done todo
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-close-flow",
            "title": "Close Flow Stream",
            "goal": "Verify Mark Done + Todo cancellation + session unbind",
            "cwd": repo_str,
        })),
        &[("X-Session-Id", "ses-close-flow")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        store
            .get_session("ses-close-flow")
            .unwrap()
            .unwrap()
            .bound_workstream_id
            .as_deref(),
        Some(ws_id.as_str())
    );
    assert!(store.get_cwd_hint_workstream(&repo_str).unwrap().is_some());

    for (title, status) in [
        ("Open inbox item", "inbox"),
        ("Open in_progress item", "in_progress"),
        ("Already finished item", "done"),
    ] {
        let (st_t, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({
                "action": "create",
                "title": title,
                "status": status,
                "workstream_id": ws_id,
            })),
            &[("X-Session-Id", "ses-close-flow")],
        )
        .await;
        assert_eq!(st_t, StatusCode::OK);
    }

    // 2. Mark Done WITHOUT `cancel_open_todos` -> unbinds session & clears cwd hint, keeps open todos untouched
    let (st_done_only, res_done_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-close-flow",
            "status": "done",
            "cancel_open_todos": false,
        })),
        &[("X-Session-Id", "ses-close-flow")],
    )
    .await;
    assert_eq!(st_done_only, StatusCode::OK);
    assert_eq!(res_done_only["workstream"]["status"], "done");
    assert_eq!(res_done_only["cancelled_todos_count"], 0);
    assert!(store
        .get_session("ses-close-flow")
        .unwrap()
        .unwrap()
        .bound_workstream_id
        .is_none());
    assert!(store.get_cwd_hint_workstream(&repo_str).unwrap().is_none());

    let (_, list_after_done_only) =
        call_json(&app, Method::GET, "/api/v1/workstreams", None, &[]).await;
    let sum_1 = list_after_done_only["workstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["slug"] == "ws-close-flow")
        .unwrap();
    assert_eq!(sum_1["open_todos_count"], 2);
    assert_eq!(sum_1["done_todos_count"], 1);

    // 3. Reopen (`status = "active"`), then Mark `completed` WITH `cancel_open_todos: true` -> atomically cancels both open todos!
    let (st_reopen, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-close-flow",
            "status": "active",
        })),
        &[("X-Session-Id", "ses-close-flow")],
    )
    .await;
    assert_eq!(st_reopen, StatusCode::OK);

    let (st_done_cancel, res_done_cancel) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-close-flow",
            "status": "completed",
            "cancel_open_todos": true,
        })),
        &[("X-Session-Id", "ses-close-flow")],
    )
    .await;
    assert_eq!(st_done_cancel, StatusCode::OK);
    assert_eq!(res_done_cancel["cancelled_todos_count"], 2);

    let (_, detail_after) = call_json(
        &app,
        Method::GET,
        "/api/v1/workstreams/ws-close-flow",
        None,
        &[],
    )
    .await;
    let statuses: Vec<&str> = detail_after["todos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses.iter().filter(|&&s| s == "cancelled").count(), 2);
    assert_eq!(statuses.iter().filter(|&&s| s == "done").count(), 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn contract_stale_feedback_revision_loop_dream_visibility_and_router_first_navigate() {
    let _tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(_tmp.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Seed domain root + 1 cold `abstract` sub-router + 22 hot `detailed` leaves
    let (st_root, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.domain-root",
        Some(json!({
            "title": "Domain Root",
            "description": "Top-level domain root",
            "body": "Root body",
            "layer": "abstract",
            "is_init": true,
        })),
        &[],
    )
    .await;
    assert_eq!(st_root, StatusCode::OK);

    let (st_sub, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.cold-subrouter",
        Some(json!({
            "title": "Cold Sub Router",
            "description": "Structural sub-router that must never be folded behind hot leaves",
            "body": "Sub-router body",
            "layer": "abstract",
            "add_parents": ["personal.domain-root"],
        })),
        &[],
    )
    .await;
    assert_eq!(st_sub, StatusCode::OK);

    for i in 0..22 {
        let leaf_key = format!("personal.hot-leaf-{:02}", i);
        let (st_l, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{}", leaf_key),
            Some(json!({
                "title": format!("Hot Leaf {}", i),
                "description": "Frequently cited leaf",
                "body": "Leaf content",
                "layer": "detailed",
                "freshness_profile": "conceptual",
                "add_parents": ["personal.domain-root"],
            })),
            &[],
        )
        .await;
        assert_eq!(st_l, StatusCode::OK);
        // Cite each leaf so leaves have higher activation than `personal.cold-subrouter`
        let _ = call_json(&app, Method::GET, &format!("/api/v1/memories/{}", leaf_key), None, &[]).await;
    }

    let (st_nav, nav_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({
            "start_ids": ["personal.domain-root"],
            "depth": 1,
        })),
        &[],
    )
    .await;
    assert_eq!(st_nav, StatusCode::OK);
    let nav_nodes = nav_res["nodes"].as_array().unwrap();
    assert_eq!(nav_nodes.len(), 21); // 1 parent + 1 abstract sub-router + 19 hot leaves
    assert_eq!(nav_nodes[1]["key"], "personal.cold-subrouter");
    assert_eq!(nav_res["folded_cold_count"], 3);

    // 2. Flag two conceptual memories `stale` -> creates pending `fix_stale` proposals & surfaces in `dream prepare`
    let trc_id = nav_res["trace_id"].as_str().unwrap().to_string();
    let (st_fb, fb_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": trc_id,
            "outcome": "stale",
            "keys": ["personal.hot-leaf-00", "personal.hot-leaf-01"],
            "notes": "Protocol switched from v1 to v2",
        })),
        &[],
    )
    .await;
    assert_eq!(st_fb, StatusCode::OK);
    assert_eq!(fb_res["queued_proposals"], 2);
    assert!(fb_res["next_hint"]
        .as_str()
        .unwrap()
        .contains("queued for revision"));

    let (_, pending_before) = call_json(
        &app,
        Method::GET,
        "/api/v1/reflections?status=pending",
        None,
        &[],
    )
    .await;
    let pending_keys: Vec<&str> = pending_before["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == "fix_stale")
        .map(|p| p["target_memory_key"].as_str().unwrap())
        .collect();
    assert!(pending_keys.contains(&"personal.hot-leaf-00"));
    assert!(pending_keys.contains(&"personal.hot-leaf-01"));

    let (st_prep, prep_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "contract-stale-test" })),
        &[],
    )
    .await;
    assert_eq!(st_prep, StatusCode::OK);
    assert!(prep_res["packet"]["gather"]["missed_traces"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["outcome"] == "stale" && t["notes"] == "Protocol switched from v1 to v2"));
    assert!(prep_res["packet"]["gather"]["stale_memories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["key"] == "personal.hot-leaf-00" && m["flagged_stale"] == true));

    // 3. Patching `hot-leaf-00` in place AND superseding `hot-leaf-01` auto-resolves both pending `fix_stale` proposals!
    let (st_patch, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.hot-leaf-00",
        Some(json!({
            "title": "Hot Leaf 0 (v2)",
            "description": "Updated to v2 protocol",
            "body": "Updated v2 content",
            "layer": "detailed",
            "freshness_profile": "conceptual",
        })),
        &[],
    )
    .await;
    assert_eq!(st_patch, StatusCode::OK);

    let (st_sup, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.hot-leaf-01-v2",
        Some(json!({
            "title": "Hot Leaf 1 Replacement (v2)",
            "description": "Supersedes hot-leaf-01",
            "body": "Replacement v2 content",
            "layer": "detailed",
            "freshness_profile": "conceptual",
            "add_parents": ["personal.domain-root"],
            "add_edges": [{ "kind": "supersedes", "dst": "personal.hot-leaf-01" }],
        })),
        &[],
    )
    .await;
    assert_eq!(st_sup, StatusCode::OK);

    let (_, pending_after) = call_json(
        &app,
        Method::GET,
        "/api/v1/reflections?status=pending",
        None,
        &[],
    )
    .await;
    let remaining_fix_stale = pending_after["proposals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["kind"] == "fix_stale")
        .count();
    assert_eq!(remaining_fix_stale, 0);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn multi_parent_reverse_load_next_active_filtering_and_detach_contract() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    for (key, status, is_init) in [
        ("personal.router-a", "active", true),
        ("personal.router-b", "active", true),
        ("personal.router-archived", "archived", false),
    ] {
        let (st, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{}", key),
            Some(json!({
                "title": key,
                "description": "Router node",
                "body": "Router body",
                "layer": "abstract",
                "status": status,
                "is_init": is_init,
                "freshness_profile": "conceptual",
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    let (st_leaf, leaf_up) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.shared-leaf",
        Some(json!({
            "title": "Shared Multi-Parent Leaf",
            "description": "Cross-domain leaf attached to two active routers",
            "body": "Shared leaf body",
            "layer": "detailed",
            "freshness_profile": "conceptual",
            "add_parents": ["personal.router-a", "personal.router-b"],
        })),
        &[],
    )
    .await;
    assert_eq!(st_leaf, StatusCode::OK);
    assert_eq!(
        leaf_up["graph_connectivity"]["parents"],
        json!(["personal.router-a", "personal.router-b"])
    );

    //Archived router with a dangling load_next edge MUST NOT appear as an active parent
    let (st_arch_edge, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-archived",
        Some(json!({
            "status": "archived",
            "add_load_next": ["personal.shared-leaf"],
        })),
        &[],
    )
    .await;
    assert_eq!(st_arch_edge, StatusCode::OK);

    let (st_get, got) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(st_get, StatusCode::OK);
    assert_eq!(got["parents"], json!(["personal.router-a", "personal.router-b"]));
    assert_eq!(got["reachable_from_init"], true);

    let (st_nav, nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/navigate",
        Some(json!({ "start_ids": ["personal.shared-leaf"], "depth": 1 })),
        &[],
    )
    .await;
    assert_eq!(st_nav, StatusCode::OK);
    assert_eq!(
        nav["nodes"][0]["reverse_load_next"],
        json!(["personal.router-a", "personal.router-b"])
    );

    // Detaching one parent keeps leaf reachable via remaining parent; detaching last parent marks it unreachable
    let (st_d1, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-a",
        Some(json!({
            "remove_edges": [{ "kind": "load_next", "dst": "personal.shared-leaf" }],
        })),
        &[],
    )
    .await;
    assert_eq!(st_d1, StatusCode::OK);
    let (_, got_after_1) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(got_after_1["parents"], json!(["personal.router-b"]));
    assert_eq!(got_after_1["reachable_from_init"], true);

    let (st_d2, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/personal.router-b",
        Some(json!({
            "remove_edges": [{ "kind": "load_next", "dst": "personal.shared-leaf" }],
        })),
        &[],
    )
    .await;
    assert_eq!(st_d2, StatusCode::OK);
    let (_, got_after_2) = call_json(
        &app,
        Method::GET,
        "/api/v1/memories/personal.shared-leaf",
        None,
        &[],
    )
    .await;
    assert_eq!(got_after_2["parents"], json!([]));
    assert_eq!(got_after_2["reachable_from_init"], false);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn data_view_linkage_scaffold_role_hook_and_put_batch_e2e() {
    use kernel_core::models::AssetDescriptor;
    use kernel_core::ops::{ActorRef, OpPayload};

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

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

    // 2. `chaosfold view scaffold`: error paths + single-target + multi-target + direct pipe into `chaosfold view put`
    let json_doc_path = dir.path().join("cfg.json");
    fs::write(&json_doc_path, r#"{"mode":"fast"}"#).unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/cfg_json",
            "path": json_doc_path.to_string_lossy()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, dis_ds) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/disabled_ds",
            "format": "csv",
            "content": "k,v\nA,1\n",
            "role": "intermediate"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({ "action": "disable", "asset_id": dis_ds["asset_id"], "reason": "paused" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/restricted/other_proj",
            "scope": "project:other/secret",
            "format": "csv",
            "content": "k,v\nA,1\n",
            "role": "intermediate"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Corrupt local parquet + unhydrated missing blob for scaffold error paths
    let bad_blob_hash = store.write_managed_blob(b"corrupt_parquet_bytes").unwrap();
    let now_ts = kernel_core::models::now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_corrupt_scaf".into(),
                    uri: "data://shared/ops/corrupt_pq".into(),
                    title: "Corrupt".into(),
                    description: "".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "".into(),
                    mount_name: "managed_local".into(),
                    remote_prefix: "".into(),
                    local_blob_sha256: bad_blob_hash,
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 21,
                    object_count: 1,
                    etag: "deadbeef".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_ts.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unmat_scaf".into(),
                    uri: "data://shared/ops/unmat_pq".into(),
                    title: "Unmat".into(),
                    description: "".into(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "s3://bkt/x.parquet".into(),
                    mount_name: "s3".into(),
                    remote_prefix: "x.parquet".into(),
                    local_blob_sha256: "".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "deadbeef".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_ts,
                },
            ],
        )
        .unwrap();

    for (bad_scaf, expected) in [
        (json!({ "action": "scaffold", "mount": "bogus", "targets": ["@ws/bench_summary"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["http://bad"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["@ws/does_not_exist"] }), StatusCode::NOT_FOUND),
        (json!({ "action": "scaffold", "targets": ["@ws/disabled_ds"] }), StatusCode::CONFLICT),
        (json!({ "action": "scaffold", "targets": ["@ws/cfg_json"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["data://shared/restricted/other_proj"] }), StatusCode::FORBIDDEN),
        (json!({ "action": "scaffold", "targets": ["data://shared/ops/unmat_pq"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": ["data://shared/ops/corrupt_pq"] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "scaffold", "targets": vec!["@ws/bench_summary"; 9] }), StatusCode::BAD_REQUEST),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage", Some(bad_scaf), hdrs).await;
        assert_eq!(st, expected);
    }

    // Valid single-target fallback (`target` field) -> pipe directly into `view put`
    let (st, scaf_resp) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "target": "@ws/bench_summary"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_resp["mount"], "ws");
    assert_eq!(scaf_resp["suggested_target"], "@ws/bench_summary_view");

    // Explicit `--mount nav` override on a `@ws` dataset resolves `@shared/general/<name>_view`
    let (st, scaf_ws_as_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "target": "@ws/bench_summary",
            "mount": "nav"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_ws_as_nav["mount"], "nav");
    assert_eq!(scaf_ws_as_nav["suggested_target"], "@shared/general/bench_summary_view");

    // Re-write `@ws/bench_summary` to re-arm session tracking, then publish the scaffolded view -> clears tracking!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bench_summary",
            "format": "csv",
            "content": "service,p95_ms,error_rate\napi,40.0,0.01\nworker,17.0,0.002\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, pub_scaf) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/bench_summary_view",
            "mount": "ws",
            "content": serde_json::to_string(&scaf_resp["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(pub_scaf["snapshot"]["passed"], true);

    let (st, ws_after_pub) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_after_pub["unlinked_session_datasets"], json!([]));

    // Also test filter_unlinked_dataset_uris edge cases (missing, disabled, intermediate, shared nav nudge formatting)
    let _ = store.record_session_unlinked_datasets(
        Some(sid),
        None,
        &[
            "data://ws/perf-bench/nonexistent_ds".into(),
            "data://ws/perf-bench/disabled_ds".into(),
            "data://ws/perf-bench/grid_sweep".into(),
            "data://ws/perf-bench/bench_summary".into(),
        ],
    );
    let (st, stop_filtered) = call_json(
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
    assert!(stop_filtered["reminder"].is_null());

    // Shared state dataset tracked & Stop hook formats `--mount nav` + `chaosfold session ack` clears it
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/standing_tracker",
            "format": "csv",
            "content": "item,val\nX,10\n",
            "role": "state"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, scaf_nav) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "targets": ["@shared/ops/standing_tracker"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_nav["mount"], "nav");
    assert_eq!(scaf_nav["suggested_target"], "@shared/ops/standing_tracker_view");

    let (st, stop_nav) = call_json(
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
    assert!(stop_nav["reminder"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/ops/standing_tracker --mount nav"));

    // 3. Atomic Multi-Table `put_batch` with cross-table conservation invariant!
    for (bad_batch, expected) in [
        (json!({ "action": "put_batch", "items": [] }), StatusCode::BAD_REQUEST),
        (json!({ "action": "put_batch", "items": vec![json!({"target": "@ws/x"}); 33] }), StatusCode::BAD_REQUEST),
        (
            json!({
                "action": "put_batch",
                "items": [
                    { "target": "@ws/dup_t", "format": "csv", "content": "k,v\nA,1\n" },
                    { "target": "@ws/dup_t", "format": "csv", "content": "k,v\nA,2\n" }
                ]
            }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({
                "action": "put_batch",
                "items": [{ "target": "bad://uri", "format": "csv", "content": "k,v\nA,1\n" }]
            }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/data/manage", Some(bad_batch), hdrs).await;
        assert_eq!(st, expected);
    }

    // Initial batch creation of two linked shared tables (unlinked -> emits batch next_hint for `@shared/... --mount nav`)
    let (st, init_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "format": "csv", "content": "bucket,total\ncore,100.0\n", "role": "state" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,40.0\ni2,core,60.0\n", "role": "state" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(init_batch["total"], 2);
    assert!(init_batch["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @shared/ops/budget_total @shared/ops/budget_items --mount nav"));

    // Also test `@ws` batch next_hint
    let (st, ws_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@ws/part_1", "format": "csv", "content": "k,v\nA,1\n" },
                { "target": "@ws/part_2", "format": "csv", "content": "k,v\nB,2\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ws_batch["next_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold view scaffold @ws/part_1 @ws/part_2 --mount ws"));

    // Publish cross-table conservation View: SUM(budget_total.total) == SUM(budget_items.amount)
    let cross_view_spec = json!({
        "schema_v": 1,
        "title": "Budget Reconciliation",
        "mount": "nav",
        "inputs": {
            "t": "data://shared/ops/budget_total",
            "i": "data://shared/ops/budget_items"
        },
        "queries": {
            "reconcile": {
                "sql": "SELECT t.bucket, t.total, SUM(i.amount) AS item_sum, ROUND(t.total - SUM(i.amount), 6) AS diff FROM t JOIN i ON t.bucket = i.bucket GROUP BY t.bucket, t.total",
                "assertions": [
                    { "id": "non_empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                    { "id": "conservation", "label": "Total equals sum of items", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE ABS(diff) > 0.001", "op": "==", "value": 0.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "h", "type": "assertion_banner", "query": "reconcile" },
            { "id": "tbl", "type": "data_table", "query": "reconcile", "row_key": "bucket", "columns": [
                { "key": "bucket", "label": "Bucket" },
                { "key": "total", "label": "Total", "format": "number:2" },
                { "key": "item_sum", "label": "Item Sum", "format": "number:2" },
                { "key": "diff", "label": "Diff", "format": "number:2" }
            ]}
        ]
    });
    let (st, cv_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/budget_reconcile",
            "content": serde_json::to_string(&cross_view_spec).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cv_put["snapshot"]["passed"], true);

    // Serial single-table update breaks cross-table invariant -> 422 AND recommends `chaosfold data put-batch`!
    let (st, serial_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops/budget_total",
            "format": "csv",
            "content": "bucket,total\ncore,150.0\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(serial_err["code"], "LINKED_VIEW_ASSERTION_REGRESSION");
    assert!(serial_err["fix_hint"]
        .as_str()
        .unwrap()
        .contains("chaosfold data put-batch"));

    // Inconsistent `put_batch` fails atomically (422) and leaves BOTH tables untouched at v1!
    let (st, bad_batch_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "format": "csv", "content": "bucket,total\ncore,150.0\n" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,40.0\ni2,core,90.0\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_batch_err["code"], "LINKED_VIEW_ASSERTION_REGRESSION");
    assert_eq!(
        store.get_asset("data://shared/ops/budget_total").unwrap().unwrap().current_version,
        "v1"
    );
    assert_eq!(
        store.get_asset("data://shared/ops/budget_items").unwrap().unwrap().current_version,
        "v1"
    );

    // Consistent `put_batch` passes joint pre-commit eslo_target and commits BOTH tables atomically to v2!
    let (st, ok_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@shared/ops/budget_total", "title": "Ops Budget Total", "format": "csv", "content": "bucket,total\ncore,150.0\n" },
                { "target": "@shared/ops/budget_items", "format": "csv", "content": "item_id,bucket,amount\ni1,core,60.0\ni2,core,90.0\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ok_batch["total"], 2);
    assert_eq!(ok_batch["items"][0]["version"], "v2");
    assert_eq!(ok_batch["items"][1]["version"], "v2");
    assert_eq!(ok_batch["linked_views"][0]["status"], "passed");
    assert!(ok_batch["next_hint"].is_null());

    // Live view check reflects new v2 totals cleanly + replayability parity passes 100%
    let (st, live_chk) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops/budget_reconcile" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(live_chk["ok"], true);
    assert_eq!(live_chk["snapshot"]["queries"]["reconcile"]["rows"][0]["total"], 150.0);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn view_smart_categories_classify_and_dream_taxonomy_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let ws_cwd = dir.path().join("cat-repo");
    fs::create_dir_all(&ws_cwd).unwrap();
    let cwd_str = ws_cwd.to_string_lossy().to_string();
    let hdrs: &[(&str, &str)] = &[
        ("X-Session-Id", "ses_cat_e2e"),
        ("X-Kernel-Cwd", &cwd_str),
        ("X-Kernel-Scope", "project:acme/cat"),
    ];

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "cat-ws",
            "title": "Category Workstream",
            "goal": "Test smart categories"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Seed two structured datasets (one ws, one shared)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [
                { "target": "@ws/ws_metrics", "format": "csv", "content": "id,ms\ns1,12.5\ns2,18.0\n" },
                { "target": "@shared/ops_team/slo_table", "format": "csv", "content": "svc,uptime\napi,0.999\n" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Scaffold with `--category` & publish ws view (explicit category) + shared view (uncategorized -> fallback effective_category)
    let (st, scaf_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "scaffold",
            "targets": ["@ws/ws_metrics"],
            "category": "Engineering/Benchmarks"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scaf_ws["spec"]["category"], "Engineering/Benchmarks");

    // Invalid category on put -> 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "category": "L1/L2/L3/L4/L5",
            "content": serde_json::to_string(&scaf_ws["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Publish ws view with explicit category via `--category`
    let (st, v_ws_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "category": "Engineering/Benchmarks",
            "content": serde_json::to_string(&scaf_ws["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_ws_put["view"]["category"], "Engineering/Benchmarks");
    assert_eq!(v_ws_put["view"]["effective_category"], "Engineering/Benchmarks");

    // Re-put same view without `category` in spec or flag -> inherits existing `Engineering/Benchmarks`!
    let mut spec_no_cat = scaf_ws["spec"].clone();
    spec_no_cat.as_object_mut().unwrap().remove("category");
    let (st, v_ws_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/metrics_view",
            "content": serde_json::to_string(&spec_no_cat).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v_ws_v2["view"]["category"], "Engineering/Benchmarks");

    // Publish uncategorized shared view & uncategorized second ws view (to test fallbacks & dream taxonomy)
    let (st, scaf_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "scaffold", "targets": ["@shared/ops_team/slo_table"] })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(scaf_shared["existing_categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["path"] == "Engineering/Benchmarks"));

    let (st, v_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v_shared["view"]["category"].is_null());
    assert_eq!(v_shared["view"]["effective_category"], "Ops Team");
    let orig_shared_updated_at = v_shared["view"]["updated_at"].as_str().unwrap().to_string();

    let (st, v_ws_uncat) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/uncat_view",
            "content": serde_json::to_string(&spec_no_cat).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(v_ws_uncat["view"]["category"].is_null());
    assert_eq!(v_ws_uncat["view"]["effective_category"], "Workstreams/cat-ws");

    // Also cover `effective_view_category` edge fallbacks directly (empty/non-standard URI + `___` segment)
    {
        let mut fake_rec = store
            .get_recipe_by_id_or_uri("view://shared/ops_team/slo_view")
            .unwrap()
            .unwrap();
        fake_rec.uri = "view://shared/no_domain".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "Uncategorized".into())
        );
        fake_rec.uri = "view://custom_other".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "Uncategorized".into())
        );
        fake_rec.uri = "view://shared/___/x".into();
        assert_eq!(
            kernel_daemon::view_handlers::effective_view_category(&fake_rec),
            (None, "___".into())
        );
    }

    // 2. `ls` with `scope: "all"` returns BOTH `nav` and `ws` views plus `categories` counts
    let (st, ls_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_all["total"], 3);
    assert!(ls_all["categories"].as_array().unwrap().len() == 3);

    // 3. `chaosfold dream prepare` surfaces `packet.gather.view_taxonomy` with `uncategorized_count == 2`
    let (st, drm) = call_json(
        &app,
        Method::POST,
        "/api/v1/dream/manage",
        Some(json!({ "action": "prepare", "executor": "test-dream" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tax = &drm["packet"]["gather"]["view_taxonomy"];
    assert_eq!(tax["total_active_views"], 3);
    assert_eq!(tax["uncategorized_count"], 2);
    assert_eq!(tax["views"].as_array().unwrap().len(), 3);

    // 4. `chaosfold view classify`: error paths + single + batch + prefix rename + preserves `updated_at` & assertions!
    for (bad_cls, expected) in [
        (json!({ "action": "classify" }), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "target": "@ws/uncat_view", "category": "///"}), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "target": "@ws/missing_view", "category": "Ops/A" }), StatusCode::NOT_FOUND),
        (json!({ "action": "classify", "rename_category": { "from": "///", "to": "Ops" } }), StatusCode::BAD_REQUEST),
        (json!({ "action": "classify", "rename_category": { "from": "Ops", "to": "///" } }), StatusCode::BAD_REQUEST),
        (
            json!({ "action": "classify", "rename_category": { "from": "Engineering", "to": "A/B/C/D" } }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "classify", "target": "@ws/uncat_view", "category": format!("{}0123456789abcdefghijklmnopqrstuvwxyz", "ghp_") }),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/views/manage", Some(bad_cls), hdrs).await;
        assert_eq!(st, expected);
    }

    // No-op rename (0 matching views) -> ok with updated: 0
    let (st, noop_ren) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "classify", "rename_category": { "from": "NonExistent", "to": "Other" } })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(noop_ren["updated"], 0);

    // Single target classify on uncat_view (also passing its owning workstream verifies non-shared ws resolution)
    let (st, cls_one) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@ws/uncat_view",
            "category": "Engineering/Diagnostics",
            "workstream": "cat-ws"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cls_one["updated"], 1);

    // Single-entity shared-view Workstream linkage:
    // `@shared/ops_team/slo_view` inherited `cat-ws` automatically while keeping `scope_id == "personal"`!
    assert_eq!(v_shared["view"]["scope_id"], "personal");
    assert_eq!(v_shared["view"]["workstream_slug"], "cat-ws");
    let (st, cat_ws_det) = call_json(&app, Method::GET, "/api/v1/workstreams/cat-ws", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(cat_ws_det["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["uri"] == "view://shared/ops_team/slo_view"));
    assert!(cat_ws_det["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|a| a["asset"]["uri"] == "data://shared/ops_team/slo_table"));

    // Error guards for `put` and `classify` workstream linkage (missing ws -> 404; `@ws/*` without `--category` -> 400)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "workstream": "does-not-exist",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "does-not-exist"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@ws/uncat_view",
            "workstream": "cat-ws"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Detach via `classify --workstream none`, then re-attach via `classify --workstream cat-ws` (preserves `updated_at`!),
    // then verify re-`put` without session preserves existing `cat-ws`, and explicit `put --workstream none` detaches!
    let (st, detach_cls) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "none"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(detach_cls["items"][0]["workstream_slug"].is_null());
    let (st, cat_ws_after_detach) =
        call_json(&app, Method::GET, "/api/v1/workstreams/cat-ws", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!cat_ws_after_detach["active_views"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["uri"] == "view://shared/ops_team/slo_view"));

    let (st, attach_cls) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "target": "@shared/ops_team/slo_view",
            "workstream": "cat-ws"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(attach_cls["items"][0]["workstream_slug"], "cat-ws");

    // Batch classify on shared view -> preserves original `updated_at` byte-for-byte!
    let (st, cls_batch) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [
                { "target": "@shared/ops_team/slo_view", "category": "Operations/Reliability" }
            ]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cls_batch["updated"], 1);

    let (st, got_shared) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "get", "target": "@shared/ops_team/slo_view" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got_shared["category"], "Operations/Reliability");
    assert_eq!(got_shared["spec"]["category"], "Operations/Reliability");
    assert_eq!(got_shared["updated_at"], orig_shared_updated_at);
    assert_eq!(got_shared["workstream_slug"], "cat-ws");

    // Re-put from unbound caller preserves existing `cat-ws`, then explicit `--workstream -` detaches cleanly
    let (st, reput_keep) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reput_keep["view"]["workstream_slug"], "cat-ws");

    let (st, reput_detach) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ops_team/slo_view",
            "workstream": "-",
            "content": serde_json::to_string(&scaf_shared["spec"]).unwrap()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(reput_detach["view"]["workstream_slug"].is_null());

    // Batch classify error branch inside `req.items` (bad category & missing target)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [{ "target": "@shared/ops_team/slo_view", "category": "///" }]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "items": [{ "target": "@ws/does_not_exist", "category": "Ops" }]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Prefix rename (`Engineering` -> `Platform` renames both `Engineering/Benchmarks` & `Engineering/Diagnostics`; exact match rename `Operations/Reliability` -> `SRE`)
    let (st, ren_prefix) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "rename_category": { "from": "Engineering", "to": "Platform" }
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ren_prefix["updated"], 2);

    let (st, ren_exact) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "classify",
            "rename_category": { "from": "Operations/Reliability", "to": "SRE" }
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ren_exact["updated"], 1);

    // Verify all views still pass live check & `dream` taxonomy now shows `uncategorized_count == 0`
    let (st, chk_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "check", "target": "@shared/ops_team/slo_view" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(chk_after["ok"], true);

    let tax_after = kernel_daemon::view_handlers::build_view_taxonomy_snapshot(&store);
    assert_eq!(tax_after["uncategorized_count"], 0);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn todo_locate_exact_id_and_get_action_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[];

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "checkout-api-perf",
            "title": "Checkout API Perf",
            "goal": "Speed up parallel profile lookups"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "checkout_api BatchFetch parallel read bottlenecks",
            "description": "Eliminate serial FetchProfile RPC across regions",
            "workstream_id": "checkout-api-perf",
            "priority": 1,
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = created["todo"]["id"].as_str().unwrap().to_string();
    assert!(todo_id.starts_with("tod_"));

    // 1. Exact ID lookup via POST /api/v1/todos/manage action=get (200 / 400 / 404)
    let (st, got) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get", "id": todo_id })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(got["todo"]["id"], todo_id);
    assert_eq!(got["workstream_slug"], "checkout-api-perf");

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "get", "id": "tod_nonexistent_999" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 2. Global white-box locate finds exact `tod_*` ID under `all` and `todos` scopes
    let (st, loc_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": todo_id, "scopes": ["all"], "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let evs = loc_all["related_evidence"].as_array().unwrap();
    assert!(evs
        .iter()
        .any(|e| e["entity_type"] == "todo" && e["id"] == todo_id && e["workstream_slug"] == "checkout-api-perf"));

    let (st, loc_todos) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/locate",
        Some(json!({ "query": "checkout_api", "scopes": ["todos"], "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(loc_todos["related_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(loc_todos["related_evidence"][0]["id"], todo_id);

    // 3. `list` with `status: "all"` returns open & done todos
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "update", "id": todo_id, "status": "done" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, all_list) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "list", "status": "all", "scope": "all" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(all_list["todos"].as_array().unwrap().len(), 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_todo_lifecycle_cascade_scope_reopen_and_close_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[];

    // 1. Create a workstream in project scope `project:acme/cascade`
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "cascade-stream",
            "title": "Cascade Stream",
            "goal": "Verify workstream-todo lifecycle cascades",
            "scope": "project:acme/cascade"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 2. Create a linked todo WITHOUT explicit scope -> inherits workstream's scope_id!
    let (st, t1_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Inherited scope task",
            "workstream_id": "cascade-stream",
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t1_res["todo"]["scope_id"], "project:acme/cascade");
    assert_eq!(t1_res["reopened_workstream"], false);
    let t1_id = t1_res["todo"]["id"].as_str().unwrap().to_string();

    // 3. Create a 2nd linked todo with explicit scope override (`personal`) -> respected
    let (st, t2_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Explicit personal scope task",
            "workstream_id": ws_id,
            "scope": "personal",
            "status": "in_progress"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t2_res["todo"]["scope_id"], "personal");

    // 4. Reject passing BOTH `complete_open_todos` and `cancel_open_todos`
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed",
            "complete_open_todos": true,
            "cancel_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Close workstream WITHOUT cascade -> emits remaining open todo warning
    let (st, close_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_warn["completed_todos_count"], 0);
    assert_eq!(close_warn["cancelled_todos_count"], 0);
    assert!(close_warn["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("2 open todo(s) remaining")));

    // 6. Creating a new open todo under a completed workstream auto-reopens the workstream!
    let (st, t3_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Follow-up task reopens stream",
            "workstream_id": "cascade-stream",
            "status": "open"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t3_res["reopened_workstream"], true);
    assert_eq!(
        store.get_workstream_by_id_or_slug("cascade-stream").unwrap().unwrap().status,
        "active"
    );

    // 7. Close workstream WITH `complete_open_todos: true` -> atomically marks all 3 open todos done
    let (st, close_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "completed",
            "complete_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_done["completed_todos_count"], 3);
    assert_eq!(close_done["cancelled_todos_count"], 0);
    assert!(close_done["warnings"].as_array().unwrap().is_empty());
    assert_eq!(store.get_todo(&t1_id).unwrap().unwrap().status, "done");

    // 8. Updating a `done` todo back to `blocked` auto-reopens the closed workstream!
    let (st, reopen_todo) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": t1_id,
            "status": "blocked",
            "blocker_reason": "Regression found"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reopen_todo["reopened_workstream"], true);
    assert_eq!(
        store.get_workstream_by_id_or_slug("cascade-stream").unwrap().unwrap().status,
        "active"
    );

    // 9. Migrating workstream scope atomically cascades scope_id to ALL linked todos (open + done)
    let (st, mig_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "scope": "project:acme/migrated"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mig_res["migrated_todos_count"], 3);
    let migrated = store
        .list_todos(Some(&ws_id), None, 50, &kernel_core::scope::ScopeFilter::Exact { scope_id: "project:acme/migrated".into() })
        .unwrap();
    assert_eq!(migrated.len(), 3);

    // 10. Archiving with `cancel_open_todos: true` cancels ONLY the 1 open/blocked todo, preserving the 2 `done` todos
    let (st, arch_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "cascade-stream",
            "status": "archived",
            "cancel_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(arch_res["cancelled_todos_count"], 1);
    assert_eq!(store.get_todo(&t1_id).unwrap().unwrap().status, "cancelled");

    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn entity_last_updated_timestamps_and_view_effective_freshness_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[("X-Kernel-Scope", "project:acme/timestamps")];

    // 1. Workstream detail `updated_at` reflects latest child activity (todos / refs / timeline / views)
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ts-stream",
            "title": "Timestamp Stream"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();
    let ws_initial_ts = ws_res["workstream"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!ws_initial_ts.is_empty());

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, todo_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Timestamped Todo",
            "workstream_id": ws_id
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_ts = todo_res["todo"]["updated_at"].as_str().unwrap().to_string();
    assert!(todo_ts > ws_initial_ts);

    let (st, ws_detail) =
        call_json(&app, Method::GET, "/api/v1/workstreams/ts-stream", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        ws_detail["workstream"]["updated_at"].as_str().unwrap() >= todo_ts.as_str(),
        "workstream detail updated_at must reflect latest child todo update"
    );

    // 2. Two views backed by two datasets: refreshing view_a's upstream dataset MUST advance
    //    view_a's effective updated_at in BOTH `view_manage ls` and `GET /api/v1/views/run`,
    //    and bubble view_a to the top of `ls` ahead of view_b.
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/alpha",
            "format": "csv",
            "content": "k,v\na,1\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/beta",
            "format": "csv",
            "content": "k,v\nb,2\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let make_spec = |title: &str, src: &str| {
        json!({
            "schema_v": 1,
            "title": title,
            "mount": "nav",
            "inputs": { "src": src },
            "blocks": [
                {
                    "id": "tbl",
                    "type": "data_table",
                    "query": "main",
                    "row_key": ["k"],
                    "columns": [
                        { "key": "k", "label": "Key" },
                        { "key": "v", "label": "Val" }
                    ]
                }
            ],
            "queries": {
                "main": { "sql": "SELECT k, v FROM src" }
            }
        })
    };

    let (st, va_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/view_a",
            "content": serde_json::to_string(&make_spec("View Alpha", "@shared/ts/alpha")).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "va_put={}", va_put);
    let va_initial_ts = va_put["snapshot"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!va_initial_ts.is_empty());

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, vb_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/view_b",
            "content": serde_json::to_string(&make_spec("View Beta", "@shared/ts/beta")).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "vb_put={}", vb_put);
    let vb_ts = vb_put["snapshot"]["updated_at"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(vb_ts > va_initial_ts);

    // Before updating alpha, view_b is newer than view_a
    let (st, ls_before) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_before["items"][0]["uri"], "view://shared/ts/view_b");

    // Now update `@shared/ts/alpha` -> view_a effective updated_at advances and bubbles to index 0!
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, alpha_v2) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/ts/alpha",
            "format": "csv",
            "content": "k,v\na,99\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let alpha_v2_ts = alpha_v2["updated_at"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            store
                .get_asset("data://shared/ts/alpha")
                .unwrap()
                .unwrap()
                .updated_at
        });
    assert!(alpha_v2_ts > vb_ts);

    let (st, ls_after) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({ "action": "ls" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ls_after["items"][0]["uri"], "view://shared/ts/view_a");
    assert_eq!(ls_after["items"][0]["updated_at"], alpha_v2_ts);

    let (st, run_va) = call_json(
        &app,
        Method::GET,
        "/api/v1/views/run?target=%40shared%2Fts%2Fview_a",
        None,
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(run_va["updated_at"], alpha_v2_ts);

    // 3. Assets and Skills also expose non-empty `updated_at`
    let (st, assets_res) = call_json(&app, Method::GET, "/api/v1/assets", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    let assets_arr = assets_res["assets"].as_array().unwrap();
    assert!(!assets_arr.is_empty());
    assert!(assets_arr
        .iter()
        .all(|a| !a["updated_at"].as_str().unwrap_or("").is_empty()));

    let skill_dir = dir.path().join("ts-skill");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: ts-skill\ndescription: Skill timestamp check\n---\n\n# TS Skill\n",
    )
    .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({
            "action": "save",
            "path": skill_dir.to_string_lossy(),
            "title": "TS Skill"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, sk_inspect) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "inspect", "target": "ts-skill" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!sk_inspect["updated_at"].as_str().unwrap_or("").is_empty());

    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_master_child_dag_readiness_inheritance_and_replayability_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[
        ("X-Kernel-Scope", "project:acme/dag"),
        ("X-Session-Id", "ses_master_dag"),
    ];

    // 0. Empty store summary check (exercises empty-rows fast path)
    assert!(store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap()
        .is_empty());

    // 1. Create Master Workstream with redline caution and a high-level CAS Todo
    let (st, master_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-master",
            "title": "Long-Horizon DAG Master",
            "goal": "Orchestrate diamond DAG W1/W2 -> W3 -> W4",
            "add_cautions": ["Never edit shared storage interfaces directly"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let master_id = master_res["workstream"]["id"].as_str().unwrap().to_string();
    // Single root workstream with no children yet (exercises by_parent.is_empty() fast path)
    let root_only = store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert_eq!(root_only.len(), 1);
    assert_eq!(root_only[0].child_workstreams_count, 0);

    let (st, pt_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Master CAS Node W1",
            "workstream_id": master_id,
            "status": "in_progress"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pt_w1_id = pt_res["todo"]["id"].as_str().unwrap().to_string();

    // 2. Plan 4 child workstreams forming diamond DAG: (W1, W2) -> W3 -> W4
    //    `status: "planned"` MUST inherit Master's scope and MUST NOT hijack Master's session binding!
    let (st, w1_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w1",
            "title": "DAG W1",
            "status": "planned",
            "parent_workstream": "dag-master",
            "parent_todo_id": pt_w1_id,
            "decisions": ["Adopted zero-copy buffer"]
        })),
        &[("X-Session-Id", "ses_master_dag")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_res["workstream"]["scope_id"], "project:acme/dag");
    assert_eq!(w1_res["workstream"]["parent_workstream_id"], master_id);
    assert_eq!(w1_res["workstream"]["parent_todo_id"], pt_w1_id);
    // Master session MUST still be bound to dag-master!
    let (st, master_status) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(master_status["bound_workstream"]["slug"], "dag-master");

    let (st, w2_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w2",
            "title": "DAG W2",
            "status": "planned",
            "parent_workstream": "dag-master"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let w2_id = w2_res["workstream"]["id"].as_str().unwrap().to_string();

    let (st, w3_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w3",
            "title": "DAG W3 Diamond Merge",
            "status": "planned",
            "parent_workstream": "dag-master",
            "depends_on": ["dag-w1", "dag-w1", "dag-w2", ""]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let w3_id = w3_res["workstream"]["id"].as_str().unwrap().to_string();
    assert_eq!(w3_res["workstream"]["depends_on"].as_array().unwrap().len(), 2);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-w4",
            "title": "DAG W4 Final",
            "status": "planned",
            "parent_workstream": "dag-master",
            "depends_on": ["dag-w3", "dag-w1"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 3. Guardrails: max depth 1, no self-parent, no self-dep, missing refs, cycle rejection, missing parent_todo
    for bad_body in [
        json!({ "action": "update", "slug": "dag-master", "parent_workstream": "dag-master" }),
        json!({ "action": "create", "slug": "bad-p", "parent_workstream": "does-not-exist" }),
        json!({ "action": "create", "slug": "bad-depth", "parent_workstream": "dag-w1" }),
        json!({ "action": "update", "slug": "dag-master", "parent_workstream": "dag-w4" }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["dag-w1"] }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["ghost-dep"] }),
        json!({ "action": "update", "slug": "dag-w1", "depends_on": ["dag-w4"] }),
        json!({ "action": "update", "slug": "dag-w1", "parent_todo_id": "tod_missing" }),
    ] {
        let (st, _) = call_json(&app, Method::POST, "/api/v1/workstreams/manage", Some(bad_body), hdrs).await;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    // Also reject attaching a standalone stream as parent of a Master that already has children
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "other-root", "title": "Other Root" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_other")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "parent_workstream": "other-root" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Inspect DAG endpoint + action="dag" + missing 404/400
    let (st, _) = call_json(&app, Method::GET, "/api/v1/workstreams/no-such-ws/dag", None, hdrs).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag" })),
        &[("X-Session-Id", "ses_unbound_dag")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag", "slug": "no-such-ws" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, dag_http) = call_json(&app, Method::GET, "/api/v1/workstreams/dag-master/dag", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dag_http["dag"]["waves"], json!([["dag-w1", "dag-w2"], ["dag-w3"], ["dag-w4"]]));
    assert_eq!(dag_http["dag"]["ready_to_launch"], json!(["dag-w1", "dag-w2"]));
    assert_eq!(dag_http["dag"]["counts"], json!({ "total": 4, "done": 0, "running": 0, "ready": 2, "waiting": 2 }));

    let (st, dag_act) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag", "slug": "dag-master" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dag_act["dag"]["edges"].as_array().unwrap().len(), 4);

    // Exercise write_ws_dag_provenance non-object normalization cleanly
    let mut non_obj = serde_json::Value::Null;
    kernel_core::models::write_ws_dag_provenance(&mut non_obj, Some("ws_p"), Some("tod_p"), &["ws_d".into()]);
    assert_eq!(kernel_core::models::extract_ws_parent_id(&non_obj).as_deref(), Some("ws_p"));

    // 4b. Unbound SessionStart & mid-session file-edit nudge in repo with Master + ready planned sub-streams
    let (st, ss_unbound) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_wt_new",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_unbound_ctx = ss_unbound["inject_context"].as_str().unwrap();
    assert!(ss_unbound_ctx.contains("ready sub-streams: `dag-w1`, `dag-w2`"));
    assert!(ss_unbound_ctx.contains("--parent <master>"));

    let (st, post_wt) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "post_tool_use",
            "session_id": "ses_wt_new",
            "cwd": "/tmp/acme-wt",
            "scope_id": "project:acme/dag",
            "touched_target": "/tmp/acme-wt/src/lib.rs",
            "touch_kind": "mutation",
            "is_read_only": false
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let post_wt_ctx = post_wt["inject_context"].as_str().unwrap();
    assert!(post_wt_ctx.contains("ready planned sub-streams: `dag-w1`, `dag-w2`"));

    // Bound Master SessionStart while W1/W2 are ready -> surfaces `ready to launch`
    let (st, ss_master_ready) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_master_dag",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_master_ready["inject_context"]
        .as_str()
        .unwrap()
        .contains("ready to launch: `dag-w1`, `dag-w2`"));

    // 5. Activate W1, check live inherited cautions on W3 (`status` + `detail` + `SessionStart` hook)
    store
        .upsert_session("ses_child_w1", "claude", "", "", "project:acme/dag")
        .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w1", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w1")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Add a live redline on Master -> immediately inherited by W3 without copying!
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "add_cautions": ["Live mid-flight caution"] })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, w3_detail) = call_json(&app, Method::GET, "/api/v1/workstreams/dag-w3", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w3_detail["parent_workstream"]["slug"], "dag-master");
    let inh = w3_detail["inherited_cautions"].as_array().unwrap();
    assert_eq!(inh.len(), 2);
    assert!(inh.iter().any(|c| c.as_str() == Some("Live mid-flight caution")));
    assert_eq!(w3_detail["upstream_dependencies"].as_array().unwrap().len(), 2);
    assert_eq!(w3_detail["downstream_dependents"][0]["slug"], "dag-w4");

    // SessionStart on child session bound to dag-w1 injects `[inherited:dag-master]` cautions!
    let (st, ss_child) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_child_w1",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_child["inject_context"]
        .as_str()
        .unwrap()
        .contains("[inherited:dag-master] Live mid-flight caution"));

    // 6. Enforce top-level status invariant (`planned` is child-only) and test `add_depends_on`,
    //    `remove_depends_on`, and detaching parent/parent_todo on scratch stream
    let (st, top_planned_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-top-planned-rejected",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(top_planned_err["error"]
        .as_str()
        .unwrap_or("")
        .contains("only supported on child workstreams"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "dag-scratch",
            "status": "planned",
            "parent_workstream": "dag-master",
            "parent_todo_id": pt_w1_id,
            "add_depends_on": ["dag-w1"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Explicitly detaching parent while requesting `planned` is rejected
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "parent_workstream": "",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Detaching parent from a `planned` child auto-promotes it to `active` without hijacking Master's session
    let (st, scratch_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "remove_depends_on": ["dag-w1"],
            "parent_workstream": "",
            "parent_todo_id": ""
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(scratch_upd["workstream"]["parent_workstream_id"].is_null());
    assert!(scratch_upd["workstream"]["depends_on"].as_array().unwrap().is_empty());
    assert_eq!(scratch_upd["workstream"]["status"], "active");
    assert!(scratch_upd["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("automatically promoted status from 'planned' to 'active'")));
    assert_eq!(
        store.get_session("ses_master_dag").unwrap().unwrap().bound_workstream_id.as_deref(),
        Some(master_id.as_str()),
        "detaching/promoting a child from Master session must not hijack Master binding"
    );
    // Updating an existing top-level workstream back to `planned` is also rejected
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "dag-scratch",
            "status": "planned"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Complete W1 -> atomically completes `pt_w1_id`; W3 still waiting on W2
    //    Activate W2 first so inspecting Master detail/get/status covers done + running + waiting DAG nodes
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w2", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w2")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, w1_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w1", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_done["synced_parent_todo"], pt_w1_id);
    assert_eq!(store.get_todo(&pt_w1_id).unwrap().unwrap().status, "done");
    assert!(w1_done["unblocked_workstreams"].as_array().unwrap().is_empty());
    assert_eq!(w1_done["parent_all_children_done"], false);
    assert!(w1_done["next_hint"].is_null());

    // Bound Master SessionStart when 0 sub-streams are ready (W1 done, W2 running, W3/W4 waiting)
    let (st, ss_master_busy) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_master_dag",
            "cwd": "",
            "scope_id": "project:acme/dag"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ss_master_busy["inject_context"]
        .as_str()
        .unwrap()
        .contains("Sub-workstream DAG (1/4 done, 1 running, 2 waiting — inspect via `chaosfold ws dag`)"));

    let (st, master_detail) =
        call_json(&app, Method::GET, "/api/v1/workstreams/dag-master", None, hdrs).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["done"], 1);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["running"], 1);
    assert_eq!(master_detail["sub_workstreams_dag"]["counts"]["waiting"], 2);
    let (st, w1_get) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "dag-w1" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_get["downstream_dependents"].as_array().unwrap().len(), 2);
    let (st, w1_status_ro) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "dag-w1" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w1_status_ro["parent_workstream"]["slug"], "dag-master");

    // 8. Complete W2 -> unlocks W3!
    let (st, w2_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w2", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w2_done["unblocked_workstreams"], json!(["dag-w3"]));
    assert!(w2_done["next_hint"]
        .as_str()
        .unwrap()
        .contains("Newly unblocked child workstream(s): dag-w3"));
    let _ = (w2_id, w3_id);

    // Verify list_workstream_summaries rolls up child counts (done=2, ready=1, waiting=1) & bubbles child updated_at
    let summaries = store
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let m_sum = summaries.iter().find(|s| s.slug == "dag-master").unwrap();
    assert_eq!(m_sum.child_workstreams_count, 4);
    assert_eq!(m_sum.done_children_count, 2);
    assert_eq!(m_sum.ready_children_count, 1);
    assert_eq!(m_sum.waiting_children_count, 1);

    // 9. Closing Master while W3 (active) & W4 (planned) remain emits warning without closing children!
    store
        .upsert_session("ses_child_w3", "claude", "", "", "project:acme/dag")
        .unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w3", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/dag"), ("X-Session-Id", "ses_child_w3")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Child SessionStart on W3 injects upstream depends_on AND downstream unblocks roadmap line!
    let (st, ss_w3) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses_child_w3",
            "cwd": ""
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_w3_ctx = ss_w3["inject_context"].as_str().unwrap();
    assert!(ss_w3_ctx.contains("Workstream roadmap: parent=`dag-master` | depends_on="));
    assert!(ss_w3_ctx.contains("unblocks=`dag-w4`"));

    let (st, master_close_warn) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-master", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(master_close_warn["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w.as_str().unwrap_or("").contains("1 active and 1 planned child workstream(s)")));
    assert_eq!(
        store.get_workstream_by_id_or_slug("dag-w3").unwrap().unwrap().status,
        "active"
    );

    // 10. Complete W3 & W4 -> parent_all_children_done becomes true!
    let (st, w3_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w3", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w3_done["unblocked_workstreams"], json!(["dag-w4"]));

    let (st, w4_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "dag-w4", "status": "completed" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(w4_done["parent_all_children_done"], true);
    assert!(w4_done["next_hint"]
        .as_str()
        .unwrap()
        .contains("All child workstreams under the parent Master are now closed"));
    // Terminal child (no downstream dependents) SessionStart roadmap check
    let w4_ws = store.get_workstream_by_id_or_slug("dag-w4").unwrap().unwrap();
    let w4_lines = kernel_daemon::workstream_dag::format_session_start_dag_lines(&store, &w4_ws);
    assert_eq!(w4_lines.len(), 1);
    assert!(w4_lines[0].contains("parent=`dag-master`"));
    assert!(!w4_lines[0].contains("unblocks="));

    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn shared_cwd_parallel_subagent_child_updates_preserve_master_binding_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    let shared_repo = dir.path().join("shared_rca_repo");
    fs::create_dir_all(&shared_repo).unwrap();
    let shared_cwd = fs::canonicalize(&shared_repo)
        .unwrap()
        .to_string_lossy()
        .to_string();
    let master_hdrs = [
        ("X-Kernel-Scope", "project:acme/rca"),
        ("X-Session-Id", "ses_master_rca"),
        ("X-Kernel-Cwd", shared_cwd.as_str()),
    ];

    let (st, m_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "rca-master",
            "title": "RCA Master",
            "status": "active"
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let master_id = m_res["workstream"]["id"].as_str().unwrap().to_string();

    let (st, pt_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "workstream_id": master_id,
            "title": "Parallel RCA Case 1"
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let pt_id = pt_res["todo"]["id"].as_str().unwrap().to_string();

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "rca-case-1",
            "title": "RCA Case 1",
            "status": "planned",
            "parent_workstream": "rca-master",
            "parent_todo_id": pt_id
        })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 1. Same Master session activating child MUST keep Master bound
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "rca-case-1", "status": "active" })),
        &[("X-Kernel-Scope", "project:acme/rca"), ("X-Session-Id", "ses_master_rca")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, m_st1) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_st1["bound_workstream"]["slug"], "rca-master");

    // 2. Distinct parallel subagent sharing Master's cwd activating + closing child MUST keep Master bound
    let sub_hdrs = [
        ("X-Kernel-Scope", "project:acme/rca"),
        ("X-Session-Id", "ses_subagent_rca1"),
        ("X-Kernel-Cwd", shared_cwd.as_str()),
    ];
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "rca-case-1",
            "status": "active",
            "current_state": "Root cause isolated"
        })),
        &sub_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_cwd_hint_workstream(&shared_cwd).unwrap().unwrap().slug,
        "rca-master"
    );

    let (st, done_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "update", "slug": "rca-case-1", "status": "completed" })),
        &sub_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(done_res["synced_parent_todo"], pt_id);
    assert_eq!(store.get_todo(&pt_id).unwrap().unwrap().status, "done");

    let (st, m_st2) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status" })),
        &master_hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m_st2["bound_workstream"]["slug"], "rca-master");
    assert_eq!(
        store.get_cwd_hint_workstream(&shared_cwd).unwrap().unwrap().slug,
        "rca-master"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_linked_assets_aggregation_explicit_bind_unbind_and_replayability_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Seed raw upstream CSV, second upstream file, an external catalog file, and a skill (must be excluded/rejected)
    let raw_csv = dir.path().join("raw_events.csv");
    fs::write(&raw_csv, "service,p99_ms\nSVC-A,42.5\nSVC-B,88.0\n").unwrap();
    let raw_url = format!("file://{}", raw_csv.display());
    let (st, raw_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": raw_url, "title": "Raw Events Source" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let raw_uri = raw_reg["uri"].as_str().unwrap().to_string();

    let extra_doc = dir.path().join("extra_notes.md");
    fs::write(&extra_doc, "# Extra Research Note\n\nManual link target.").unwrap();
    let (st, extra_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", extra_doc.display()), "title": "Extra Research Note" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let extra_id = extra_reg["asset_id"].as_str().unwrap().to_string();
    let extra_uri = extra_reg["uri"].as_str().unwrap().to_string();

    let uri_upstream = dir.path().join("uri_upstream.csv");
    fs::write(&uri_upstream, "k,v\na,1\n").unwrap();
    let (st, uri_up_reg) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/register",
        Some(json!({ "source_url": format!("file://{}", uri_upstream.display()), "title": "URI Upstream CSV" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let uri_up_uri = uri_up_reg["uri"].as_str().unwrap().to_string();

    let skill_dir = dir.path().join("ws-asset-skill");
    fs::create_dir_all(&skill_dir).unwrap();
    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: ws-asset-skill\ndescription: Skill rejected from data asset links\n---\n\n# Skill\n",
    )
    .unwrap();
    let (st, skill_saved) = call_json(
        &app,
        Method::POST,
        "/api/v1/skills/manage",
        Some(json!({ "action": "save", "path": skill_dir.to_string_lossy() })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let skill_uri = skill_saved["uri"].as_str().unwrap().to_string();

    // 2. Create workstream + bind session
    let hdrs = &[(kernel_core::protocol::HEADER_SESSION_ID, "ses-ws-assets")];
    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-assets-demo",
            "title": "Workstream Assets Demo",
            "goal": "Verify multi-source asset aggregation and explicit bind/unbind"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let _ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();

    // 3. Publish `@ws/scores` (derived from `raw_url` via source_url AND `uri_up_uri` via exact uri) + shared dataset `@shared/demo/ref_baselines` + `@ws/demo_view` referencing both
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/scores",
            "format": "csv",
            "content": "svc,score\nSVC-A,91.2\nSVC-B,88.4\n",
            "derived_from": [raw_url, uri_up_uri, uri_up_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, ref_baselines_put) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo/ref_baselines",
            "format": "csv",
            "content": "svc,ref_ms\nSVC-A,155.0\nSVC-B,430.0\n"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let view_spec = json!({
        "schema_v": 1,
        "title": "Scores vs Ref Baselines",
        "mount": "ws",
        "inputs": {
            "s": "data://ws/ws-assets-demo/scores",
            "r": "data://shared/demo/ref_baselines"
        },
        "queries": {
            "joined": {
                "sql": "SELECT s.svc, s.score, r.ref_ms FROM s LEFT JOIN r ON s.svc = r.svc"
            }
        },
        "blocks": [
            { "id": "b_h", "type": "assertion_banner", "query": "joined" },
            { "id": "b_c", "type": "chart", "query": "joined", "title": "Score Bar", "chart_type": "bar", "x_field": "svc", "y_field": "score" },
            { "id": "b_t", "type": "data_table", "query": "joined", "row_key": "svc", "columns": [{ "key": "svc", "label": "Service" }, { "key": "score", "label": "Score" }] }
        ]
    });
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/demo_view",
            "content": serde_json::to_string(&view_spec).unwrap()
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Validation errors on explicit link mutations (empty, missing, skill)
    for bad_target in ["   ", "ast_does_not_exist", skill_uri.as_str()] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "update",
                "slug": "ws-assets-demo",
                "add_assets": [bad_target]
            })),
            hdrs,
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "expected 400 for {bad_target}");
    }
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "linked_assets": ["ast_does_not_exist"]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 5. Explicit bind by asset ID + duplicate bind by URI -> deduped cleanly!
    let (st, upd_bind) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "add_assets": [extra_id, extra_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(upd_bind["workstream"]["linked_asset_uris"], json!([extra_uri]));

    // 6. Both UI detail GET and CLI `ws get` return all 4 relation sources (`linked`, `workstream_data`, `view_input`, `upstream`) cleanly ordered with health & sql_table!
    let (st, detail) = call_json(&app, Method::GET, "/api/v1/workstreams/ws-assets-demo", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let linked = detail["linked_assets"].as_array().unwrap();
    assert_eq!(linked.len(), 5);
    // Rank 0: explicitly linked extra_doc
    assert_eq!(linked[0]["asset"]["uri"], extra_uri);
    assert_eq!(linked[0]["explicit"], true);
    assert_eq!(linked[0]["relations"], json!(["linked"]));
    assert_eq!(linked[0]["health"]["status"], "ready");
    // Rank 1: workstream_data + view_input (`@ws/scores`)
    assert_eq!(linked[1]["asset"]["uri"], "data://ws/ws-assets-demo/scores");
    assert_eq!(linked[1]["explicit"], false);
    assert_eq!(linked[1]["relations"], json!(["workstream_data", "view_input"]));
    assert!(linked[1]["sql_table"].as_str().unwrap().contains("scores"));
    // Rank 2: view_input (`@shared/demo/ref_baselines`)
    assert_eq!(linked[2]["asset"]["uri"], "data://shared/demo/ref_baselines");
    assert_eq!(linked[2]["relations"], json!(["view_input"]));
    // Rank 3: upstream via both `source_url` (`raw_uri`) and exact `uri` (`uri_up_uri`)
    let upstream_uris: Vec<&str> = linked[3..]
        .iter()
        .map(|x| x["asset"]["uri"].as_str().unwrap())
        .collect();
    assert!(upstream_uris.contains(&raw_uri.as_str()));
    assert!(upstream_uris.contains(&uri_up_uri.as_str()));
    assert!(linked[3..].iter().all(|x| x["relations"] == json!(["upstream"])));

    let (st, cli_get) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "get", "slug": "ws-assets-demo" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cli_get["linked_assets"].as_array().unwrap().len(), 5);

    let (st, bound_dag) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "dag" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(bound_dag["workstream"]["slug"], "ws-assets-demo");

    // 7. Full replace (`linked_assets`) with duplicate + incremental unlink by ID (`remove_assets`) + stale disabled asset filtering
    let (st, repl) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "linked_assets": [extra_id, extra_uri, raw_uri]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(repl["workstream"]["linked_asset_uris"], json!([extra_uri, raw_uri]));

    let (st, unlinked) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "ws-assets-demo",
            "remove_assets": [extra_id, "ast_missing_noop", ""]
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unlinked["workstream"]["linked_asset_uris"], json!([raw_uri]));

    // Disabling a linked asset AND a view_input asset excludes both cleanly from active `linked_assets`
    for disable_id in [
        raw_reg["asset_id"].as_str().unwrap(),
        ref_baselines_put["asset_id"].as_str().unwrap(),
    ] {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/manage",
            Some(json!({ "action": "disable", "asset_id": disable_id })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let (st, after_disable) =
        call_json(&app, Method::GET, "/api/v1/workstreams/ws-assets-demo", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!after_disable["linked_assets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["asset"]["uri"] == raw_uri || x["asset"]["uri"] == "data://shared/demo/ref_baselines"));

    // 8. 100% SQLite Snapshot + OpLog Replayability Parity!
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn local_only_scheduled_auto_compaction_prunes_oplog_and_preserves_replayability_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let mut cfg = store.live_config();
    cfg.sync.enabled = false;
    cfg.sync.backend = "none".into();
    cfg.sync.compact_min_segments = 2;
    cfg.sync.compact_min_interval_secs = 86_400;
    cfg.save(dir.path()).unwrap();

    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // Seal 1 segment (below threshold=2): scheduled pass must be a no-op
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "local auto-compact op 1" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    store.seal_wal().unwrap();
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        1
    );
    state.registry.run_scheduled_syncs().await;
    assert!(store.latest_local_snapshot().unwrap().is_none());

    // Seal 2nd segment (reaches threshold=2): scheduled pass auto-compacts locally and prunes segments
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "local auto-compact op 2" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    store.seal_wal().unwrap();
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        2
    );

    state.registry.run_scheduled_syncs().await;

    let snap1 = store
        .latest_local_snapshot()
        .unwrap()
        .expect("local-only auto-compaction must create a local snapshot");
    assert!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .is_empty(),
        "covered local OpLog segments must be pruned after auto-compaction"
    );
    let (st_sync, sync_status) = call_json(&app, Method::GET, "/api/v1/sync/status", None, &[]).await;
    assert_eq!(st_sync, StatusCode::OK);
    assert_eq!(sync_status["enabled"], false);
    assert_eq!(sync_status["last_snapshot_id"], snap1.snapshot_id);
    assert!(sync_status["last_compacted_at"].is_string());

    // Seal 2 more segments within the 24h cooldown: interval throttle prevents immediate re-compaction
    for i in 3..=4 {
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({ "summary": format!("local auto-compact op {}", i) })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        store.seal_wal().unwrap();
    }
    state.registry.run_scheduled_syncs().await;
    assert_eq!(
        store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        snap1.snapshot_id
    );
    assert_eq!(
        kernel_store::oplog::OpLogManager::list_sealed_segments(store.store_dir())
            .unwrap()
            .len(),
        2
    );
    assert!(store.doctor_verify().unwrap().ok);

    // Wipe disposable cache/index.db and verify full lossless rebuild from auto-compacted Snapshot + 2 tail segments
    drop(app);
    drop(state);
    drop(store);
    std::fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let rebuilt = Store::open(dir.path()).unwrap();
    let events = rebuilt
        .list_timeline(None, 20, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    let summaries: Vec<&str> = events.iter().map(|e| e.summary.as_str()).collect();
    for expected in [
        "local auto-compact op 1",
        "local auto-compact op 2",
        "local auto-compact op 3",
        "local auto-compact op 4",
    ] {
        assert!(
            summaries.contains(&expected),
            "rebuilt store missing '{}' in {:?}",
            expected,
            summaries
        );
    }
    assert!(rebuilt.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn workstream_pin_standing_active_auto_reopen_close_guard_and_replayability_e2e() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Create an older standing workstream with `pinned: true`, then a newer unpinned top-level workstream
    let (st, standing) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "standing-core",
            "title": "Standing Core",
            "goal": "Long-lived engineering stream",
            "pinned": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(standing["workstream"]["pinned"], true);
    assert_eq!(standing["workstream"]["status"], "active");
    let rev_pinned = standing["workstream"]["revision"].as_str().unwrap().to_string();

    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    let (st, newer) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ephemeral-task",
            "title": "Ephemeral Task",
            "goal": "Short-lived task"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(newer["workstream"]["pinned"], false);

    // Pinned workstream sorts FIRST ahead of newer unpinned workstream in both UI summary list & Store::list_workstreams
    let (st, listed) = call_json(&app, Method::GET, "/api/v1/workstreams", None, &[]).await;
    assert_eq!(st, StatusCode::OK);
    let slugs: Vec<&str> = listed["workstreams"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, vec!["standing-core", "ephemeral-task"]);
    assert_eq!(listed["workstreams"][0]["pinned"], true);
    let raw_list = store
        .list_workstreams(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert_eq!(raw_list[0].slug, "standing-core");

    // 2. Marking a pinned workstream done is HARD-BLOCKED with 409 Conflict until unpinned
    let (st, err_done) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "standing-core",
            "status": "done"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert!(err_done["error"]
        .as_str()
        .unwrap()
        .contains("pinned as a standing active stream"));

    // Pinning nonexistent slug fails 404 Not Found (never creates a phantom stream)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "pin", "slug": "does-not-exist" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 3. Top-level only: creating a pinned child, pinning an existing child, or attaching a pinned stream to a parent all fail 400
    let (st, child_pin_err) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "child-cannot-pin",
            "parent_workstream": "standing-core",
            "pinned": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(child_pin_err["error"]
        .as_str()
        .unwrap()
        .contains("only top-level workstreams can be pinned"));

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "child-normal",
            "parent_workstream": "standing-core"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "pin", "slug": "child-normal" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "standing-core",
            "parent_workstream": "ephemeral-task"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Normal update on pinned workstream preserves `pinned: true`
    let (st, updated_pinned) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "standing-core",
            "current_state": "# Standing Core\nUpdated while pinned."
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated_pinned["workstream"]["pinned"], true);

    // 5. Unpin changes revision -> allows marking done -> re-pinning a DONE stream AUTO-REOPENS it to active!
    let (st, unpinned) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "unpin", "slug": "standing-core" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(unpinned["workstream"]["pinned"], false);
    assert_ne!(unpinned["workstream"]["revision"].as_str().unwrap(), rev_pinned);

    let (st, closed) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "standing-core",
            "status": "done"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(closed["workstream"]["status"], "done");
    assert_eq!(closed["workstream"]["pinned"], false);

    let (st, repinned) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "pin", "slug": "standing-core" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(repinned["workstream"]["pinned"], true);
    assert_eq!(repinned["workstream"]["status"], "active");

    // 6. Control Plane Replayability Parity: doctor_verify + physical cache/index.db wipe rebuild
    assert!(store.doctor_verify().unwrap().ok);
    store.seal_wal().unwrap();
    drop(app);
    drop(state);
    drop(store);
    std::fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let rebuilt = Store::open(dir.path()).unwrap();
    let ws_rebuilt = rebuilt.get_workstream_by_id_or_slug("standing-core").unwrap().unwrap();
    assert!(ws_rebuilt.pinned);
    assert_eq!(ws_rebuilt.status, "active");
    let rebuilt_summaries = rebuilt
        .list_workstream_summaries(None, &kernel_core::scope::ScopeFilter::All)
        .unwrap();
    assert_eq!(rebuilt_summaries[0].slug, "standing-core");
    assert!(rebuilt_summaries[0].pinned);
    assert!(rebuilt.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn tcp_http_gzip_negotiation_and_sse_auth_exclusions_e2e() {
    use flate2::read::GzDecoder;
    use std::io::Read;

    let dir = tempfile::tempdir().unwrap();
    let ui_dir = dir.path().join("ui_dist");
    std::fs::create_dir_all(ui_dir.join("assets")).unwrap();
    let js_payload = format!("export const data = '{}';\n", "workbench-ui-chunk-".repeat(400));
    std::fs::write(ui_dir.join("index.html"), "<!doctype html><html><body>ok</body></html>").unwrap();
    std::fs::write(ui_dir.join("assets/index-test.js"), &js_payload).unwrap();
    std::fs::write(ui_dir.join("assets/logo.png"), vec![0x89u8; 4096]).unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new_with_ui(store.clone(), 23653, Some(ui_dir)).unwrap();
    let token = state.auth_token.clone();
    let tcp_app = build_router(state.clone(), true);
    let uds_app = build_router(state, false);

    // Seed enough workstreams via UDS so GET /api/v1/workstreams exceeds 1 KB
    for i in 0..8 {
        let (st, _) = call_json(
            &uds_app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "create",
                "slug": format!("gzip-stream-{i}"),
                "title": format!("Gzip Contract Workstream {i}"),
                "goal": "Verify TCP HTTP gzip compression shrinks large JSON responses safely."
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }

    // 1. Large JSON endpoint with Accept-Encoding: gzip -> compressed & exact parity with plain JSON
    let plain_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workstreams")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(plain_resp.status(), StatusCode::OK);
    assert!(plain_resp.headers().get(http::header::CONTENT_ENCODING).is_none());
    assert_eq!(
        plain_resp.headers().get(http::header::VARY).unwrap(),
        "accept-encoding"
    );
    let plain_bytes = axum::body::to_bytes(plain_resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert!(plain_bytes.len() > 1024);

    let gz_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/workstreams")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::AUTHORIZATION, format!("Bearer {}", token))
                .header(http::header::ACCEPT_ENCODING, "gzip, deflate, br")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(gz_resp.status(), StatusCode::OK);
    assert_eq!(
        gz_resp.headers().get(http::header::CONTENT_ENCODING).unwrap(),
        "gzip"
    );
    assert_eq!(
        gz_resp.headers().get(http::header::VARY).unwrap(),
        "accept-encoding"
    );
    let gz_bytes = axum::body::to_bytes(gz_resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert!(
        gz_bytes.len() * 2 < plain_bytes.len(),
        "expected >50% gzip savings on JSON, got {} vs {}",
        gz_bytes.len(),
        plain_bytes.len()
    );
    let mut dec = GzDecoder::new(&gz_bytes[..]);
    let mut decoded_json = Vec::new();
    dec.read_to_end(&mut decoded_json).unwrap();
    assert_eq!(decoded_json, plain_bytes.as_ref());

    // 2. Large static JS asset -> gzipped; PNG binary -> uncompressed; /healthz -> uncompressed
    let js_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/index-test.js")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert_eq!(
        js_resp.headers().get(http::header::CONTENT_ENCODING).unwrap(),
        "gzip"
    );
    let js_gz = axum::body::to_bytes(js_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert!(js_gz.len() * 4 < js_payload.len());

    let png_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/logo.png")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(png_resp.status(), StatusCode::OK);
    assert!(png_resp.headers().get(http::header::CONTENT_ENCODING).is_none());

    let health_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    assert!(health_resp.headers().get(http::header::CONTENT_ENCODING).is_none());

    // 3. SSE /api/v1/events -> never compressed
    let sse_resp = tcp_app
        .oneshot(
            Request::builder()
                .uri("/api/v1/events")
                .header(http::header::HOST, "127.0.0.1:23653")
                .header(http::header::AUTHORIZATION, format!("Bearer {}", token))
                .header(http::header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert!(sse_resp.headers().get(http::header::CONTENT_ENCODING).is_none());

    // 4. UDS router never compresses
    let uds_resp = uds_app
        .oneshot(
            Request::builder()
                .uri("/api/v1/workstreams")
                .header(http::header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(uds_resp.status(), StatusCode::OK);
    assert!(uds_resp.headers().get(http::header::CONTENT_ENCODING).is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn atomic_cas_concurrency_daily_occ_and_505_todo_cascade_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);
    let hdrs: &[(&str, &str)] = &[("X-Kernel-Scope", "personal")];

    // 1. Seed Memory, Workstream, Todo, DailyNote
    let (st, m_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/cas.race.mem",
        Some(json!({ "title": "Race Mem", "body": "v1", "expected_revision": "" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let m_rev = m_res["memory"]["revision"].as_str().unwrap().to_string();

    let (st, ws_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "cas-race-ws", "title": "Race WS" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ws_id = ws_res["workstream"]["id"].as_str().unwrap().to_string();
    let ws_rev = ws_res["workstream"]["revision"].as_str().unwrap().to_string();

    let (st, t_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({ "action": "create", "title": "Race Todo", "workstream_id": ws_id })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let todo_id = t_res["todo"]["id"].as_str().unwrap().to_string();
    let todo_rev = t_res["todo"]["revision"].as_str().unwrap().to_string();

    // Daily Note CAS create (expected_revision == "") + duplicate create 409 + update + If-Match 409
    let (st, d_res) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-05",
        Some(json!({ "headline": "Daily v1", "expected_revision": "" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let daily_rev = d_res["note"]["revision"].as_str().unwrap().to_string();

    let (st, d_dup) = call_json(
        &app,
        Method::PUT,
        "/api/v1/daily/2026-02-05",
        Some(json!({ "headline": "Duplicate Create", "expected_revision": "" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(d_dup["error"], "revision_conflict");
    assert_eq!(d_dup["actual"], daily_rev);
    assert_eq!(d_dup["current"]["headline"], "Daily v1");

    // 2. Real concurrent race on all 4 entities using a blocking thread pool & external SQLite IMMEDIATE lock
    //    so BOTH requests enter handlers simultaneously before the SQLite write lock is released ->
    //    atomic CAS guarantees EXACTLY ONE 200 OK and ONE 409 Conflict!
    let run_race = |db_path: std::path::PathBuf,
                    app: axum::Router,
                    method: Method,
                    path: String,
                    body_a: serde_json::Value,
                    body_b: serde_json::Value| async move {
        let (lock_tx, lock_rx) = std::sync::mpsc::channel();
        let lock_thread = std::thread::spawn(move || {
            let lock_conn = rusqlite::Connection::open(&db_path).unwrap();
            lock_conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
            lock_tx.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(80));
            lock_conn.execute_batch("ROLLBACK;").unwrap();
        });
        lock_rx.recv().unwrap();
        let app_a = app.clone();
        let path_a = path.clone();
        let method_a = method.clone();
        let h_a = tokio::spawn(async move {
            call_json(&app_a, method_a, &path_a, Some(body_a), &[("X-Kernel-Scope", "personal")]).await
        });
        let h_b = tokio::spawn(async move {
            call_json(&app, method, &path, Some(body_b), &[("X-Kernel-Scope", "personal")]).await
        });
        let (r_a, r_b) = tokio::join!(h_a, h_b);
        lock_thread.join().unwrap();
        let (st_a, _) = r_a.unwrap();
        let (st_b, _) = r_b.unwrap();
        let mut codes = vec![st_a, st_b];
        codes.sort_by_key(|s| s.as_u16());
        assert_eq!(codes, vec![StatusCode::OK, StatusCode::CONFLICT]);
    };

    let db_path = dir.path().join("cache").join("index.db");
    run_race(
        db_path.clone(),
        app.clone(),
        Method::PUT,
        "/api/v1/memories/cas.race.mem".into(),
        json!({ "body": "winner_a", "expected_revision": m_rev }),
        json!({ "body": "winner_b", "expected_revision": m_rev }),
    )
    .await;
    run_race(
        db_path.clone(),
        app.clone(),
        Method::POST,
        "/api/v1/workstreams/manage".into(),
        json!({ "action": "update", "slug": "cas-race-ws", "goal": "goal_a", "expected_revision": ws_rev }),
        json!({ "action": "update", "slug": "cas-race-ws", "goal": "goal_b", "expected_revision": ws_rev }),
    )
    .await;
    run_race(
        db_path.clone(),
        app.clone(),
        Method::POST,
        "/api/v1/todos/manage".into(),
        json!({ "action": "update", "id": todo_id, "title": "t_a", "expected_revision": todo_rev }),
        json!({ "action": "update", "id": todo_id, "title": "t_b", "expected_revision": todo_rev }),
    )
    .await;
    run_race(
        db_path.clone(),
        app.clone(),
        Method::PUT,
        "/api/v1/daily/2026-02-05".into(),
        json!({ "headline": "d_a", "expected_revision": daily_rev }),
        json!({ "headline": "d_b", "expected_revision": daily_rev }),
    )
    .await;

    // 3. Workstream with 505 linked open todos (> previous 500 cap!) migrates scope & cascades ALL 505!
    let (st, bulk_ws) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "create", "slug": "bulk-505-ws", "title": "Bulk 505" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bulk_ws_id = bulk_ws["workstream"]["id"].as_str().unwrap().to_string();
    let now_ts = "2026-02-05T01:00:00Z".to_string();
    let ops_505: Vec<kernel_core::ops::OpPayload> = (0..505)
        .map(|i| kernel_core::ops::OpPayload::TodoUpsert {
            id: format!("tod_bulk_{:04}", i),
            workstream_id: Some(bulk_ws_id.clone()),
            title: format!("Bulk Todo {}", i),
            description: String::new(),
            status: "next".into(),
            priority: 2,
            due_at: None,
            source: "user".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: now_ts.clone(),
        })
        .collect();
    store
        .commit_ops(kernel_core::ops::ActorRef::default(), Some("personal"), ops_505)
        .unwrap();

    // Migrate workstream scope -> ALL 505 linked todos must move to the new scope!
    let (st, mig_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "bulk-505-ws",
            "scope": "project:acme/migrated-505"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(mig_res["migrated_todos_count"], 505);
    let all_migrated = store.list_all_todos_for_workstream(&bulk_ws_id).unwrap();
    assert_eq!(all_migrated.len(), 505);
    assert!(all_migrated.iter().all(|t| t.scope_id == "project:acme/migrated-505"));

    // Close workstream with complete_open_todos=true -> ALL 505 open todos must complete!
    let (st, close_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "bulk-505-ws",
            "status": "done",
            "complete_open_todos": true
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_res["completed_todos_count"], 505);
    assert!(close_res["remaining_open_todos"].is_null() || close_res["remaining_open_todos"] == 0);
    let all_done = store.list_all_todos_for_workstream(&bulk_ws_id).unwrap();
    assert!(all_done.iter().all(|t| t.status == "done"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn contract_learning_inbox_closure_batch_archive_dream_priority_and_oplog_replay() {
    use kernel_core::ops::OpPayload;
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let now_ts = chrono::Utc::now().to_rfc3339();
    let aged_ts = (chrono::Utc::now() - chrono::Duration::days(45)).to_rfc3339();
    let recent_ts = (chrono::Utc::now() - chrono::Duration::days(2)).to_rfc3339();

    // Seed mixed inbox learnings: 2 aged legacy DL-* observations, 1 recent observation,
    // 3 high-signal correction/pitfall learnings, and 1 already-archived learning.
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_legacy_obs_1".into(),
                    external_dl_id: Some("DL-20251127-001".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: "legacy-ws".into(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Old imported observation 1".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_legacy_obs_2".into(),
                    external_dl_id: Some("DL-20251128-002".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: "legacy-ws".into(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Old imported observation 2".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_recent_obs".into(),
                    external_dl_id: None,
                    timestamp: recent_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Recent transient observation".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_corr_1".into(),
                    external_dl_id: Some("DL-20260205-001".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Always validate schema before write".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_pitfall_2".into(),
                    external_dl_id: None,
                    timestamp: recent_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "pitfall".into(),
                    pattern_key: String::new(),
                    summary: "Avoid blocking fs probe on tokio worker".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_corr_3".into(),
                    external_dl_id: None,
                    timestamp: now_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Never skip doctor_verify before push".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_already_arch".into(),
                    external_dl_id: None,
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Already archived".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "archived".into(),
                    promoted_memory_ids: vec!["personal.kept".into()],
                },
            ],
        )
        .unwrap();

    // 1. SessionStart banner separates actionable high-signal + recent observation vs aged >30d note
    let (st, hook_both) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-1",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_both = hook_both["inject_context"].as_str().unwrap();
    assert!(
        ctx_both.contains("4 actionable (3 correction/pitfall, 1 recent observation; plus 2 aged >30d observation(s)"),
        "unexpected SessionStart banner: {}",
        ctx_both
    );

    // 2. parse_archive_before_cutoff covers relative days, YYYY-MM-DD, RFC3339, and invalid values
    let fixed_now = chrono::DateTime::parse_from_rfc3339("2026-02-08T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("30d", fixed_now).unwrap(),
        "2026-01-09T10:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("30D", fixed_now).unwrap(),
        "2026-01-09T10:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("2026-01-03", fixed_now).unwrap(),
        "2026-01-03T00:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("2026-01-03T02:30:00+02:00", fixed_now)
            .unwrap(),
        "2026-01-03T00:30:00.000Z"
    );
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("0d", fixed_now).is_err());
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("bad-d", fixed_now).is_err());
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("not-a-date", fixed_now).is_err());

    // 3. /api/v1/learnings/archive-batch validation (400 when empty or invalid before)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "before": "bad-date" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Dry-run preview by dl_prefix + before + type without mutating state
    let (st, dry) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({
            "learning_type": "observation",
            "before": "30d",
            "dl_prefix": "DL-",
            "status": "inbox",
            "scope": "all",
            "dry_run": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["matched_count"], 2);
    assert_eq!(dry["archived_count"], 0);
    assert_eq!(dry["sample"].as_array().unwrap().len(), 2);

    // 5. prepare_dream prioritizes correction/pitfall ahead of observation & surfaces stale_observations_to_archive
    let prep = kernel_daemon::dream::prepare_dream(
        &state,
        kernel_core::ops::ActorRef::default(),
        "claude",
        false,
        Some(36_000),
    )
    .unwrap();
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let gather = &prep["packet"]["gather"];
    assert_eq!(gather["inbox_summary"]["high_signal"], 3);
    assert_eq!(gather["inbox_summary"]["stale_observations"], 2);
    let dream_inbox = gather["inbox_learnings"].as_array().unwrap();
    assert_eq!(dream_inbox.len(), 4);
    assert!(dream_inbox[..3].iter().all(|x| matches!(
        x["learning_type"].as_str().unwrap(),
        "correction" | "pitfall"
    )));
    assert_eq!(dream_inbox[3]["id"], "lrn_recent_obs");
    let stale_list = gather["stale_observations_to_archive"].as_array().unwrap();
    assert_eq!(stale_list.len(), 2);

    // 6. complete_dream accepts batched archive_learning (empty target_memory_key defaults to inbox:archive)
    // and multi-source promote_learning referencing both DL-* and lrn_* IDs
    let complete = kernel_daemon::dream::complete_dream(
        &state,
        kernel_core::ops::ActorRef::default(),
        &run_id,
        vec![
            kernel_daemon::dream::DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Promote multi-source guardrails".into(),
                rationale: "Consolidate 2 related learnings".into(),
                target_memory_key: "personal.consolidated-guardrails".into(),
                payload: json!({
                    "title": "Consolidated Guardrails",
                    "description": "Schema and blocking fs guardrails",
                    "body": "## Rules\n- Validate schema\n- Avoid blocking fs",
                    "learning_id": "lrn_corr_1",
                    "learning_ids": ["", "lrn_pitfall_2"]
                }),
                source_trace_ids: vec![],
                source_learning_ids: vec!["DL-20260205-001".into(), "lrn_pitfall_2".into()],
                source_turn_refs: vec![],
            },
            kernel_daemon::dream::DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Archive aged legacy observations".into(),
                rationale: "One-off >30d observations".into(),
                target_memory_key: String::new(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec!["DL-20251127-001".into()],
                source_turn_refs: vec![],
            },
            kernel_daemon::dream::DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Empty archive proposal".into(),
                rationale: "Should error on apply".into(),
                target_memory_key: "inbox:archive".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
        ],
        None,
        "test dream",
    )
    .unwrap();
    let prop_ids: Vec<String> = complete["proposal_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(prop_ids.len(), 3);

    // Apply multi-source promote_learning -> BOTH lrn_corr_1 (resolved from DL-20260205-001) AND lrn_pitfall_2 become promoted!
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[0]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(store.get_learning("lrn_corr_1").unwrap().unwrap().status, "promoted");
    assert_eq!(store.get_learning("lrn_pitfall_2").unwrap().unwrap().status, "promoted");

    // Apply archive_learning -> DL-20251127-001 (lrn_legacy_obs_1) archived cleanly
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[1]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_learning("lrn_legacy_obs_1").unwrap().unwrap().status,
        "archived"
    );

    // Empty archive_learning proposal fails with 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[2]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Reject proposal with archive_sources=true via /reflections/{id}/reject and reflection_manage
    let p_rej = kernel_daemon::reflection::create_custom_proposal(
        &state,
        kernel_core::ops::ActorRef::default(),
        "promote_learning".into(),
        "Noisy learning proposal".into(),
        "reject & archive".into(),
        "personal.unused".into(),
        json!({}),
        vec![],
        vec![
            "lrn_recent_obs".into(),
            "lrn_already_arch".into(),
            "lrn_missing_ref".into(),
        ],
        vec![],
        None,
    )
    .unwrap();
    let (st, rej_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "reject",
            "id": p_rej.id,
            "archive_sources": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rej_body["archived_learning_ids"], json!(["lrn_recent_obs"]));
    assert_eq!(
        store.get_learning("lrn_recent_obs").unwrap().unwrap().status,
        "archived"
    );
    // Reject nonexistent proposal with archive_sources=true returns ok with empty archived_learning_ids
    let (st, rej_missing) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/prp_nonexistent/reject?archive_sources=true",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rej_missing["archived_learning_ids"], json!([]));

    // Archive lrn_corr_3 via explicit IDs batch (mixing empty/missing/already-archived/valid)
    let (st, exp_arch) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": ["", "lrn_does_not_exist", "lrn_already_arch", "lrn_corr_3", "lrn_corr_3"] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exp_arch["archived_count"], 1);
    assert_eq!(exp_arch["archived_ids"], json!(["lrn_corr_3"]));

    // 8. SessionStart banner with ONLY aged >30d observation left (actionable=0, stale=1)
    let (st, hook_stale_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-2",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_stale_only["inject_context"]
        .as_str()
        .unwrap()
        .contains("Aged Inbox observations (>30d): 1"));

    // 9. Single update_learning_status resolves DL-* external ID to canonical id
    let (st, dl_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/DL-20251128-002/status",
        Some(json!({ "status": "archived" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dl_upd["id"], "lrn_legacy_obs_2");
    assert_eq!(
        store.get_learning("lrn_legacy_obs_2").unwrap().unwrap().status,
        "archived"
    );

    // Non-dry-run batch archive matching 0 rows returns ok with archived_count=0 cleanly
    let (st, empty_arch) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "status": "all", "dl_prefix": "DL-9999" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty_arch["archived_count"], 0);

    // 10. SessionStart banner with 0 inbox learnings omits inbox line; also test actionable-only (stale=0)
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningCapture {
                id: "lrn_fresh_only".into(),
                external_dl_id: None,
                timestamp: now_ts,
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: String::new(),
                summary: "Fresh correction only".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    let (st, hook_fresh) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-3",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_fresh = hook_fresh["inject_context"].as_str().unwrap();
    assert!(ctx_fresh.contains("1 actionable (1 correction/pitfall, 0 recent observation)"));
    assert!(!ctx_fresh.contains("aged >30d"));

    // Verify full Snapshot + OpLog cache-wipe replayability parity
    assert!(store.doctor_verify().unwrap().ok);
}
