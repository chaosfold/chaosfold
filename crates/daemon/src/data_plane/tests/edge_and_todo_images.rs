use super::*;

#[tokio::test]
async fn data_plane_non_table_skip_empty_bucket_and_missing_or_isdir_errors() {
    let remote_bucket = tempdir().unwrap();
    let key = generate_key_bytes();
    let make_cfg = |encrypt_tables: bool| {
        let mut cfg = Config::default();
        cfg.mounts.insert(
            "personal_storage".into(),
            mk_mount("fs", "demo-storage", "", ""),
        );
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "personal_storage".into(),
            root: remote_bucket.path().to_string_lossy().to_string().into(),
            mount_sentinel: String::new().into(),
            share_sync_opendal: false,
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            sync_tables: true,
            encrypt_tables,
            max_cache_gb: Some(2),
                    ..Default::default()
        };
        cfg
    };
    // Cover non-table asset skip branches, empty-bucket fs:// source_url, and non-NotFound read error
    let home_c = tempdir().unwrap();
    let mut cfg_c = make_cfg(false);
    cfg_c.mounts.insert(
        "personal_storage".into(),
        mk_mount("fs", "", "", ""),
    );
    write_config(home_c.path(), &cfg_c);
    write_key_file(&resolve_key_path(home_c.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    let store_c = Store::open(home_c.path()).unwrap();
    store_c
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_plain".into(),
                    uri: "file:///tmp/plain.csv".into(),
                    title: "plain".into(),
                    description: "plain".into(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///tmp/plain.csv".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/tmp/plain.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    let rep_c = sync_data_plane(
        &store_c,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(true),
            sync_todo_images: None,
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(rep_c.tables_pushed, 0);

    let tx_gone_c = home_c.path().join("tx_gone_c.jsonl");
    fs::write(&tx_gone_c, "{\"role\":\"user\",\"content\":\"gone\"}\n").unwrap();
    store_c
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_gone_c, host_hint: "generic", session_id_override: Some("ses_gone_c"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    for ch in store_c.list_transcript_chunks_for_sync().unwrap() {
        assert_eq!(ch.session_id, "ses_gone_c");
        let _ = fs::remove_file(store_c.data_store_dir().join(&ch.blob_rel_path));
    }
    let rep_c_gone = sync_data_plane(
        &store_c,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: None,
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert!(rep_c_gone
        .notes
        .iter()
        .any(|n| n.contains("missing on disk; skipped push")));

    // Create a directory at the exact verified transcript remote_key to trigger non-NotFound (IsADirectory) error
    let dest_c = resolve_ready_data_plane(&store_c).unwrap().destination_id();
    let dir_key = "transcripts/ses_isdir/chk_isdir-abcdef0123456789-r1-u1.jsonl.zst.enc";
    let key_c = kernel_sync::crypto::load_key(home_c.path(), &store_c.config().sync).unwrap();
    let fp_c = kernel_sync::crypto::key_fingerprint(&key_c);
    fs::create_dir_all(remote_bucket.path().join(dir_key)).unwrap();
    store_c
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: "chk_isdir".into(),
                    session_id: "ses_isdir".into(),
                    host: "codex".into(),
                    cwd: "/tmp".into(),
                    repo_root: "/tmp".into(),
                    workstream_id: None,
                    blob_rel_path: "blobs/transcripts/ses_isdir/c1.jsonl.zst".into(),
                    blake3_hash: "abcdef0123456789abcdef01".into(),
                    start_turn_index: 0,
                    end_turn_index: 0,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: String::new(),
                    signal_turn_bitmap: String::new(),
                    first_ts: now_utc_rfc3339(),
                    last_ts: now_utc_rfc3339(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_isdir".into(),
                    chunk_id: "chk_isdir".into(),
                    destination_id: dest_c,
                    remote_key: dir_key.into(),
                    blake3_hash: "abcdef0123456789abcdef01".into(),
                    encrypted: true,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(fp_c),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    assert!(sync_data_plane(
        &store_c,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: None,
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .is_err());
}

#[tokio::test]
async fn data_plane_explicit_consent_and_todo_images_sync_roundtrip() {
        // Explicit-consent coverage: `unset` pauses upload without generating sync.key;
        // explicit `none` allows plaintext push & hydration across replicas with zero sync.key.
        let plain_bucket = tempdir().unwrap();
        let home_p1 = tempdir().unwrap();
        let home_p2 = tempdir().unwrap();
        let mk_plain_cfg = |mode: TranscriptEncryptionMode| {
            let mut cfg = Config::default();
            cfg.mounts
                .insert("personal_storage".into(), mk_mount("fs", "priv-bucket", "", ""));
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "personal_storage".into(),
                root: plain_bucket.path().to_string_lossy().to_string().into(),
                mount_sentinel: String::new().into(),
                share_sync_opendal: false,
                sync_transcripts: true,
                transcript_encryption: mode,
                sync_tables: false,
                encrypt_tables: false,
                sync_todo_images: true,
                todo_image_encryption: mode,
                max_cache_gb: Some(2),
                ..Default::default()
            };
            cfg
        };
        write_config(home_p1.path(), &mk_plain_cfg(TranscriptEncryptionMode::Unset));
        let store_p1 = Store::open(home_p1.path()).unwrap();
        let st_unset = data_plane_status(&store_p1).unwrap();
        assert_eq!(st_unset.transcript_encryption, "unset");
        assert!(st_unset.transcript_decision_required);
        let unset_err = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap_err();
        assert!(unset_err.to_string().contains("unset"));
        assert!(!home_p1.path().join("sync.key").exists());

        // User explicitly opts into plaintext (`none`) on private bucket
        write_config(home_p1.path(), &mk_plain_cfg(TranscriptEncryptionMode::None));
        write_config(home_p2.path(), &mk_plain_cfg(TranscriptEncryptionMode::None));
        let store_p2 = Store::open(home_p2.path()).unwrap();
        let p_src = home_p1.path().join("plain_ses.jsonl");
        fs::write(
            &p_src,
            "{\"role\":\"user\",\"timestamp\":\"2026-01-18T02:00:00Z\",\"content\":\"Plaintext opt-in transcript test\"}\n",
        )
        .unwrap();
        store_p1
            .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &p_src, host_hint: "generic", session_id_override: Some("ses_plain_optin"), workstream_id: None, cwd: "/tmp/repo", repo_root: "/tmp/repo", actor: ActorRef::default() })
            .unwrap();
        let rep_p1 = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_p1.transcripts_pushed, 1);
        assert!(!home_p1.path().join("sync.key").exists());

        store_p1.seal_wal().unwrap();
        let (ops_p1, _, _) = OpLogManager::read_all_ops(store_p1.store_dir()).unwrap();
        store_p2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                ops_p1.into_iter().map(|e| e.payload).collect(),
            )
            .unwrap();
        let rep_p2 = sync_data_plane(&store_p2, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_p2.transcripts_hydrated, 1);
        assert_eq!(rep_p2.turns_hydrated, 1);

        // Todo image Data Plane sync & on-demand hydration (encrypted + plaintext + error/edge paths, zero AssetUpsert pollution)
        let png_1x1: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        // `auto_data_plane_sync_request`: LocalOnly -> None; all blocked/off -> None;
        // sync_tables=true with unset tx/todo -> skips both unset categories; Ready -> default
        assert!(auto_data_plane_sync_request(&Config::default()).is_none());
        assert!(auto_data_plane_sync_request(&mk_plain_cfg(TranscriptEncryptionMode::Unset)).is_none());
        let mut cfg_tbl_plus_unset = mk_plain_cfg(TranscriptEncryptionMode::Unset);
        cfg_tbl_plus_unset.data_plane.sync_tables = true;
        let auto_unset = auto_data_plane_sync_request(&cfg_tbl_plus_unset).unwrap();
        assert_eq!(auto_unset.sync_transcripts, Some(false));
        assert_eq!(auto_unset.sync_todo_images, Some(false));
        let auto_ok = auto_data_plane_sync_request(&mk_plain_cfg(TranscriptEncryptionMode::None)).unwrap();
        assert_eq!(auto_ok.sync_transcripts, None);
        assert_eq!(auto_ok.sync_todo_images, None);

        // LocalOnly push/hydrate helpers are safe no-ops
        let local_only_dir = tempdir().unwrap();
        let local_only_store = Store::open(local_only_dir.path()).unwrap();
        push_todo_image_if_configured(&local_only_store, &"a".repeat(64), png_1x1).await;
        assert!(hydrate_todo_image_on_demand(&local_only_store, &format!("{}.png", "a".repeat(64)))
            .await
            .is_none());

        // Plaintext Data Plane: unreferenced local draft image is NOT pushed by sync_data_plane;
        // once a live Todo references it, sync_data_plane pushes it and p2 hydrates it.
        let (bf_plain, _) = store_p1.write_todo_image_blob(png_1x1, "png").unwrap();
        let (bf_orphan_draft, _) = store_p1
            .write_todo_image_blob(b"GIF89a\x01\x00\x01\x00\x00\x00\x00;", "gif")
            .unwrap();
        fs::write(
            store_p1.data_store_dir().join("blobs/images/.ignore-me"),
            b"junk",
        )
        .unwrap();
        let rep_orphan_only = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_orphan_only.todo_images_pushed, 0);
        assert!(!plain_bucket.path().join(format!("todo_images/{}", bf_plain)).exists());
        assert!(!plain_bucket.path().join(format!("todo_images/{}", bf_orphan_draft)).exists());

        store_p1
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_p1_img".into(),
                    workstream_id: None,
                    title: "Committed attachment".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![kernel_core::models::TodoAttachment {
                        blob_file: bf_plain.clone(),
                        filename: "shot.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: png_1x1.len() as i64,
                        local_path: String::new(),
                    }],
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let rep_img_push = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_push.todo_images_pushed, 1);
        assert!(!plain_bucket.path().join(format!("todo_images/{}", bf_orphan_draft)).exists());
        // Second push is idempotent (0 pushed)
        let rep_img_push2 = sync_data_plane(&store_p1, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_push2.todo_images_pushed, 0);

        // Seed Todos on p2 covering: valid remote image, duplicate attachment, invalid blob_file, already-local image, and missing remote image
        let gif_min: &[u8] = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;";
        let (bf_already_local, _) = store_p2.write_todo_image_blob(gif_min, "gif").unwrap();
        let bf_missing_remote = format!("{}.png", "f".repeat(64));
        let mk_att = |bf: &str| kernel_core::models::TodoAttachment {
            blob_file: bf.to_string(),
            filename: "shot.png".into(),
            mime_type: "image/png".into(),
            byte_size: 67,
            local_path: String::new(),
        };
        store_p2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![
                    OpPayload::TodoUpsert {
                        id: "tod_img_1".into(),
                        workstream_id: None,
                        title: "Has remote + duplicate + invalid + local + missing".into(),
                        description: String::new(),
                        status: "next".into(),
                        priority: 2,
                        blocker_reason: String::new(),
                        due_at: None,
                        tags: vec![],
                        source: "user".into(),
                        attachments: vec![
                            mk_att(&bf_plain),
                            mk_att(&bf_plain),
                            mk_att("invalid-blob-name"),
                            mk_att(&bf_already_local),
                            mk_att(&bf_missing_remote),
                        ],
                        timestamp: now_utc_rfc3339(),
                    },
                ],
            )
            .unwrap();
        let rep_img_pull = sync_data_plane(&store_p2, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        assert_eq!(rep_img_pull.todo_images_hydrated, 1);
        assert!(rep_img_pull
            .notes
            .iter()
            .any(|n| n.contains(&bf_missing_remote)));
        // Assets table on p2 MUST remain completely empty (no Data Panel dataset pollution!)
        assert!(store_p2
            .list_assets(None, None, 50, &ScopeFilter::All)
            .unwrap()
            .is_empty());

        // Encrypted Data Plane: missing sync.key error + immediate push_todo_image_if_configured + on-demand hydrate + BLAKE3 mismatch + read error
        let enc_bucket = tempdir().unwrap();
        let home_e1 = tempdir().unwrap();
        let home_e2 = tempdir().unwrap();
        let mk_enc_img_cfg = || {
            let mut cfg = Config::default();
            cfg.sync.enabled = true;
            cfg.sync.backend = "opendal".into();
            cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
            cfg.mounts
                .insert("enc_m".into(), mk_mount("fs", "enc-bucket", "", ""));
            cfg.data_plane = DataPlaneConfig {
                mode: "opendal".into(),
                mount_name: "enc_m".into(),
                root: enc_bucket.path().to_string_lossy().to_string().into(),
                mount_sentinel: String::new().into(),
                share_sync_opendal: false,
                sync_transcripts: false,
                transcript_encryption: TranscriptEncryptionMode::Unset,
                sync_tables: false,
                encrypt_tables: false,
                sync_todo_images: true,
                max_cache_gb: Some(2),
                ..Default::default()
            };
            cfg
        };
        write_config(home_e1.path(), &mk_enc_img_cfg());
        write_config(home_e2.path(), &mk_enc_img_cfg());
        let store_e1 = Store::open(home_e1.path()).unwrap();
        let store_e2 = Store::open(home_e2.path()).unwrap();

        // Missing sync.key -> sync_data_plane fails closed, hydrate_todo_image_on_demand returns None
        assert!(sync_data_plane(&store_e1, DataPlaneSyncRequest::default())
            .await
            .is_err());
        assert!(hydrate_todo_image_on_demand(&store_e2, &bf_plain)
            .await
            .is_none());

        let img_key = generate_key_bytes();
        write_key_file(&resolve_key_path(home_e1.path(), &"sync.key".into()).unwrap(), &img_key, true).unwrap();
        write_key_file(&resolve_key_path(home_e2.path(), &"sync.key".into()).unwrap(), &img_key, true).unwrap();

        let img_fp = kernel_sync::crypto::key_fingerprint(&img_key);
        let (bf_enc, _) = store_e1.write_todo_image_blob(png_1x1, "png").unwrap();
        push_todo_image_if_configured(&store_e1, &bf_enc, png_1x1).await;
        assert!(enc_bucket
            .path()
            .join(format!("todo_images/{}.{}.enc", bf_enc, img_fp))
            .is_file());

        // On-demand hydration on e2 (missing returns None, valid decrypts & caches)
        assert!(hydrate_todo_image_on_demand(&store_e2, &bf_missing_remote)
            .await
            .is_none());
        let hydrated_bytes = hydrate_todo_image_on_demand(&store_e2, &bf_enc)
            .await
            .expect("should hydrate encrypted todo image on demand");
        assert_eq!(hydrated_bytes, png_1x1);

        // Tampered plaintext under valid XChaCha20 ciphertext -> BLAKE3 mismatch error
        let bf_tampered = format!("{}.png", "b".repeat(64));
        let tampered_rkey = todo_image_remote_key("", &bf_tampered, Some(&img_fp));
        let tampered_wire = encrypt_segment(&img_key, &tampered_rkey, png_1x1).unwrap();
        fs::write(enc_bucket.path().join(&tampered_rkey), tampered_wire).unwrap();
        store_e2
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_tampered".into(),
                    workstream_id: None,
                    title: "Tampered".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![mk_att(&bf_tampered)],
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(&store_e2, DataPlaneSyncRequest::default())
            .await
            .is_err());

        // Directory at remote_key triggers non-NotFound OpenDAL read error
        let home_e3 = tempdir().unwrap();
        write_config(home_e3.path(), &mk_enc_img_cfg());
        write_key_file(&resolve_key_path(home_e3.path(), &"sync.key".into()).unwrap(), &img_key, true).unwrap();
        let store_e3 = Store::open(home_e3.path()).unwrap();
        let bf_isdir = format!("{}.png", "c".repeat(64));
        let isdir_rkey = todo_image_remote_key("", &bf_isdir, Some(&img_fp));
        fs::create_dir_all(enc_bucket.path().join(&isdir_rkey)).unwrap();
        store_e3
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_isdir".into(),
                    workstream_id: None,
                    title: "IsDir".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![mk_att(&bf_isdir)],
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        assert!(sync_data_plane(&store_e3, DataPlaneSyncRequest::default())
            .await
            .is_err());
}

#[tokio::test]
async fn p1_05_missing_remote_blobs_recover_on_sync_and_hydration_falls_back_to_surviving_receipt() {
    use kernel_store::apply::TX_OBJ_STATE_UPLOADED;
    let bucket = tempdir().unwrap();
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let key = [0x5Au8; 32];
    let mk_cfg = || {
        let mut cfg = Config::default();
        cfg.mounts.insert("m_p105".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_p105".into(),
            root: bucket.path().to_string_lossy().to_string().into(),
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            sync_todo_images: true,
            todo_image_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            ..Default::default()
        };
        cfg
    };
    for h in [home_a.path(), home_b.path()] {
        write_config(h, &mk_cfg());
        write_key_file(&resolve_key_path(h, &"sync.key".into()).unwrap(), &key, true).unwrap();
    }
    let store_a = Store::open(home_a.path()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();

    // 1. Ingest a transcript chunk and attach a todo image on Device A, then push both to remote.
    let tx_file = home_a.path().join("p105.jsonl");
    fs::write(
        &tx_file,
        "{\"role\":\"user\",\"content\":\"Recover missing remote blob\",\"timestamp\":\"2026-02-12T10:00:00Z\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &tx_file,
            host_hint: "generic",
            session_id_override: Some("ses_p105"),
            workstream_id: None,
            cwd: "/Users/dev/demo-lab",
            repo_root: "/Users/dev/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    let png_bytes = b"\x89PNG\r\n\x1a\nP105-IMAGE-PAYLOAD";
    let (img_bf, _) = store_a.write_todo_image_blob(png_bytes, "png").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_p105".into(),
                workstream_id: None,
                title: "P105 image todo".into(),
                description: String::new(),
                status: "next".into(),
                priority: 2,
                blocker_reason: String::new(),
                due_at: None,
                tags: vec![],
                source: "user".into(),
                attachments: vec![kernel_core::models::TodoAttachment {
                    blob_file: img_bf.clone(),
                    filename: "p105.png".into(),
                    mime_type: "image/png".into(),
                    byte_size: png_bytes.len() as i64,
                    local_path: String::new(),
                }],
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    let rep1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(rep1.transcripts_pushed, 1);
    assert_eq!(rep1.todo_images_pushed, 1);

    let orig_tx_objs = store_a.list_transcript_remote_objects("ses_p105").unwrap();
    assert_eq!(orig_tx_objs.len(), 1);
    let dead_tx_key = orig_tx_objs[0].remote_key.clone();
    let img_fp = kernel_sync::crypto::key_fingerprint(&key);
    let img_rkey = todo_image_remote_key("", &img_bf, Some(&img_fp));

    // 2. Simulate remote backup restore / lifecycle deletion wiping BOTH remote objects while
    //    Device A still retains local blobs AND historical upload receipts/markers!
    fs::remove_file(bucket.path().join(&dead_tx_key)).unwrap();
    fs::remove_file(bucket.path().join(&img_rkey)).unwrap();

    // 3. Ordinary sync on Device A MUST live-check via stat_optional, detect NotFound, and
    //    re-upload BOTH the transcript chunk (under a new non-reusable key) and todo image!
    let rep_recover = sync_data_plane(&store_a, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(
        rep_recover.transcripts_pushed, 1,
        "P1-05: missing remote transcript blob must be re-uploaded despite historical receipt"
    );
    assert_eq!(
        rep_recover.todo_images_pushed, 1,
        "P1-05: missing remote todo image must be re-uploaded despite local upload marker"
    );
    assert!(bucket.path().join(&img_rkey).is_file());

    // 4. Multi-receipt hydration fallback: Device B receives BOTH an older dead `uploaded` receipt
    //    AND a live `uploaded` receipt (even if the dead one sorts first); BOTH sync_data_plane and
    //    hydrate_transcript_session_on_demand MUST skip NotFound and hydrate from the surviving copy!
    let live_objs: Vec<_> = store_a
        .list_transcript_remote_objects("ses_p105")
        .unwrap()
        .into_iter()
        .filter(|r| r.state == TX_OBJ_STATE_UPLOADED)
        .collect();
    assert_eq!(live_objs.len(), 1);
    let live_rec = &live_objs[0];
    let chunk_rec = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dead_first_key = format!("000_missing_{}", dead_tx_key);
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: chunk_rec.chunk_id.clone(),
                    session_id: chunk_rec.session_id.clone(),
                    host: "codex".into(),
                    workstream_id: None,
                    cwd: "/Users/dev/demo-lab".into(),
                    repo_root: "/Users/dev/demo-lab".into(),
                    blob_rel_path: chunk_rec.blob_rel_path.clone(),
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    start_turn_index: 0,
                    end_turn_index: 0,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: "01".into(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-02-12T10:00:00Z".into(),
                    last_ts: "2026-02-12T10:00:00Z".into(),
                    timestamp: "2026-02-12T10:00:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p105".into(),
                    chunk_id: chunk_rec.chunk_id.clone(),
                    destination_id: live_rec.destination_id.clone(),
                    remote_key: dead_first_key,
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(live_rec.key_fingerprint.clone()),
                    // Newer timestamp ensures ORDER BY updated_at DESC attempts missing key FIRST!
                    timestamp: "2026-02-12T10:02:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p105".into(),
                    chunk_id: chunk_rec.chunk_id.clone(),
                    destination_id: live_rec.destination_id.clone(),
                    remote_key: live_rec.remote_key.clone(),
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(live_rec.key_fingerprint.clone()),
                    timestamp: "2026-02-12T10:01:00Z".into(),
                },
            ],
        )
        .unwrap();

    let rep_b = sync_data_plane(&store_b, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(
        rep_b.transcripts_hydrated, 1,
        "P1-05: hydration must fall through missing newest receipt to surviving older receipt"
    );
    assert_eq!(rep_b.turns_hydrated, 1);

    // 5. P1-05B: Corrupt newest receipt (bad ciphertext present on remote) MUST fall back to valid
    //    older receipt during scheduled sync_data_plane (not abort before trying remaining receipts)!
    let dir_c = tempdir().unwrap();
    write_config(dir_c.path(), &mk_cfg());
    write_key_file(&resolve_key_path(dir_c.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    let store_c = Store::open(dir_c.path()).unwrap();
    let corrupt_newest_key = format!("corrupt_newest_{}", dead_tx_key);
    let corrupt_path = bucket.path().join(&corrupt_newest_key);
    fs::create_dir_all(corrupt_path.parent().unwrap()).unwrap();
    fs::write(&corrupt_path, b"corrupted-ciphertext-not-valid-aead").unwrap();
    store_c
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TranscriptChunkRecorded {
                    chunk_id: chunk_rec.chunk_id.clone(),
                    session_id: chunk_rec.session_id.clone(),
                    host: "codex".into(),
                    workstream_id: None,
                    cwd: "/Users/dev/demo-lab".into(),
                    repo_root: "/Users/dev/demo-lab".into(),
                    blob_rel_path: chunk_rec.blob_rel_path.clone(),
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    start_turn_index: 0,
                    end_turn_index: 0,
                    turn_count: 1,
                    user_turn_count: 1,
                    signal_count: 0,
                    user_turn_bitmap: "01".into(),
                    signal_turn_bitmap: String::new(),
                    first_ts: "2026-02-12T10:00:00Z".into(),
                    last_ts: "2026-02-12T10:00:00Z".into(),
                    timestamp: "2026-02-12T10:00:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p105".into(),
                    chunk_id: chunk_rec.chunk_id.clone(),
                    destination_id: live_rec.destination_id.clone(),
                    remote_key: corrupt_newest_key,
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(live_rec.key_fingerprint.clone()),
                    timestamp: "2026-02-12T10:03:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p105".into(),
                    chunk_id: chunk_rec.chunk_id.clone(),
                    destination_id: live_rec.destination_id.clone(),
                    remote_key: live_rec.remote_key.clone(),
                    blake3_hash: chunk_rec.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(live_rec.key_fingerprint.clone()),
                    timestamp: "2026-02-12T10:01:00Z".into(),
                },
            ],
        )
        .unwrap();
    let rep_c = sync_data_plane(&store_c, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!(
        rep_c.transcripts_hydrated, 1,
        "P1-05B: scheduled hydration must fall back from corrupt newest receipt to valid older receipt"
    );
    assert_eq!(rep_c.turns_hydrated, 1);

    // 6. P1-05A & NEW-P2-03: Two spaces each with 2 transcript chunks and 2 todo images running
    //    sequentially with `verify_remote_budget: Some(1)` MUST rotate independently per space and
    //    recover deleted remote blobs across 2 rounds without cross-space cursor aliasing!
    let bkt_rot = tempdir().unwrap();
    let sp_a_dir = tempdir().unwrap();
    let sp_b_dir = tempdir().unwrap();
    let mk_rot_cfg = || {
        let mut cfg = Config::default();
        cfg.mounts.insert("m_rot".into(), mk_mount("fs", "", "", ""));
        cfg.data_plane = DataPlaneConfig {
            mode: "opendal".into(),
            mount_name: "m_rot".into(),
            root: bkt_rot.path().to_string_lossy().to_string().into(),
            sync_transcripts: true,
            transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            sync_todo_images: true,
            todo_image_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
            ..Default::default()
        };
        cfg
    };
    for h in [sp_a_dir.path(), sp_b_dir.path()] {
        write_config(h, &mk_rot_cfg());
        write_key_file(&resolve_key_path(h, &"sync.key".into()).unwrap(), &key, true).unwrap();
    }
    let sp_a = Store::open(sp_a_dir.path()).unwrap();
    let sp_b = Store::open(sp_b_dir.path()).unwrap();

    let seed_two = |st: &Store, tag: &str| -> (Vec<String>, Vec<String>) {
        let mut sids = Vec::new();
        let mut img_keys = Vec::new();
        for idx in 0..2 {
            let sid = format!("ses_{}_{}", tag, idx);
            let src = st.home().join(format!("{}_{}.jsonl", tag, idx));
            let line = format!(
                "{{\"role\":\"user\",\"content\":\"rot {} {}\",\"timestamp\":\"2026-02-12T10:0{}:00Z\"}}\n",
                tag, idx, idx
            );
            fs::write(&src, line).unwrap();
            st.ingest_transcript_file(kernel_store::TranscriptIngestInput {
                source_path: &src,
                host_hint: "generic",
                session_id_override: Some(&sid),
                workstream_id: None,
                cwd: "/Users/dev/demo-lab",
                repo_root: "/Users/dev/demo-lab",
                actor: ActorRef::default(),
            })
            .unwrap();
            sids.push(sid);
            let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            bytes.extend_from_slice(format!("rot-{}-{}", tag, idx).as_bytes());
            let (bf, _) = st.write_todo_image_blob(&bytes, "png").unwrap();
            let att = kernel_core::models::TodoAttachment {
                blob_file: bf.clone(),
                filename: format!("img_{}.png", idx),
                mime_type: "image/png".into(),
                byte_size: bytes.len() as i64,
                local_path: String::new(),
            };
            st.commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: format!("td_{}_{}", tag, idx),
                    workstream_id: None,
                    title: format!("Todo {} {}", tag, idx),
                    description: String::new(),
                    status: "next".into(),
                    priority: 1,
                    due_at: None,
                    blocker_reason: String::new(),
                    tags: Vec::new(),
                    source: "user".into(),
                    attachments: vec![att],
                    timestamp: "2026-02-12T10:00:00Z".into(),
                }],
            )
            .unwrap();
            img_keys.push(todo_image_remote_key("", &bf, Some(&img_fp)));
        }
        img_keys.sort();
        (sids, img_keys)
    };
    let (sids_a, imgs_a) = seed_two(&sp_a, "spa");
    let (sids_b, imgs_b) = seed_two(&sp_b, "spb");
    let r_init_a = sync_data_plane(&sp_a, DataPlaneSyncRequest::default()).await.unwrap();
    let r_init_b = sync_data_plane(&sp_b, DataPlaneSyncRequest::default()).await.unwrap();
    assert_eq!((r_init_a.transcripts_pushed, r_init_a.todo_images_pushed), (2, 2));
    assert_eq!((r_init_b.transcripts_pushed, r_init_b.todo_images_pushed), (2, 2));

    // Delete slot 1 (2nd item) of Space A and slot 0 (1st item) of Space B on remote!
    let tx_a_slot1 = sp_a.list_transcript_remote_objects(&sids_a[1]).unwrap()[0].remote_key.clone();
    let tx_b_slot0 = sp_b.list_transcript_remote_objects(&sids_b[0]).unwrap()[0].remote_key.clone();
    fs::remove_file(bkt_rot.path().join(&tx_a_slot1)).unwrap();
    fs::remove_file(bkt_rot.path().join(&imgs_a[1])).unwrap();
    fs::remove_file(bkt_rot.path().join(&tx_b_slot0)).unwrap();
    fs::remove_file(bkt_rot.path().join(&imgs_b[0])).unwrap();

    let bg_req = DataPlaneSyncRequest {
        verify_remote_budget: Some(1),
        ..Default::default()
    };
    // Round 1 checks slot 0 of A (nothing missing -> 0 pushes) and slot 0 of B (both recovered!)
    let a1 = sync_data_plane(&sp_a, bg_req.clone()).await.unwrap();
    let b1 = sync_data_plane(&sp_b, bg_req.clone()).await.unwrap();
    assert_eq!((a1.transcripts_pushed, a1.todo_images_pushed), (0, 0), "budget=1 only probes slot 0 of A in round 1");
    assert_eq!((b1.transcripts_pushed, b1.todo_images_pushed), (1, 1), "round 1 probes slot 0 of B and heals both");
    // Round 2 advances independently per space: probes slot 1 of A (both recovered!) and slot 1 of B
    let a2 = sync_data_plane(&sp_a, bg_req.clone()).await.unwrap();
    let b2 = sync_data_plane(&sp_b, bg_req).await.unwrap();
    assert_eq!((a2.transcripts_pushed, a2.todo_images_pushed), (1, 1), "round 2 rotates to slot 1 of A without cross-space aliasing");
    assert_eq!((b2.transcripts_pushed, b2.todo_images_pushed), (0, 0));
}
