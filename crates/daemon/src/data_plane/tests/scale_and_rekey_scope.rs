use super::*;

#[tokio::test]
async fn sync_data_plane_enumerates_beyond_500_active_assets() {
    let dp_dir = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts
        .insert("m_big".into(), mk_mount("fs", "big-bkt", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_big".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: true,
        encrypt_tables: false,
        max_cache_gb: Some(2),
            ..Default::default()
    };
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let oldest_blob = store.write_managed_blob(b"PAR1oldest501").unwrap();
    let mut ops = Vec::with_capacity(505);
    ops.push(OpPayload::AssetUpsert {
        id: "ast_oldest_501".into(),
        uri: "data://ws/demo/oldest_501".into(),
        title: "Oldest501".into(),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: "managed_local".into(),
        remote_prefix: String::new(),
        local_blob_sha256: oldest_blob.clone(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 13,
        object_count: 1,
        etag: oldest_blob[..16].to_string(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "versions": [{ "publication_id": "pub_old_501", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": oldest_blob, "blake3": oldest_blob }]
        }),
        verification_status: "verified".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
    });
    for i in 0..505 {
        ops.push(OpPayload::AssetUpsert {
            id: format!("ast_pad_{:04}", i),
            uri: format!("file:///tmp/pad_{:04}.csv", i),
            title: format!("Pad {}", i),
            description: String::new(),
            kind: "csv".into(),
            storage_mode: "external".into(),
            source_url: format!("file:///tmp/pad_{:04}.csv", i),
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
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: format!("2026-06-01T00:{:02}:{:02}Z", i / 60, i % 60),
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), ops)
        .unwrap();
    assert_eq!(store.list_all_active_assets().unwrap().len(), 506);

    let rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep.tables_pushed, 1);
    assert!(!rep.incomplete);
    let synced = store.get_asset("data://ws/demo/oldest_501").unwrap().unwrap();
    assert!(dp_dir.path().join(&synced.remote_prefix).is_file());
}

#[tokio::test]
async fn sync_data_plane_rekey_preserves_per_version_encryption_and_destination_scope() {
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
    let tx_file = home.path().join("tx.jsonl");
    fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"hello dp\"}\n").unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_dest"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    // Seed 2 per-version encrypted artifacts + 1 plaintext artifact while global encrypt_tables=false
    let p_v1 = b"PAR1_v1_secret_PAR1";
    let p_v2 = b"PAR1_v2_secret_PAR1";
    let p_plain = b"PAR1_plain_PAR1";
    let b_v1 = store.write_managed_blob(p_v1).unwrap();
    let b_v2 = store.write_managed_blob(p_v2).unwrap();
    let b_plain = store.write_managed_blob(p_plain).unwrap();
    let (img1, _) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\nimg1", "png")
        .unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_enc_vers".into(),
                    uri: "data://ws/demo/enc_vers".into(),
                    title: "EncVers".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_v2.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_v2.len() as i64,
                    object_count: 1,
                    etag: b_v2[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [
                            { "publication_id": "pub_ev_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b_v1, "blake3": b_v1, "encrypted": true },
                            { "publication_id": "pub_ev_2", "parent_publication_id": "pub_ev_1", "version": "v2", "kind": "structured_dataset", "local_blob_sha256": b_v2, "blake3": b_v2, "encrypted": true }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_dest_img1".into(),
                    workstream_id: None,
                    title: "Attached image for dest scope".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![kernel_core::models::TodoAttachment {
                        blob_file: img1.clone(),
                        filename: "img1.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: 12,
                        local_path: String::new(),
                    }],
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // First push to dp_dir_1 with encrypt_tables=true so enc_vers are encrypted on dp_dir_1
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);
    let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.transcripts_pushed, 1);
    assert_eq!(r1.tables_pushed, 2); // enc_vers(v1,v2)
    assert_eq!(r1.todo_images_pushed, 1);
    assert!(!r1.incomplete);

    // Switch to fresh fs target dp_dir_2 -> ORDINARY sync (rekey=false)
    // MUST upload everything to dp_dir_2 (destination-scoped markers) instead of silently skipping!
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string().into();
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);
    let r_switch = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_switch.transcripts_pushed, 1);
    assert_eq!(r_switch.tables_pushed, 2);
    assert_eq!(r_switch.todo_images_pushed, 1);
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    assert!(dp_dir_2
        .path()
        .join(format!("todo_images/{}.{}.enc", img1, key_fp))
        .is_file());

    // Now add a plaintext artifact while encrypt_tables=false, and force `--rekey` to fresh dp_dir_3:
    // Previously encrypted artifact versions (v1, v2) AND encrypted enc_tbl MUST stay encrypted,
    // while the plaintext artifact stays plaintext until encrypt_tables=true!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_plain_ver".into(),
                uri: "data://ws/demo/plain_ver".into(),
                title: "PlainVer".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: b_plain.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: p_plain.len() as i64,
                object_count: 1,
                etag: b_plain[..16].to_string(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "versions": [
                        { "publication_id": "pub_pv_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b_plain, "blake3": b_plain, "encrypted": false }
                    ]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();
    cfg.data_plane.root = dp_dir_3.path().to_string_lossy().to_string().into();
    cfg.data_plane.encrypt_tables = false;
    write_config(home.path(), &cfg);
    // First verify missing sync.key fails closed (never panics or downgrades!)
    fs::remove_file(resolve_key_path(home.path(), &"sync.key".into()).unwrap()).unwrap();
    assert!(sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .is_err());

    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    let r_rekey = sync_data_plane(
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
    assert_eq!(r_rekey.tables_pushed, 3);
    assert_eq!(r_rekey.todo_images_pushed, 0);
    assert!(!r_rekey.incomplete);

    let enc_ast = store.get_asset("data://ws/demo/enc_vers").unwrap().unwrap();
    let enc_vers = enc_ast.provenance["versions"].as_array().unwrap();
    let first_rekey_v1_key = enc_vers[0]["object_key"].as_str().unwrap().to_string();
    for (idx, expected_plain) in [p_v1.as_slice(), p_v2.as_slice()].iter().enumerate() {
        assert_eq!(enc_vers[idx]["encrypted"], json!(true));
        let rk = enc_vers[idx]["object_key"].as_str().unwrap();
        assert!(rk.ends_with(".parquet.enc"));
        let on_disk = fs::read(dp_dir_3.path().join(rk)).unwrap();
        assert!(!on_disk.starts_with(b"PAR1"));
        assert!(!on_disk.ends_with(b"PAR1"));
        let decrypted = decrypt_segment(&key, rk, &on_disk).unwrap();
        assert_eq!(decrypted.as_slice(), *expected_plain);
    }
    let plain_ast = store.get_asset("data://ws/demo/plain_ver").unwrap().unwrap();
    assert_eq!(plain_ast.provenance["versions"][0]["encrypted"], json!(false));
    let plain_rk = plain_ast.provenance["versions"][0]["object_key"]
        .as_str()
        .unwrap();
    assert!(plain_rk.ends_with(".parquet"));
    assert_eq!(fs::read(dp_dir_3.path().join(plain_rk)).unwrap(), p_plain);

    // Upgrading global encrypt_tables=true with `--rekey` upgrades previously plaintext version too
    // AND allocates distinct non-reusable object keys for already-encrypted versions (R2-B10)!
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);
    let r_upgrade = sync_data_plane(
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
    assert_eq!(r_upgrade.tables_pushed, 3);
    let enc_ast_after = store.get_asset("data://ws/demo/enc_vers").unwrap().unwrap();
    let second_rekey_v1_key = enc_ast_after.provenance["versions"][0]["object_key"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(
        first_rekey_v1_key, second_rekey_v1_key,
        "rekey must mint non-reusable upload attempt keys instead of overwriting previous remote key"
    );
    let upgraded_plain = store.get_asset("data://ws/demo/plain_ver").unwrap().unwrap();
    assert_eq!(
        upgraded_plain.provenance["versions"][0]["encrypted"],
        json!(true)
    );
    let up_rk = upgraded_plain.provenance["versions"][0]["object_key"]
        .as_str()
        .unwrap();
    assert!(up_rk.ends_with(".parquet.enc"));
    assert_eq!(
        decrypt_segment(&key, up_rk, &fs::read(dp_dir_3.path().join(up_rk)).unwrap()).unwrap(),
        p_plain
    );

    // Selection flags: transcripts-only leaves new todo images untouched!
    let (img2, _) = store
        .write_todo_image_blob(b"\x89PNG\r\n\x1a\nimg2_excluded", "png")
        .unwrap();
    let r_tx_only = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: None,
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(r_tx_only.transcripts_pushed, 1);
    assert_eq!(r_tx_only.todo_images_pushed, 0);
    assert!(!dp_dir_3
        .path()
        .join(format!("todo_images/{}", img2))
        .exists());
}

#[tokio::test]
async fn sync_data_plane_hydrates_todo_images_beyond_500_todos() {
    let dp_dir = tempdir().unwrap();
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let make_cfg = || {
        let mut cfg = Config::default();
        cfg.mounts
            .insert("m_img".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_img".into(),
            root: dp_dir.path().to_string_lossy().to_string().into(),
            mount_sentinel: String::new().into(),
            share_sync_opendal: false,
            sync_transcripts: false,
            transcript_encryption: TranscriptEncryptionMode::None,
            sync_tables: false,
            encrypt_tables: false,
            sync_todo_images: true,
            todo_image_encryption: TranscriptEncryptionMode::None,
            max_cache_gb: Some(2),
            ..Default::default()
        };
        cfg
    };
    write_config(home_a.path(), &make_cfg());
    write_config(home_b.path(), &make_cfg());

    let store_a = Store::open(home_a.path()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();
    let png: &[u8] = b"\x89PNG\r\n\x1a\noldest_todo_501";
    let (bf, _) = store_a.write_todo_image_blob(png, "png").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_oldest_501".into(),
                workstream_id: None,
                title: "Oldest Todo 501".into(),
                description: String::new(),
                status: "done".into(),
                priority: 3,
                blocker_reason: String::new(),
                due_at: None,
                tags: vec![],
                source: "user".into(),
                attachments: vec![kernel_core::models::TodoAttachment {
                    blob_file: bf.clone(),
                    filename: "old.png".into(),
                    mime_type: "image/png".into(),
                    byte_size: png.len() as i64,
                    local_path: String::new(),
                }],
                timestamp: "2026-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let rep_push = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_push.todo_images_pushed, 1);

    let mut ops = Vec::with_capacity(506);
    ops.push(OpPayload::TodoUpsert {
        id: "tod_oldest_501".into(),
        workstream_id: None,
        title: "Oldest Todo 501".into(),
        description: String::new(),
        status: "done".into(),
        priority: 3,
        blocker_reason: String::new(),
        due_at: None,
        tags: vec![],
        source: "user".into(),
        attachments: vec![kernel_core::models::TodoAttachment {
            blob_file: bf.clone(),
            filename: "old.png".into(),
            mime_type: "image/png".into(),
            byte_size: png.len() as i64,
            local_path: String::new(),
        }],
        timestamp: "2026-01-01T00:00:00Z".into(),
    });
    for i in 0..505 {
        ops.push(OpPayload::TodoUpsert {
            id: format!("tod_pad_{:04}", i),
            workstream_id: None,
            title: format!("Pad Todo {}", i),
            description: String::new(),
            status: "next".into(),
            priority: 2,
            blocker_reason: String::new(),
            due_at: None,
            tags: vec![],
            source: "user".into(),
            attachments: vec![],
            timestamp: format!("2026-06-01T00:{:02}:{:02}Z", i / 60, i % 60),
        });
    }
    store_b
        .commit_ops(ActorRef::default(), Some("personal"), ops)
        .unwrap();

    let rep_pull = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_pull.todo_images_hydrated, 1);
    assert!(!rep_pull.incomplete);
    let (hydrated_path, _) = store_b.todo_image_blob_path(&bf).unwrap();
    assert_eq!(fs::read(hydrated_path).unwrap(), png);

    // Plaintext-only rekey (`need_key == false`) on hydrated store_b succeeds without sync.key
    let rep_plain_rekey = sync_data_plane(
        &store_b,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: Some(true),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(!rep_plain_rekey.incomplete);
    assert_eq!(rep_plain_rekey.todo_images_pushed, 1);
}

#[tokio::test]
async fn wave1b2_concurrent_plaintext_branch_triggers_rekey_incomplete() {
    use super::super::config::{resolve_data_plane, ResolveOutcome};
    use super::super::sync::{
        commit_and_verify_sync_phase2, sync_data_plane_work, SyncTargets, SyncWorkState,
    };

    let dp_old = tempdir().unwrap();
    let dp_new = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts
        .insert("m_plain".into(), mk_mount("fs", "plain-bkt", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_plain".into(),
        root: dp_old.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: false,
        transcript_encryption: TranscriptEncryptionMode::None,
        sync_tables: true,
        encrypt_tables: false,
        sync_todo_images: false,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let bytes_a = b"PAR1plain_branch_aPAR1";
    let bytes_b = b"PAR1plain_branch_bPAR1";
    let hash_a = store.write_managed_blob(bytes_a).unwrap();
    let hash_b = store.write_managed_blob(bytes_b).unwrap();
    let uri = "data://ws/demo/plain_rekey_race";
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_prr".into(),
                uri: uri.into(),
                title: "PlainRekeyRace".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "fs:///old/artifacts/v1-a.parquet".into(),
                mount_name: "m_plain".into(),
                remote_prefix: "old/artifacts/v1-a.parquet".into(),
                local_blob_sha256: hash_a.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: bytes_a.len() as i64,
                object_count: 1,
                etag: hash_a[..16].to_string(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_a",
                    "latest_blake3": hash_a,
                    "versions": [{
                        "publication_id": "pub_a",
                        "version": "v1",
                        "local_blob_sha256": hash_a,
                        "blake3": hash_a,
                        "object_key": "old/artifacts/v1-a.parquet",
                        "encrypted": false
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // Switch destination to dp_new with encrypt_tables=false, run Phase 1 of --rekey (enumerates A)
    cfg.data_plane.root = dp_new.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);
    let run_snap = crate::data_plane::crypto::DataPlaneRunSnapshot::capture(&store, None).unwrap();
    let ResolveOutcome::Ready(dp) = resolve_data_plane(&run_snap.cfg, &run_snap.creds) else {
        panic!("expected Ready data plane");
    };
    let targets = SyncTargets {
        rekey: true,
        do_transcripts: false,
        do_tables: true,
        do_todo_images: false,
        verify_remote_budget: None,
    };
    let mut work = SyncWorkState::default();
    let mut report = DataPlaneSyncReport {
        synced_at: now_utc_rfc3339(),
        ..Default::default()
    };
    sync_data_plane_work(&store, &run_snap, &dp, &targets, &mut work, &mut report)
        .await
        .unwrap();

    // Concurrent competing plaintext publication B arrives pointing to old prefix before Phase 2!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_prr".into(),
                uri: uri.into(),
                title: "PlainRekeyRace".into(),
                description: String::new(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "fs:///old/artifacts/v1-b.parquet".into(),
                mount_name: "m_plain".into(),
                remote_prefix: "old/artifacts/v1-b.parquet".into(),
                local_blob_sha256: hash_b.clone(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: bytes_b.len() as i64,
                object_count: 1,
                etag: hash_b[..16].to_string(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({
                    "head_publication_id": "pub_b",
                    "latest_blake3": hash_b,
                    "versions": [{
                        "publication_id": "pub_b",
                        "version": "v1",
                        "local_blob_sha256": hash_b,
                        "blake3": hash_b,
                        "object_key": "old/artifacts/v1-b.parquet",
                        "encrypted": false
                    }]
                }),
                verification_status: "verified".into(),
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    // Phase 2 commits A's patch cleanly AND MUST detect unrotated plaintext branch B (`P1-D`)!
    commit_and_verify_sync_phase2(&store, &dp, &targets, &work, None, &mut report)
        .await
        .unwrap();
    assert!(
        report.incomplete,
        "concurrent plaintext branch on old prefix MUST mark rekey incomplete: {:?}",
        report.notes
    );
    assert!(
        report.notes.iter().any(|n| n.contains("pub_b")),
        "expected note naming unrotated pub_b, got {:?}",
        report.notes
    );
}

#[tokio::test]
async fn p1_03_p1_05_p2_01_rekey_covers_disabled_datasets_key_scoped_todo_images_and_blake3_only_history() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert(
        "m_rk".into(),
        MountConfig {
            backend: "fs".into(),
            access_mode: "read_write".into(),
            ..Default::default()
        },
    );
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_rk".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        sync_transcripts: false,
        sync_tables: true,
        encrypt_tables: true,
        sync_todo_images: true,
        todo_image_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        ..Default::default()
    };
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    write_config(home.path(), &cfg);
    let key1 = generate_key_bytes();
    let fp1 = kernel_sync::crypto::key_fingerprint(&key1);
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key1, true).unwrap();

    let store = Store::open(home.path()).unwrap();
    let p_dis = b"PAR1disabled_v1_payload";
    let b_dis = store.write_managed_blob(p_dis).unwrap();
    let p_hist = b"PAR1hist_blake3_only";
    let b_hist = store.write_managed_blob(p_hist).unwrap();
    let p_head = b"PAR1hist_head_v2";
    let b_head = store.write_managed_blob(p_head).unwrap();
    let png_bytes = b"\x89PNG\r\n\x1a\nrekey_todo_img";
    let (img_bf, _) = store.write_todo_image_blob(png_bytes, "png").unwrap();

    // Seed: (1) a disabled dataset, (2) a dataset whose historical v1 omits local_blob_sha256 (blake3-only),
    // and (3) a Todo with an attached image.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_disabled_rk".into(),
                    uri: "data://ws/demo/disabled_rk".into(),
                    title: "Disabled".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_dis.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_dis.len() as i64,
                    object_count: 1,
                    etag: b_dis[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_dis_1",
                        "versions": [{
                            "publication_id": "pub_dis_1",
                            "version": "v1",
                            "kind": "structured_dataset",
                            "blake3": b_dis,
                            "local_blob_sha256": b_dis,
                            "encrypted": true
                        }]
                    }),
                    verification_status: "disabled".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_b3_only".into(),
                    uri: "data://ws/demo/b3_only".into(),
                    title: "B3Only".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_head.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_head.len() as i64,
                    object_count: 1,
                    etag: b_head[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_b3_2",
                        "versions": [
                            { "publication_id": "pub_b3_1", "version": "v1", "kind": "structured_dataset", "blake3": b_hist },
                            { "publication_id": "pub_b3_2", "version": "v2", "kind": "structured_dataset", "blake3": b_head, "local_blob_sha256": b_head }
                        ]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_rk_img".into(),
                    workstream_id: None,
                    title: "Rekey Img".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![kernel_core::models::TodoAttachment {
                        blob_file: img_bf.clone(),
                        filename: "rk.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: png_bytes.len() as i64,
                        local_path: String::new(),
                    }],
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // Ordinary sync with K1: pushes active b3_only (BOTH v1 blake3-only AND v2 -> P2-01) + K1 todo image, skips disabled.
    let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(r1.tables_pushed, 2);
    assert_eq!(r1.todo_images_pushed, 1);
    assert!(!r1.incomplete);
    let k1_img_path = dp_dir.path().join(format!("todo_images/{}.{}.enc", img_bf, fp1));
    assert!(k1_img_path.is_file());
    let k1_img_bytes = fs::read(&k1_img_path).unwrap();

    // Rotate to K2 and run --rekey: MUST also rotate disabled dataset (P1-03) and write K2-scoped todo image
    // WITHOUT overwriting K1's ciphertext object (P1-05)!
    let key2 = generate_key_bytes();
    let fp2 = kernel_sync::crypto::key_fingerprint(&key2);
    assert_ne!(fp1, fp2);
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key2, true).unwrap();
    let r2 = sync_data_plane(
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
    assert!(!r2.incomplete, "rekey notes: {:?}", r2.notes);
    assert_eq!(r2.tables_pushed, 3, "rekey must rotate disabled + both active versions");
    assert_eq!(r2.todo_images_pushed, 1);
    let dis_after = store.get_asset("data://ws/demo/disabled_rk").unwrap().unwrap();
    assert!(dis_after.remote_prefix.ends_with(".parquet.enc"));
    let k2_img_path = dp_dir.path().join(format!("todo_images/{}.{}.enc", img_bf, fp2));
    assert!(k2_img_path.is_file());
    assert_eq!(
        fs::read(&k1_img_path).unwrap(),
        k1_img_bytes,
        "P1-05: rekey MUST NOT overwrite prior K1 todo-image ciphertext in place"
    );

    // Pure v2: un-fingerprinted `todo_images/{bf}.enc` is ignored (requires `todo_images/{bf}.{fp}.enc`)!
    let legacy_home = tempdir().unwrap();
    let legacy_dp = tempdir().unwrap();
    let mut legacy_cfg = cfg.clone();
    legacy_cfg.data_plane.root = legacy_dp.path().to_string_lossy().to_string().into();
    write_config(legacy_home.path(), &legacy_cfg);
    write_key_file(&resolve_key_path(legacy_home.path(), &"sync.key".into()).unwrap(), &key2, true).unwrap();
    let legacy_store = Store::open(legacy_home.path()).unwrap();
    let legacy_key = format!("todo_images/{}.enc", img_bf);
    let legacy_wire = kernel_sync::crypto::encrypt_segment(&key2, &legacy_key, png_bytes).unwrap();
    fs::create_dir_all(legacy_dp.path().join("todo_images")).unwrap();
    fs::write(legacy_dp.path().join(&legacy_key), legacy_wire).unwrap();
    assert!(
        hydrate_todo_image_on_demand(&legacy_store, &img_bf).await.is_none(),
        "un-fingerprinted legacy encrypted todo image must not hydrate in v2"
    );
}

