use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::support::call_json;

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

    // Personal-scoped caller cannot pivot workstream into another project scope (403);
    // unscoped Web UI / admin migration moves ALL 505 linked todos cleanly!
    let (st_denied, _) = call_json(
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
    assert_eq!(st_denied, StatusCode::FORBIDDEN);

    let (st, mig_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({
            "action": "update",
            "slug": "bulk-505-ws",
            "scope": "project:acme/migrated-505"
        })),
        &[],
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
        &[("X-Kernel-Scope", "project:acme/migrated-505")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(close_res["completed_todos_count"], 505);
    assert!(close_res["remaining_open_todos"].is_null() || close_res["remaining_open_todos"] == 0);
    let all_done = store.list_all_todos_for_workstream(&bulk_ws_id).unwrap();
    assert!(all_done.iter().all(|t| t.status == "done"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_implicit_cas_prevents_silent_lost_updates_on_memory_and_eval_partial_updates() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);
    let hdrs = &[("X-Kernel-Scope", "personal")];
    let db_path = dir.path().join("cache").join("index.db");

    // Seed memory & eval case
    let (st, _) = call_json(
        &app,
        Method::PUT,
        "/api/v1/memories/cas.implicit.mem",
        Some(json!({ "title": "T0", "body": "B0" })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/evals/manage",
        Some(json!({
            "action": "record",
            "case_id": "CASE-IMPLICIT-CAS",
            "question": "Q0",
            "answer": "A0",
            "description": "D0",
            "status": "draft"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // Deterministic barrier: hold external SQLite IMMEDIATE lock so BOTH partial requests read
    // the stale pre-commit snapshot before either enters commit_ops_checked.
    let run_disjoint_race = |db_path: std::path::PathBuf,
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
        assert_eq!(r_a.unwrap().0, StatusCode::OK);
        assert_eq!(r_b.unwrap().0, StatusCode::OK);
    };

    // 1. Concurrent disjoint memory_upsert without expected_revision -> BOTH title & body survive
    run_disjoint_race(
        db_path.clone(),
        app.clone(),
        Method::PUT,
        "/api/v1/memories/cas.implicit.mem".into(),
        json!({ "title": "T1" }),
        json!({ "body": "B1" }),
    )
    .await;
    let mem = store.get_memory("cas.implicit.mem").unwrap().unwrap();
    assert_eq!(mem.title, "T1", "implicit CAS must preserve concurrent title update");
    assert_eq!(mem.body, "B1", "implicit CAS must preserve concurrent body update");

    // 2. Concurrent disjoint eval update without expected_revision -> BOTH description & status survive
    run_disjoint_race(
        db_path.clone(),
        app.clone(),
        Method::POST,
        "/api/v1/evals/manage".into(),
        json!({ "action": "update", "case_id": "CASE-IMPLICIT-CAS", "description": "D1" }),
        json!({ "action": "update", "case_id": "CASE-IMPLICIT-CAS", "status": "verified" }),
    )
    .await;
    let ev = store.get_eval_case("CASE-IMPLICIT-CAS").unwrap().unwrap();
    assert_eq!(ev.description, "D1", "implicit CAS must preserve concurrent eval description");
    assert_eq!(ev.status, "verified", "implicit CAS must preserve concurrent eval status");

    // 3. Concurrent disjoint asset describe (title vs tags) without expected_revision -> BOTH survive,
    //    while explicit stale expected_revision fails fast with 409 Conflict!
    let csv_path = dir.path().join("cas_service_metrics.csv");
    std::fs::write(&csv_path, "service,p99_ms\ncheckout,42\n").unwrap();
    let (st, reg_ast) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", csv_path.display()),
            "title": "Metrics V0",
            "description": "Baseline service metrics",
            "virtual_path": "Ops/Metrics"
        })),
        hdrs,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ast_id = reg_ast["asset_id"].as_str().unwrap().to_string();
    let stale_rev = store.get_asset(&ast_id).unwrap().unwrap().revision;

    run_disjoint_race(
        db_path,
        app.clone(),
        Method::POST,
        "/api/v1/assets/manage".into(),
        json!({ "action": "describe", "asset_id": ast_id, "title": "Metrics V1" }),
        json!({ "action": "describe", "asset_id": ast_id, "tags": ["tier1", "slo"] }),
    )
    .await;
    let ast = store.get_asset(&ast_id).unwrap().unwrap();
    assert_eq!(ast.title, "Metrics V1", "implicit CAS must preserve concurrent asset title");
    assert_eq!(ast.tags, vec!["tier1", "slo"], "implicit CAS must preserve concurrent asset tags");

    let (st_conflict, conflict_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "describe",
            "asset_id": ast_id,
            "title": "Stale Overwrite",
            "expected_revision": stale_rev
        })),
        hdrs,
    )
    .await;
    assert_eq!(st_conflict, StatusCode::CONFLICT);
    assert_eq!(conflict_body["error"], "revision_conflict");
}
