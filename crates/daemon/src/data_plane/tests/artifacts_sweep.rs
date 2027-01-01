use super::*;

#[tokio::test]
async fn sync_data_plane_sweeps_local_structured_artifacts() {
    let dp_dir = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts
        .insert("m_data".into(), mk_mount("fs", "data-bkt", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_data".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: true,
        encrypt_tables: false,
        sync_todo_images: true,
        todo_image_encryption: TranscriptEncryptionMode::None,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    write_config(home.path(), &cfg);
    let k = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &k, true).unwrap();

    let store = Store::open(home.path()).unwrap();
    let b_v1 = store.write_managed_blob(b"PAR1v1").unwrap();
    let b_v2 = store.write_managed_blob(b"PAR1v2").unwrap();
    let b_json = store.write_managed_blob(b"{\"ok\":true}").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_ext".into(),
                    uri: "file:///tmp/ext.csv".into(),
                    title: "Ext".into(),
                    description: String::new(),
                    kind: "csv".into(),
                    storage_mode: "external".into(),
                    source_url: String::new(),
                    mount_name: "local_fs".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 0,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({"versions": []}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_no_v".into(),
                    uri: "data://ws/demo/no_vers".into(),
                    title: "NoVers".into(),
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
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({"versions": []}),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_ds".into(),
                    uri: "data://ws/demo/sweep".into(),
                    title: "Sweep".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_v2.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 6,
                    object_count: 1,
                    etag: b_v2[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "publication_id": "pub_sw_0", "version": "v0", "kind": "structured_dataset", "local_blob_sha256": "missing_blob" },
                            { "publication_id": "pub_sw_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b_v1, "blake3": b_v1, "encrypted": true, "object_key": "custom/v1.parquet.enc" },
                            { "publication_id": "pub_sw_2", "version": "v2", "kind": "structured_dataset", "local_blob_sha256": b_v2, "blake3": b_v2, "encrypted": false }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.tables_pushed, 2);
    assert_eq!(r1.skipped_missing_blobs, 1);
    assert!(
        !dp_dir.path().join("custom/v1.parquet.enc").exists(),
        "stale non-conforming object_key must not be written back to old prefix"
    );
    let refreshed_ds = store.get_asset("data://ws/demo/sweep").unwrap().unwrap();
    assert!(refreshed_ds.remote_prefix.starts_with("artifacts/ws/demo/sweep/"));

    // Immediate second sync on the same destination is an idempotent no-op for uploaded versions
    let r_noop = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_noop.tables_pushed, 0);

    // Changing bucket identity triggers destination-scoped re-upload of existing versions alongside
    // empty-bucket `fs://` URL on `structured_json` and reusing a conforming `artifacts/...` object_key.
    cfg.mounts.get_mut("m_data").unwrap().bucket = String::new();
    write_config(home.path(), &cfg);
    let b_conf = store.write_managed_blob(b"PAR1conf").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_jdoc".into(),
                    uri: "data://ws/demo/cfg_doc".into(),
                    title: "CfgDoc".into(),
                    description: String::new(),
                    kind: "structured_json".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_json.clone(),
                    mime_type: "application/json".into(),
                    byte_size: 11,
                    object_count: 1,
                    etag: b_json[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{ "publication_id": "pub_jdoc_1", "version": "v1", "kind": "structured_json", "local_blob_sha256": b_json }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_conf".into(),
                    uri: "data://ws/demo/conforming".into(),
                    title: "Conforming".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_conf.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 8,
                    object_count: 1,
                    etag: b_conf[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{
                            "publication_id": "pub_conf_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "local_blob_sha256": b_conf,
                            "blake3": b_conf,
                            "object_key": "artifacts/ws/demo/conforming/v1-kept.parquet"
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    let r2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r2.tables_pushed, 2);
    // Axiom 7 (P1-12): a missing remote pointer must NOT be overwritten in-place; background sync
    // uploads to a fresh non-reusable key and patches the asset pointer.
    let conf = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
    assert!(conf.remote_prefix.starts_with("artifacts/ws/demo/conforming/v1-"));
    assert_ne!(conf.remote_prefix, "artifacts/ws/demo/conforming/v1-kept.parquet");
    assert!(dp_dir.path().join(&conf.remote_prefix).is_file());
    // Deleting the remote object must be detected via live stat() even with local upload markers,
    // triggering a re-upload under a fresh key.
    let prev_conf_key = conf.remote_prefix.clone();
    fs::remove_file(dp_dir.path().join(&prev_conf_key)).unwrap();
    let r2_heal = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r2_heal.tables_pushed, 1);
    let conf_healed = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
    assert_ne!(conf_healed.remote_prefix, prev_conf_key);
    assert!(dp_dir.path().join(&conf_healed.remote_prefix).is_file());

    // Add todo images, sync once, then run `--rekey` against a fresh Data Plane root
    // with encryption enabled to verify rekey re-pushes artifacts + todo images cleanly.
    let (img_blob, _) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\nrekey", "png")
        .unwrap();
    // Attach `img_blob` to two todos to exercise preflight present-file & duplicate-blob dedup
    let mk_img_todo = |id: &str| OpPayload::TodoUpsert {
        id: id.into(),
        workstream_id: None,
        title: id.into(),
        description: String::new(),
        status: "next".into(),
        priority: 2,
        blocker_reason: String::new(),
        due_at: None,
        tags: vec![],
        source: "user".into(),
        attachments: vec![kernel_core::models::TodoAttachment {
            blob_file: img_blob.clone(),
            filename: "r.png".into(),
            mime_type: "image/png".into(),
            byte_size: 13,
            local_path: String::new(),
        }],
        timestamp: now_utc_rfc3339(),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_img_todo("tod_rekey_img_1"), mk_img_todo("tod_rekey_img_2")],
        )
        .unwrap();
    let r_pre = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_pre.tables_pushed, 0);
    assert_eq!(r_pre.todo_images_pushed, 1);

    let dp_dir_new = tempdir().unwrap();
    cfg.data_plane.root = dp_dir_new.path().to_string_lossy().to_string().into();
    cfg.data_plane.encrypt_tables = true;
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    write_config(home.path(), &cfg);
    let conf_before = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
    // Atomic rekey preflight: because `ast_ds` still has `v0` with `missing_blob`,
    // `--rekey` MUST abort before writing anything or mutating any Control Plane metadata!
    let r_abort = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(true),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(r_abort.tables_pushed, 0);
    assert_eq!(r_abort.todo_images_pushed, 0);
    assert_eq!(r_abort.skipped_missing_blobs, 1);
    assert!(r_abort.incomplete);
    let k_fp = kernel_sync::crypto::key_fingerprint(&k);
    assert!(!dp_dir_new
        .path()
        .join(format!("todo_images/{}.{}.enc", img_blob, k_fp))
        .exists());
    let conf_after_abort = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
    assert_eq!(conf_after_abort.remote_prefix, conf_before.remote_prefix);
    assert_eq!(
        data_plane_status(&store).unwrap().uploaded_objects,
        0,
        "destination-scoped status count must be 0 for untouched fresh target"
    );

    // Once the missing `v0` blob is present on disk, `--rekey` completes cleanly!
    let b_v0 = store.write_managed_blob(b"PAR1v0").unwrap();
    let mut fixed_ds = store.get_asset("data://ws/demo/sweep").unwrap().unwrap();
    fixed_ds.provenance["versions"][0]["local_blob_sha256"] = json!(b_v0);
    fixed_ds.provenance["versions"][0]["blake3"] = json!(b_v0);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: fixed_ds.id,
                uri: fixed_ds.uri,
                title: fixed_ds.title,
                description: fixed_ds.description,
                kind: fixed_ds.kind,
                storage_mode: fixed_ds.storage_mode,
                source_url: fixed_ds.source_url,
                mount_name: fixed_ds.mount_name,
                remote_prefix: fixed_ds.remote_prefix,
                local_blob_sha256: fixed_ds.local_blob_sha256,
                mime_type: fixed_ds.mime_type,
                byte_size: fixed_ds.byte_size,
                object_count: fixed_ds.object_count,
                etag: fixed_ds.etag,
                schema: fixed_ds.schema,
                descriptor: fixed_ds.descriptor,
                current_version: fixed_ds.current_version,
                tags: fixed_ds.tags,
                derived_from: fixed_ds.derived_from,
                provenance: fixed_ds.provenance,
                verification_status: fixed_ds.verification_status,
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    let r_rekey = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(true),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(r_rekey.tables_pushed, 5);
    assert_eq!(r_rekey.todo_images_pushed, 1);
    assert_eq!(r_rekey.skipped_missing_blobs, 0);
    assert!(!r_rekey.incomplete);
    assert!(dp_dir_new
        .path()
        .join(format!("todo_images/{}.{}.enc", img_blob, k_fp))
        .is_file());
    let rekeyed_conf = store.get_asset("data://ws/demo/conforming").unwrap().unwrap();
    assert!(rekeyed_conf.remote_prefix.ends_with(".parquet.enc"));
    assert!(dp_dir_new.path().join(&rekeyed_conf.remote_prefix).is_file());
    assert_eq!(
        data_plane_status(&store).unwrap().uploaded_objects,
        6,
        "destination-scoped status count must reflect only objects uploaded to current target"
    );
}

