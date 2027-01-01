use axum::body::Body;
use http::{header, Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;


#[tokio::test]
async fn state_auth_token_lifecycle_errors_and_emit() {
    // 1. Fresh token creation + emit with/without subscriber
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 23653).unwrap();
    assert_eq!(state.auth_token.len(), 64);
    assert_eq!(state.http_port, 23653);
    assert!(state.ui_dir.is_none());

    // Emit without subscribers (does not panic)
    state.emit("test_no_sub", "ent_1", None, None);

    // Emit with active subscriber
    let mut rx = state.events_tx.subscribe();
    state.emit(
        "memory_upserted",
        "ws.rule",
        Some("ws_1".into()),
        Some("rev_1".into()),
    );
    let ev = rx.recv().await.unwrap();
    assert_eq!(ev.event_type, "memory_upserted");
    assert_eq!(ev.entity_id, "ws.rule");
    assert_eq!(ev.workstream_id.as_deref(), Some("ws_1"));
    assert_eq!(ev.revision.as_deref(), Some("rev_1"));

    // 2. Existing valid token (>= 32 chars) is reused
    let reused = AppState::new_with_ui(store.clone(), 0, Some(dir.path().to_path_buf())).unwrap();
    assert_eq!(reused.auth_token, state.auth_token);
    assert_eq!(reused.ui_dir.as_deref(), Some(dir.path()));

    // 3. Existing short/invalid token (< 32 chars) is regenerated
    let token_path = store.run_dir().join("auth.token");
    fs::write(&token_path, "too-short\n").unwrap();
    let regen = AppState::new(store.clone(), 0).unwrap();
    assert_eq!(regen.auth_token.len(), 64);
    assert_ne!(regen.auth_token, "too-short");
    assert_ne!(regen.auth_token, state.auth_token);

    // 4. Error when auth.token path is a directory (read_to_string fails)
    fs::remove_file(&token_path).unwrap();
    fs::create_dir(&token_path).unwrap();
    assert!(AppState::new(store.clone(), 0).is_err());
    fs::remove_dir(&token_path).unwrap();

    // 5. Error when run_dir is occupied by a regular file (atomic_write_bytes_secure fails)
    fs::remove_dir_all(store.run_dir()).unwrap();
    fs::write(store.run_dir(), b"not-a-dir").unwrap();
    assert!(AppState::new(store.clone(), 0).is_err());
}

#[tokio::test]
async fn security_middleware_all_host_origin_bypass_and_auth_branches() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 23653).unwrap();
    let token = state.auth_token.clone();
    let expected_cookie_name = state.auth_cookie_name();
    let app = build_router(state, true);

    // Missing Host header -> 403
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Invalid Host -> 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(header::HOST, "attacker.example:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Malformed IPv6 Host (missing closing bracket) -> 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(header::HOST, "[::1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Valid Hosts without auth on /healthz: 127.0.0.1:port, localhost (no port), [::1]:port, [::1]
    for host in ["127.0.0.1:23653", "localhost", "[::1]:23653", "[::1]"] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "host={}", host);
    }

    // /auth/exchange bypasses middleware auth check (handler validates query token)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/auth/exchange?token=bad")
                .header(header::HOST, "localhost:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/auth/exchange")
                .header(header::HOST, "localhost:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/auth/exchange?token={}", token))
                .header(header::HOST, "localhost:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let set_cookie = resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        expected_cookie_name.starts_with("wb_auth_") && expected_cookie_name != "wb_auth_demo"
    );
    assert!(set_cookie.contains(&format!("{}={}", expected_cookie_name, token)));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Lax"));
    assert!(set_cookie.contains("Max-Age=31536000"));
    assert!(set_cookie.contains("Expires="));
    assert!(set_cookie.contains("GMT"));
    assert!(!set_cookie.contains("Secure"));

    // X-Forwarded-Proto: https appends `; Secure`
    let resp_https = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/auth/exchange?token={}", token))
                .header(header::HOST, "localhost:23653")
                .header("x-forwarded-proto", "HTTPS")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_https.status(), StatusCode::OK);
    let set_cookie_https = resp_https
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(set_cookie_https.contains("; Secure"));

    // Non-UTF8 x-forwarded-proto omits `; Secure` cleanly
    let resp_non_utf8_proto = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/auth/exchange?token={}", token))
                .header(header::HOST, "localhost:23653")
                .header(
                    "x-forwarded-proto",
                    http::HeaderValue::from_bytes(b"\xff").unwrap(),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_non_utf8_proto.status(), StatusCode::OK);
    assert!(
        !resp_non_utf8_proto
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("Secure")
    );

    // Non-UTF8 Host header -> 403
    let resp_non_utf8_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(header::HOST, http::HeaderValue::from_bytes(b"\xff\xfe").unwrap())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_non_utf8_host.status(), StatusCode::FORBIDDEN);

    // GET non-API UI paths pass through without auth
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/")
                .header(header::HOST, "127.0.0.1:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // POST to non-API UI path does NOT bypass auth -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/other")
                .header(header::HOST, "127.0.0.1:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Non-UTF8 Origin header -> 403
    let resp_non_utf8_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(
                    header::ORIGIN,
                    http::HeaderValue::from_bytes(b"\xff\xfe").unwrap(),
                )
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_non_utf8_origin.status(), StatusCode::FORBIDDEN);

    // Invalid Origins (including prefix-spoofed localhost, https://localhost, malformed Origin, and cross-port loopback CSRF) -> 403
    for bad_origin in [
        "https://evil.example",
        "http://localhost.untrusted.example.invalid",
        "http://127.0.0.1.untrusted.example.invalid:23653",
        "https://127.0.0.1:23653",
        "ws://127.0.0.1:23653",
        "http://127.0.0.1:badport",
        "http://localhost:5173",
        "http://127.0.0.1:9999",
        "http://localhost",
        "http://[::1]:9999",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header(header::HOST, "127.0.0.1:23653")
                    .header(header::ORIGIN, bad_origin)
                    .header(header::AUTHORIZATION, format!("Bearer {}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "bad_origin={}", bad_origin);
    }

    // Valid same-port loopback Origins: http://127.0.0.1:23653, http://localhost:23653, http://[::1]:23653
    for origin in [
        "http://127.0.0.1:23653",
        "http://localhost:23653",
        "http://[::1]:23653",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header(header::HOST, "127.0.0.1:23653")
                    .header(header::ORIGIN, origin)
                    .header(header::AUTHORIZATION, format!("Bearer {}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "origin={}", origin);
    }

    // Cookie-authenticated mutation without Origin header -> 403 (CSRF guard)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/sessions/ack")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, format!("wb_auth={}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"session_id":"ses_csrf_missing"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Cookie-authenticated mutation WITH matching same-port Origin -> 200
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/sessions/ack")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::COOKIE, format!("wb_auth={}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"session_id":"ses_csrf_ok"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Bearer-authenticated mutation without Origin header -> 200 (CLI / API clients)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/sessions/ack")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"session_id":"ses_bearer_ok"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Non-Bearer Authorization header -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, "Basic dXNlcjpwYXNz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Wrong Bearer token -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, "Bearer wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Cookie without wb_auth -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, "theme=dark; other=1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Cookie with wrong wb_auth -> 401
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, "foo=bar; wb_auth=invalid")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Cookie with valid wb_auth -> 200
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, format!("foo=bar; wb_auth={}; baz=1", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Live-reloaded config.toml allowed_hosts supports Tailscale IP + MagicDNS over HTTP & HTTPS
    let dir_ts = tempdir().unwrap();
    let store_ts = Arc::new(Store::open(dir_ts.path()).unwrap());
    let state_ts = AppState::new(store_ts, 23653).unwrap();
    let token_ts = state_ts.auth_token.clone();
    let app_ts = build_router(state_ts.clone(), true);

    // Unconfigured Tailscale IP -> 403
    let unconf = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .uri("/healthz")
                .header(header::HOST, "100.64.10.20:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unconf.status(), StatusCode::FORBIDDEN);

    // Write allowed_hosts to config.toml and invalidate 1s cache -> immediately accepted without restart!
    fs::write(
        dir_ts.path().join("config.toml"),
        "allowed_hosts = [\"100.64.10.20\", \"node-a.tailnet.ts.net.\", \"fd7a:115c::1\"]\n",
    )
    .unwrap();
    state_ts.registry.invalidate_allowed_hosts_cache();

    for (host, origin) in [
        ("100.64.10.20:23653", "http://100.64.10.20:23653"),
        ("node-a.tailnet.ts.net", "https://node-a.tailnet.ts.net"),
        ("[fd7a:115c::1]:23653", "http://[fd7a:115c::1]:23653"),
    ] {
        let ok_resp = app_ts
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/status")
                    .header(header::HOST, host)
                    .header(header::ORIGIN, origin)
                    .header(header::COOKIE, format!("wb_auth={}", token_ts))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK, "host={} origin={}", host, origin);
    }

    // Prefix-spoofed Origin against allowed_hosts is strictly rejected
    let spoofed = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "100.64.10.20:23653")
                .header(header::ORIGIN, "http://100.64.10.20.untrusted.example.invalid")
                .header(header::COOKIE, format!("wb_auth={}", token_ts))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spoofed.status(), StatusCode::FORBIDDEN);

    // Unchanged mtime branch when cache expires
    state_ts.registry.invalidate_allowed_hosts_cache();
    assert!(state_ts.registry.allowed_hosts_policy().allows_host("100.64.10.20"));

    // Dynamic machine-local run/remote.state.json: HTTPS-only dynamic host rejects http:// Origin, accepts https:// Origin
    let remote_https = kernel_core::remote::RemoteAccessState {
        provider: "tailscale".into(),
        mode: "https".into(),
        url: "https://node-dyn.tailnet.ts.net".into(),
        local_port: 23653,
        serve_port: 443,
        dns_name: "node-dyn.tailnet.ts.net".into(),
        https_only_hosts: vec!["node-dyn.tailnet.ts.net".into()],
        tcp_hosts: vec![],
        updated_at: "2026-02-02T00:00:00Z".into(),
    };
    kernel_core::remote::save_remote_state(dir_ts.path(), &remote_https).unwrap();
    state_ts.registry.invalidate_allowed_hosts_cache();

    // Plaintext http:// Origin against https_only dynamic host -> 403 Forbidden
    let bad_http_origin = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "node-dyn.tailnet.ts.net")
                .header(header::ORIGIN, "http://node-dyn.tailnet.ts.net")
                .header(header::COOKIE, format!("wb_auth={}", token_ts))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_http_origin.status(), StatusCode::FORBIDDEN);

    // HTTPS Origin against https_only dynamic host -> 200 OK
    let ok_https_origin = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "node-dyn.tailnet.ts.net")
                .header(header::ORIGIN, "https://node-dyn.tailnet.ts.net")
                .header(header::COOKIE, format!("wb_auth={}", token_ts))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_https_origin.status(), StatusCode::OK);

    // Authenticated POST /api/v1/auth/pair mints 60s single-use code (unauthenticated -> 401)
    let unauth_pair = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/pair")
                .header(header::HOST, "127.0.0.1:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauth_pair.status(), StatusCode::UNAUTHORIZED);

    let pair_resp = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/pair")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token_ts))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"ttl_secs":90}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair_resp.status(), StatusCode::OK);
    let pair_bytes = axum::body::to_bytes(pair_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let pair_json: serde_json::Value = serde_json::from_slice(&pair_bytes).unwrap();
    assert_eq!(pair_json["ok"], true);
    assert_eq!(pair_json["ttl_secs"], 90);
    assert_eq!(pair_json["remote"]["mode"], "https");
    let pair_code = pair_json["code"].as_str().unwrap().to_string();
    assert!(pair_code.starts_with("pair_"));

    // Cross-site Origin on POST /auth/exchange is blocked by CSRF guard (403)
    let csrf_pair = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "node-dyn.tailnet.ts.net")
                .header(header::ORIGIN, "https://evil.example")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, pair_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(csrf_pair.status(), StatusCode::FORBIDDEN);

    // Valid POST /auth/exchange with https:// Origin burns single-use code and sets `; Secure` HttpOnly cookie
    let ex_ok = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "node-dyn.tailnet.ts.net")
                .header(header::ORIGIN, "https://node-dyn.tailnet.ts.net")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, pair_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_ok.status(), StatusCode::OK);
    let ex_cookie = ex_ok
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    let ts_cookie_name = state_ts.auth_cookie_name();
    assert!(ex_cookie.contains(&format!("{}={}", ts_cookie_name, token_ts)));
    assert!(ex_cookie.contains("; Secure"));

    // Replaying the same single-use code fails with 401
    let ex_replay = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "node-dyn.tailnet.ts.net")
                .header(header::ORIGIN, "https://node-dyn.tailnet.ts.net")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, pair_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_replay.status(), StatusCode::UNAUTHORIZED);

    // POST /auth/exchange token success, invalid token 401, and missing both 400
    let ex_tok_ok = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"token":"{}"}}"#, token_ts)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_tok_ok.status(), StatusCode::OK);

    let ex_tok_bad = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"token":"wrong"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_tok_bad.status(), StatusCode::UNAUTHORIZED);

    let ex_empty = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_empty.status(), StatusCode::BAD_REQUEST);

    // Consumed single-use pair code MUST still reject unauthenticated / wrong-cookie callers,
    // while succeeding idempotently for a browser already holding this daemon's valid auth cookie.
    let single_code = state_ts
        .registry
        .mint_pair_code_with_ttl(std::time::Duration::from_secs(60));
    let ex_first = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, single_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_first.status(), StatusCode::OK);
    let set_cookie = ex_first
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .expect("auth exchange must issue Set-Cookie");
    let valid_cookie_pair = set_cookie.split(';').next().unwrap().to_string();

    let ex_replay_no_cookie = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, single_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_replay_no_cookie.status(), StatusCode::UNAUTHORIZED);

    let ex_replay_wrong_cookie = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(
                    header::COOKIE,
                    format!("{}=wrong_token", kernel_core::protocol::AUTH_COOKIE_NAME),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, single_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_replay_wrong_cookie.status(), StatusCode::UNAUTHORIZED);

    let ex_replay_valid_cookie = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::COOKIE, valid_cookie_pair)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"code":"{}"}}"#, single_code)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_replay_valid_cookie.status(), StatusCode::OK);

    // Pair-code expiry, empty string, and bounded MAX_ACTIVE_PAIR_CODES (16) eviction
    assert!(!state_ts.registry.consume_pair_code("   "));
    let exp_code = state_ts
        .registry
        .mint_pair_code_with_ttl(std::time::Duration::from_millis(1));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(!state_ts.registry.consume_pair_code(&exp_code));

    let mut codes = Vec::new();
    for _ in 0..=kernel_daemon::state::MAX_ACTIVE_PAIR_CODES {
        codes.push(
            state_ts
                .registry
                .mint_pair_code_with_ttl(std::time::Duration::from_secs(60)),
        );
    }
    assert!(!state_ts.registry.consume_pair_code(&codes[0]));
    assert!(state_ts
        .registry
        .consume_pair_code(codes.last().unwrap()));

    // Non-demo daemon MUST reject reusable pair-code escalation (Least Authority by Construction)
    let (forced_single, is_reusable) = state_ts.registry.mint_demo_reusable_pair_code();
    assert!(!is_reusable);
    assert!(state_ts.registry.consume_pair_code(&forced_single));
    assert!(!state_ts.registry.consume_pair_code(&forced_single));

    let pair_non_demo_resp = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/pair")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", state_ts.auth_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reusable":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair_non_demo_resp.status(), StatusCode::OK);
    let pair_non_demo_body = axum::body::to_bytes(pair_non_demo_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let pair_non_demo_json: serde_json::Value = serde_json::from_slice(&pair_non_demo_body).unwrap();
    assert_eq!(pair_non_demo_json["reusable"], serde_json::json!(false));
    let non_demo_code = pair_non_demo_json["code"].as_str().unwrap().to_string();
    assert!(state_ts.registry.consume_pair_code(&non_demo_code));
    assert!(!state_ts.registry.consume_pair_code(&non_demo_code));

    let status_non_demo = app_ts
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", state_ts.auth_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_non_demo.status(), StatusCode::OK);
    let status_non_demo_body = axum::body::to_bytes(status_non_demo.into_body(), 1024 * 64)
        .await
        .unwrap();
    let status_non_demo_json: serde_json::Value =
        serde_json::from_slice(&status_non_demo_body).unwrap();
    assert_eq!(status_non_demo_json["demo_mode"], serde_json::json!(false));

    // Demo-mode daemon allows process-lifetime reusable pair code across multiple fresh browsers
    let dir_demo = tempdir().unwrap();
    let store_demo = Arc::new(Store::open(dir_demo.path()).unwrap());
    let state_demo = AppState::new_demo(store_demo, 23653, None).unwrap();
    let app_demo = kernel_daemon::router::build_router(state_demo.clone(), true);
    let status_demo = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", state_demo.auth_token),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_demo.status(), StatusCode::OK);
    let status_demo_body = axum::body::to_bytes(status_demo.into_body(), 1024 * 64)
        .await
        .unwrap();
    let status_demo_json: serde_json::Value = serde_json::from_slice(&status_demo_body).unwrap();
    assert_eq!(status_demo_json["demo_mode"], serde_json::json!(true));

    // Demo-mode daemon MUST NOT scan or ingest real host agent transcripts on Sync Chats.
    let demo_sync_local = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/transcripts/sync-local")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(
                    header::AUTHORIZATION,
                    format!("Bearer {}", state_demo.auth_token),
                )
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(demo_sync_local.status(), StatusCode::OK);
    let demo_sync_body = axum::body::to_bytes(demo_sync_local.into_body(), 1024 * 64)
        .await
        .unwrap();
    let demo_sync_json: serde_json::Value = serde_json::from_slice(&demo_sync_body).unwrap();
    assert_eq!(demo_sync_json["ok"], serde_json::json!(true));
    assert_eq!(demo_sync_json["demo_mode"], serde_json::json!(true));
    assert_eq!(demo_sync_json["scanned"], serde_json::json!(0));
    assert_eq!(demo_sync_json["ingested_sessions"], serde_json::json!(0));
    let pair_demo_resp = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/pair")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", state_demo.auth_token))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reusable":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair_demo_resp.status(), StatusCode::OK);
    let pair_demo_body = axum::body::to_bytes(pair_demo_resp.into_body(), 1024 * 64)
        .await
        .unwrap();
    let pair_demo_json: serde_json::Value = serde_json::from_slice(&pair_demo_body).unwrap();
    assert_eq!(pair_demo_json["reusable"], serde_json::json!(true));
    let demo_code = pair_demo_json["code"].as_str().unwrap().to_string();
    for _ in 0..2 {
        let ex_demo = app_demo
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/auth/exchange")
                    .header(header::HOST, "127.0.0.1:23653")
                    .header(header::ORIGIN, "http://127.0.0.1:23653")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"code":"{}"}}"#, demo_code)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ex_demo.status(), StatusCode::OK);
    }
    let ex_demo_bad = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"code":"pair_unknown_invalid"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_demo_bad.status(), StatusCode::UNAUTHORIZED);

    // Clearing remote.state.json revokes node-dyn.tailnet.ts.net immediately upon reload
    kernel_core::remote::clear_remote_state(dir_ts.path()).unwrap();
    state_ts.registry.invalidate_allowed_hosts_cache();
    assert!(!state_ts
        .registry
        .allowed_hosts_policy()
        .allows_host("node-dyn.tailnet.ts.net"));
}

#[tokio::test]
async fn per_instance_cookie_isolation_demo_session_and_sliding_status_renewal() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let dir_demo = tempfile::tempdir().unwrap();
    let store_a = Arc::new(Store::open(dir_a.path()).unwrap());
    let store_b = Arc::new(Store::open(dir_b.path()).unwrap());
    let store_demo = Arc::new(Store::open(dir_demo.path()).unwrap());
    let state_a = AppState::new(store_a, 23653).unwrap();
    let state_b = AppState::new(store_b, 23654).unwrap();
    let state_demo = AppState::new_demo(store_demo, 51234, None).unwrap();

    let name_a = state_a.auth_cookie_name();
    let name_b = state_b.auth_cookie_name();
    let name_demo = state_demo.auth_cookie_name();
    assert!(name_a.starts_with("wb_auth_"));
    assert!(name_b.starts_with("wb_auth_"));
    assert_ne!(name_a, name_b);
    assert_eq!(name_demo, kernel_core::protocol::DEMO_AUTH_COOKIE_NAME);

    let app_a = build_router(state_a.clone(), true);
    let app_demo = build_router(state_demo.clone(), true);

    // 1. Exchange on persistent daemon sets instance-scoped 365d cookie.
    let ex_a = app_a
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ORIGIN, "http://127.0.0.1:23653")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"token":"{}"}}"#, state_a.auth_token)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_a.status(), StatusCode::OK);
    let set_a = ex_a.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(set_a.starts_with(&format!("{name_a}={};", state_a.auth_token)));
    assert!(set_a.contains("Max-Age=31536000"));
    assert!(set_a.contains("Expires="));
    assert!(!set_a.contains("; Secure"));

    // 2. Exchange on demo daemon sets ephemeral `wb_auth_demo` session cookie (NO Max-Age / Expires).
    let ex_demo = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/auth/exchange")
                .header(header::HOST, "127.0.0.1:51234")
                .header(header::ORIGIN, "http://127.0.0.1:51234")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"token":"{}"}}"#, state_demo.auth_token)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ex_demo.status(), StatusCode::OK);
    let set_demo = ex_demo.headers().get(header::SET_COOKIE).unwrap().to_str().unwrap();
    assert!(set_demo.starts_with(&format!("wb_auth_demo={};", state_demo.auth_token)));
    assert!(!set_demo.contains("Max-Age="));
    assert!(!set_demo.contains("Expires="));

    // 3. Shared browser cookie jar for 127.0.0.1 carries BOTH cookies without collision.
    let jar = format!("{name_a}={}; wb_auth_demo={}", state_a.auth_token, state_demo.auth_token);
    let st_a = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_a.status(), StatusCode::OK);
    // Sliding cookie renewal emitted on cookie-authed persistent GET /api/v1/status.
    let renew_a = st_a
        .headers()
        .get(header::SET_COOKIE)
        .expect("persistent cookie-authed /api/v1/status must renew Set-Cookie")
        .to_str()
        .unwrap();
    assert!(renew_a.starts_with(&format!("{name_a}={};", state_a.auth_token)));
    assert!(renew_a.contains("Max-Age=31536000"));
    assert!(!renew_a.contains("; Secure"));

    // Unallowed cross-origin HTTPS Referer on plain HTTP loopback MUST NOT force `; Secure`.
    let st_a_evil_ref = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::REFERER, "https://evil.example/")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_a_evil_ref.status(), StatusCode::OK);
    let renew_evil_ref = st_a_evil_ref
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        !renew_evil_ref.contains("; Secure"),
        "unallowed cross-origin Referer must not set Secure over plain HTTP: {renew_evil_ref}"
    );

    // Configure Tailscale HTTPS-only host + plain HTTP TCP IP in remote.state.json.
    let remote_dual = kernel_core::remote::RemoteAccessState {
        provider: "tailscale".into(),
        mode: "https".into(),
        url: "https://node.tailnet.ts.net".into(),
        local_port: 23653,
        serve_port: 443,
        dns_name: "node.tailnet.ts.net".into(),
        https_only_hosts: vec!["node.tailnet.ts.net".into()],
        tcp_hosts: vec!["100.64.10.20".into()],
        updated_at: "2026-02-02T00:00:00Z".into(),
    };
    kernel_core::remote::save_remote_state(dir_a.path(), &remote_dual).unwrap();
    state_a.registry.invalidate_allowed_hosts_cache();

    // HTTPS-only Tailscale host with NO X-Forwarded-Proto, NO Origin, and NO Referer MUST still
    // preserve `; Secure` on sliding GET /api/v1/status renewal (no Secure-flag downgrade).
    let st_a_https_only = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "node.tailnet.ts.net")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_a_https_only.status(), StatusCode::OK);
    let renew_https_only = st_a_https_only
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        renew_https_only.contains("; Secure"),
        "HTTPS-only host must preserve Secure even without Referer/XFP: {renew_https_only}"
    );

    // Allowed HTTPS Referer with reverse-proxy loopback Host triggers `; Secure`.
    let st_a_https_ref = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::REFERER, "https://node.tailnet.ts.net/workstreams")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_a_https_ref.status(), StatusCode::OK);
    let renew_https_ref = st_a_https_ref
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(renew_https_ref.contains("; Secure"));

    // Plain-HTTP Tailscale TCP host MUST NOT inherit `; Secure` from a different allowed HTTPS Referer.
    let st_a_tcp_cross_ref = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "100.64.10.20:23653")
                .header(header::REFERER, "https://node.tailnet.ts.net/")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_a_tcp_cross_ref.status(), StatusCode::OK);
    let renew_tcp_cross_ref = st_a_tcp_cross_ref
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(
        !renew_tcp_cross_ref.contains("; Secure"),
        "plain HTTP TCP host must not emit Secure from cross-host HTTPS Referer: {renew_tcp_cross_ref}"
    );

    // Demo cookie-authed GET /api/v1/status succeeds and emits NO 365d Set-Cookie.
    let st_demo = app_demo
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:51234")
                .header(header::COOKIE, &jar)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_demo.status(), StatusCode::OK);
    assert!(st_demo.headers().get(header::SET_COOKIE).is_none());

    // 4. Legacy `wb_auth=<token>` still authenticates AND upgrades seamlessly to instance-scoped cookie.
    let st_legacy = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::COOKIE, "malformed_no_equals; other=1")
                .header(header::COOKIE, format!("wb_auth={}", state_a.auth_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_legacy.status(), StatusCode::OK);
    let upgraded_cookie = st_legacy
        .headers()
        .get(header::SET_COOKIE)
        .expect("legacy wb_auth session must upgrade via Set-Cookie on /api/v1/status")
        .to_str()
        .unwrap();
    assert!(upgraded_cookie.starts_with(&format!("{name_a}={};", state_a.auth_token)));

    // 5. Bearer-only and unauthenticated GET /api/v1/status MUST NOT emit Set-Cookie.
    let st_bearer = app_a
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", state_a.auth_token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(st_bearer.status(), StatusCode::OK);
    assert!(st_bearer.headers().get(header::SET_COOKIE).is_none());

    let st_unauth = app_a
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
    assert_eq!(st_unauth.status(), StatusCode::UNAUTHORIZED);
    assert!(st_unauth.headers().get(header::SET_COOKIE).is_none());
}
