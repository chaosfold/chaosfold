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

        // Append an eval_run directly via OpPayload::EvalRunAppend to preserve replayability coverage
        store
            .commit_ops(
                kernel_core::ops::ActorRef {
                    kind: "system".into(),
                    client: "eval".into(),
                    session_id: None,
                },
                Some("project:replay"),
                vec![kernel_core::ops::OpPayload::EvalRunAppend {
                    run_id: "evr_replay_1".into(),
                    case_id: "eval.replay.guard".into(),
                    verdict: "pass".into(),
                    trace_id: "trc_replay_1".into(),
                    summary: json!({"case_id": "eval.replay.guard", "verdict": "pass"}),
                    ran_at: "2026-01-23T00:00:00Z".into(),
                }],
            )
            .unwrap();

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

        store
            .commit_ops(
                kernel_core::ops::ActorRef {
                    kind: "system".into(),
                    client: "eval".into(),
                    session_id: None,
                },
                Some("project:replay"),
                vec![kernel_core::ops::OpPayload::EvalRunAppend {
                    run_id: "evr_replay_2".into(),
                    case_id: "eval.replay.guard".into(),
                    verdict: "pass".into(),
                    trace_id: "trc_replay_2".into(),
                    summary: json!({"case_id": "eval.replay.guard", "verdict": "pass"}),
                    ran_at: "2026-01-23T01:00:00Z".into(),
                }],
            )
            .unwrap();

        let doc_post = store.doctor_verify().unwrap();
        assert!(
            doc_post.ok,
            "post-compact doctor mismatches: count={:?} content={:?}",
            doc_post.count_mismatches, doc_post.content_mismatches
        );

        store.control_plane_digests(true).unwrap()
    };

    // 3. Physically delete `cache/index.db` (simulating SQLITE_SCHEMA_VERSION bump) and reopen Store!
    fs::remove_dir_all(dir.path().join("cache")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    let reopened_doc = reopened.doctor_verify().unwrap();
    assert!(reopened_doc.ok);
    assert_eq!(reopened.latest_eval_runs(10).unwrap().len(), 1);
    assert_eq!(reopened.table_counts().unwrap()["eval_runs"], 2);

    let post_wipe_digests = reopened.control_plane_digests(true).unwrap();
    assert_eq!(pre_wipe_digests, post_wipe_digests);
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
        &[
            ("X-Session-Id", "ses-close-flow"),
            ("X-Kernel-Scope", "project:acme/close-ws"),
        ],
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
