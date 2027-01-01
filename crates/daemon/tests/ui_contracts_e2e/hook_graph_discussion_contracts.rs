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
    let deep_session = gather["unpersisted_sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["session_id"] == "agy-deep-chat")
        .unwrap_or_else(|| panic!("expected agy-deep-chat in unpersisted_sessions: {gather}"));
    assert_eq!(deep_session["deep_discussion"], true);
    assert!(deep_session["total_chars"].as_i64().unwrap() >= 3500);
    assert!(deep_session["first_user_preview"]
        .as_str()
        .unwrap()
        .contains("capacity budgeting"));
    assert_eq!(gather["orphan_nodes"][0]["key"], "personal.second-island");
}
