use http::{Method, StatusCode};
use kernel_core::config::{Config, DataPlaneConfig, MountConfig, TranscriptEncryptionMode};
use kernel_core::models::{AssetDescriptor, now_utc_rfc3339};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::{OpLogManager, Store};
use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::skill_and_data_cov::call_json;

pub(crate) async fn run_data_evolution_sync_hydrate(
    app_a: &axum::Router,
    home_a: &tempfile::TempDir,
    store_a: &Arc<Store>,
    repo_str: &str,
) {
    // 5. Structured JSON doc (`.json` file) + head & get(.json)
    let cfg_json_path = home_a.path().join("frozen_cfg.json");
    fs::write(&cfg_json_path, "{\"min_cache_hit_rate\": 0.85}").unwrap();
    let (st, jput) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/frozen_cfg",
            "path": cfg_json_path.to_string_lossy()
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(jput["kind"], "structured_json");

    let (st, jhead) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/frozen_cfg" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(jhead["value"]["min_cache_hit_rate"], 0.85);

    // 6. ls (all variants), stat, head (Parquet + invalid version), diff (1-arg & 2-arg), ws detail/status & SessionStart banner
    for ls_target in [json!(null), json!("data://ws/demo-latency"), json!("data://ws/demo-latency/"), json!("@shared/ops"), json!("@ws/sweep")] {
        let (st, lres) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(json!({ "action": "ls", "target": ls_target })),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
        assert!(lres["total"].as_u64().unwrap() >= 1);
    }
    let (st, ls_unbound) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "ls", "scope": "all" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(ls_unbound["total"].as_u64().unwrap() >= 4);

    let (st, stat_v) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "stat", "target": "@ws/sweep" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stat_v["version"], "v2");

    let (st, head_v1) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/sweep@v1" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(head_v1["row_count"], 2);

    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "@ws/sweep@v99" })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, d_auto) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "diff", "target": "@ws/sweep", "on": ["service"] })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_auto["keyed_diff"]["added_keys"], 1);

    let (st, d_two) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "diff",
            "target": "@ws/sweep@v1",
            "right_target": "@ws/sweep@v2",
            "on": ["service"]
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(d_two["row_delta"], 1);

    // Diff error cases: missing right_target, missing left version, missing right version, non-Parquet JSON doc
    for bad_diff in [
        json!({ "action": "diff", "target": "@ws/sweep", "right_target": "@ws/does_not_exist" }),
        json!({ "action": "diff", "target": "@ws/sweep@v99", "right_target": "@ws/sweep@v2" }),
        json!({ "action": "diff", "target": "@ws/sweep@v1", "right_target": "@ws/sweep@v99" }),
        json!({ "action": "diff", "target": "@ws/sweep", "right_target": "@ws/frozen_cfg" }),
    ] {
        let (st, _) = call_json(
            &app_a,
            Method::POST,
            "/api/v1/data/manage",
            Some(bad_diff),
            &[("X-Session-Id", "ses-data")],
        )
        .await;
        assert!(st == StatusCode::BAD_REQUEST || st == StatusCode::NOT_FOUND);
    }

    // Seed synthetic edge-case assets (missing blob+key, remote-only without DP, broken ledger, corrupt parquet)
    let corrupt_blob = store_a.write_managed_blob(b"not_parquet_at_all").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_no_blob_key".into(),
                    uri: "data://shared/edge/no_blob_key".into(),
                    title: "NoBlobKey".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: "etag1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_nbk_1",
                            "version": "v1",
                            "kind": "structured_dataset"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_remote_no_dp".into(),
                    uri: "data://shared/edge/remote_no_dp".into(),
                    title: "RemoteNoDp".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "artifacts/missing.parquet.enc".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: "etag2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_rndp_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "local_blob_sha256": "deadbeef",
                            "blake3": "deadbeef"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_bad_pq".into(),
                    uri: "data://shared/edge/bad_pq".into(),
                    title: "BadPq".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: corrupt_blob.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 18,
                    object_count: 1,
                    etag: "etag3".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_bpq_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "local_blob_sha256": corrupt_blob,
                            "blake3": corrupt_blob,
                            "encrypted": true,
                            "object_key": "custom/pre_enc.parquet.enc"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    for (edge_req, exp_st) in [
        (
            json!({ "action": "get", "target": "data://shared/edge/no_blob_key" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "head", "target": "data://shared/edge/remote_no_dp" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "action": "head", "target": "data://shared/edge/bad_pq" }),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (st, _) = call_json(&app_a, Method::POST, "/api/v1/data/manage", Some(edge_req), &[]).await;
        assert_eq!(st, exp_st);
    }

    // Workstream detail, ws status, and SessionStart banner all expose structured_artifacts!
    let (st, ws_det) = call_json(
        &app_a,
        Method::GET,
        "/api/v1/workstreams/demo-latency",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_det["structured_artifacts"].as_array().unwrap().len(), 4);

    let (st, ws_st) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/workstreams/manage",
        Some(json!({ "action": "status", "slug": "demo-latency" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ws_st["structured_artifacts"].as_array().unwrap().len(), 4);

    let (st, hook_ss) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-data",
            "cwd": repo_str
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_ss["inject_context"]
        .as_str()
        .unwrap()
        .contains("Workstream structured data (4"));

    // 7. Cross-Machine Seamless Upgrade: Configure Data Plane on Replica A -> sweep-push offline artifacts -> hydrate & multi-version SQL on Replica B!
    let remote_dp = tempdir().unwrap();
    let mk_dp_cfg = |enc_tables: bool| {
        let mut c = Config::default();
        c.mounts.insert(
            "personal_storage".into(),
            MountConfig {
                backend: "fs".into(),
                bucket: "personal-bkt".into(),
                access_mode: "read_write".into(),
                ..MountConfig::default()
            },
        );
        c.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_storage".into(),
            root: remote_dp.path().to_string_lossy().to_string().into(),
            mount_sentinel: String::new().into(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: true,
            encrypt_tables: enc_tables,
            max_cache_gb: Some(2),
                    ..Default::default()
        };
        c
    };
    mk_dp_cfg(false).save(home_a.path()).unwrap();

    // Encrypted put without sync.key returns 400; after writing sync.key, encrypted put succeeds!
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/secret_grid",
            "content": "k,v\na,1\n",
            "encrypt": true
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key_bytes, true).unwrap();
    let (st, enc_put) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "@ws/secret_grid",
            "content": "k,v\na,42\n",
            "encrypt": true
        })),
        &[("X-Session-Id", "ses-data")],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(enc_put["storage_backend"], "personal_storage");
    assert_eq!(enc_put["remote_synced"], true);
    let expected_fs_prefix = format!(
        "fs://{}/",
        remote_dp.path().to_string_lossy().trim_end_matches('/')
    );
    let enc_remote_url = enc_put["remote_url"].as_str().unwrap();
    assert!(
        enc_remote_url.starts_with(&expected_fs_prefix),
        "expected fs canonical root URL prefix '{expected_fs_prefix}', got '{enc_remote_url}'"
    );
    assert!(!enc_remote_url.contains("personal-bkt"));

    // Plaintext put with empty-bucket `fs` Data Plane exercises `fs://...` URL + BAD_GATEWAY on write error
    let mut fs_no_bkt = mk_dp_cfg(false);
    fs_no_bkt.mounts.get_mut("personal_storage").unwrap().bucket = String::new();
    fs_no_bkt.save(home_a.path()).unwrap();
    let (st, plain_dp_put) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/plain_dp",
            "content": "k,v\nx,9\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(plain_dp_put["storage_backend"], "personal_storage");

    // Block `artifacts/shared/ops/blocked_dp` with a file so `dp.op.write` fails -> 502 BAD_GATEWAY
    let blocker_parent = remote_dp.path().join("artifacts/shared/ops");
    fs::create_dir_all(&blocker_parent).unwrap();
    fs::write(blocker_parent.join("blocked_dp"), b"not_a_dir").unwrap();
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/ops/blocked_dp",
            "content": "k,v\nx,9\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    fs::remove_file(blocker_parent.join("blocked_dp")).unwrap();

    // Sweep-push with empty-bucket `fs` first (covers `fs://...` in `data_plane.rs` + `pre_enc` encryption!), then restore bucket
    let sweep_fs = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(sweep_fs.tables_pushed >= 4);
    mk_dp_cfg(false).save(home_a.path()).unwrap();

    // Second sweep-push is idempotent (`is_data_plane_uploaded` skips already-uploaded versions!)
    let sweep_rep = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(sweep_rep.tables_pushed, 0);

    // Replicate Control Plane OpLog to fresh Replica B (which has ZERO local managed blobs!)
    let home_b = tempdir().unwrap();
    mk_dp_cfg(false).save(home_b.path()).unwrap();
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    for entry in ops_a {
        // Strip local_blob_sha256 only conceptually? Note Replica B's store/blobs/ is completely empty!
        store_b
            .commit_ops(ActorRef::default(), Some(&entry.scope_id), vec![entry.payload])
            .unwrap();
    }
    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    // Encrypted artifact on Replica B fails closed before sync.key is provisioned, then succeeds after!
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "get", "target": "data://ws/demo-latency/secret_grid" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key_bytes, true).unwrap();
    // Replica B hydrates `@ws/peers` (evolved via `--pk`) directly from Data Plane ZSTD Parquet via SQL!
    let (st, b_peers_sql) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT service, p50, rank, p99 FROM ws_demo_latency_peers ORDER BY service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_peers_sql["rows"][0]["service"], "SVC-A");
    assert_eq!(b_peers_sql["rows"][0]["p50"], 17.2);
    assert_eq!(b_peers_sql["rows"][0]["rank"], 1);
    assert_eq!(b_peers_sql["rows"][0]["p99"], 21.4);

    let (st, b_sec) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "data://ws/demo-latency/secret_grid" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_sec["rows"][0]["v"], 42);

    // Replica B runs unversioned + multi-version SQL JOIN across `ws_demo_sweep`, `ws_demo_sweep_v2`, and `ws_demo_sweep_v1`!
    let (st, b_unver) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT COUNT(*) AS c FROM ws_demo_latency_sweep"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_unver["rows"][0]["c"], 3);

    let (st, b_sql) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "query_sql",
            "sql": "SELECT v2.service, ROUND(v2.p99_ms - v1.p99_ms, 2) AS delta FROM ws_demo_latency_sweep_v2 v2 JOIN ws_demo_latency_sweep_v1 v1 USING (service) ORDER BY v2.service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(b_sql["rows"][0]["delta"], 0.9);

    // Tampered remote unencrypted artifact fails BLAKE3 verification on Replica B
    fs::write(remote_dp.path().join("artifacts/tampered.parquet"), b"corrupted").unwrap();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_tampered_dp".into(),
                uri: "data://shared/edge/tampered_dp".into(),
                title: "Tampered".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "personal_storage".into(),
                remote_prefix: "artifacts/tampered.parquet".into(),
                local_blob_sha256: String::new(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 9,
                object_count: 1,
                etag: "e".repeat(16),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "sql_table": "shared_edge_tampered",
                    "versions": [{
                        "publication_id": "pub_tamp_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "object_key": "artifacts/tampered.parquet",
                        "blake3": "f".repeat(64),
                        "encrypted": false
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({ "action": "head", "target": "data://shared/edge/tampered_dp" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // `--sql` referencing `shared_edge_tampered` fails in `resolve_sources_for_sql_pub` -> 400
    let (st, _) = call_json(
        &app_b,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/edge/derived_from_tampered",
            "sql": "SELECT * FROM shared_edge_tampered"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}
