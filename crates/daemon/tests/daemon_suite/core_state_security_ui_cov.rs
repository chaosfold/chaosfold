use axum::body::{to_bytes, Body};
use http::{header, Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_daemon::ui::{resolve_ui_dir, resolve_ui_dir_with};
use kernel_store::Store;
use std::fs;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tower::ServiceExt;

static UI_ENV_LOCK: Mutex<()> = Mutex::new(());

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

    // 5. Error when run_dir is missing (fs::write fails)
    fs::remove_dir_all(store.run_dir()).unwrap();
    assert!(AppState::new(store.clone(), 0).is_err());
}

#[tokio::test]
async fn security_middleware_all_host_origin_bypass_and_auth_branches() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 23653).unwrap();
    let token = state.auth_token.clone();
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
    assert!(set_cookie.contains(&format!("wb_auth={}", token)));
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
    assert!(ex_cookie.contains(&format!("wb_auth={}", token_ts)));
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

    // Clearing remote.state.json revokes node-dyn.tailnet.ts.net immediately upon reload
    kernel_core::remote::clear_remote_state(dir_ts.path()).unwrap();
    state_ts.registry.invalidate_allowed_hosts_cache();
    assert!(!state_ts
        .registry
        .allowed_hosts_policy()
        .allows_host("node-dyn.tailnet.ts.net"));
}

#[test]
fn ui_dir_discovery_all_branches() {
    let _guard = UI_ENV_LOCK.lock().unwrap();
    let prev = std::env::var("CHAOSFOLD_UI_DIR").ok();

    let tmp = tempdir().unwrap();
    let empty_dir = tmp.path().join("empty");
    fs::create_dir_all(&empty_dir).unwrap();

    let override_dist = tmp.path().join("override-dist");
    fs::create_dir_all(&override_dist).unwrap();
    fs::write(override_dist.join("index.html"), "<h1>override</h1>").unwrap();

    let env_dist = tmp.path().join("env-dist");
    fs::create_dir_all(&env_dist).unwrap();
    fs::write(env_dist.join("index.html"), "<h1>env</h1>").unwrap();

    // Direct resolve_ui_dir() with valid override
    assert_eq!(
        resolve_ui_dir(Some(&override_dist)),
        Some(override_dist.clone())
    );

    // Direct resolve_ui_dir() with invalid override and CHAOSFOLD_UI_DIR set
    std::env::set_var("CHAOSFOLD_UI_DIR", &env_dist);
    assert_eq!(resolve_ui_dir(Some(&empty_dir)), Some(env_dist.clone()));

    // Restore env
    match prev {
        Some(v) => std::env::set_var("CHAOSFOLD_UI_DIR", v),
        None => std::env::remove_var("CHAOSFOLD_UI_DIR"),
    }

    // Pure resolve_ui_dir_with() covering every fallback branch deterministically:
    // 1. Valid override wins
    assert_eq!(
        resolve_ui_dir_with(Some(&override_dist), None, None, &empty_dir),
        Some(override_dist.clone())
    );
    // 2. Invalid override falls through to valid env_dir
    assert_eq!(
        resolve_ui_dir_with(
            Some(&empty_dir),
            Some(env_dist.to_str().unwrap()),
            None,
            &empty_dir
        ),
        Some(env_dist.clone())
    );
    // 3. Invalid env_dir falls through to exe sibling web-ui/dist
    let exe_root = tmp.path().join("exe_case");
    let exe_bin = exe_root.join("a").join("b").join(kernel_core::branding::CLI_BIN);
    fs::create_dir_all(exe_bin.parent().unwrap()).unwrap();
    let dist_two_up = exe_root.join("web-ui").join("dist");
    fs::create_dir_all(&dist_two_up).unwrap();
    fs::write(dist_two_up.join("index.html"), "<h1>exe</h1>").unwrap();
    let found_exe = resolve_ui_dir_with(
        None,
        Some(empty_dir.to_str().unwrap()),
        Some(&exe_bin),
        &empty_dir,
    )
    .unwrap();
    assert!(found_exe.join("index.html").is_file());

    // 4. Falls through to cwd/web-ui/dist
    let cwd_root = tmp.path().join("cwd_case");
    let cwd_dist = cwd_root.join("web-ui").join("dist");
    fs::create_dir_all(&cwd_dist).unwrap();
    fs::write(cwd_dist.join("index.html"), "<h1>cwd</h1>").unwrap();
    let no_ui_exe = empty_dir.join("bin").join(kernel_core::branding::CLI_BIN);
    assert_eq!(
        resolve_ui_dir_with(None, None, Some(&no_ui_exe), &cwd_root),
        Some(cwd_dist)
    );

    // 5. None when nothing exists (both with Some(exe) and None exe)
    assert_eq!(
        resolve_ui_dir_with(None, None, Some(&no_ui_exe), &empty_dir),
        None
    );
    assert_eq!(resolve_ui_dir_with(None, None, None, &empty_dir), None);
}

#[tokio::test]
async fn serve_ui_fallback_static_mime_traversal_and_errors() {
    let store_dir = tempdir().unwrap();
    let store = Arc::new(Store::open(store_dir.path()).unwrap());

    // 1. ui_dir = None -> serves compile-time embedded Web UI (or friendly fallback if unbuilt)
    let state_none = AppState::new_with_ui(store.clone(), 0, None).unwrap();
    let app_none = build_router(state_none, false);
    let resp = app_none
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    let body_text = String::from_utf8_lossy(&body);
    assert!(
        body_text.contains("<html") || body_text.contains("<!doctype html>") || body_text.contains("<!DOCTYPE html>")
    );

    // 1b. Direct serve_embedded_ui coverage: empty bundle, exact asset, SPA fallback, 404 asset, missing index.html
    let r_empty = kernel_daemon::ui::serve_embedded_ui("index.html", &[]);
    assert_eq!(r_empty.status(), StatusCode::OK);
    let b_empty = to_bytes(r_empty.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&b_empty).contains("Chaosfold Web UI not built yet"));

    let sample_bundle: &[(&str, &[u8])] = &[
        ("index.html", b"<html>Embedded</html>"),
        ("assets/main.js", b"console.log(1);"),
    ];
    let r_js = kernel_daemon::ui::serve_embedded_ui("assets/main.js", sample_bundle);
    assert_eq!(r_js.status(), StatusCode::OK);
    let r_spa = kernel_daemon::ui::serve_embedded_ui("workstreams/ws-1", sample_bundle);
    assert_eq!(r_spa.status(), StatusCode::OK);
    let r_404 = kernel_daemon::ui::serve_embedded_ui("assets/missing.js", sample_bundle);
    assert_eq!(r_404.status(), StatusCode::NOT_FOUND);
    let r_no_idx =
        kernel_daemon::ui::serve_embedded_ui("route", &[("assets/only.js", b"x")]);
    assert_eq!(r_no_idx.status(), StatusCode::NOT_FOUND);

    // 2. ui_dir points to missing path -> 404 UI directory missing
    let missing = store_dir.path().join("does-not-exist-ui");
    let state_missing = AppState::new_with_ui(store.clone(), 0, Some(missing)).unwrap();
    let app_missing = build_router(state_missing, false);
    let resp = app_missing
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 3. Valid ui_dir with static files of every MIME type + hashed assets/ + outside file
    let ui_parent = tempdir().unwrap();
    let ui_root = ui_parent.path().join("dist");
    fs::create_dir_all(ui_root.join("assets")).unwrap();
    fs::write(ui_parent.path().join("secret.txt"), "top-secret").unwrap();
    fs::write(ui_root.join("index.html"), "<html>SPA</html>").unwrap();

    let files: &[(&str, &str)] = &[
        ("index.html", "text/html; charset=utf-8"),
        ("assets/app.js", "application/javascript; charset=utf-8"),
        ("mod.mjs", "application/javascript; charset=utf-8"),
        ("style.css", "text/css; charset=utf-8"),
        ("manifest.json", "application/json; charset=utf-8"),
        ("logo.svg", "image/svg+xml"),
        ("pic.png", "image/png"),
        ("photo.jpg", "image/jpeg"),
        ("photo2.jpeg", "image/jpeg"),
        ("img.webp", "image/webp"),
        ("favicon.ico", "image/x-icon"),
        ("font.woff2", "font/woff2"),
        ("font.woff", "font/woff"),
        ("robots.txt", "text/plain; charset=utf-8"),
        ("notes.md", "text/plain; charset=utf-8"),
        ("blob.bin", "application/octet-stream"),
    ];
    for (rel, _) in files {
        if *rel != "index.html" {
            fs::write(ui_root.join(rel), b"payload").unwrap();
        }
    }

    let state = AppState::new_with_ui(store.clone(), 0, Some(ui_root.clone())).unwrap();
    let app = build_router(state, false);

    // Root "/" serves index.html with no-store to prevent stale hashed bundle refs after upgrades
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/html; charset=utf-8"
    );
    assert_eq!(
        resp.headers().get(header::CACHE_CONTROL).unwrap(),
        "no-store, no-cache, must-revalidate"
    );

    // Every file & MIME type + cache control check
    for (rel, expected_mime) in files {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/{}", rel))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "rel={}", rel);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            *expected_mime,
            "mime for {}",
            rel
        );
        let expected_cc = if rel.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-store, no-cache, must-revalidate"
        };
        assert_eq!(
            resp.headers().get(header::CACHE_CONTROL).unwrap(),
            expected_cc
        );
    }

    // Missing hashed asset -> 404
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/missing.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Missing file with extension -> 404
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/missing.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Path traversal escaping canonical_root -> 404
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/../secret.txt")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // SPA client-side route without dot -> serves index.html
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/workstreams/ws-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    assert_eq!(body.as_ref(), b"<html>SPA</html>");

    // Remove index.html so SPA fallback tokio::fs::read fails -> 404 UI asset not found
    fs::remove_file(ui_root.join("index.html")).unwrap();
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/workstreams/ws-123")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn daemon_rlib_namespace_routing_registry_assets_and_transcript_edge_cases() {
    use kernel_core::config::{Config, SpaceConfig};
    use kernel_daemon::state::SessionRouteIndex;
    use serde_json::json;

    let tmp = tempdir().unwrap();

    // 1. SessionRouteIndex persistence, reload, and unwritable-directory fallback
    let run_dir = tmp.path().join("run_idx");
    fs::create_dir_all(&run_dir).unwrap();
    let idx = SessionRouteIndex::load(&run_dir);
    idx.record("sess-a", "corp", "/work/corp");
    let reloaded = SessionRouteIndex::load(&run_dir);
    assert_eq!(reloaded.owner_of("sess-a").as_deref(), Some("corp"));
    let missing_idx = SessionRouteIndex::load(&tmp.path().join("missing/nested"));
    missing_idx.record("sess-b", "corp", "/work/corp");
    assert_eq!(missing_idx.owner_of("sess-b").as_deref(), Some("corp"));

    // 2. Fresh daemon for empty-folders discovery nudge, query-param parsing, and broken namespace
    let home = tmp.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let token = state.auth_token.clone();
    let app = build_router(state.clone(), false);

    // Query parameter ns extraction edge cases (bare token, wrong key, empty value, whitespace)
    for uri in [
        "/api/v1/status?bare&foo=1&ns=&ns=default",
        "/api/v1/status?foo=1&ns=&bar",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header("Authorization", format!("Bearer {}", token))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Hook external-data hint + Stop on empty store (0 existing folders -> empty existing_folders branch)
    let hint_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/hooks")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "host": "claude",
                        "event": "post_tool_use",
                        "session_id": "ses_empty_folders",
                        "cwd": tmp.path().to_string_lossy(),
                        "tool_name": "Bash",
                        "raw_command": "aws s3 ls s3://demo-bucket/data/",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hint_resp.status(), StatusCode::OK);
    let stop_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/hooks")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "host": "claude",
                        "event": "stop",
                        "session_id": "ses_empty_folders",
                        "cwd": tmp.path().to_string_lossy(),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stop_resp.status(), StatusCode::OK);

    // 3. Local asset probes: dual-H1 markdown + directory with invalid `bad=` partition and extensionless README
    let md = tmp.path().join("notes.md");
    fs::write(&md, "# Primary Title\n## Section\n# Secondary H1\n").unwrap();
    let dataset_dir = tmp.path().join("edge_ds");
    fs::create_dir_all(dataset_dir.join("dt=2026-01-01")).unwrap();
    fs::create_dir_all(dataset_dir.join("bad=")).unwrap();
    fs::write(dataset_dir.join("dt=2026-01-01/part.parquet"), b"PAR1dataPAR1").unwrap();
    fs::write(dataset_dir.join("bad=/README"), b"extensionless").unwrap();
    let keep_csv = tmp.path().join("keep_large.csv");
    fs::write(&keep_csv, "col_a,col_b\n".to_string() + &"1,2\n".repeat(120)).unwrap();

    for (src, vp) in [
        (format!("file://{}", md.display()), "Keep/Docs"),
        (format!("file://{}", dataset_dir.display()), "Old/Sub"),
        (format!("file://{}", keep_csv.display()), "Keep/Tables"),
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/v1/assets/register")
                    .header("Authorization", format!("Bearer {}", token))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "source_url": src,
                            "title": "edge-asset",
                            "virtual_path": vp,
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    // Rename Old -> New leaves Keep/* untouched (covers non-matching asset branch)
    let rename_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/assets/classify")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "rename_folder": { "from": "Old", "to": "New" },
                        "items": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rename_resp.status(), StatusCode::OK);

    // Hook PostToolUse referencing ALREADY registered cloud URL skips recording duplicate candidate
    state
        .store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![kernel_core::ops::OpPayload::AssetUpsert {
                id: "ast_cloud_dup".into(),
                uri: "asset://s3/demo-bucket/analytics/a.parquet".into(),
                title: "already-indexed".into(),
                description: "already-indexed".into(),
                kind: "parquet_dataset".into(),
                storage_mode: "external".into(),
                source_url: "s3://demo-bucket/analytics/a.parquet".into(),
                mount_name: "demo".into(),
                remote_prefix: "analytics/a.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 100,
                object_count: 1,
                etag: "e".into(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-19T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let dup_cand_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/hooks")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "host": "claude",
                        "event": "post_tool_use",
                        "session_id": "ses_dup_cand",
                        "cwd": tmp.path().to_string_lossy(),
                        "tool_name": "Bash",
                        "raw_command": "python read.py s3://demo-bucket/analytics/a.parquet",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dup_cand_resp.status(), StatusCode::OK);

    // 4. Transcript discovery skips empty conversation directories without transcript.jsonl
    let brain = tmp.path().join("brain_edge");
    fs::create_dir_all(brain.join("conv_empty")).unwrap();
    let valid_log = brain.join("conv_ok/.system_generated/logs");
    fs::create_dir_all(&valid_log).unwrap();
    fs::write(
        valid_log.join("transcript.jsonl"),
        "{\"type\":\"USER_INPUT\",\"created_at\":\"2026-01-19T01:00:00Z\",\"content\":\"hi\"}\n",
    )
    .unwrap();
    let sync_tr = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/transcripts/sync-local")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "brain_dir": brain.to_string_lossy() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sync_tr.status(), StatusCode::OK);

    // 5. Broken space (memory_dir is a regular file) -> 500 on resolve, skipped by scheduled sync
    let blocker = tmp.path().join("not_a_dir");
    fs::write(&blocker, b"file").unwrap();
    let mut cfg = Config::default();
    let mut ns = SpaceConfig {
        memory_dir: blocker.to_string_lossy().to_string(),
        data_dir: tmp.path().join("broken_data").to_string_lossy().to_string(),
        ..Default::default()
    };
    ns.sync.enabled = true;
    ns.sync.backend = "git".into();
    cfg.spaces.insert("broken".into(), ns);
    cfg.save(&home).unwrap();

    let listed = state.registry.list_spaces();
    assert!(listed.iter().any(|n| n.id == "broken" && n.sync_enabled));
    let err = state
        .registry
        .resolve(Some("broken"), None)
        .err()
        .expect("broken space must fail");
    assert_eq!(err.0, StatusCode::INTERNAL_SERVER_ERROR);
    state.registry.run_scheduled_syncs().await;
}

#[tokio::test]
async fn vault_export_and_import_endpoints_cover_roundtrip_sse_and_errors() {
    use serde_json::json;
    let tmp = tempfile::TempDir::new().unwrap();
    let home = tmp.path().join("home");
    let store = Arc::new(Store::open(&home).unwrap());
    let state = AppState::new(store, 0).unwrap();
    let token = state.auth_token.clone();
    let app = build_router(state.clone(), false);

    // 1. Seed a mini Obsidian vault and test dry-run + live import + SSE broadcast
    let src = tmp.path().join("obsidian_src");
    fs::create_dir_all(src.join("Notes")).unwrap();
    fs::write(
        src.join("Notes/alpha.md"),
        "---\ntitle: Alpha Note\ntags: [demo]\n---\nBody linking [[beta]].\n",
    )
    .unwrap();
    fs::write(src.join("Notes/beta.md"), "# Beta Note\n\nSecond body.\n").unwrap();

    let mut sse_rx = state.events_tx.subscribe();

    let dry_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vault/import")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "src_dir": src,
                        "options": { "dry_run": true }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dry_resp.status(), StatusCode::OK);
    assert!(sse_rx.try_recv().is_err());

    let live_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vault/import")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "src_dir": src,
                        "options": { "dry_run": false }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live_resp.status(), StatusCode::OK);
    let sse_ev = sse_rx.try_recv().expect("vault_imported SSE emitted");
    assert_eq!(sse_ev.event_type, "vault_imported");

    // 2. Import error (missing directory -> 400)
    let bad_imp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vault/import")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "src_dir": tmp.path().join("nope") }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_imp.status(), StatusCode::BAD_REQUEST);

    // 3. Export OK + Export error (out_dir is regular file -> 400)
    let out_dir = tmp.path().join("vault_out");
    let exp_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vault/export")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "out_dir": out_dir,
                        "options": { "link_style": "markdown" }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp_resp.status(), StatusCode::OK);
    assert!(out_dir.join("INDEX.md").is_file());

    let file_blocker = tmp.path().join("not_a_dir");
    fs::write(&file_blocker, "x").unwrap();
    let bad_exp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/vault/export")
                .header("Authorization", format!("Bearer {}", token))
                .header("content-type", "application/json")
                .body(Body::from(json!({ "out_dir": file_blocker }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_exp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn tcp_gzip_compression_unit_and_edge_cases() {
    use bytes::Bytes;
    use flate2::read::GzDecoder;
    use futures_util::stream;
    use http_body::{Frame, SizeHint};
    use kernel_daemon::compression::{
        client_accepts_gzip, compress_response_with_limits, ensure_vary_accept_encoding,
        gzip_bytes, is_compressible_content_type, MAX_GZIP_BODY_BYTES, MIN_GZIP_BYTES,
    };
    use std::io::Read;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    // 1. client_accepts_gzip parsing matrix
    let mut h = http::HeaderMap::new();
    assert!(!client_accepts_gzip(&h));
    h.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_bytes(b"\xff").unwrap());
    assert!(!client_accepts_gzip(&h));
    h.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_static("br, deflate"));
    assert!(!client_accepts_gzip(&h));
    h.append(header::ACCEPT_ENCODING, http::HeaderValue::from_static("gzip"));
    assert!(client_accepts_gzip(&h));

    let mut h_q = http::HeaderMap::new();
    h_q.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_static("br, GZIP;q=0.8"));
    assert!(client_accepts_gzip(&h_q));
    h_q.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_static("gzip;q=0"));
    assert!(!client_accepts_gzip(&h_q));
    h_q.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_static("gzip;Q=0.0"));
    assert!(!client_accepts_gzip(&h_q));
    h_q.insert(header::ACCEPT_ENCODING, http::HeaderValue::from_static("gzip;foo=bar;q=invalid"));
    assert!(client_accepts_gzip(&h_q));

    // 2. is_compressible_content_type matrix
    let mut ct = http::HeaderMap::new();
    assert!(!is_compressible_content_type(&ct));
    ct.insert(header::CONTENT_TYPE, http::HeaderValue::from_bytes(b"\xff").unwrap());
    assert!(!is_compressible_content_type(&ct));
    for allowed in [
        "application/json",
        "application/javascript; charset=utf-8",
        "text/javascript",
        "text/css; charset=utf-8",
        "text/html; charset=utf-8",
        "text/plain",
        "text/csv",
        "text/markdown",
        "image/svg+xml",
    ] {
        ct.insert(header::CONTENT_TYPE, http::HeaderValue::from_static(allowed));
        assert!(is_compressible_content_type(&ct), "expected compressible: {allowed}");
    }
    for blocked in [
        "text/event-stream",
        "image/png",
        "image/webp",
        "application/octet-stream",
        "font/woff2",
    ] {
        ct.insert(header::CONTENT_TYPE, http::HeaderValue::from_static(blocked));
        assert!(!is_compressible_content_type(&ct), "expected non-compressible: {blocked}");
    }

    // 3. ensure_vary_accept_encoding idempotency
    let mut vh = http::HeaderMap::new();
    ensure_vary_accept_encoding(&mut vh);
    assert_eq!(vh.get_all(header::VARY).iter().count(), 1);
    ensure_vary_accept_encoding(&mut vh);
    assert_eq!(vh.get_all(header::VARY).iter().count(), 1);
    vh.insert(header::VARY, http::HeaderValue::from_static("origin"));
    ensure_vary_accept_encoding(&mut vh);
    assert_eq!(vh.get_all(header::VARY).iter().count(), 2);

    // 4. gzip_bytes round-trip
    let sample = "chaosfold-gzip-roundtrip-".repeat(120);
    let gz = gzip_bytes(sample.as_bytes());
    assert!(gz.len() < sample.len());
    let mut dec = GzDecoder::new(gz.as_slice());
    let mut out = String::new();
    dec.read_to_string(&mut out).unwrap();
    assert_eq!(out, sample);

    // 5. compress_response_with_limits branches
    // 5a. Non-2xx and 204 untouched
    let err_resp = axum::response::Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(sample.clone()))
        .unwrap();
    let r = compress_response_with_limits(err_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());

    let no_content = axum::response::Response::builder()
        .status(StatusCode::NO_CONTENT)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::empty())
        .unwrap();
    let r = compress_response_with_limits(no_content, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());

    // 5b. Already encoded untouched
    let pre_enc = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_ENCODING, "br")
        .body(Body::from(sample.clone()))
        .unwrap();
    let r = compress_response_with_limits(pre_enc, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert_eq!(r.headers().get(header::CONTENT_ENCODING).unwrap(), "br");

    // 5c. Non-compressible MIME untouched (no Vary added)
    let bin_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/png")
        .body(Body::from(vec![0u8; 2048]))
        .unwrap();
    let r = compress_response_with_limits(bin_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
    assert!(r.headers().get(header::VARY).is_none());

    // 5d. Compressible MIME with accepts_gzip=false adds Vary but does not compress
    let plain_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(sample.clone()))
        .unwrap();
    let r = compress_response_with_limits(plain_resp, false, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
    assert_eq!(r.headers().get(header::VARY).unwrap(), "accept-encoding");

    // 5e. Unbounded stream (size_hint().exact() == None) is skipped without buffering
    let stream_body = Body::from_stream(stream::iter(vec![Ok::<Bytes, std::io::Error>(Bytes::from(
        sample.clone(),
    ))]));
    let stream_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(stream_body)
        .unwrap();
    let r = compress_response_with_limits(stream_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
    assert_eq!(r.headers().get(header::VARY).unwrap(), "accept-encoding");

    // 5f. Too small or larger than max_bytes skipped
    let tiny_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"ok\":true}"))
        .unwrap();
    let r = compress_response_with_limits(tiny_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());

    let huge_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(sample.clone()))
        .unwrap();
    let r = compress_response_with_limits(huge_resp, true, 16, 128).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());

    // 5g. Incompressible payload (gzip >= raw) stays uncompressed
    let tiny_incompressible = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from("abcdef123456"))
        .unwrap();
    let r = compress_response_with_limits(tiny_incompressible, true, 1, 1024).await;
    assert!(r.headers().get(header::CONTENT_ENCODING).is_none());
    let body_bytes = axum::body::to_bytes(r.into_body(), 1024).await.unwrap();
    assert_eq!(&body_bytes[..], b"abcdef123456");

    // 5h. Failing exact-size body yields 500 cleanly
    struct FailingExactBody;
    impl http_body::Body for FailingExactBody {
        type Data = Bytes;
        type Error = std::io::Error;
        fn poll_frame(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
            Poll::Ready(Some(Err(std::io::Error::other("injected body read error"))))
        }
        fn size_hint(&self) -> SizeHint {
            SizeHint::with_exact(2048)
        }
    }
    let fail_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::new(FailingExactBody))
        .unwrap();
    let r = compress_response_with_limits(fail_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert_eq!(r.status(), StatusCode::INTERNAL_SERVER_ERROR);

    // 5i. Eligible large response is compressed with gzip + updated Content-Length
    let ok_resp = axum::response::Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/javascript; charset=utf-8")
        .body(Body::from(sample.clone()))
        .unwrap();
    let r = compress_response_with_limits(ok_resp, true, MIN_GZIP_BYTES, MAX_GZIP_BODY_BYTES).await;
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
    assert_eq!(r.headers().get(header::VARY).unwrap(), "accept-encoding");
    let cl: usize = r.headers().get(header::CONTENT_LENGTH).unwrap().to_str().unwrap().parse().unwrap();
    let compressed_bytes = axum::body::to_bytes(r.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(cl, compressed_bytes.len());
    assert!(compressed_bytes.len() < sample.len());
    let mut dec = GzDecoder::new(&compressed_bytes[..]);
    let mut decoded = String::new();
    dec.read_to_string(&mut decoded).unwrap();
    assert_eq!(decoded, sample);

    // 6. Full TCP vs UDS router integration (HEAD / SSE / auth exclusions + gzipped JS/JSON)
    let tmp = tempfile::tempdir().unwrap();
    let ui_dir = tmp.path().join("ui");
    fs::create_dir_all(ui_dir.join("assets")).unwrap();
    let big_js = format!("console.log('{}');\n", "chaosfold-bundle-".repeat(200));
    fs::write(ui_dir.join("index.html"), "<html><body>ok</body></html>").unwrap();
    fs::write(ui_dir.join("assets/app.js"), &big_js).unwrap();

    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let state = AppState::new_with_ui(store, 23653, Some(ui_dir)).unwrap();
    let token = state.auth_token.clone();
    let tcp_app = build_router(state.clone(), true);
    let uds_app = build_router(state, false);

    // TCP GET /assets/app.js with gzip -> compressed
    let js_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ACCEPT_ENCODING, "gzip, deflate, br")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert_eq!(js_resp.headers().get(header::CONTENT_ENCODING).unwrap(), "gzip");
    let js_gz = axum::body::to_bytes(js_resp.into_body(), 1024 * 1024).await.unwrap();
    let mut dec = GzDecoder::new(&js_gz[..]);
    let mut js_plain = String::new();
    dec.read_to_string(&mut js_plain).unwrap();
    assert_eq!(js_plain, big_js);

    // TCP HEAD /api/v1/status with gzip -> skipped cleanly
    let head_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::HEAD)
                .uri("/api/v1/status")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(head_resp.status(), StatusCode::OK);
    assert!(head_resp.headers().get(header::CONTENT_ENCODING).is_none());

    // TCP SSE /api/v1/events with gzip -> never gzipped
    let sse_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/events")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert!(sse_resp.headers().get(header::CONTENT_ENCODING).is_none());

    // TCP auth endpoints with gzip -> never gzipped (BREACH guard)
    let auth_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/auth/exchange?token={}", token))
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(auth_resp.status(), StatusCode::OK);
    assert!(auth_resp.headers().get(header::CONTENT_ENCODING).is_none());

    let pair_resp = tcp_app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/auth/pair")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pair_resp.status(), StatusCode::OK);
    assert!(pair_resp.headers().get(header::CONTENT_ENCODING).is_none());

    // UDS router never gzips even if Accept-Encoding: gzip is supplied
    let uds_resp = uds_app
        .oneshot(
            Request::builder()
                .uri("/assets/app.js")
                .header(header::ACCEPT_ENCODING, "gzip")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(uds_resp.status(), StatusCode::OK);
    assert!(uds_resp.headers().get(header::CONTENT_ENCODING).is_none());
}

#[tokio::test]
async fn scheduled_local_compact_backoff_remote_compact_and_space_extractor() {
    use axum::extract::FromRequestParts;
    use kernel_core::branding::DEFAULT_SPACE_ID;
    use kernel_core::config::SpaceConfig;
    use kernel_core::models::now_utc_rfc3339;
    use kernel_core::ops::{ActorRef, OpPayload};
    use kernel_daemon::state::SpaceState;

    let tmp = tempdir().unwrap();
    let store = Arc::new(Store::open(tmp.path()).unwrap());
    let mut cfg = store.live_config();
    cfg.sync.enabled = false;
    cfg.sync.backend = "none".into();
    cfg.sync.compact_min_segments = 1;
    cfg.sync.compact_min_interval_secs = 0;
    cfg.save(tmp.path()).unwrap();

    let app = AppState::new(store.clone(), 0).unwrap();
    let make_mem = |id: &str, key: &str, title: &str| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "episodic".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: title.into(),
        body: title.into(),
        base_op_id: String::new(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: now_utc_rfc3339(),
        last_confirmed_at: None,
        verification_status: "unverified".into(),
        provenance: serde_json::json!({}),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![make_mem("01MEM_BO", "backoff.one", "Backoff One")],
        )
        .unwrap();
    store.seal_wal().unwrap();

    // Sabotage `sync` path as a file so compact_local_only fails on save_cursor_state
    fs::write(tmp.path().join("sync"), b"blocking-file").unwrap();
    app.registry
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(80))
        .await;
    assert!(app.sync.snapshot(&store).last_error.is_some());
    assert!(app.registry.is_local_compact_backed_off(DEFAULT_SPACE_ID));

    // While backed off, remove the blocker and run scheduled pass -> MUST skip compacting
    fs::remove_file(tmp.path().join("sync")).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![make_mem("01MEM_BO2", "backoff.two", "Backoff Two")],
        )
        .unwrap();
    store.seal_wal().unwrap();
    app.registry
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(80))
        .await;
    assert!(app.sync.snapshot(&store).last_error.is_some());

    // After backoff expires, next scheduled pass succeeds and clears backoff & last_error
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    app.registry
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(80))
        .await;
    assert!(app.sync.snapshot(&store).last_error.is_none());
    assert!(!app.registry.is_local_compact_backed_off(DEFAULT_SPACE_ID));

    // Cover scheduled remote sync error warning & unresolvable space warning
    let mut bad_cfg = store.live_config();
    bad_cfg.sync.enabled = true;
    bad_cfg.sync.backend = "invalid-backend".into();
    let blocked_root = tmp.path().join("blocked-space-root");
    fs::write(&blocked_root, b"not-a-dir").unwrap();
    let mut broken_sp = SpaceConfig::default();
    broken_sp.label = "Broken".into();
    broken_sp.root_dir = blocked_root.to_string_lossy().to_string();
    broken_sp.sync.enabled = true;
    broken_sp.sync.backend = "invalid-backend".into();
    bad_cfg.spaces.insert("broken_sp".into(), broken_sp);
    bad_cfg.save(tmp.path()).unwrap();
    app.registry.run_scheduled_syncs().await;
    assert!(app.sync.snapshot(&store).last_error.is_some());

    // Cover remote compaction updating `st.last_remote_head` when remote returns a head
    let remote_root = tmp.path().join("remote-compact-fs");
    fs::create_dir_all(&remote_root).unwrap();
    let mut ok_remote_cfg = store.live_config();
    ok_remote_cfg.sync.enabled = true;
    ok_remote_cfg.sync.backend = "opendal".into();
    ok_remote_cfg.sync.opendal.provider = "fs".into();
    ok_remote_cfg.sync.opendal.root = remote_root.to_string_lossy().to_string();
    ok_remote_cfg.save(tmp.path()).unwrap();
    let comp_rep = app.trigger_compact(false, true).await.unwrap();
    assert!(comp_rep.remote_head.is_some());
    assert_eq!(app.sync.snapshot(&store).last_remote_head, comp_rep.remote_head);

    // Cover SpaceState extractor headers (X-Kernel-Space / X-Kernel-Cwd / 404 rejection)
    let (mut ok_parts, _) = Request::builder()
        .uri("/api/v1/workstreams")
        .header("X-Kernel-Space", " default ")
        .header("X-Kernel-Cwd", tmp.path().to_string_lossy().as_ref())
        .body(())
        .unwrap()
        .into_parts();
    let resolved = SpaceState::from_request_parts(&mut ok_parts, &app)
        .await
        .unwrap();
    assert_eq!(resolved.0.space, DEFAULT_SPACE_ID);

    let (mut err_parts, _) = Request::builder()
        .uri("/api/v1/workstreams")
        .header("X-Kernel-Space", "missing-space")
        .header("X-Kernel-Cwd", "   ")
        .body(())
        .unwrap()
        .into_parts();
    let err_resp = SpaceState::from_request_parts(&mut err_parts, &app)
        .await
        .err()
        .expect("missing space should reject");
    assert_eq!(err_resp.status(), StatusCode::NOT_FOUND);

    // Concurrent cold-start resolution of a non-default Space MUST share one SpaceSlot
    // (identical Store, ws_write_lock, and events_tx via double-checked write lock)
    let mut cfg_race = store.live_config();
    cfg_race.spaces.insert(
        "cold_race".into(),
        kernel_core::config::SpaceConfig {
            label: "Cold Race Space".into(),
            ..Default::default()
        },
    );
    cfg_race.save(tmp.path()).unwrap();

    let barrier = Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let reg = Arc::clone(&app.registry);
        let b = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            b.wait();
            reg.resolve(Some("cold_race"), None).unwrap()
        }));
    }
    let resolved_all: Vec<AppState> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let first = &resolved_all[0];
    for other in &resolved_all[1..] {
        assert!(Arc::ptr_eq(&first.store, &other.store));
        assert!(Arc::ptr_eq(&first.ws_write_lock, &other.ws_write_lock));
        assert!(Arc::ptr_eq(&first.data_put_lock, &other.data_put_lock));
    }
}

#[tokio::test]
async fn asset_content_and_ui_shell_emit_xss_and_clickjacking_security_headers() {
    let dir = tempdir().unwrap();
    let ui_dir = dir.path().join("ui-dist");
    fs::create_dir_all(&ui_dir).unwrap();
    fs::write(ui_dir.join("index.html"), "<!doctype html><html><body>ok</body></html>").unwrap();

    let plain_path = dir.path().join("notes.txt");
    fs::write(&plain_path, "plain safe text").unwrap();
    let svg_path = dir.path().join("diagram.svg");
    fs::write(&svg_path, "<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>").unwrap();

    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new_with_ui(store.clone(), 23653, Some(ui_dir)).unwrap();
    let token = state.auth_token.clone();
    let app = build_router(state, true);

    // 1. UI shell emits nosniff + X-Frame-Options: DENY + Referrer-Policy: no-referrer
    let ui_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/")
                .header(header::HOST, "127.0.0.1:23653")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ui_resp.status(), StatusCode::OK);
    assert_eq!(
        ui_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(ui_resp.headers().get(header::X_FRAME_OPTIONS).unwrap(), "DENY");
    assert_eq!(
        ui_resp.headers().get(header::REFERRER_POLICY).unwrap(),
        "no-referrer"
    );

    // 2. Register plain text and active SVG local_fs assets
    for (id, uri, path, mime) in [
        ("ast_sec_txt", "file://local/notes.txt", &plain_path, "text/plain"),
        ("ast_sec_svg", "file://local/diagram.svg", &svg_path, "image/svg+xml"),
    ] {
        store
            .commit_ops(
                kernel_core::ops::ActorRef::default(),
                Some("personal"),
                vec![kernel_core::ops::OpPayload::AssetUpsert {
                    id: id.into(),
                    uri: uri.into(),
                    title: id.into(),
                    description: String::new(),
                    kind: "file".into(),
                    storage_mode: "reference".into(),
                    source_url: path.to_string_lossy().to_string(),
                    mount_name: "local_fs".into(),
                    remote_prefix: path.to_string_lossy().to_string(),
                    local_blob_sha256: String::new(),
                    mime_type: mime.into(),
                    byte_size: 64,
                    object_count: 1,
                    etag: String::new(),
                    schema: serde_json::json!({}),
                    descriptor: kernel_core::models::AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: serde_json::json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                }],
            )
            .unwrap();
    }

    // 3. Plain text asset gets nosniff + sandbox CSP, without attachment disposition
    let txt_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_sec_txt/content")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(txt_resp.status(), StatusCode::OK);
    assert_eq!(
        txt_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(
        txt_resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
        "default-src 'none'; sandbox"
    );
    assert!(txt_resp.headers().get(header::CONTENT_DISPOSITION).is_none());

    // 4. Active SVG asset gets nosniff + sandbox CSP + Content-Disposition: attachment
    let svg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/assets/ast_sec_svg/content")
                .header(header::HOST, "127.0.0.1:23653")
                .header(header::AUTHORIZATION, format!("Bearer {}", token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(svg_resp.status(), StatusCode::OK);
    assert_eq!(
        svg_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
        "nosniff"
    );
    assert_eq!(
        svg_resp.headers().get(header::CONTENT_SECURITY_POLICY).unwrap(),
        "default-src 'none'; sandbox"
    );
    assert_eq!(
        svg_resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
        "attachment"
    );
}
