use axum::body::{to_bytes, Body};
use http::{header, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_daemon::ui::{resolve_ui_dir, resolve_ui_dir_with};
use kernel_store::Store;
use std::fs;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use tower::ServiceExt;

static UI_ENV_LOCK: Mutex<()> = Mutex::new(());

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

    // Query parameter space extraction edge cases (bare token, wrong key, empty value, whitespace)
    for uri in [
        "/api/v1/status?bare&foo=1&space=&space=default",
        "/api/v1/status?foo=1&space=&bar",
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
        memory_dir: blocker.to_string_lossy().to_string().into(),
        data_dir: tmp.path().join("broken_data").to_string_lossy().to_string().into(),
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
