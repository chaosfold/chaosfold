use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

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

    let (st_eval_all, eval_all) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({ "action": "list", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st_eval_all, StatusCode::OK);
    assert_eq!(eval_all["total"], 1);
    assert_eq!(eval_all["eval_cases"].as_array().unwrap().len(), 1);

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
