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
        &[("X-Kernel-Cwd", &repo_a_str), ("X-Kernel-Scope", "project:repo_a")],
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
            "cwd": repo_a_str,
            "scope_id": "project:repo_a"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ss_ctx = ss_inbox["inject_context"].as_str().unwrap();
    assert!(ss_ctx.contains("Recent workstream for this folder: `ws-repo-a`"));
    assert!(ss_ctx.contains("Pending Inbox learnings:"));
    assert!(ss_ctx.contains("- CLI workflow:"));

    // Repo-agnostic (`personal`, empty `repo_refs`) workstream matches any cwd via Layered scope
    let (st, ws_norepos) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "create",
            "slug": "ws-no-repos",
            "title": "Repo-agnostic WS"
        })),
        &[("X-Kernel-Scope", "personal"), ("X-Session-Id", "ses_norepos_clean")],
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
        &[("X-Kernel-Scope", "personal"), ("X-Session-Id", "ses_norepos_clean")],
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

    crate::cli_hooks_stop_nudge_contracts::run_cli_hooks_stop_nudge(&app, &dir, &store, &repo_a, &repo_a_str, &repo_b_str).await;
}
