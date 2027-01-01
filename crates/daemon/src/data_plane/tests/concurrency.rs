use super::*;

#[tokio::test]
async fn data_plane_sweep_patch_preserves_concurrent_v2_and_skips_stale_or_missing_assets() {
    let dp_dir = tempdir().unwrap();
    let home = tempdir().unwrap();

    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane.mode = "opendal".into();
    cfg.data_plane.mount_name = "m_fs".into();
    cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string().into();
    cfg.data_plane.sync_transcripts = false;
    cfg.data_plane.sync_tables = true;
    cfg.data_plane.encrypt_tables = false;
    write_config(home.path(), &cfg);

    let store = Arc::new(Store::open(home.path()).unwrap());
    let dp = resolve_ready_data_plane(&store).unwrap();

    let b1 = blake3::hash(b"v1-bytes").to_hex().to_string();
    let b2 = blake3::hash(b"v2-bytes").to_hex().to_string();
    let b1_path = store.managed_blob_path(&b1);
    fs::create_dir_all(b1_path.parent().unwrap()).unwrap();
    fs::write(&b1_path, b"v1-bytes").unwrap();
    let b2_path = store.managed_blob_path(&b2);
    fs::create_dir_all(b2_path.parent().unwrap()).unwrap();
    fs::write(&b2_path, b"v2-bytes").unwrap();

    // Simulate `data put` committing v2 AFTER background sweep already read v1 and uploaded v1's blob
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_race".into(),
                uri: "data://ws/demo/race_tbl".into(),
                title: "RaceTbl".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: b2.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 8,
                object_count: 1,
                etag: b2[..16].to_string(),
                schema: json!({"v": 2}),
                descriptor: AssetDescriptor::default(),
                current_version: "v2".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [
                        { "publication_id": "pub_race_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b1, "blake3": b1 },
                        { "publication_id": "pub_race_2", "parent_publication_id": "pub_race_1", "version": "v2", "kind": "structured_dataset", "local_blob_sha256": b2, "blake3": b2 }
                    ]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    let v1_patch = PendingArtifactPatch {
        uri: "data://ws/demo/race_tbl".into(),
        versions: vec![PendingArtifactVersionPatch {
            publication_id: String::new(),
            ver_tag: "v1".into(),
            blake3: b1.clone(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            remote_key: "artifacts/ws/demo/race_tbl/v1-obj.parquet".into(),
            encrypted: false,
        }],
    };
    let (scope, _rev, op) = build_fresh_artifact_patch_op(&store, &dp, &v1_patch)
        .unwrap()
        .op
        .expect("must emit patch op");
    store.commit_ops(ActorRef::default(), Some(&scope), vec![op]).unwrap();
    let after = store.get_asset("data://ws/demo/race_tbl").unwrap().unwrap();
    // v2 MUST NOT be rolled back to v1!
    assert_eq!(after.current_version, "v2");
    assert_eq!(after.local_blob_sha256, b2);
    assert_eq!(after.etag, b2[..16]);
    // v1's object_key MUST still be backfilled cleanly inside provenance.versions
    let vers = after.provenance["versions"].as_array().unwrap();
    assert_eq!(vers[0]["object_key"], "artifacts/ws/demo/race_tbl/v1-obj.parquet");
    assert!(vers[1].get("object_key").is_none());

    // Edge cases returning Ok(None): missing asset, asset without versions array, mismatched blake3
    assert!(build_fresh_artifact_patch_op(
        &store,
        &dp,
        &PendingArtifactPatch {
            uri: "data://ws/demo/deleted".into(),
            versions: vec![],
        },
    )
    .unwrap()
    .op
    .is_none());
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_novers".into(),
                uri: "data://ws/demo/no_vers".into(),
                title: "NoVers".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: b1.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 8,
                object_count: 1,
                etag: b1[..16].to_string(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    assert!(build_fresh_artifact_patch_op(
        &store,
        &dp,
        &PendingArtifactPatch {
            uri: "data://ws/demo/no_vers".into(),
            versions: vec![],
        },
    )
    .unwrap()
    .op
    .is_none());
    assert!(build_fresh_artifact_patch_op(
        &store,
        &dp,
        &PendingArtifactPatch {
            uri: "data://ws/demo/race_tbl".into(),
            versions: vec![PendingArtifactVersionPatch {
                publication_id: String::new(),
                ver_tag: "v1".into(),
                blake3: "deadbeef".into(),
                planned_prev_key: String::new(),
                planned_prev_encrypted: false,
                remote_key: "x".into(),
                encrypted: false,
            }],
        },
    )
    .unwrap()
    .op
    .is_none());

    // End-to-end sync through DataPlaneRuntime::new_with_commit_lock exercises commit_lock Some(lk)
    let rt = DataPlaneRuntime::new_with_commit_lock(Arc::new(AsyncMutex::new(())));
    let rep = rt
        .sync(
            store.clone(),
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(true),
                sync_todo_images: Some(false),
                rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
            },
        )
        .await
        .unwrap();
    assert!(rep.tables_pushed >= 1);
}

#[test]
fn wave1a_artifact_patch_guards_head_blake3_alignment() {
    let dp_dir = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane.mode = "opendal".into();
    cfg.data_plane.mount_name = "m_fs".into();
    cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dp = resolve_ready_data_plane(&store).unwrap();
    let uri = "data://shared/demo-lab/head_guard".to_string();

    // Asset head is at v1 with latest_blake3 = hash_new, while versions[] retains an older hash_old entry
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_head_guard".into(),
                uri: uri.clone(),
                title: "head_guard".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "fs:///live/head.parquet".into(),
                mount_name: "m_fs".into(),
                remote_prefix: "artifacts/shared/demo-lab/head_guard/v1-live.parquet".into(),
                local_blob_sha256: "hash_new".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 64,
                object_count: 1,
                etag: "hash_new".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_live",
                    "latest_blake3": "hash_new",
                    "encrypted": false,
                    "versions": [
                        {
                            "publication_id": "pub_old",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "blake3": "hash_old",
                            "local_blob_sha256": "hash_old",
                            "object_key": "",
                            "hlc_sort": "0001700000001000-00000000-ra",
                            "op_id": "op_old",
                            "replica_id": "ra"
                        },
                        {
                            "publication_id": "pub_live",
                            "parent_publication_id": "pub_old",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "blake3": "hash_new",
                            "local_blob_sha256": "hash_new",
                            "object_key": "artifacts/shared/demo-lab/head_guard/v1-live.parquet",
                            "source_url": "fs:///live/head.parquet",
                            "mount_name": "m_fs",
                            "encrypted": false
                        }
                    ]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // A stale upload patch for (v1, hash_old) may update the matching version entry,
    // but MUST NOT overwrite top-level head remote_prefix/source_url when head latest_blake3 != hash_old!
    let patch = PendingArtifactPatch {
        uri: uri.clone(),
        versions: vec![PendingArtifactVersionPatch {
            publication_id: String::new(),
            ver_tag: "v1".into(),
            blake3: "hash_old".into(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            remote_key: "artifacts/shared/demo-lab/head_guard/v1-stale.parquet".into(),
            encrypted: true,
        }],
    };
    let (_, _, op) = build_fresh_artifact_patch_op(&store, &dp, &patch)
        .unwrap()
        .op
        .expect("matching version patch");
    if let OpPayload::AssetUpsert {
        remote_prefix,
        source_url,
        provenance,
        ..
    } = op
    {
        assert_eq!(remote_prefix, "artifacts/shared/demo-lab/head_guard/v1-live.parquet");
        assert_eq!(source_url, "fs:///live/head.parquet");
        assert_eq!(provenance["encrypted"], json!(false));
        assert_eq!(
            provenance["versions"][0]["object_key"],
            json!("artifacts/shared/demo-lab/head_guard/v1-stale.parquet")
        );
    } else {
        panic!("expected AssetUpsert");
    }

    // P1-13: Stale plaintext background patch MUST NOT downgrade a concurrent same-content encrypted upload!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_enc_upgrade".into(),
                uri: "data://shared/demo-lab/enc_upgrade".into(),
                title: "enc_upgrade".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "fs:///live/v1-enc.parquet.enc".into(),
                mount_name: "m_fs".into(),
                remote_prefix: "artifacts/shared/demo-lab/enc_upgrade/v1-enc.parquet.enc".into(),
                local_blob_sha256: "hash_same".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 64,
                object_count: 1,
                etag: "hash_same".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "latest_blake3": "hash_same",
                    "encrypted": true,
                    "versions": [{
                        "publication_id": "pub_enc_1",
                        "version": "v1",
                        "kind": "structured_dataset",
                        "blake3": "hash_same",
                        "local_blob_sha256": "hash_same",
                        "object_key": "artifacts/shared/demo-lab/enc_upgrade/v1-enc.parquet.enc",
                        "encrypted": true
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    let stale_plain_patch = PendingArtifactPatch {
        uri: "data://shared/demo-lab/enc_upgrade".into(),
        versions: vec![PendingArtifactVersionPatch {
            publication_id: String::new(),
            ver_tag: "v1".into(),
            blake3: "hash_same".into(),
            planned_prev_key: String::new(),
            planned_prev_encrypted: false,
            remote_key: "artifacts/shared/demo-lab/enc_upgrade/v1-plain.parquet".into(),
            encrypted: false,
        }],
    };
    assert!(
        build_fresh_artifact_patch_op(&store, &dp, &stale_plain_patch)
            .unwrap()
            .op
            .is_none(),
        "stale plaintext sweep MUST NOT overwrite concurrent encrypted foreground upload"
    );
    // P1-07: skipped stale patch count is accurately surfaced so rekey reports `incomplete = true`
    let skipped_out = build_fresh_artifact_patch_op(&store, &dp, &stale_plain_patch).unwrap();
    assert_eq!(skipped_out.skipped, 1);
}
