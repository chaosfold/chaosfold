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
    write_key_file(&resolve_key_path(cold_home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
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
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string().into();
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
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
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
    cfg.data_plane.root = dp_dir_corrupt_ord.path().to_string_lossy().to_string().into();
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
    cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);
    let art_before_fail = store.get_asset("data://ws/demo/art_life").unwrap().unwrap();
    assert!(sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(true),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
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
    cfg.data_plane.root = dp_dir_2.path().to_string_lossy().to_string().into();
    write_config(home.path(), &cfg);
    let tx_rec_dp2 = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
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
    cfg.data_plane.root = dp_dir_fail.path().to_string_lossy().to_string().into();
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
    cfg.data_plane.root = dp_dir_1.path().to_string_lossy().to_string().into();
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

#[tokio::test]
async fn sync_transcripts_prefetched_fast_skip_preserves_retire_upload_and_rotating_verify() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key = kernel_sync::crypto::generate_key_bytes();
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    kernel_sync::crypto::write_key_file(&home.path().join("sync.key"), &key, true).unwrap();

    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.sync.enabled = true;
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: false,
        encrypt_tables: false,
        sync_todo_images: false,
        todo_image_encryption: TranscriptEncryptionMode::None,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dp = resolve_ready_data_plane(&store).unwrap();
    let dest_id = dp.destination_id();

    let mut ops = Vec::with_capacity(510);
    let plain_payload = kernel_core::limits::zstd_encode_bounded(
        br#"{"turn_id":"t1","session_id":"ses_bulk","workstream_id":null,"host":"codex","turn_index":0,"source_seq":0,"role":"user","phase":"","timestamp":"2026-02-15T10:00:00Z","content":"hello","tool_calls":[],"signal_tags":[],"redacted":false,"char_len":5}"#,
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        1,
        "test transcript",
    )
    .unwrap();
    let b3 = blake3::hash(&plain_payload).to_hex().to_string();
    let blob_dir = store.data_store_dir().join("blobs/transcripts/ses_bulk");
    fs::create_dir_all(&blob_dir).unwrap();
    let remote_tx_dir = dp_dir.path().join("transcripts/ses_bulk");
    fs::create_dir_all(&remote_tx_dir).unwrap();

    for i in 0..160usize {
        let cid = format!("tchk_bulk_{:04}", i);
        let rel = format!("blobs/transcripts/ses_bulk/{cid}.jsonl.zst");
        fs::write(blob_dir.join(format!("{cid}.jsonl.zst")), &plain_payload).unwrap();
        let ts = format!("2026-02-15T10:{:02}:{:02}Z", i / 60, i % 60);
        ops.push(OpPayload::TranscriptChunkRecorded {
            chunk_id: cid.clone(),
            session_id: "ses_bulk".into(),
            host: "codex".into(),
            workstream_id: None,
            cwd: String::new(),
            repo_root: String::new(),
            blob_rel_path: rel,
            blake3_hash: b3.clone(),
            start_turn_index: i as i64,
            end_turn_index: i as i64,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: ts.clone(),
            last_ts: ts.clone(),
            timestamp: ts.clone(),
        });
        if i < 159 {
            let rk = format!("transcripts/ses_bulk/{cid}-enc.jsonl.zst.enc");
            let wire = kernel_sync::crypto::encrypt_segment(&key, &rk, &plain_payload).unwrap();
            fs::write(dp_dir.path().join(&rk), wire).unwrap();
            ops.push(OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_bulk".into(),
                chunk_id: cid.clone(),
                destination_id: dest_id.clone(),
                remote_key: rk,
                blake3_hash: b3.clone(),
                encrypted: true,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: Some(key_fp.clone()),
                timestamp: ts.clone(),
            });
        }
        // Chunk 158 also carries a superseded plaintext copy that MUST NOT be fast-skipped
        if i == 158 {
            let plain_rk = format!("transcripts/ses_bulk/{cid}-plain.jsonl.zst");
            fs::write(dp_dir.path().join(&plain_rk), &plain_payload).unwrap();
            ops.push(OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_bulk".into(),
                chunk_id: cid,
                destination_id: dest_id.clone(),
                remote_key: plain_rk,
                blake3_hash: b3.clone(),
                encrypted: false,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-15T09:59:00Z".into(),
            });
        }
    }
    store.commit_ops(ActorRef::default(), None, ops).unwrap();

    // Mark all 160 chunks indexed_local = 1 cleanly via hydrate_local_transcript_chunk on chunk 0
    // and direct local commit: actually TranscriptChunkRecorded with existing local blob already sets indexed_local=1!
    let chunks_before = store.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(chunks_before.len(), 160);
    assert!(chunks_before.iter().all(|c| c.indexed_local));

    let req = DataPlaneSyncRequest {
        sync_transcripts: Some(true),
        sync_tables: Some(false),
        sync_todo_images: Some(false),
        rekey: false,
        verify_remote_budget: Some(8),
        expected_key_fingerprint: None,
    };
    let rep1 = sync_data_plane(&store, req.clone()).await.unwrap();
    assert_eq!(rep1.transcripts_pushed, 1, "only un-uploaded chunk 159 should upload");

    // Chunk 158's superseded plaintext copy must have been retired (and deleted by cleanup or marked retiring/delete_confirmed)
    let c158_objs = store
        .list_remote_objects_for_chunk(&dest_id, "tchk_bulk_0158")
        .unwrap();
    assert!(
        c158_objs.iter().all(|o| o.encrypted || o.state != kernel_store::apply::TX_OBJ_STATE_UPLOADED),
        "superseded plaintext copy on chunk 158 must be retired even under prefetched fast-skip: {c158_objs:?}"
    );
    // Chunk 159 now has a verified uploaded encrypted receipt
    let c159_objs = store
        .list_remote_objects_for_chunk(&dest_id, "tchk_bulk_0159")
        .unwrap();
    assert_eq!(c159_objs.len(), 1);
    assert!(c159_objs[0].encrypted);
    assert_eq!(c159_objs[0].state, kernel_store::apply::TX_OBJ_STATE_UPLOADED);

    // Delete the remote blob inside the second run's rotating verify_live window (slot 8..16):
    // proves `&& !verify_live` genuinely bypasses prefetched fast-skip and re-uploads vanished blobs!
    let slot8_rk = "transcripts/ses_bulk/tchk_bulk_0008-enc.jsonl.zst.enc";
    fs::remove_file(dp_dir.path().join(slot8_rk)).unwrap();

    let rep2 = sync_data_plane(&store, req.clone()).await.unwrap();
    assert_eq!(
        rep2.transcripts_pushed, 1,
        "rotating live verification on slot 8 must bypass fast-skip and heal missing remote blob"
    );

    // Third run with intact remote objects and full fast-skip must push 0
    let rep3 = sync_data_plane(&store, req).await.unwrap();
    assert_eq!(rep3.transcripts_pushed, 0);
}

#[tokio::test]
async fn sync_transcripts_prefetched_fast_skip_invalidates_on_concurrent_receipt_mutations() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key = kernel_sync::crypto::generate_key_bytes();
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    kernel_sync::crypto::write_key_file(&home.path().join("sync.key"), &key, true).unwrap();

    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.sync.enabled = true;
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_dir.path().to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: TranscriptEncryptionMode::XChaCha20Poly1305,
        sync_tables: false,
        encrypt_tables: false,
        sync_todo_images: false,
        todo_image_encryption: TranscriptEncryptionMode::None,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dp = resolve_ready_data_plane(&store).unwrap();
    let dest_id = dp.destination_id();
    let dest_ids = dp.accepted_destination_ids();
    let my_replica_id = store.replica().replica_id;

    let plain_payload = kernel_core::limits::zstd_encode_bounded(
        br#"{"turn_id":"t1","session_id":"ses_race","workstream_id":null,"host":"codex","turn_index":0,"source_seq":0,"role":"user","phase":"","timestamp":"2026-02-15T10:00:00Z","content":"hello","tool_calls":[],"signal_tags":[],"redacted":false,"char_len":5}"#,
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        1,
        "test race transcript",
    )
    .unwrap();
    let b3 = blake3::hash(&plain_payload).to_hex().to_string();
    let blob_dir = store.data_store_dir().join("blobs/transcripts/ses_race");
    fs::create_dir_all(&blob_dir).unwrap();
    fs::create_dir_all(dp_dir.path().join("transcripts/ses_race")).unwrap();

    let cids = [
        "tchk_race_retire",
        "tchk_race_reupload",
        "tchk_race_stable",
        "tchk_race_budget",
    ];
    let mut ops = Vec::new();
    for (idx, cid) in cids.iter().enumerate() {
        let rel = format!("blobs/transcripts/ses_race/{cid}.jsonl.zst");
        fs::write(blob_dir.join(format!("{cid}.jsonl.zst")), &plain_payload).unwrap();
        let ts = format!("2026-02-15T10:00:0{idx}Z");
        ops.push(OpPayload::TranscriptChunkRecorded {
            chunk_id: (*cid).into(),
            session_id: "ses_race".into(),
            host: "codex".into(),
            workstream_id: None,
            cwd: String::new(),
            repo_root: String::new(),
            blob_rel_path: rel,
            blake3_hash: b3.clone(),
            start_turn_index: idx as i64,
            end_turn_index: idx as i64,
            turn_count: 1,
            user_turn_count: 1,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: ts.clone(),
            last_ts: ts.clone(),
            timestamp: ts.clone(),
        });
        let rk = format!("transcripts/ses_race/{cid}-enc.jsonl.zst.enc");
        let wire = kernel_sync::crypto::encrypt_segment(&key, &rk, &plain_payload).unwrap();
        fs::write(dp_dir.path().join(&rk), wire).unwrap();
        ops.push(OpPayload::TranscriptRemoteObjectRecorded {
            session_id: "ses_race".into(),
            chunk_id: (*cid).into(),
            destination_id: dest_id.clone(),
            remote_key: rk,
            blake3_hash: b3.clone(),
            encrypted: true,
            state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
            key_fingerprint: Some(key_fp.clone()),
            timestamp: ts,
        });
    }
    // Seed a foreign plaintext `intent` on `tchk_race_retire` (safe to skip at T0 while still intent).
    let foreign_plain_rk =
        "transcripts/ses_race/tchk_race_retire-foreign99-plain.jsonl.zst".to_string();
    fs::write(dp_dir.path().join(&foreign_plain_rk), &plain_payload).unwrap();
    ops.push(OpPayload::TranscriptRemoteObjectRecorded {
        session_id: "ses_race".into(),
        chunk_id: "tchk_race_retire".into(),
        destination_id: dest_id.clone(),
        remote_key: foreign_plain_rk.clone(),
        blake3_hash: b3.clone(),
        encrypted: false,
        state: Some(kernel_store::apply::TX_OBJ_STATE_INTENT.into()),
        key_fingerprint: None,
        timestamp: "2026-02-15T10:00:10Z".into(),
    });
    store.commit_ops(ActorRef::default(), None, ops).unwrap();

    let chunks: std::collections::HashMap<String, _> = store
        .list_transcript_chunks_for_sync()
        .unwrap()
        .into_iter()
        .map(|c| (c.chunk_id.clone(), c))
        .collect();

    // T0: capture prefetched cache before concurrent commits.
    let mut prefetched = super::sync_transcripts::PrefetchedRemoteObjects::load(&store, &dest_ids)
        .unwrap();
    for cid in cids {
        assert!(
            prefetched
                .try_fast_skip(&store, &dest_ids, &my_replica_id, &chunks[cid], Some(&key))
                .unwrap(),
            "chunk {cid} should be fast-skippable at T0"
        );
    }

    // Counterexample 1: concurrent commit promotes foreign plaintext `intent` -> `uploaded`.
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_race".into(),
                chunk_id: "tchk_race_retire".into(),
                destination_id: dest_id.clone(),
                remote_key: foreign_plain_rk.clone(),
                blake3_hash: b3.clone(),
                encrypted: false,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-15T10:01:00Z".into(),
            }],
        )
        .unwrap();
    assert!(
        !prefetched
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_retire"],
                Some(&key),
            )
            .unwrap(),
        "generation invalidation MUST refuse fast-skip when foreign plaintext intent promotes to uploaded"
    );
    // Untouched chunk still fast-skips cleanly on the refreshed generation!
    assert!(
        prefetched
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_stable"],
                Some(&key),
            )
            .unwrap(),
        "untouched chunk must still fast-skip after single refresh"
    );

    // Counterexample 2: concurrent commit retires the sole encrypted receipt on `tchk_race_reupload`.
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_race".into(),
                chunk_id: "tchk_race_reupload".into(),
                destination_id: dest_id.clone(),
                remote_key: "transcripts/ses_race/tchk_race_reupload-enc.jsonl.zst.enc".into(),
                blake3_hash: b3.clone(),
                encrypted: true,
                state: Some(kernel_store::apply::TX_OBJ_STATE_RETIRING.into()),
                key_fingerprint: Some(key_fp.clone()),
                timestamp: "2026-02-15T10:02:00Z".into(),
            }],
        )
        .unwrap();
    assert!(
        !prefetched
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_reupload"],
                Some(&key),
            )
            .unwrap(),
        "generation invalidation MUST refuse fast-skip when sole encrypted receipt transitions to retiring"
    );

    // Exhaust remaining refresh budget (2 used so far; 3 more bumps exceed MAX_PREFETCH_REFRESHES=4)
    // and prove stale cache fails closed (`Ok(false)`) instead of trusting stale state.
    for bump in 0..3usize {
        store
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_race".into(),
                    chunk_id: "tchk_race_budget".into(),
                    destination_id: dest_id.clone(),
                    remote_key: format!("transcripts/ses_race/tchk_race_budget-extra-{bump}.jsonl.zst.enc"),
                    blake3_hash: b3.clone(),
                    encrypted: true,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(key_fp.clone()),
                    timestamp: format!("2026-02-15T10:03:0{bump}Z"),
                }],
            )
            .unwrap();
        let skipped = prefetched
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_stable"],
                Some(&key),
            )
            .unwrap();
        if bump < 2 {
            assert!(skipped, "refreshes 3..=4 still refresh and fast-skip untouched chunk");
        } else {
            assert!(
                !skipped,
                "once MAX_PREFETCH_REFRESHES is exhausted, stale prefetch MUST fall back to live check"
            );
        }
    }

    // End-to-end sync_data_plane heals both Counterexample 1 (retires promoted plaintext)
    // and Counterexample 2 (re-uploads fresh encrypted copy for `tchk_race_reupload`).
    let rep = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: Some(1),
            expected_key_fingerprint: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(rep.transcripts_pushed, 1, "tchk_race_reupload must re-upload");
    let retire_objs = store
        .list_remote_objects_for_chunk(&dest_id, "tchk_race_retire")
        .unwrap();
    assert!(
        retire_objs
            .iter()
            .all(|o| o.encrypted || o.state != kernel_store::apply::TX_OBJ_STATE_UPLOADED),
        "promoted foreign plaintext copy must be retired: {retire_objs:?}"
    );
    let reup_objs = store
        .list_remote_objects_for_chunk(&dest_id, "tchk_race_reupload")
        .unwrap();
    assert!(
        reup_objs
            .iter()
            .any(|o| o.encrypted && o.state == kernel_store::apply::TX_OBJ_STATE_UPLOADED),
        "tchk_race_reupload must have a fresh uploaded encrypted receipt: {reup_objs:?}"
    );

    // Counterexample 3 (forward-only snapshot-swap projection poisoning):
    // Prefetch captures a valid skip at even generation G, then a failed forward-only staged-tail
    // snapshot activation poisons `store.is_projection_dirty()`. Both `try_fast_skip` and
    // `sync_data_plane` MUST fail closed instead of trusting cached receipts on a dirty projection.
    let mut poisoned_prefetch =
        super::sync_transcripts::PrefetchedRemoteObjects::load(&store, &dest_ids).unwrap();
    let gen_before_poison = store.transcript_remote_objects_gen();
    assert!(
        poisoned_prefetch
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_stable"],
                Some(&key),
            )
            .unwrap(),
        "tchk_race_stable should fast-skip before projection poisoning"
    );

    let peer_snap_dir = tempdir().unwrap();
    let peer_snap = Store::open(peer_snap_dir.path()).unwrap();
    peer_snap
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TimelineAppend {
                id: "tml_poison_snap".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "snapshot base".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: "2026-02-15T10:04:00Z".into(),
            }],
        )
        .unwrap();
    let (manifest, _) = peer_snap.compact_local(30, false).unwrap();
    let snap_chunks: Vec<(String, Vec<u8>)> = manifest
        .chunks
        .iter()
        .map(|ch| {
            (
                ch.blake3_hash.clone(),
                fs::read(kernel_store::SnapshotManager::chunk_path(
                    peer_snap.store_dir(),
                    &ch.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();

    let peer_tail_dir = tempdir().unwrap();
    let peer_tail = Store::open(peer_tail_dir.path()).unwrap();
    peer_tail
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TimelineAppend {
                id: "tml_poison_tail".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "uncovered staged tail".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
                timestamp: "2026-02-15T10:04:01Z".into(),
            }],
        )
        .unwrap();
    let tail_seg_path = peer_tail.seal_wal().unwrap().unwrap();
    let tail_rep_id = peer_tail.replica().replica_id;
    let tail_fname = tail_seg_path.file_name().unwrap().to_string_lossy().to_string();
    let tail_bytes = fs::read(&tail_seg_path).unwrap();

    fs::create_dir_all(store.store_dir().join("ops")).unwrap();
    fs::write(store.store_dir().join("ops").join(&tail_rep_id), b"not-a-dir").unwrap();
    let mut staged_bag = kernel_store::StagedTailBag::new(store.store_dir().to_path_buf());
    staged_bag
        .push(tail_rep_id, tail_fname, tail_bytes)
        .unwrap();
    let poison_err = store
        .restore_or_merge_remote_snapshot_with_staged_tails(
            &manifest,
            &snap_chunks,
            staged_bag.entries(),
            None,
            false,
        )
        .unwrap_err();
    assert!(
        store.is_projection_dirty(),
        "forward-only tail publish failure must poison projection (err: {poison_err})"
    );
    let gen_after_poison = store.transcript_remote_objects_gen();
    assert!(gen_after_poison > gen_before_poison && gen_after_poison % 2 == 0);
    assert!(store.list_remote_objects_for_destinations_with_gen(&[]).is_err());
    assert!(
        !poisoned_prefetch
            .try_fast_skip(
                &store,
                &dest_ids,
                &my_replica_id,
                &chunks["tchk_race_stable"],
                Some(&key),
            )
            .unwrap(),
        "try_fast_skip MUST reject cached skips once projection is poisoned"
    );
    assert!(
        sync_data_plane(
            &store,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false,
                verify_remote_budget: Some(1),
                expected_key_fingerprint: None,
            },
        )
        .await
        .is_err(),
        "sync_data_plane MUST fail closed on a poisoned SQLite projection"
    );
}

