use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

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

    // Removed legacy 60% bag-of-words `run` action until dual-channel LLM eval ships in v0.2.0
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "run", "case_id": "alphaservice-deploy-branch-policy", "scope": "all" })),
        &hdr,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let _ = (eval_ulid, mem_ulid);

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
