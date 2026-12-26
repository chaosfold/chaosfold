use super::*;

#[tokio::test]
async fn sync_data_plane_monotonic_encryption_blake3_integrity_2phase_commit_and_purge_lifecycle() {
    let dp_dir_1 = tempdir().unwrap();
    let dp_dir_2 = tempdir().unwrap();
    let dp_dir_fail = tempdir().unwrap();
    let home = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir_1.path().to_string_lossy().to_string(),
        mount_sentinel: String::new(),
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
    write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

    let store = Store::open(home.path()).unwrap();
    let p_art = b"PAR1_art_intact_payload_PAR1";
    let p_pq = b"PAR1_cryst_intact_payload_PAR1";
    let b_art = store.write_managed_blob(p_art).unwrap();
    let b_pq = store.write_managed_blob(p_pq).unwrap();
    let png_bytes = b"\x89PNG\r\n\x1a\nintact_todo_png";
    let (img_bf, img_path) = store.write_todo_image_blob(png_bytes, "png").unwrap();

    let tx_file = home.path().join("tx_life.jsonl");
    fs::write(&tx_file, "{\"role\":\"user\",\"content\":\"hello purge lifecycle\"}\n").unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_file, host_hint: "generic", session_id_override: Some("ses_life"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_art_life".into(),
                    uri: "data://ws/demo/art_life".into(),
                    title: "ArtLife".into(),
                    description: String::new(),
                    kind: "structured_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_art.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_art.len() as i64,
                    object_count: 1,
                    etag: b_art[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "versions": [{ "publication_id": "pub_art_life_1", "version": "v1", "kind": "structured_dataset", "local_blob_sha256": b_art, "blake3": b_art, "encrypted": false }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_pq_life".into(),
                    uri: "dataset://crystallized/pq_life".into(),
                    title: "pq_life".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: "managed_local".into(),
                    remote_prefix: String::new(),
                    local_blob_sha256: b_pq.clone(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: p_pq.len() as i64,
                    object_count: 1,
                    etag: b_pq[..16].to_string(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({
                        "head_publication_id": "pub_pq_life_v1",
                        "versions": [{
                            "publication_id": "pub_pq_life_v1",
                            "version": "v1",
                            "kind": "parquet_dataset",
                            "local_blob_sha256": b_pq,
                            "blake3": b_pq,
                            "encrypted": false
                        }]
                    }),
                    verification_status: "verified".into(),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_img_life".into(),
                    workstream_id: None,
                    title: "Lifecycle attached image".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    blocker_reason: String::new(),
                    due_at: None,
                    tags: vec![],
                    source: "user".into(),
                    attachments: vec![kernel_core::models::TodoAttachment {
                        blob_file: img_bf.clone(),
                        filename: "life.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: png_bytes.len() as i64,
                        local_path: String::new(),
                    }],
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // 1. Initial plaintext sync to dp_dir_1 (+ verify idempotent push_todo_image_if_configured)
    let r1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.transcripts_pushed, 1);
    assert_eq!(r1.tables_pushed, 2);
    assert_eq!(r1.todo_images_pushed, 1);
    assert!(!r1.incomplete);
    push_todo_image_if_configured(&store, &img_bf, png_bytes).await;

    // 2. Enabling transcript & todo-image encryption on SAME dp_dir_1 -> ORDINARY sync (rekey=false)
    // MUST upload the new `.enc` objects (never skip on old non-enc marker!) AND cold receiver hydrates them!
    cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    write_config(home.path(), &cfg);
    let r_enc_same = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_enc_same.transcripts_pushed, 1);
    assert_eq!(r_enc_same.todo_images_pushed, 1);
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    assert!(dp_dir_1
        .path()
        .join(format!("todo_images/{}.{}.enc", img_bf, key_fp))
        .is_file());

    // Cold receiver with encrypted config recovers transcript & todo image from dp_dir_1
    let cold_home = tempdir().unwrap();
    write_config(cold_home.path(), &cfg);
    write_key_file(&resolve_key_path(cold_home.path(), "sync.key"), &key, true).unwrap();
    let cold_store = Store::open(cold_home.path()).unwrap();
    store.seal_wal().unwrap();
    let (ops_src, _, _) = OpLogManager::read_all_ops(store.store_dir()).unwrap();
    for e in ops_src {
        cold_store
            .commit_ops(ActorRef::default(), Some(&e.scope_id), vec![e.payload])
            .unwrap();
    }
    let r_cold = sync_data_plane(&cold_store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_cold.transcripts_hydrated, 1);
    assert!(r_cold.turns_hydrated >= 1);
    let got_png = hydrate_todo_image_on_demand(&cold_store, &img_bf)
        .await
        .unwrap();
    assert_eq!(got_png.as_slice(), png_bytes);

    // 3. Monotonic encryption on startup/ordinary sync: switching to empty dp_dir_2 with
    // `encrypt_tables=true` and running ORDINARY sync MUST write ONLY `.parquet.enc` (ZERO plaintext `PAR1`)!
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);
    let r_mono = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r_mono.tables_pushed, 2);
    let art_after_mono = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
    let pq_after_mono = store
        .get_asset("dataset://crystallized/pq_life")
        .unwrap()
        .unwrap();
    assert!(art_after_mono.remote_prefix.ends_with(".parquet.enc"));
    assert!(pq_after_mono.remote_prefix.ends_with(".parquet.enc"));
    assert!(!fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix))
        .unwrap()
        .starts_with(b"PAR1"));
    assert!(!fs::read(dp_dir_2.path().join(&pq_after_mono.remote_prefix))
        .unwrap()
        .starts_with(b"PAR1"));
    // Verify zero plain `.parquet` files exist under dp_dir_2
    for sub in ["artifacts/ws/demo/art_life", "crystallized/pq_life"] {
        for ent in fs::read_dir(dp_dir_2.path().join(sub)).unwrap() {
            let fname = ent.unwrap().file_name().to_string_lossy().to_string();
            assert!(fname.ends_with(".parquet.enc"), "unexpected plaintext file: {}", fname);
        }
    }

    // 4. BLAKE3 integrity guard: truncated & 1-byte-flipped local blobs MUST fail preflight & ordinary sync
    //    and NEVER overwrite healthy remote objects!
    let art_blob_path = store.managed_blob_path(&b_art);
    let pq_blob_path = store.managed_blob_path(&b_pq);
    let tx_chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let tx_blob_path = store.data_store_dir().join(&tx_chunk.blob_rel_path);
    let orig_tx_bytes = fs::read(&tx_blob_path).unwrap();
    let orig_remote_art = fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix)).unwrap();

    // Corrupt all 4: truncate art, 1-byte flip pq (preserving length!), corrupt tx, corrupt todo image
    fs::write(&art_blob_path, &p_art[..p_art.len() / 2]).unwrap();
    let mut flipped_pq = p_pq.to_vec();
    flipped_pq[5] ^= 0xFF;
    fs::write(&pq_blob_path, &flipped_pq).unwrap();
    fs::write(&tx_blob_path, b"corrupted_tx").unwrap();
    fs::write(&img_path, b"corrupted_png").unwrap();

    let r_corrupt_rekey = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(true),
            sync_todo_images: Some(true),
            rekey: true, verify_remote_budget: None
        },
    )
    .await
    .unwrap();
    assert!(r_corrupt_rekey.incomplete);
    assert_eq!(r_corrupt_rekey.skipped_missing_blobs, 4);
    assert_eq!(r_corrupt_rekey.tables_pushed, 0);
    assert_eq!(r_corrupt_rekey.transcripts_pushed, 0);
    assert_eq!(r_corrupt_rekey.todo_images_pushed, 0);
    assert_eq!(
        fs::read(dp_dir_2.path().join(&art_after_mono.remote_prefix)).unwrap(),
        orig_remote_art,
        "corrupted local blob must never overwrite intact remote object"
    );

    // Ordinary sync against a fresh root also refuses all 4 corrupted blobs
    let dp_dir_corrupt_ord = tempdir().unwrap();
    cfg.data_plane.root = dp_dir_corrupt_ord.path().to_string_lossy().to_string();
    write_config(home.path(), &cfg);
    let r_corrupt_ord = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(r_corrupt_ord.incomplete);
    assert_eq!(r_corrupt_ord.skipped_missing_blobs, 4);
    assert_eq!(r_corrupt_ord.tables_pushed, 0);
    assert_eq!(r_corrupt_ord.transcripts_pushed, 0);
    assert_eq!(r_corrupt_ord.todo_images_pushed, 0);

    // Restore all 4 intact blobs
    fs::write(&art_blob_path, p_art).unwrap();
    fs::write(&pq_blob_path, p_pq).unwrap();
    fs::write(&tx_blob_path, &orig_tx_bytes).unwrap();
    fs::write(&img_path, png_bytes).unwrap();

    // 5. 2-phase atomic metadata commit + orphaned transcript tracking:
    //    obstruct `dp_dir_fail/crystallized` with a regular file so `1` (`ses_life`) and `2c` (`art_life`)
    //    write succeed, then `2d` (`pq_life`) fails -> Control Plane asset pointers stay untouched,
    //    while `ses_life`'s physically written remote copy on `dp_dir_fail` IS durably tracked for cleanup!
    fs::write(dp_dir_fail.path().join("crystallized"), b"blocker").unwrap();
    cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string();
    write_config(home.path(), &cfg);
    let art_before_fail = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
    assert!(sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None
        },
    )
    .await
    .is_err());
    let art_after_fail = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
    assert_eq!(
        art_after_fail.source_url, art_before_fail.source_url,
        "mid-sync failure must not mutate earlier asset's source_url"
    );
    assert_eq!(
        data_plane_status(&store).unwrap().uploaded_objects,
        0,
        "mid-sync failure must not commit partial upload markers"
    );
    // 6. Transcript purge lifecycle across encoding upgrade (dp_dir_1 already retired old plaintext
    //    via two-phase rekey retirement, leaving 1 encrypted copy on dp_dir_1!),
    //    cross-destination migration (dp_dir_2 & dp_dir_fail ALSO have enc!), index.db wipe rebuild,
    //    delete failure & retry, legacy upload promotion, and offline retry!
    assert_eq!(
        store.list_transcript_remote_objects("ses_life").unwrap().len(),
        3,
        "dp_dir_1 (enc, plaintext retired) + dp_dir_2 (enc) + failed dp_dir_fail (enc) must all be tracked durably"
    );
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string();
    write_config(home.path(), &cfg);
    let tx_rec_dp2 = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false, verify_remote_budget: None
        },
    )
    .await
    .unwrap();
    assert_eq!(tx_rec_dp2.transcripts_pushed, 0); // already pushed during step 3

    // Purging at dp_dir_2 deletes dp_dir_2's 1 copy AND honestly reports dp_dir_1 (1) + dp_dir_fail (1) retained!
    let p_dp2 = purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(p_dp2.removed_remote_blobs, 1);
    assert_eq!(p_dp2.retained_other_destinations, 2);
    assert_eq!(p_dp2.unresolved_remote_blobs, 0);
    assert_eq!(
        fs::read_dir(dp_dir_2.path().join("transcripts/ses_life"))
            .unwrap()
            .count(),
        0
    );

    // Switching to dp_dir_fail and re-purging cleans up the orphaned transcript written before mid-sync error!
    cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string();
    write_config(home.path(), &cfg);
    let p_fail_dest =
        purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(p_fail_dest.removed_remote_blobs, 1);
    assert_eq!(p_fail_dest.retained_other_destinations, 1);
    assert_eq!(p_fail_dest.unresolved_remote_blobs, 0);
    assert_eq!(
        fs::read_dir(dp_dir_fail.path().join("transcripts/ses_life"))
            .unwrap()
            .count(),
        0
    );

    // Wipe cache/index.db* and reopen Store BEFORE purging dp_dir_1 -> proves durable ledger survives rebuild!
    drop(store);
    for entry in fs::read_dir(home.path().join("cache")).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    let store = Store::open(home.path()).unwrap();

    // Switching back to dp_dir_1 and re-purging deletes BOTH old plain `.jsonl.zst` AND `.jsonl.zst.enc`!
    cfg.data_plane.root = dp_dir_1.path().to_string_lossy().to_string();
    write_config(home.path(), &cfg);
    // Simulate one failed remote delete first by replacing one file with a non-empty dir
    let dp1_tx_dir = dp_dir_1.path().join("transcripts/ses_life");
    let first_dp1_file = fs::read_dir(&dp1_tx_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::remove_file(&first_dp1_file).unwrap();
    fs::create_dir_all(first_dp1_file.join("blocker_sub")).unwrap();
    fs::write(first_dp1_file.join("blocker_sub/x"), b"1").unwrap();

    let p_dp1_partial =
        purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(p_dp1_partial.removed_remote_blobs, 0);
    assert_eq!(p_dp1_partial.unresolved_remote_blobs, 1);

    // Clear obstruction and retry -> deletes remaining record cleanly!
    fs::remove_dir_all(&first_dp1_file).unwrap();
    let p_dp1_retry =
        purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(p_dp1_retry.removed_remote_blobs, 1);
    assert_eq!(p_dp1_retry.unresolved_remote_blobs, 0);
    assert_eq!(p_dp1_retry.retained_other_destinations, 0);
    assert!(store
        .list_transcript_remote_objects("ses_life")
        .unwrap()
        .is_empty());

    // Also cover empty-records purge in unit tests
    let p_empty = purge_transcript_session_with_remote(&store, "ses_life", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(p_empty.removed_remote_blobs, 0);
    assert_eq!(p_empty.unresolved_remote_blobs, 0);

    // Cover unavailable Data Plane -> index.db wipe -> reconnect -> retry purge cleanup!
    let dp1_dest = resolve_ready_data_plane(&store).unwrap().destination_id();
    let unavail_rk = "transcripts/ses_unavail/chk_u.jsonl.zst";
    let unavail_remote_path = dp_dir_1.path().join(unavail_rk);
    fs::create_dir_all(unavail_remote_path.parent().unwrap()).unwrap();
    fs::write(&unavail_remote_path, b"retry_me").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_unavail".into(),
                chunk_id: "chk_u".into(),
                destination_id: dp1_dest,
                remote_key: unavail_rk.into(),
                blake3_hash: "h".into(),
                encrypted: false,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-08T10:00:00Z".into(),
            }],
        )
        .unwrap();
    cfg.data_plane.mode = "local".into();
    write_config(home.path(), &cfg);
    let p_unavail =
        purge_transcript_session_with_remote(&store, "ses_unavail", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(p_unavail.unresolved_remote_blobs, 1);
    assert!(unavail_remote_path.exists());

    drop(store);
    for entry in fs::read_dir(home.path().join("cache")).unwrap().flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("index.db")
        {
            let _ = fs::remove_file(entry.path());
        }
    }
    cfg.data_plane.mode = "opendal".into();
    write_config(home.path(), &cfg);
    let store_rebuilt = Store::open(home.path()).unwrap();
    let p_unavail_retry = purge_transcript_session_with_remote(
        &store_rebuilt,
        "ses_unavail",
        ActorRef::default(),
    )
    .await
    .unwrap();
    assert_eq!(p_unavail_retry.removed_remote_blobs, 1);
    assert_eq!(p_unavail_retry.unresolved_remote_blobs, 0);
    assert!(!unavail_remote_path.exists());
}

