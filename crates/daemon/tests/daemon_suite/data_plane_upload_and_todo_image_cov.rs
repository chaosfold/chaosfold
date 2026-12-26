use crate::handlers_cov::call_json;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use http::{Method, StatusCode};
use kernel_core::config::{
    Config, DataPlaneConfig, MountConfig, SyncEncryptionMode, TranscriptEncryptionMode,
};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

fn count_files_recursively(root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    let mut total = 0;
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            total += count_files_recursively(&p);
        } else {
            total += 1;
        }
    }
    total
}

fn configure_fs_data_plane(home: &Path, dp_root: &Path, sync_tables: bool, encrypt_tables: bool) {
    let mut cfg = Config::default();
    cfg.sync.encryption = SyncEncryptionMode::None;
    cfg.mounts.insert(
        "local_dp".into(),
        MountConfig {
            backend: "fs".into(),
            bucket: String::new(),
            region: String::new(),
            endpoint: String::new(),
            root: String::new(),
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
        root: dp_root.to_string_lossy().to_string(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables,
        encrypt_tables,
        sync_todo_images: encrypt_tables,
        max_cache_gb: 2,
        ..Default::default()
    };
    cfg.save(home).unwrap();
}

#[tokio::test]
async fn p1_05_sync_tables_false_blocks_direct_data_put_and_materialize_remote_uploads() {
    let home = tempdir().unwrap();
    let dp_bucket = tempdir().unwrap();
    configure_fs_data_plane(home.path(), dp_bucket.path(), false, false);

    let store = Arc::new(Store::open(home.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);

    // 1. Direct `data put` with sync_tables=false MUST stay strictly local (0 remote writes)
    let (st_put, put_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/demo-lab/service_metrics",
            "format": "csv",
            "content": "service,p99_ms\napi,42\nworker,88\n",
            "description": "Local-only service metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(st_put, StatusCode::OK, "data put failed: {}", put_res);
    assert_eq!(put_res["storage_backend"], "managed_local");
    assert_eq!(put_res["remote_synced"], false);
    let ast_put = store
        .get_asset("data://shared/demo-lab/service_metrics")
        .unwrap()
        .unwrap();
    assert_eq!(ast_put.mount_name, "managed_local");
    assert_eq!(ast_put.remote_prefix, "");
    assert_eq!(
        count_files_recursively(dp_bucket.path()),
        0,
        "data put must not upload remotely when sync_tables=false"
    );

    // 2. Direct `put_batch` with sync_tables=false MUST also stay strictly local
    let (st_batch, batch_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put_batch",
            "items": [{
                "target": "data://shared/demo-lab/batch_metrics",
                "format": "csv",
                "content": "service,p99_ms\nedge,19\n"
            }]
        })),
        &[],
    )
    .await;
    assert_eq!(st_batch, StatusCode::OK, "put_batch failed: {}", batch_res);
    assert_eq!(batch_res["items"][0]["storage_backend"], "managed_local");
    assert_eq!(batch_res["items"][0]["remote_synced"], false);
    assert_eq!(
        count_files_recursively(dp_bucket.path()),
        0,
        "put_batch must not upload remotely when sync_tables=false"
    );

    // 3. Direct SQL `materialize` with sync_tables=false MUST also stay strictly local
    let sql_table = put_res["sql_table"].as_str().unwrap();
    let (st_mat, mat_res) = call_json(
        &app,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "sql": format!("SELECT service, p99_ms FROM {}", sql_table),
            "title": "Local Materialized Metrics"
        })),
        &[],
    )
    .await;
    assert_eq!(st_mat, StatusCode::OK, "materialize failed: {}", mat_res);
    let mat_uri = mat_res["asset_uri"].as_str().unwrap();
    let ast_mat = store.get_asset(mat_uri).unwrap().unwrap();
    assert_eq!(ast_mat.mount_name, "managed_local");
    assert_eq!(ast_mat.remote_prefix, "");
    assert_eq!(
        count_files_recursively(dp_bucket.path()),
        0,
        "materialize must not upload remotely when sync_tables=false"
    );
}

#[tokio::test]
async fn p1_06_todo_image_upload_stays_local_until_commit_and_honors_data_plane_encryption() {
    let home = tempdir().unwrap();
    let dp_bucket = tempdir().unwrap();
    // sync.encryption = None, but data_plane.encrypt_tables = true -> Todo images MUST encrypt too!
    configure_fs_data_plane(home.path(), dp_bucket.path(), false, true);
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

    let store = Arc::new(Store::open(home.path()).unwrap());
    let app = build_router(AppState::new(store.clone(), 0).unwrap(), false);

    let png_a: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
        0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
        0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
        0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    let gif_b: &[u8] = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";

    // 1. Upload draft + committed images -> NEITHER may touch remote bucket before Todo commit!
    let (st1, up_draft) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "abandoned.gif", "data_base64": STANDARD.encode(gif_b) })),
        &[],
    )
    .await;
    assert_eq!(st1, StatusCode::OK);
    let draft_bf = up_draft["attachment"]["blob_file"].as_str().unwrap().to_string();

    let (st2, up_commit) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/images",
        Some(json!({ "filename": "committed.png", "data_base64": STANDARD.encode(png_a) })),
        &[],
    )
    .await;
    assert_eq!(st2, StatusCode::OK);
    let commit_bf = up_commit["attachment"]["blob_file"].as_str().unwrap().to_string();
    assert_eq!(count_files_recursively(dp_bucket.path()), 0);

    // 2. Background sync_data_plane MUST NOT upload unreferenced draft blobs on disk!
    let rep_before = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_before.todo_images_pushed, 0);
    assert_eq!(count_files_recursively(dp_bucket.path()), 0);

    // 3. Commit Todo referencing ONLY `committed.png` -> pushes encrypted `.enc` for committed only!
    let (st3, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/todos/manage",
        Some(json!({
            "action": "create",
            "title": "Persist only committed attachment",
            "attachments": [up_commit["attachment"].clone()]
        })),
        &[],
    )
    .await;
    assert_eq!(st3, StatusCode::OK);

    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    let enc_committed = dp_bucket
        .path()
        .join(format!("todo_images/{}.{}.enc", commit_bf, key_fp));
    assert!(enc_committed.is_file(), "committed todo image must be pushed encrypted");
    assert!(!dp_bucket.path().join(format!("todo_images/{}", commit_bf)).exists());
    assert!(!dp_bucket.path().join(format!("todo_images/{}.{}.enc", draft_bf, key_fp)).exists());
    assert!(!dp_bucket.path().join(format!("todo_images/{}", draft_bf)).exists());
    assert_eq!(count_files_recursively(dp_bucket.path()), 1);

    // 4. Subsequent sync_data_plane still skips the abandoned draft blob
    let rep_after = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_after.todo_images_pushed, 0);
    assert_eq!(count_files_recursively(dp_bucket.path()), 1);
}
