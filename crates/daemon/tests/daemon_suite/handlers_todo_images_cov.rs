use axum::body::{to_bytes, Body};
use http::{header, Method, Request, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;
use crate::handlers_cov::call_json;

#[tokio::test]

async fn todo_image_upload_serve_preserve_and_error_paths() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store, 23653).unwrap();
    let app = build_router(state.clone(), false);

    // 1. Upload with data-URI prefix + empty filename -> defaults to "image.png"
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x01";
    let data_uri = format!("data:image/png;base64,{}", STANDARD.encode(png_bytes));
    let (st, up1) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "  ", "data_base64": data_uri })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let bf1 = up1["attachment"]["blob_file"].as_str().unwrap().to_string();
    assert_eq!(up1["attachment"]["filename"], "image.png");
    assert_eq!(up1["attachment"]["mime_type"], "image/png");

    // 2. Upload raw base64 JPEG with explicit filename
    let jpg_b64 = STANDARD.encode(b"\xFF\xD8\xFF\xE0jpeg");
    let (st, up2) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "shot.jpg", "data_base64": jpg_b64 })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(up2["attachment"]["filename"], "shot.jpg");
    assert_eq!(up2["attachment"]["mime_type"], "image/jpeg");

    // 3. Create todo with attachment, then update status without `attachments` -> preserves existing attachments
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Fix button overlap",
            "attachments": [up1["attachment"].clone()]
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tid = created["todo"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["todo"]["attachments"].as_array().unwrap().len(), 1);

    let (st, updated) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "update",
            "id": tid,
            "status": "done"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(updated["todo"]["attachments"].as_array().unwrap().len(), 1);

    // 4. Serve uploaded image + error paths on GET /api/v1/todos/images/{blob_file}
    let get_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/todos/images/{}", bf1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_ok.status(), StatusCode::OK);
    assert_eq!(
        get_ok.headers().get("content-type").unwrap(),
        "image/png"
    );
    let served_bytes = to_bytes(get_ok.into_body(), usize::MAX).await.unwrap();
    assert_eq!(served_bytes.as_ref(), png_bytes);

    let (st, _) = call_json(
        &app,
        Method::GET,
        "/api/v1/todos/images/not-a-valid-hash.png",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::GET,
        &format!("/api/v1/todos/images/{}.png", "e".repeat(64)),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 5. Validation & IO errors on POST /api/v1/todos/images
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": "%%%not-base64%%%" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": "" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(b"not an image") })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let huge = vec![0u8; kernel_daemon::handlers::MAX_TODO_IMAGE_BYTES + 1];
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(&huge) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

    // Replace blobs/images directory with a regular file to cover write_todo_image_blob Err -> 500
    let img_dir = state.store.data_store_dir().join("blobs").join("images");
    std::fs::remove_dir_all(&img_dir).unwrap();
    std::fs::write(&img_dir, b"file-blocks-dir").unwrap();
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "data_base64": STANDARD.encode(png_bytes) })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // 6. POST /api/v1/memories/feedback with explicit `key` + `keys` & POST /api/v1/sync/compact (local_only + bad backend 400)
    let (st_fb, fb_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/memories/feedback",
        Some(json!({
            "trace_id": "trc_cov_explicit",
            "outcome": "helpful",
            "key": "mem.one",
            "keys": ["mem.two", " "]
        })),
        &[],
    )
    .await;
    assert_eq!(st_fb, StatusCode::OK);
    assert_eq!(fb_v["ok"], true);

    let (st_comp_ok, comp_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true, "prune_now": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_ok, StatusCode::OK);
    assert_eq!(comp_v["report"]["local_only"], true);
    assert!(comp_v["status"]["last_snapshot_id"].is_string());

    // Empty body uses default SyncCompactBody cleanly; malformed JSON / wrong field type MUST fail 400 (never silently default!)
    let (st_comp_empty, _) = call_json(&app, Method::POST, "/api/v1/sync/compact", None, &[]).await;
    assert_eq!(st_comp_empty, StatusCode::OK);
    let bad_json_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/sync/compact")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"local_only":"yes"}"#))
        .unwrap();
    let bad_json_resp = app.clone().oneshot(bad_json_req).await.unwrap();
    assert_eq!(bad_json_resp.status(), StatusCode::BAD_REQUEST);
    let bad_json_bytes = to_bytes(bad_json_resp.into_body(), usize::MAX).await.unwrap();
    assert!(String::from_utf8_lossy(&bad_json_bytes).contains("invalid compact request JSON"));

    // Storage/IO failure during compact returns 500 Internal Server Error (distinct from 400 config errors)
    let sync_dir = state.store.home().join("sync");
    let _ = fs::remove_dir_all(&sync_dir);
    fs::write(&sync_dir, b"blocking-file").unwrap();
    let (st_comp_500, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_500, StatusCode::INTERNAL_SERVER_ERROR);
    fs::remove_file(&sync_dir).unwrap();
    let (st_comp_restore, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": true })),
        &[],
    )
    .await;
    assert_eq!(st_comp_restore, StatusCode::OK);

    // Fresh SyncRuntime reads persisted cursor state and falls back to latest_local_snapshot when cursor is absent
    let fresh_st_cursor =
        kernel_daemon::state::SyncRuntime::new(&state.store).snapshot(&state.store);
    assert!(fresh_st_cursor.last_compacted_at.is_some());
    assert!(fresh_st_cursor.last_snapshot_id.is_some());
    let _ = std::fs::remove_file(state.store.home().join("sync").join("state.json"));
    let fresh_st = kernel_daemon::state::SyncRuntime::new(&state.store).snapshot(&state.store);
    assert!(fresh_st.last_snapshot_id.is_some());

    // Auto-compaction during run_sync hits report.compacted branch (state.rs:231)
    let (_, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/timeline",
        Some(json!({ "summary": "uncovered op for auto compact" })),
        &[],
    )
    .await;
    let auto_remote_dir = state.store.global_home().join("auto-compact-remote");
    std::fs::create_dir_all(&auto_remote_dir).unwrap();
    state.store.seal_wal().unwrap();
    let mut auto_sync_cfg = state.store.live_config();
    auto_sync_cfg.sync.enabled = true;
    auto_sync_cfg.sync.backend = "opendal".into();
    auto_sync_cfg.sync.opendal.provider = "fs".into();
    auto_sync_cfg.sync.opendal.root = auto_remote_dir.to_string_lossy().to_string().into();
    auto_sync_cfg.sync.opendal.single_writer = true;
    auto_sync_cfg.sync.compact_min_segments = 1;
    auto_sync_cfg.sync.compact_min_interval_secs = 0;
    auto_sync_cfg.save(state.store.global_home()).unwrap();
    kernel_sync::crypto::write_key_file(
        &state.store.global_home().join("sync.key"),
        &kernel_sync::crypto::generate_key_bytes(),
        true,
    )
    .unwrap();
    let (st_auto_sync, auto_sync_v) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/now",
        Some(json!({ "force": true })),
        &[],
    )
    .await;
    assert_eq!(st_auto_sync, StatusCode::OK);
    assert_eq!(auto_sync_v["report"]["compacted"], true);
    assert!(auto_sync_v["status"]["last_compacted_at"].is_string());

    let mut bad_sync_cfg = state.store.live_config();
    bad_sync_cfg.sync.enabled = true;
    bad_sync_cfg.sync.backend = "invalid-backend".into();
    bad_sync_cfg.save(state.store.global_home()).unwrap();
    let (st_comp_err, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/sync/compact",
        Some(json!({ "local_only": false })),
        &[],
    )
    .await;
    assert_eq!(st_comp_err, StatusCode::BAD_REQUEST);

    // -------------------------------------------------------------------------
    // Inline skill bundle register, secret guard, collision URI, refresh guard, and materialize
    // -------------------------------------------------------------------------
    let skill_tmp = tempfile::TempDir::new().unwrap();
    let skill_a = skill_tmp.path().join("alpha-skill");
    std::fs::create_dir_all(skill_a.join("scripts")).unwrap();
    std::fs::write(
        skill_a.join("SKILL.md"),
        "---\nname: Alpha Skill\ndescription: Portable helper\n---\n# Alpha Skill\n",
    )
    .unwrap();
    std::fs::write(skill_a.join("scripts/run.sh"), "echo alpha\n").unwrap();

    // Register via SKILL.md file path + `inline_bundle: true` (bundles parent skill directory)
    let (st_reg_sk, reg_sk) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_a.join("SKILL.md").display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_sk, StatusCode::OK);
    assert_eq!(reg_sk["uri"], "skill://workspace/alpha-skill");
    assert_eq!(reg_sk["object_count"], 2);
    assert_eq!(
        reg_sk["descriptor"]["access_recipe"],
        "chaosfold asset access skill://workspace/alpha-skill --materialize"
    );

    // Second skill directory with same folder name `alpha-skill` at different path -> collision-safe URI
    let other_parent = skill_tmp.path().join("other");
    let skill_a2 = other_parent.join("alpha-skill");
    std::fs::create_dir_all(&skill_a2).unwrap();
    std::fs::write(skill_a2.join("SKILL.md"), "# Second Alpha\n").unwrap();
    let (st_reg_sk2, reg_sk2) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", skill_a2.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_reg_sk2, StatusCode::OK);
    assert!(reg_sk2["uri"]
        .as_str()
        .unwrap()
        .starts_with("skill://workspace/alpha-skill-"));

    // Custom `kind: "skill"` on plain file without `schema.slug` or `detected_title`
    let plain_note = skill_tmp.path().join("custom-note.txt");
    std::fs::write(&plain_note, "plain text").unwrap();
    let (st_plain_sk, plain_sk) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", plain_note.display()),
            "kind": "skill"
        })),
        &[],
    )
    .await;
    assert_eq!(st_plain_sk, StatusCode::OK);
    assert_eq!(plain_sk["uri"], "skill://workspace/custom-note.txt");

    // `inline_bundle: true` on directory missing SKILL.md -> 400
    let non_skill_dir = skill_tmp.path().join("no-skill-md");
    std::fs::create_dir_all(&non_skill_dir).unwrap();
    let (st_bad_bundle, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", non_skill_dir.display()),
            "inline_bundle": true
        })),
        &[],
    )
    .await;
    assert_eq!(st_bad_bundle, StatusCode::BAD_REQUEST);

    // Secret guard on inline bundle during `register` -> 422
    let secret_skill = skill_tmp.path().join("secret-skill");
    std::fs::create_dir_all(&secret_skill).unwrap();
    std::fs::write(
        secret_skill.join("SKILL.md"),
        "# Leaky\nAKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_sec_reg, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "register",
            "source_url": format!("file://{}", secret_skill.display())
        })),
        &[],
    )
    .await;
    assert_eq!(st_sec_reg, StatusCode::UNPROCESSABLE_ENTITY);

    // Clean refresh on inline skill bundle -> 200, then secret guard on inline bundle during `refresh` -> 422
    let (st_clean_ref, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "refresh",
            "uri": reg_sk2["uri"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_clean_ref, StatusCode::OK);

    std::fs::write(
        skill_a2.join("SKILL.md"),
        "# Second Alpha\nAKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();
    let (st_sec_ref, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/assets/manage",
        Some(json!({
            "action": "refresh",
            "uri": reg_sk2["uri"]
        })),
        &[],
    )
    .await;
    assert_eq!(st_sec_ref, StatusCode::UNPROCESSABLE_ENTITY);

    crate::handlers_skill_materialize_cov::run_skill_materialize_checks(&app, &dir, &state, &skill_tmp, &skill_a).await;
}
