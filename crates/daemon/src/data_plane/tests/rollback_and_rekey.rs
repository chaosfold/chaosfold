use super::*;

#[tokio::test]
async fn sync_data_plane_handles_same_digest_rollback_parquet_datasets_and_atomic_rekey_preflight() {
    let dp_dir_1 = tempdir().unwrap();
    let dp_dir_2 = tempdir().unwrap();
    let dp_dir_3 = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts
        .insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir_1.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: true,
        encrypt_tables: false,
        sync_todo_images: true,
        todo_image_encryption: TranscriptEncryptionMode::None,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    write_config(home.path(), &cfg);
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store = Store::open(home.path()).unwrap();
    // 1. Same-digest rollback versions (v1=1, v2=2, v3=1) must ALL sync without marker collision
    let b1 = store.write_managed_blob(b"PAR1_val1_PAR1").unwrap();
    let b2 = store.write_managed_blob(b"PAR1_val2_PAR1").unwrap();
    // 2. Managed parquet_dataset (both normal with local_blob_sha256 & legacy with empty local_blob_sha256)
    let pq_plain = b"PAR1_cryst_plain_PAR1";
    let pq_enc = b"PAR1_cryst_enc_PAR1";
    let b_pq_plain = store.write_managed_blob(pq_plain).unwrap();
    let b_pq_enc = store.write_managed_blob(pq_enc).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_rollback".into(),
                    uri: "data://ws/demo/rollback".into(),
                    title: "Rollback".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b1.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 14,
                    object_count: 1,
                    etag: b1[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v3".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "publication_id": "pub_rb_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b1, "blake3": b1, "encrypted": false },
                            { "publication_id": "pub_rb_2", "parent_publication_id": "pub_rb_1", "version": "v2", "kind": "structured_dataset", "local_blob_sha256": b2, "blake3": b2, "encrypted": false },
                            { "publication_id": "pub_rb_3", "parent_publication_id": "pub_rb_2", "version": "v3", "kind": "structured_dataset", "local_blob_sha256": b1, "blake3": b1, "encrypted": false }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pq_plain".into(),
                    uri: "dataset://crystallized/pq_plain".into(),
                    title: "pq_plain".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_pq_plain.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: pq_plain.len() as i64,
                    object_count: 1,
                    etag: b_pq_plain[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_pq_plain",
                        "blake3_hash": b_pq_plain,
                        "encrypted": false,
                        "versions": [{
                            "publication_id": "pub_pq_plain",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "local_blob_sha256": b_pq_plain,
                            "blake3": b_pq_plain,
                            "encrypted": false
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pq_enc".into(),
                    uri: "dataset://crystallized/pq_enc".into(),
                    title: "pq_enc".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_pq_enc.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: pq_enc.len() as i64,
                    object_count: 1,
                    etag: b_pq_enc[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_pq_enc",
                        "blake3_hash": b_pq_enc,
                        "encrypted": true,
                        "versions": [{
                            "publication_id": "pub_pq_enc",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "local_blob_sha256": b_pq_enc,
                            "blake3": b_pq_enc,
                            "encrypted": true
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pq_missing".into(),
                    uri: "dataset://crystallized/pq_missing".into(),
                    title: "pq_missing".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: "deadbeef_missing".into(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "deadbeef".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_pq_missing",
                        "versions": [{
                            "publication_id": "pub_pq_missing",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "local_blob_sha256": "deadbeef_missing",
                            "blake3": "deadbeef_missing",
                            "encrypted": false
                        }]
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
    assert_eq!(r1.tables_pushed, 5); // v1, v2, v3 + pq_plain + pq_enc
    assert_eq!(r1.skipped_missing_blobs, 1); // pq_missing
    assert!(r1.incomplete);
    let rb = store.get_asset("data://ws/demo/rollback").unwrap().unwrap();
    for idx in 0..3 {
        let rk = rb.provenance["versions"][idx]["object_key"].as_str().unwrap();
        assert!(dp_dir_1.path().join(rk).is_file(), "version index {idx} must exist on dp_dir_1");
    }
    // Idempotent re-run skips all 5 already-uploaded objects
    let r1_noop = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1_noop.tables_pushed, 0);
    assert_eq!(r1_noop.skipped_missing_blobs, 1);

    // Switch to fresh dp_dir_2 -> ordinary sync MUST push ALL 3 versions (including v3 sharing v1's blake3!)
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);
    assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 0);
    let r2 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r2.tables_pushed, 5);
    assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 5);
    let rb2 = store.get_asset("data://ws/demo/rollback").unwrap().unwrap();
    for idx in 0..3 {
        let rk1 = rb.provenance["versions"][idx]["object_key"].as_str().unwrap();
        let rk2 = rb2.provenance["versions"][idx]["object_key"].as_str().unwrap();
        assert_ne!(
            rk2, rk1,
            "rollback version index {idx} must allocate a fresh non-reusable remote key on dp_dir_2"
        );
        assert!(
            dp_dir_2.path().join(rk2).is_file(),
            "rollback version index {idx} must be copied to fresh dp_dir_2 despite duplicate blake3"
        );
    }

    // Now add missing local transcript, missing local crystallized table, and missing todo image
    // to test ALL preflight_rekey_completeness categories atomically against fresh dp_dir_3!
    let tx_file = home.path().join("tx_missing.jsonl");
    fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"ephemeral\"}\n").unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_miss"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    let tx_chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    fs::remove_file(store.data_store_dir().join(&tx_chunk.blob_rel_path)).unwrap();

    let missing_img_bf = format!("{}.png", "b".repeat(64));
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_miss_img".into(),
                workstream_id: None,
                title: "Missing img".into(),
                description: String::new(),
                status: "next".into(),
                priority: 2,
                blocker_reason: String::new(),
                due_at: None,
                tags: vec![],
                source: "user".into(),
                attachments: vec![kernel_core::models::TodoAttachment {
                    blob_file: missing_img_bf,
                    filename: "m.png".into(),
                    mime_type: "image/png".into(),
                    byte_size: 12,
                    local_path: String::new(),
                }],
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    let pq_enc_before = store
        .get_asset("dataset://crystallized/pq_enc")
        .unwrap()
        .unwrap();
    cfg.data_plane.root = dp_dir_3.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);
    let r_preflight_abort = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(true),
            sync_todo_images: Some(true),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(r_preflight_abort.incomplete);
    // 3 missing: tx_chunk + pq_missing + missing_img_bf
    assert_eq!(r_preflight_abort.skipped_missing_blobs, 3);
    assert_eq!(r_preflight_abort.transcripts_pushed, 0);
    assert_eq!(r_preflight_abort.tables_pushed, 0);
    assert_eq!(r_preflight_abort.todo_images_pushed, 0);
    assert_eq!(data_plane_status(&store).unwrap().uploaded_objects, 0);
    assert_eq!(
        store
            .get_asset("dataset://crystallized/pq_enc")
            .unwrap()
            .unwrap()
            .remote_prefix,
        pq_enc_before.remote_prefix,
        "failed rekey preflight must leave existing metadata pointers untouched"
    );

    // Fix the missing dataset by replacing its blob with a valid local blob and verify `--rekey`
    // (tables-only) preserves `pq_enc` encryption even when global `encrypt_tables=false`!
    let b_fixed_pq = store.write_managed_blob(b"PAR1_fixed_PAR1").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetDelete {
                    id: "ast_pq_missing".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pq_fixed".into(),
                    uri: "dataset://crystallized/pq_fixed".into(),
                    title: "pq_fixed".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_fixed_pq.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 15,
                    object_count: 1,
                    etag: b_fixed_pq[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_pq_fixed",
                        "blake3_hash": b_fixed_pq,
                        "encrypted": false,
                        "versions": [{
                            "publication_id": "pub_pq_fixed",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "local_blob_sha256": b_fixed_pq,
                            "blake3": b_fixed_pq,
                            "encrypted": false
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    let r_rekey_ok = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!r_rekey_ok.incomplete);
    assert_eq!(r_rekey_ok.skipped_missing_blobs, 0);
    // rollback(3) + pq_plain + pq_enc + pq_fixed = 6
    assert_eq!(r_rekey_ok.tables_pushed, 6);
    let pq_enc_after = store
        .get_asset("dataset://crystallized/pq_enc")
        .unwrap()
        .unwrap();
    assert_eq!(pq_enc_after.provenance["encrypted"], json!(true));
    assert!(pq_enc_after.remote_prefix.ends_with(".parquet.enc"));
    assert_eq!(pq_enc_after.local_blob_sha256, b_pq_enc);
    let enc_disk = fs::read(dp_dir_3.path().join(&pq_enc_after.remote_prefix)).unwrap();
    assert!(!enc_disk.starts_with(b"PAR1"));
    assert_eq!(
        decrypt_segment(&key, &pq_enc_after.remote_prefix, &enc_disk).unwrap(),
        pq_enc
    );
}

