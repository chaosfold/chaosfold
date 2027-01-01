use http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::process::Command;
use std::sync::Arc;
use tempfile::tempdir;
use crate::handlers_cov::call_json;

#[tokio::test]
async fn handlers_internal_error_500_paths() {
    // Phase A: Corrupt current.wal (replace with directory) -> EVERY commit_ops write handler returns 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        // Seed a workstream & local file BEFORE breaking current.wal
        let sample = dir.path().join("f.txt");
        fs::write(&sample, "hi").unwrap();
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-ok" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let (st, todo_ok) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "create", "title": "todo-ok" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let todo_id = todo_ok["todo"]["id"].as_str().unwrap().to_string();

        let (st, lrn_ok) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({ "summary": "seed-before-wal-break" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        let seeded_lrn_id = lrn_ok["id"].as_str().unwrap().to_string();

        let (st_p, prp_ok) = call_json(
            &app,
            Method::POST,
            "/api/v1/reflections",
            Some(json!({ "kind": "add_alias", "title": "seed", "target_memory_key": "k" })),
            &[],
        )
        .await;
        assert_eq!(st_p, StatusCode::OK);
        let seeded_prp_id = prp_ok["proposal"]["id"].as_str().unwrap().to_string();

        // Replace store/ops/current.wal with a directory so append_batch fails
        let wal = dir.path().join("store").join("ops").join("current.wal");
        if wal.exists() {
            fs::remove_file(&wal).unwrap();
        }
        fs::create_dir(&wal).unwrap();

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/reflections",
            Some(json!({ "kind": "add_alias", "title": "t", "target_memory_key": "k" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            &format!("/api/v1/reflections/{}/reject", seeded_prp_id),
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::PUT, "/api/v1/memories/k.err", Some(json!({})), &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/feedback",
            Some(json!({ "trace_id": "t1", "outcome": "helpful", "keys": ["k.err"] })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings",
            Some(json!({ "summary": "fail" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/l1/status",
            Some(json!({ "status": "promoted" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/archive-batch",
            Some(json!({ "ids": [seeded_lrn_id] })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-fail" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "add_ref", "slug": "ws-ok", "ref_content": "x" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "create", "title": "fail todo" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/todos/manage",
            Some(json!({ "action": "delete", "id": todo_id })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/timeline",
            Some(json!({ "summary": "fail timeline" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({ "source_url": format!("file://{}", sample.display()) })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/query",
            Some(json!({ "action": "save_recipe", "uri": "recipe://fail", "body": "SELECT 1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::PUT,
            "/api/v1/daily/2026-01-14",
            Some(json!({ "headline": "fail wal" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        // sync-local error path when ingest_transcript_file fails on broken WAL
        let err_brain = dir.path().join("err-brain");
        let err_conv = err_brain.join("conv-wal-err/.system_generated/logs");
        fs::create_dir_all(&err_conv).unwrap();
        fs::write(
            err_conv.join("transcript.jsonl"),
            "{\"step_index\":0,\"type\":\"USER_INPUT\",\"created_at\":\"2026-01-14T05:00:00Z\",\"content\":\"<USER_REQUEST>\\nhello\\n</USER_REQUEST>\"}\n",
        )
        .unwrap();
        let (st, sync_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/transcripts/sync-local",
            Some(json!({ "brain_dir": err_brain.to_string_lossy() })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(sync_err["ok"], false);
        assert!(!sync_err["errors"].as_array().unwrap().is_empty());

        // sync-local with malformed config.toml must return HTTP 500
        let bad_cfg_path = dir.path().join("config.toml");
        let prev_cfg = fs::read_to_string(&bad_cfg_path).ok();
        fs::write(&bad_cfg_path, "http_port = [unclosed").unwrap();
        let (st_cfg, sync_cfg_err) = call_json(
            &app,
            Method::POST,
            "/api/v1/transcripts/sync-local",
            Some(json!({})),
            &[],
        )
        .await;
        if let Some(prev) = prev_cfg {
            fs::write(&bad_cfg_path, prev).unwrap();
        } else {
            let _ = fs::remove_file(&bad_cfg_path);
        }
        assert_eq!(st_cfg, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(sync_cfg_err["ok"], false);
        assert_eq!(sync_cfg_err["config_error"], true);

        // Replace store/ops with a file so doctor_verify fails -> 500
        let ops_dir = dir.path().join("store").join("ops");
        fs::remove_dir_all(&ops_dir).unwrap();
        fs::write(&ops_dir, "not a dir").unwrap();
        let (st, _) = call_json(&app, Method::POST, "/api/v1/doctor", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    }

    // Phase B: Drop `sessions` and `workstream_refs` tables in cache/index.db (keeping `workstreams`)
    // -> triggers 500 on delete_session, workstream_manage(bind/search_refs/get_ref), list_workstream_refs, get_workstream_ref
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "create", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);

        let db_path = dir.path().join("cache").join("index.db");
        let sql_status = Command::new("/usr/bin/sqlite3")
            .arg(&db_path)
            .arg("DROP TABLE sessions; DROP TABLE workstream_refs; DROP TABLE daily_notes; DROP TABLE learnings;")
            .status()
            .unwrap();
        assert!(sql_status.success());

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/learnings/archive-batch",
            Some(json!({ "learning_type": "observation" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::GET, "/api/v1/daily", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        let (st, _) = call_json(&app, Method::GET, "/api/v1/daily/2026-01-14", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/sessions/register",
            Some(json!({ "session_id": "s1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::DELETE, "/api/v1/sessions/s1", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/sessions/ack",
            Some(json!({ "session_id": "s1", "reason": "drop test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "bind", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/workstreams/ws-drop-test/refs",
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/v1/workstreams/ws-drop-test/refs/r1",
            None,
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "search_refs", "slug": "ws-drop-test" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({ "action": "get_ref", "slug": "ws-drop-test", "ref_name": "r1" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        // Drop workstreams table too so resolve_optional_workstream_id hits its DB error branch (500)
        let sql_drop_ws = Command::new("/usr/bin/sqlite3")
            .arg(&db_path)
            .arg("DROP TABLE workstreams;")
            .status()
            .unwrap();
        assert!(sql_drop_ws.success());
        for (path, body) in [
            (
                "/api/v1/todos/manage",
                json!({ "action": "create", "title": "t", "workstream_id": "ws-drop-test" }),
            ),
            (
                "/api/v1/timeline",
                json!({ "summary": "s", "workstream_id": "ws-drop-test" }),
            ),
            (
                "/api/v1/learnings",
                json!({ "summary": "l", "workstream_id": "ws-drop-test" }),
            ),
        ] {
            let (st, _) = call_json(&app, Method::POST, path, Some(body), &[]).await;
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    // Phase C: Replace cache/index.db with a directory -> EVERY read handler returns 500
    {
        let dir = tempdir().unwrap();
        let store = Arc::new(Store::open(dir.path()).unwrap());
        let state = AppState::new(store.clone(), 0).unwrap();
        let app = build_router(state, false);

        let index_db = dir.path().join("cache").join("index.db");
        fs::remove_file(&index_db).unwrap();
        fs::create_dir(&index_db).unwrap();

        let get_routes = [
            "/api/v1/activity",
            "/api/v1/traces",
            "/api/v1/reflections",
            "/api/v1/query/catalog",
            "/api/v1/sessions",
            "/api/v1/memories/k1",
            "/api/v1/learnings",
            "/api/v1/learnings/lrn_missing",
            "/api/v1/workstreams",
            "/api/v1/todos",
            "/api/v1/timeline",
            "/api/v1/assets",
            "/api/v1/evals",
            "/api/v1/evals/k1",
            "/api/v1/scopes",
            "/api/v1/history/k1",
        ];
        for route in get_routes {
            let (st, _) = call_json(&app, Method::GET, route, None, &[]).await;
            assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "GET {}", route);
        }

        let (st, _) = call_json(&app, Method::POST, "/api/v1/reflections/scan", None, &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({ "action": "list" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/evals/manage",
            Some(json!({ "action": "get", "case_id": "evl_missing" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/v1/memories/locate",
            Some(json!({ "query": "hello" })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

        let (st, _) = call_json(&app, Method::PUT, "/api/v1/memories/k1", Some(json!({})), &[]).await;
        assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);
    }
}
