use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use kernel_uds::UdsClient;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::UnixListener;
use tower::ServiceExt;

#[tokio::test]
async fn sixteen_concurrent_sessions_uds_occ_security_and_assets() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();

    // 1. Verify TCP localhost security boundary (Host, Origin, Bearer token)
    let tcp_app = build_router(state.clone(), true);

    // Bad Host -> 403 (DNS rebinding guard)
    let resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "untrusted.example.invalid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Bad Origin -> 403 (CSRF guard)
    let resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "https://attacker.example")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Missing Bearer token -> 401
    let resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Valid Bearer token -> 200
    let resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", state.auth_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. Spin up real UDS daemon server for live multi-agent stress test
    let sock_path = kernel_core::config::resolve_socket_path(dir.path());
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }
    let listener = UnixListener::bind(&sock_path).unwrap();
    let uds_app = build_router(state.clone(), false);
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, uds_app).await;
    });

    let client = UdsClient::new(dir.path());
    assert!(client.healthz().await);

    // 3. 16 concurrent agent sessions writing isolated workstreams, todos, memories & learnings
    let mut handles = Vec::new();
    for i in 0..16usize {
        let c = client.clone();
        handles.push(tokio::spawn(async move {
            let sid = format!("ses_worker_{:02}", i);
            let slug = format!("ws-worker-{:02}", i);

            let (st, _) = c
                .request_raw(
                    Method::POST,
                    "/api/v1/sessions/register",
                    Some(json!({
                        "session_id": sid,
                        "client_name": "stress-test",
                        "cwd": format!("/ws/repo-{}", i),
                        "repo_root": format!("/ws/repo-{}", i),
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);

            // Create & bind own workstream
            let (st, _) = c
                .request_raw(
                    Method::POST,
                    "/api/v1/workstreams/manage",
                    Some(json!({
                        "action": "create",
                        "slug": slug,
                        "title": format!("Worker {}", i),
                        "goal": format!("Isolated goal {}", i),
                        "current_state": format!("Step 1 done for {}", i),
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);

            // Create a todo (automatically attached to this session's bound workstream!)
            let (st, _) = c
                .request_raw(
                    Method::POST,
                    "/api/v1/todos/manage",
                    Some(json!({
                        "action": "create",
                        "title": format!("Todo from worker {}", i),
                        "priority": 1,
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);

            // Upsert a distinct memory node
            let (st, _) = c
                .request_raw(
                    Method::PUT,
                    &format!("/api/v1/memories/stress.node-{:02}", i),
                    Some(json!({
                        "key": format!("stress.node-{:02}", i),
                        "title": format!("Stress Node {}", i),
                        "description": format!("Concurrent memory node {} for concurrency stress test", i),
                        "body": format!("Detailed body {}", i),
                        "is_init": i == 0,
                        "add_aliases": [format!("stress-node-{}", i)],
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);

            // Capture a learning
            let (st, _) = c
                .request_raw(
                    Method::POST,
                    "/api/v1/learnings",
                    Some(json!({
                        "summary": format!("Concurrent learning {}", i),
                        "details": "Safe under parallel writers",
                    })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);

            // Verify zero cross-session bleed: session status must still point to own slug
            let (st, status_val) = c
                .request_raw(
                    Method::POST,
                    "/api/v1/workstreams/manage",
                    Some(json!({ "action": "status" })),
                    Some(&sid),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(st, StatusCode::OK);
            assert_eq!(
                status_val["bound_workstream"]["slug"].as_str(),
                Some(slug.as_str())
            );
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    let counts = store.table_counts().unwrap();
    assert_eq!(counts["workstreams"], 16);
    assert_eq!(counts["todos"], 16);
    assert_eq!(counts["memories"], 16);
    assert_eq!(counts["learnings"], 16);

    // 4. OCC 409 Conflict test on stale If-Match revision
    let (st, _) = client
        .request_raw(
            Method::PUT,
            "/api/v1/memories/stress.node-00",
            Some(json!({
                "key": "stress.node-00",
                "description": "Stale update should fail",
            })),
            None,
            Some("stale-rev-000000"),
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::CONFLICT);

    // 5. Secret redaction guardrail -> 422 Unprocessable Entity
    let (st, body) = client
        .request_raw(
            Method::POST,
            "/api/v1/learnings",
            Some(json!({
                "summary": "leaked https://discord.com/api/webhooks/123456/secret_token_xyz"
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["error"], "secret_detected");

    // 6. External Asset Registration (local file:// zero-copy + S3 missing creds graceful prompt)
    let sample_file = dir.path().join("release-notes.md");
    std::fs::write(&sample_file, "# Release Notes\nThroughput up 20%").unwrap();
    let (st, reg_local) = client
        .request_raw(
            Method::POST,
            "/api/v1/assets/register",
            Some(json!({
                "source_url": format!("file://{}", sample_file.display()),
                "uri": "asset://ops/release-notes",
                "title": "Release Notes",
                "link_memory_ids": ["stress.node-00"],
            })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reg_local["status"], "ok");

    // Access returns local_path + linked pitfall memories!
    let (st, acc) = client
        .request_raw(
            Method::POST,
            "/api/v1/assets/manage",
            Some(json!({ "action": "access", "uri": "asset://ops/release-notes" })),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(acc["linked_memories"].as_array().unwrap().len(), 1);

    // Private S3 URL without credentials returns clean `credentials_required` prompt
    {
        let _cloud_env_guard = crate::CLOUD_ENV_LOCK.lock().await;
        let (st, reg_private_s3) = client
            .request_raw(
                Method::POST,
                "/api/v1/assets/register",
                Some(json!({
                    "source_url": "https://private-data-bkt.s3.us-east-1.amazonaws.com/metrics/v1/"
                })),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(st, StatusCode::OK);
        assert_eq!(reg_private_s3["status"], "credentials_required");
        assert_eq!(reg_private_s3["bucket"], "private-data-bkt");
    }

    // 7. Structured Workstream slots + cross-entity FTS5 locate + Reflection proposal apply + UDS navigate
    let (st, _) = client
        .request_raw(
            Method::POST,
            "/api/v1/workstreams/manage",
            Some(json!({
                "action": "create",
                "slug": "load-v2-study",
                "title": "Load v2 Study",
                "goal": "Validate LOAD_V2_Run35 tail latency",
                "decisions": ["Keep staging warmup window"],
                "blockers": ["Need fresh staging replay window"],
                "next_steps": ["Freeze rollout thresholds"],
                "current_state": "Detailed LOAD_V2_Run35 benchmark summary."
            })),
            Some("ses_uds_e2e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);

    let (st, loc_cross) = client
        .request_raw(
            Method::POST,
            "/api/v1/memories/locate",
            Some(json!({ "query": "LOAD_V2_Run35" })),
            Some("ses_uds_e2e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert!(
        !loc_cross["related_evidence"].as_array().unwrap().is_empty(),
        "expected automatic cross-entity hit for LOAD_V2_Run35: {:?}",
        loc_cross
    );

    let (st, prop_resp) = client
        .request_raw(
            Method::POST,
            "/api/v1/reflections/manage",
            Some(json!({
                "action": "propose",
                "kind": "add_alias",
                "title": "Alias LOAD_V2 to stress.node-00",
                "rationale": "Missed recall recovery",
                "target_memory_key": "stress.node-00",
                "payload": { "aliases": ["LOAD_V2_Run35"] }
            })),
            Some("ses_uds_e2e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    let prop_id = prop_resp["proposal"]["id"].as_str().unwrap().to_string();
    let (st, applied) = client
        .request_raw(
            Method::POST,
            "/api/v1/reflections/manage",
            Some(json!({ "action": "apply", "id": prop_id })),
            Some("ses_uds_e2e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(applied["proposal"]["status"], "applied");

    let (st, nav_json) = client
        .request_raw(
            Method::POST,
            "/api/v1/memories/navigate",
            Some(json!({})),
            Some("ses_uds_e2e"),
            None,
        )
        .await
        .unwrap();
    assert_eq!(st, StatusCode::OK);
    assert_eq!(nav_json["nodes"][0]["key"], "stress.node-00");

    // 8. Golden Invariant doctor_verify after all concurrent writes
    let report = store.doctor_verify().unwrap();
    assert!(report.ok, "doctor failed: {:?}", report.count_mismatches);

    server_handle.abort();
}

#[tokio::test]
async fn w3_daemon_context_headers_b64_validation_and_cjk_roundtrip() {
    use kernel_core::protocol::{
        base64url_encode, HEADER_CWD, HEADER_CWD_B64, HEADER_SCOPE, HEADER_SCOPE_B64,
    };

    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let tcp_app = build_router(state.clone(), true);
    let uds_app = build_router(state.clone(), false);

    // 1. /healthz advertises b64_context_headers: true
    let resp = uds_app
        .clone()
        .oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), 16 * 1024).await.unwrap();
    let hz: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(hz["b64_context_headers"], true);

    // 2. Both UDS and TCP routers reject malformed, duplicate, or conflicting raw+b64 headers with 400
    for (name1, val1, name2, val2) in [
        (HEADER_SCOPE_B64, "!!!not-b64!!!", "", ""),
        (HEADER_CWD_B64, "Zg==", "", ""),
        (HEADER_SCOPE, "personal", HEADER_SCOPE_B64, "cGVyc29uYWw"),
        (HEADER_CWD, "/a", HEADER_CWD, "/b"),
    ] {
        let mut req_b = Request::builder().uri("/api/v1/status").header(name1, val1);
        if !name2.is_empty() {
            req_b = req_b.header(name2, val2);
        }
        let r_uds = uds_app
            .clone()
            .oneshot(req_b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            r_uds.status(),
            StatusCode::BAD_REQUEST,
            "UDS must reject ({name1}={val1}, {name2}={val2})"
        );

        let mut tcp_b = Request::builder()
            .uri("/api/v1/status")
            .header(header::HOST, "127.0.0.1:23653")
            .header(header::AUTHORIZATION, format!("Bearer {}", state.auth_token))
            .header(name1, val1);
        if !name2.is_empty() {
            tcp_b = tcp_b.header(name2, val2);
        }
        let r_tcp = tcp_app
            .clone()
            .oneshot(tcp_b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(
            r_tcp.status(),
            StatusCode::BAD_REQUEST,
            "TCP must reject ({name1}={val1}, {name2}={val2})"
        );
    }

    // 3. Valid CJK X-Kernel-Cwd-B64 and X-Kernel-Scope-B64 decode through SpaceState & handlers
    let cjk_cwd = "/tmp/中文工作区/demo-lab";
    let cjk_scope = "project:local/中文工作区-12345678";
    let upsert_resp = uds_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri("/api/v1/memories/cjk.test-node")
                .header(header::CONTENT_TYPE, "application/json")
                .header(HEADER_CWD_B64, base64url_encode(cjk_cwd.as_bytes()))
                .header(HEADER_SCOPE_B64, base64url_encode(cjk_scope.as_bytes()))
                .body(Body::from(
                    json!({
                        "title": "CJK Node",
                        "description": "Decoded via X-Kernel-Scope-B64",
                        "body": "Verified non-ASCII header transport.",
                        "is_init": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upsert_resp.status(), StatusCode::OK);
    let node = store.get_memory("cjk.test-node").unwrap().unwrap();
    assert_eq!(node.scope_id, cjk_scope);
}
