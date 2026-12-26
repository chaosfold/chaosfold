use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn contract_16_three_tier_topology_hygiene_session_start_redlines_rebalance_and_auto_dream_ladder(
) {
    use kernel_core::config::Config;
    
    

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
    let alpha_root = proj_boot["graph_connectivity"]["parents"][0]
        .as_str()
        .expect("auto-bootstrapped project root")
        .to_string();
    assert!(
        alpha_root.starts_with("alpha-") && alpha_root.ends_with(".root"),
        "expected collision-free deterministic project root key, got: {alpha_root}"
    );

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
            "add_parents": [alpha_root]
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
            "add_parents": [alpha_root]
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

    crate::topology_rebalance_autodream_contracts::run_topology_rebalance_autodream(&app, &home, &store).await;
}
