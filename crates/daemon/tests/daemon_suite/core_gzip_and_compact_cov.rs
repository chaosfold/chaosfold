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
        causality: None,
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
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(500))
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
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(500))
        .await;
    assert!(app.sync.snapshot(&store).last_error.is_some());

    // After backoff expires, next scheduled pass succeeds and clears backoff & last_error
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    app.registry
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_millis(500))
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
    broken_sp.root_dir = blocked_root.to_string_lossy().to_string().into();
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
    ok_remote_cfg.sync.opendal.root = remote_root.to_string_lossy().to_string().into();
    ok_remote_cfg.sync.opendal.single_writer = true;
    ok_remote_cfg.save(tmp.path()).unwrap();
    kernel_sync::crypto::write_key_file(
        &tmp.path().join("sync.key"),
        &kernel_sync::crypto::generate_key_bytes(),
        true,
    )
    .unwrap();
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
