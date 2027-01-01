use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn contract_cross_replica_zero_local_blobs_full_ui_parity_and_edge_branches() {
    use kernel_core::config::{
        Config, DataPlaneConfig, MountConfig, SyncEncryptionMode, TranscriptEncryptionMode,
    };
    use kernel_core::models::{now_utc_rfc3339, AssetDescriptor};
    use kernel_core::ops::{ActorRef, OpPayload};
    use kernel_daemon::data_plane::{sync_data_plane, DataPlaneSyncRequest};
    use kernel_store::OpLogManager;
    use kernel_sync::crypto::{generate_key_bytes, resolve_key_path, write_key_file};

    let home_a = tempdir().unwrap();
    let remote_dp = tempdir().unwrap();

    let make_dp_cfg = |tx_enc: TranscriptEncryptionMode, tbl_enc: bool, dp_enabled: bool| {
        let mut cfg = Config::default();
        if dp_enabled {
            cfg.mounts.insert(
                "personal_storage".into(),
                MountConfig {
                    backend: "fs".into(),
                    access_mode: "read_write".into(),
                    ..MountConfig::default()
                },
            );
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "personal_storage".into(),
                root: remote_dp.path().to_string_lossy().to_string().into(),
                mount_sentinel: String::new().into(),
                share_sync_opendal: false,
                sync_transcripts: true,
                transcript_encryption: tx_enc,
                sync_tables: true,
                encrypt_tables: tbl_enc,
                max_cache_gb: Some(2),
                            ..Default::default()
            };
        }
        cfg.sync.encryption = SyncEncryptionMode::XChaCha20Poly1305;
        cfg
    };

    let key_bytes = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key_bytes, true).unwrap();
    make_dp_cfg(TranscriptEncryptionMode::XChaCha20Poly1305, false, true)
        .save(home_a.path())
        .unwrap();

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let rep_a_id = store_a.replica().replica_id;
    let state_a = AppState::new(store_a.clone(), 0).unwrap();
    let app_a = build_router(state_a.clone(), false);

    // 1. Author `data://shared/inventory/demo_inventory_latest` (Parquet) + `data://shared/inventory/config.json` (JSON doc) on Replica A
    let now_str = now_utc_rfc3339();
    let (st, put_inventory) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_inventory_latest",
            "format": "csv",
            "content": "service,replicas,base_ms\nSVC-A,100,120.0\nSVC-B,200,45.5\n"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let inventory_id = put_inventory["asset_id"].as_str().unwrap().to_string();

    let (st, _put_telemetry) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/demo_telemetry",
            "format": "csv",
            "content": format!("service,p99_ms,metric_ts\nSVC-A,125.0,{0}\nSVC-B,46.0,{0}\n", now_str)
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    let (st, put_jdoc) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/data/manage",
        Some(json!({
            "action": "put",
            "target": "data://shared/inventory/config_doc",
            "format": "json-doc",
            "content": "{\"threshold_band\":0.05}"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let jdoc_id = put_jdoc["asset_id"].as_str().unwrap().to_string();

    // 2. Materialize `dataset://crystallized/demo_summary` (`fs://...` Data Plane Parquet)
    let (st, mat_sum) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/query",
        Some(json!({
            "action": "materialize",
            "slug": "demo_summary",
            "sql": "SELECT service, replicas FROM shared_inventory_demo_inventory_latest ORDER BY service ASC"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let cryst_ds_id = mat_sum["asset_id"].as_str().unwrap().to_string();

    // 3. Create active `chaosfold view` joining `demo_inventory_latest` + `demo_telemetry`
    let view_spec = json!({
        "schema_v": 1,
        "inputs": {
            "inventory": "data://shared/inventory/demo_inventory_latest",
            "telemetry": "data://shared/inventory/demo_telemetry"
        },
        "queries": {
            "main": {
                "sql": "SELECT h.service, h.replicas, q.p99_ms FROM inventory h LEFT JOIN telemetry q ON h.service = q.service",
                "base_coverage": { "input": "inventory" },
                "assertions": [
                    { "id": "pos_ms", "severity": "error", "rule": { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE p99_ms IS NULL OR p99_ms <= 0", "op": "==", "value": 0 } }
                ]
            }
        },
        "blocks": [
            { "id": "b1", "type": "assertion_banner", "query": "main" },
            { "id": "t1", "type": "data_table", "query": "main", "row_key": ["service"], "columns": [{ "key": "service", "label": "Service" }, { "key": "p99_ms", "label": "P99 Latency" }] }
        ]
    });
    let (st, _) = call_json(
        &app_a,
        Method::POST,
        "/api/v1/views/manage",
        Some(json!({
            "action": "put",
            "target": "view://shared/inventory/inventory_monitor",
            "content": view_spec.to_string()
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);

    // 4. Ingest 2 transcript sessions (one with missing local `.zst` to test resilient push)
    let tx_file_ok = home_a.path().join("tx_ok.jsonl");
    fs::write(
        &tx_file_ok,
        "{\"role\":\"user\",\"content\":\"Check demo inventory\"}\n{\"role\":\"assistant\",\"content\":\"7 rows verified\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file_ok, host_hint: "generic", session_id_override: Some("ses_tx_ok"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();

    let tx_file_gone = home_a.path().join("tx_gone.jsonl");
    fs::write(
        &tx_file_gone,
        "{\"role\":\"user\",\"content\":\"Ephemeral local chunk\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file_gone, host_hint: "generic", session_id_override: Some("ses_tx_gone"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    for ch in store_a.list_transcript_chunks_for_sync().unwrap() {
        if ch.session_id == "ses_tx_gone" {
            let _ = fs::remove_file(store_a.data_store_dir().join(&ch.blob_rel_path));
        }
    }

    // `sync_data_plane` skips the missing `ses_tx_gone` chunk without aborting, pushing `ses_tx_ok`!
    let dp_rep_1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(dp_rep_1
        .notes
        .iter()
        .any(|n| n.contains("missing on disk; skipped push")));
    assert_eq!(dp_rep_1.transcripts_pushed, 1);

    // Also push a plaintext transcript session `ses_tx_plain` while keeping `encrypt_tables=false`
    make_dp_cfg(TranscriptEncryptionMode::None, false, true)
        .save(home_a.path())
        .unwrap();

    let tx_file_plain = home_a.path().join("tx_plain.jsonl");
    fs::write(
        &tx_file_plain,
        "{\"role\":\"user\",\"content\":\"Plaintext transcript turn\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file_plain, host_hint: "generic", session_id_override: Some("ses_tx_plain"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    let dp_rep_2 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    // Both `ses_tx_plain` and `ses_tx_ok` are uploaded under the newly configured `.jsonl.zst` encoding
    assert_eq!(dp_rep_2.transcripts_pushed, 2);

    // Seed unsynced managed assets (from Replica A with label, Replica A without label, and local missing) + Replica-A-only `local_fs` file
    let only_on_a = home_a.path().join("only_on_a.csv");
    fs::write(&only_on_a, "c1\n1\n").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_unsynced_labeled".into(),
                    uri: "asset://managed/unsynced-labeled".into(),
                    title: "Unsynced Labeled".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "deadbeef".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id, "source_device_label": "Node-A" }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_unsynced_nolabel".into(),
                    uri: "asset://managed/unsynced-nolabel".into(),
                    title: "Unsynced NoLabel".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "beadfeed".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_local_fs_a".into(),
                    uri: "asset://local/only-on-a".into(),
                    title: "Only On A".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: format!("file://{}", only_on_a.display()),
                    mount_name: "local_fs".into(),
                    remote_prefix: only_on_a.to_string_lossy().to_string(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 5,
                    object_count: 1,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({ "source_replica_id": rep_a_id }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
            ],
        )
        .unwrap();

    // 5. Replicate ONLY Control Plane OpLog to fresh Replica B (ZERO `store/blobs/`, ZERO `cache/`)
    let home_b = tempdir().unwrap();
    make_dp_cfg(TranscriptEncryptionMode::Unset, false, true)
        .save(home_b.path())
        .unwrap();
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    for env in ops_a {
        store_b
            .commit_ops(ActorRef::default(), Some(&env.scope_id), vec![env.payload])
            .unwrap();
    }
    // Also insert a same-replica missing managed asset + broken crystallized table keys to cover all diagnostic arms
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_same_rep_missing".into(),
                    uri: "asset://managed/same-rep-missing".into(),
                    title: "Missing Local".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "cafebabe".repeat(8),
                    mime_type: String::new(),
                    byte_size: 4,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_missing".into(),
                    uri: "dataset://crystallized/missing_remote".into(),
                    title: "missing_remote".into(),
                    description: String::new(),
                    kind: "crystallized_parquet".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://gone/no_such.parquet".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "crystallized/no_such.parquet".into(),
                    local_blob_sha256: "11112222".repeat(8),
                    mime_type: String::new(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_csv".into(),
                    uri: "asset://dp/extra_csv".into(),
                    title: "extra_csv".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://dp/extra/notes.csv".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "extra/notes.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 8,
                    object_count: 1,
                    etag: "ecsv".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_fs_bin".into(),
                    uri: "asset://dp/extra_bin".into(),
                    title: "extra_bin".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "fs://dp/extra/raw.dat".into(),
                    mount_name: "personal_storage".into(),
                    remote_prefix: "extra/raw.dat".into(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 4,
                    object_count: 1,
                    etag: "ebin".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_fs_bin_1",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "object_key": "extra/raw.dat",
                            "source_url": "fs://dp/extra/raw.dat",
                            "mount_name": "personal_storage",
                            "blake3": blake3::hash(&[0xff, 0x00, 0xfe, 0x01]).to_hex().to_string()
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_str.clone(),
                },
            ],
        )
        .unwrap();
    fs::create_dir_all(remote_dp.path().join("extra")).unwrap();
    fs::write(remote_dp.path().join("extra/notes.csv"), "a,b\n1,2\n").unwrap();
    fs::write(remote_dp.path().join("extra/raw.dat"), [0xff, 0x00, 0xfe, 0x01]).unwrap();

    // Remove `mime_type` on `jdoc` in Replica B to also exercise `.json` fallback_mime_for_path
    let mut jdoc_no_mime = store_b.get_asset(&jdoc_id).unwrap().unwrap();
    jdoc_no_mime.mime_type = String::new();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some(&jdoc_no_mime.scope_id),
            vec![OpPayload::AssetUpsert {
                id: jdoc_no_mime.id,
                uri: jdoc_no_mime.uri,
                title: jdoc_no_mime.title,
                description: jdoc_no_mime.description,
                kind: jdoc_no_mime.kind,
                storage_mode: jdoc_no_mime.storage_mode,
                source_url: jdoc_no_mime.source_url,
                mount_name: jdoc_no_mime.mount_name,
                remote_prefix: jdoc_no_mime.remote_prefix,
                local_blob_sha256: jdoc_no_mime.local_blob_sha256,
                mime_type: String::new(),
                byte_size: jdoc_no_mime.byte_size,
                object_count: jdoc_no_mime.object_count,
                etag: jdoc_no_mime.etag,
                schema: jdoc_no_mime.schema,
                descriptor: jdoc_no_mime.descriptor,
                current_version: jdoc_no_mime.current_version,
                tags: jdoc_no_mime.tags,
                derived_from: jdoc_no_mime.derived_from,
                provenance: jdoc_no_mime.provenance,
                verification_status: jdoc_no_mime.verification_status,
                timestamp: now_str.clone(),
            }],
        )
        .unwrap();

    let state_b = AppState::new(store_b.clone(), 0).unwrap();
    let app_b = build_router(state_b.clone(), false);

    crate::cross_replica_hydration_contracts::run_cross_replica_hydration(
        &app_b, &store_b, &home_b, &remote_dp, &key_bytes, &now_str,
        &inventory_id, &jdoc_id, &cryst_ds_id,
        &make_dp_cfg,
    ).await;
}
