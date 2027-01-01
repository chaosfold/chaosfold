use axum::body::{to_bytes, Body};
use axum::http::{Method, Request, StatusCode};
use base64::{engine::general_purpose::STANDARD, Engine};
use kernel_core::config::{
    Config, DataPlaneConfig, MountConfig, SyncConfig, SyncEncryptionMode, TranscriptEncryptionMode,
};
use kernel_daemon::data_plane::{
    auto_data_plane_sync_request, data_plane_status, hydrate_todo_image_on_demand, sync_data_plane,
    DataPlaneSyncRequest,
};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

async fn call_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    let req_body = if let Some(v) = body {
        b = b.header("content-type", "application/json");
        Body::from(v.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(b.body(req_body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

fn count_files(root: &Path) -> usize {
    let mut n = 0;
    if let Ok(entries) = fs::read_dir(root) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                n += count_files(&p);
            } else {
                n += 1;
            }
        }
    }
    n
}

fn make_fs_dp_config(dp_root: &Path) -> Config {
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            bucket: String::new(),
            region: String::new(),
            endpoint: String::new(),
            root: String::new().into(),
            access_mode: "read_write".into(),
            access_key_id_env: String::new(),
            secret_access_key_env: String::new(),
            virtual_host_style: false,
            disable_write_with_if_match: false,
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "local_dp".into(),
        root: dp_root.to_string_lossy().to_string().into(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::Unset,
        sync_tables: false,
        encrypt_tables: false,
        sync_todo_images: false,
        todo_image_encryption: TranscriptEncryptionMode::Unset,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    cfg
}

#[tokio::test]
async fn p1_06_todo_images_require_explicit_opt_in_and_fail_closed_encryption() {
    let home = tempdir().unwrap();
    let dp_bucket = tempdir().unwrap();
    let mut cfg = make_fs_dp_config(dp_bucket.path());
    cfg.save(home.path()).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);
    let png_1x1: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];

    // 1. sync_tables=false, sync_transcripts=false, sync_todo_images=false (default):
    //    committing a Todo with an image MUST upload 0 remote objects and disable auto DP sync.
    assert!(auto_data_plane_sync_request(&cfg).is_none());
    let st_off = data_plane_status(&store).unwrap();
    assert!(!st_off.sync_todo_images);
    assert!(!st_off.todo_image_decision_required);

    let (st_up, up_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "private.png", "data_base64": STANDARD.encode(png_1x1) })),
    )
    .await;
    assert_eq!(st_up, StatusCode::OK);
    let bf = up_res["attachment"]["blob_file"].as_str().unwrap().to_string();

    let (st_todo, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Local-only screenshot todo",
            "attachments": [up_res["attachment"].clone()]
        })),
    )
    .await;
    assert_eq!(st_todo, StatusCode::OK);
    assert_eq!(count_files(dp_bucket.path()), 0);
    let rep_off = sync_data_plane(&store, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(rep_off.todo_images_pushed, 0);
    assert_eq!(count_files(dp_bucket.path()), 0);
    assert!(hydrate_todo_image_on_demand(&store, &bf).await.is_none());

    // 2. sync_todo_images=true with todo_image_encryption="unset" and no active encryption:
    //    MUST fail closed (0 plaintext uploads; manual sync returns error).
    cfg.data_plane.sync_todo_images = true;
    cfg.save(home.path()).unwrap();
    let st_unset = data_plane_status(&store).unwrap();
    assert!(st_unset.sync_todo_images);
    assert_eq!(st_unset.todo_image_encryption, "unset");
    assert!(st_unset.todo_image_decision_required);
    assert!(auto_data_plane_sync_request(&cfg).is_none());

    let (st_todo2, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Unset encryption blocks plaintext",
            "attachments": [up_res["attachment"].clone()]
        })),
    )
    .await;
    assert_eq!(st_todo2, StatusCode::OK);
    assert_eq!(count_files(dp_bucket.path()), 0);
    let err = sync_data_plane(&store, DataPlaneSyncRequest::default()).await.unwrap_err();
    assert!(err.to_string().contains("todo_image_encryption is 'unset'"));

    // 3. Explicit todo_image_encryption="xchacha20poly1305" requires sync.key and writes .enc only.
    cfg.data_plane.todo_image_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.save(home.path()).unwrap();
    assert!(sync_data_plane(&store, DataPlaneSyncRequest::default()).await.is_err());

    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    let rep_enc = sync_data_plane(&store, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(rep_enc.todo_images_pushed, 1);
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    assert!(dp_bucket.path().join(format!("todo_images/{}.{}.enc", bf, key_fp)).is_file());
    assert!(!dp_bucket.path().join(format!("todo_images/{}", bf)).exists());
}

#[tokio::test]
async fn p2_02_sync_now_and_scheduled_sync_surface_data_plane_errors() {
    let home = tempdir().unwrap();
    let cp_remote = tempdir().unwrap();

    let mut cfg = Config::default();
    cfg.sync = SyncConfig {
        enabled: true,
        backend: "opendal".into(),
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        ..Default::default()
    };
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_remote.path().to_string_lossy().to_string().into();
    // Point Data Plane to a missing mount so Control Plane sync succeeds while Data Plane fails!
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "nonexistent_dp_mount".into(),
        share_sync_opendal: false,
        sync_tables: true,
        ..Default::default()
    };
    cfg.save(home.path()).unwrap();
    write_key_file(
        &resolve_key_path(home.path(), &"sync.key".into()).unwrap(),
        &generate_key_bytes(),
        true,
    )
    .unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);
    let (st, v) = call_json(&app, Method::POST, "/api/v1/sync/now", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["ok"], json!(false));
    assert_eq!(v["partial_success"], json!(true));
    assert!(v["data_plane"].is_null());
    let dp_err = v["data_plane_error"].as_str().expect("data_plane_error string");
    assert!(dp_err.contains("nonexistent_dp_mount"), "unexpected error: {}", dp_err);
    assert!(v["report"].is_object());

    // Scheduled background sync also handles Data Plane errors without panicking
    state
        .registry
        .run_scheduled_syncs_with_backoff(std::time::Duration::from_secs(1))
        .await;
}

#[tokio::test]
async fn p1_08_data_put_binds_prepare_and_commit_to_single_config_snapshot() {
    let home = tempdir().unwrap();
    let dp_bucket = tempdir().unwrap();
    let mut cfg = make_fs_dp_config(dp_bucket.path());
    cfg.data_plane.sync_tables = true;
    cfg.data_plane.encrypt_tables = true;
    cfg.save(home.path()).unwrap();
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);
    let (st, res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@shared/demo-lab/snapshot_metrics",
            "format": "csv",
            "content": "service,p99_ms\ngateway,120\n"
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "data put failed: {}", res);
    assert_eq!(res["remote_synced"], json!(true));
    let ast = store.get_asset("data://shared/demo-lab/snapshot_metrics").unwrap().unwrap();
    assert!(ast.remote_prefix.ends_with(".parquet.enc"));
}
