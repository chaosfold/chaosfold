use super::*;

#[tokio::test]
async fn paired_sanitized_transcript_sessions_purge_isolated_locally_remotely_and_on_clean_home_restore()
{
    let home_a = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    cfg.data_plane.mode = "opendal".into();
    cfg.data_plane.mount_name = "m_fs".into();
    cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string().into();
    cfg.data_plane.sync_transcripts = true;
    cfg.data_plane.transcript_encryption =
        kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.data_plane.sync_tables = false;
    write_config(home_a.path(), &cfg);
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store_a = Store::open(home_a.path()).unwrap();
    let f_under = home_a.path().join("u.jsonl");
    let f_colon = home_a.path().join("c.jsonl");
    let f_dot = home_a.path().join("d.jsonl");
    fs::write(
        &f_under,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:00:00Z\",\"content\":\"underscore session\"}\n",
    )
    .unwrap();
    fs::write(
        &f_colon,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:00:30Z\",\"content\":\"colon session shares sanitized dir\"}\n",
    )
    .unwrap();
    fs::write(
        &f_dot,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T01:01:00Z\",\"content\":\"dot session matches LIKE wildcard\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &f_under, host_hint: "generic", session_id_override: Some("ses_a_b"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &f_colon, host_hint: "generic", session_id_override: Some("ses_a:b"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &f_dot, host_hint: "generic", session_id_override: Some("ses_a.b"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();

    let sync_a = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(sync_a.transcripts_pushed, 3);

    let chunks_before = store_a.list_transcript_chunks_for_sync().unwrap();
    let colon_blob_rel = chunks_before
        .iter()
        .find(|c| c.session_id == "ses_a:b")
        .unwrap()
        .blob_rel_path
        .clone();
    let dot_blob_rel = chunks_before
        .iter()
        .find(|c| c.session_id == "ses_a.b")
        .unwrap()
        .blob_rel_path
        .clone();

    // Purge ONLY `ses_a_b` -> must delete exactly 1 local blob & 1 remote object,
    // leaving BOTH `ses_a:b` (same sanitized dir `ses_a_b`!) and `ses_a.b` (SQL LIKE `_` match!) untouched!
    let purge = purge_transcript_session_with_remote(&store_a, "ses_a_b", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(purge.removed_blobs, 1);
    assert_eq!(purge.removed_remote_blobs, 1);
    assert_eq!(purge.unresolved_remote_blobs, 0);
    assert!(store_a.data_store_dir().join(&colon_blob_rel).is_file());
    assert!(store_a.data_store_dir().join(&dot_blob_rel).is_file());
    assert_eq!(
        fs::read_dir(dp_dir.path().join("transcripts/ses_a_b"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(
        fs::read_dir(dp_dir.path().join("transcripts/ses_a.b"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(
        store_a
            .list_transcript_remote_objects("ses_a:b")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store_a
            .list_transcript_remote_objects("ses_a.b")
            .unwrap()
            .len(),
        1
    );
    assert!(store_a
        .list_transcript_remote_objects("ses_a_b")
        .unwrap()
        .is_empty());

    // Restore into a clean fresh home_b with ONLY OpLog + sync.key + config.toml + dp_dir
    let home_b = tempdir().unwrap();
    write_config(home_b.path(), &cfg);
    fs::copy(
        home_a.path().join("sync.key"),
        home_b.path().join("sync.key"),
    )
    .unwrap();
    let oplog_src = home_a.path().join("store/ops");
    let oplog_dst = home_b.path().join("store/ops");
    fs::create_dir_all(&oplog_dst).unwrap();
    for entry in fs::read_dir(&oplog_src).unwrap().flatten() {
        if entry.path().is_file() {
            fs::copy(entry.path(), oplog_dst.join(entry.file_name())).unwrap();
        }
    }
    let store_b = Store::open(home_b.path()).unwrap();
    let hyd = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(hyd.skipped_missing_blobs, 0);
    assert_eq!(hyd.transcripts_hydrated, 2);
    let turns_colon = store_b
        .read_transcript_turns("ses_a:b", 0, 10)
        .unwrap();
    assert_eq!(turns_colon.len(), 1);
    assert_eq!(turns_colon[0].content, "colon session shares sanitized dir");
    let turns_dot = store_b
        .read_transcript_turns("ses_a.b", 0, 10)
        .unwrap();
    assert_eq!(turns_dot.len(), 1);
    assert_eq!(turns_dot[0].content, "dot session matches LIKE wildcard");
    assert!(store_b
        .get_transcript_session("ses_a_b")
        .unwrap()
        .unwrap()
        .purged);

    // Write-ahead intent durability: even if `dp.op.write` itself fails mid-upload (or crashes),
    // `TranscriptRemoteObjectRecorded` is ALREADY committed beforehand and purge cleans it up idempotently!
    let dp_tx_fail = tempdir().unwrap();
    fs::write(dp_tx_fail.path().join("transcripts"), b"blocker").unwrap();
    let mut fail_cfg = cfg.clone();
    fail_cfg.data_plane.root = dp_tx_fail.path().to_string_lossy().to_string().into();
    write_config(home_b.path(), &fail_cfg);
    assert!(sync_data_plane(
        &store_b,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .is_err());
    let fail_dest = resolve_ready_data_plane(&store_b).unwrap().destination_id();
    let tracked_for_fail: Vec<_> = store_b
        .list_transcript_remote_objects("ses_a:b")
        .unwrap()
        .into_iter()
        .chain(store_b.list_transcript_remote_objects("ses_a.b").unwrap())
        .filter(|r| r.destination_id == fail_dest)
        .collect();
    assert_eq!(tracked_for_fail.len(), 1);
    let tracked_sid = tracked_for_fail[0].session_id.clone();
    fs::remove_file(dp_tx_fail.path().join("transcripts")).unwrap();
    let p_wa = purge_transcript_session_with_remote(&store_b, &tracked_sid, ActorRef::default())
        .await
        .unwrap();
    assert_eq!(p_wa.removed_remote_blobs, 0);
    assert_eq!(p_wa.pending_remote_rechecks, 1);
    assert_eq!(p_wa.unresolved_remote_blobs, 0);
}

#[tokio::test]
async fn legacy_fs_trailing_slash_receipts_hydrate_rekey_retire_and_purge_across_upgrade() {
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let raw_slash_root = format!("{}/", dp_dir.path().to_string_lossy().trim_end_matches('/'));
    let legacy_dest_id =
        blake3::hash(format!("fs\0\0\0{}", raw_slash_root).as_bytes()).to_hex()[..16].to_string();
    let other_dest_id =
        blake3::hash(b"fs\0\0\0/Volumes/DemoDrive/other-dp").to_hex()[..16].to_string();

    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    cfg.data_plane.mode = "opendal".into();
    cfg.data_plane.mount_name = "m_fs".into();
    cfg.data_plane.root = raw_slash_root.clone().into();
    cfg.data_plane.sync_transcripts = true;
    cfg.data_plane.transcript_encryption =
        kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.data_plane.sync_tables = false;
    write_config(home_a.path(), &cfg);
    write_config(home_b.path(), &cfg);
    let key = generate_key_bytes();
    let key_fp = kernel_sync::crypto::key_fingerprint(&key);
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store_a = Store::open(home_a.path()).unwrap();
    let dp = resolve_ready_data_plane(&store_a).unwrap();
    assert_ne!(
        dp.destination_id(),
        legacy_dest_id,
        "canonical fs destination_id must differ from pre-normalization trailing-slash hash"
    );
    assert!(dp.matches_destination_id(&legacy_dest_id));
    assert!(!dp.matches_destination_id(&other_dest_id));

    let f_hyd = home_a.path().join("legacy_hyd.jsonl");
    let f_purge = home_a.path().join("legacy_purge.jsonl");
    fs::write(
        &f_hyd,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T02:00:00Z\",\"content\":\"legacy trailing slash hydration\"}\n",
    )
    .unwrap();
    fs::write(
        &f_purge,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T02:05:00Z\",\"content\":\"legacy trailing slash purge\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &f_hyd,
            host_hint: "generic",
            session_id_override: Some("ses_legacy_hyd"),
            workstream_id: None,
            cwd: "",
            repo_root: "",
            actor: ActorRef::default(),
        })
        .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &f_purge,
            host_hint: "generic",
            session_id_override: Some("ses_legacy_purge"),
            workstream_id: None,
            cwd: "",
            repo_root: "",
            actor: ActorRef::default(),
        })
        .unwrap();

    // Seed pre-normalization encrypted remote objects & receipts using legacy_dest_id.
    let chunks = store_a.list_transcript_chunks_for_sync().unwrap();
    let hyd_chunk = chunks
        .iter()
        .find(|c| c.session_id == "ses_legacy_hyd")
        .unwrap()
        .clone();
    let purge_chunk = chunks
        .iter()
        .find(|c| c.session_id == "ses_legacy_purge")
        .unwrap()
        .clone();
    let hyd_key = format!("transcripts/ses_legacy_hyd/{}-legacy.jsonl.zst.enc", hyd_chunk.chunk_id);
    let purge_key = format!(
        "transcripts/ses_legacy_purge/{}-legacy.jsonl.zst.enc",
        purge_chunk.chunk_id
    );
    let hyd_plain = fs::read(store_a.data_store_dir().join(&hyd_chunk.blob_rel_path)).unwrap();
    let purge_plain = fs::read(store_a.data_store_dir().join(&purge_chunk.blob_rel_path)).unwrap();
    dp.write(&hyd_key, kernel_sync::crypto::encrypt_segment(&key, &hyd_key, &hyd_plain).unwrap())
        .await
        .unwrap();
    dp.write(
        &purge_key,
        kernel_sync::crypto::encrypt_segment(&key, &purge_key, &purge_plain).unwrap(),
    )
    .await
    .unwrap();

    let now = "2026-02-08T02:10:00Z".to_string();
    store_a
        .append_monotonic_ops(
            ActorRef::default(),
            None,
            vec![
                kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
                    session_id: "ses_legacy_hyd".into(),
                    chunk_id: hyd_chunk.chunk_id.clone(),
                    destination_id: legacy_dest_id.clone(),
                    remote_key: hyd_key.clone(),
                    blake3_hash: hyd_chunk.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(key_fp.clone()),
                    timestamp: now.clone(),
                },
                kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
                    session_id: "ses_legacy_purge".into(),
                    chunk_id: purge_chunk.chunk_id.clone(),
                    destination_id: legacy_dest_id.clone(),
                    remote_key: purge_key.clone(),
                    blake3_hash: purge_chunk.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(key_fp.clone()),
                    timestamp: now.clone(),
                },
                kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
                    session_id: "ses_legacy_purge".into(),
                    chunk_id: purge_chunk.chunk_id.clone(),
                    destination_id: other_dest_id.clone(),
                    remote_key: "transcripts/ses_legacy_purge/other.jsonl.zst.enc".into(),
                    blake3_hash: purge_chunk.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: Some(key_fp.clone()),
                    timestamp: now,
                },
            ],
        )
        .unwrap();

    // 1. Cold Replica B hydrates legacy trailing-slash receipts via BOTH on-demand and sync_data_plane!
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();
    for entry in ops_a {
        store_b
            .commit_ops(ActorRef::default(), Some(&entry.scope_id), vec![entry.payload])
            .unwrap();
    }
    assert_eq!(
        hydrate_transcript_session_on_demand(&store_b, "ses_legacy_hyd").await,
        1
    );
    let rep_b = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_b.transcripts_hydrated, 1);
    assert_eq!(rep_b.skipped_missing_blobs, 0);
    assert!(!rep_b.incomplete);

    // 2. Purge deletes the live legacy trailing-slash remote blob while retaining unrelated other_dest_id.
    assert!(dp.exists(&purge_key).await);
    let purge_rep =
        purge_transcript_session_with_remote(&store_a, "ses_legacy_purge", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(purge_rep.removed_remote_blobs, 1);
    assert_eq!(purge_rep.retained_other_destinations, 1);
    assert_eq!(purge_rep.unresolved_remote_blobs, 0);
    assert!(!dp.exists(&purge_key).await);

    // 3. Ordinary sync on A skips redundant upload; rekey retires & sweeps the legacy remote copy
    // after verifying the new canonical-destination copy exists!
    let skip_a = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(skip_a.transcripts_pushed, 0);

    let rekey_a = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true,
            verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(rekey_a.transcripts_pushed, 1);
    assert!(!rekey_a.incomplete);
    assert!(
        !dp.exists(&hyd_key).await,
        "deferred cleanup must delete retired legacy fs copy once canonical rekey survivor exists"
    );

    // 4. Deduplicated upload count across canonical + legacy trailing-slash markers for one remote_key.
    store_a
        .record_data_plane_upload(
            &format!("todo_image:{legacy_dest_id}:todo_images/demo.png"),
            "todo_images/demo.png",
            "todo_image",
            "h1",
            256,
            false,
        )
        .unwrap();
    store_a
        .record_data_plane_upload(
            &dp.upload_marker("todo_image", "todo_images/demo.png"),
            "todo_images/demo.png",
            "todo_image",
            "h1",
            256,
            false,
        )
        .unwrap();
    let status_a = data_plane_status(&store_a).unwrap();
    assert_eq!(status_a.uploaded_objects, 1);
    assert_eq!(status_a.uploaded_bytes, 256);
    assert_eq!(
        store_a.count_data_plane_uploads_for_destinations(&[]).unwrap(),
        (0, 0)
    );
}

#[tokio::test]
async fn ambiguous_legacy_tilde_destination_id_never_triggers_foreign_purge_confirmation() {
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir_a = tempdir().unwrap();
    let dp_dir_b = tempdir().unwrap();
    let tilde_dest_id = blake3::hash(b"fs\0\0\0~/archive").to_hex()[..16].to_string();

    let mk_cfg = |root: &std::path::Path| {
        let mut cfg = Config::default();
        cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
        cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
        cfg.data_plane.mode = "opendal".into();
        cfg.data_plane.mount_name = "m_fs".into();
        cfg.data_plane.root = root.to_string_lossy().to_string().into();
        cfg.data_plane.sync_transcripts = true;
        cfg.data_plane.transcript_encryption =
            kernel_core::config::TranscriptEncryptionMode::None;
        cfg.data_plane.sync_tables = false;
        cfg
    };
    write_config(home_a.path(), &mk_cfg(dp_dir_a.path()));
    write_config(home_b.path(), &mk_cfg(dp_dir_b.path()));

    let store_a = Store::open(home_a.path()).unwrap();
    let dp_a = resolve_ready_data_plane(&store_a).unwrap();
    let f = home_a.path().join("alice_chat.jsonl");
    fs::write(
        &f,
        "{\"role\":\"user\",\"timestamp\":\"2026-02-08T03:00:00Z\",\"content\":\"private replica A transcript\"}\n",
    )
    .unwrap();
    store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &f,
            host_hint: "generic",
            session_id_override: Some("ses_tilde_iso"),
            workstream_id: None,
            cwd: "",
            repo_root: "",
            actor: ActorRef::default(),
        })
        .unwrap();
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let remote_key = format!("transcripts/ses_tilde_iso/{}-alice.jsonl.zst", chunk.chunk_id);
    let plain_zst = fs::read(store_a.data_store_dir().join(&chunk.blob_rel_path)).unwrap();
    dp_a.write(&remote_key, plain_zst).await.unwrap();
    store_a
        .append_monotonic_ops(
            ActorRef::default(),
            None,
            vec![kernel_store::MonotonicOp::TranscriptRemoteObjectRecorded {
                session_id: "ses_tilde_iso".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: tilde_dest_id.clone(),
                remote_key: remote_key.clone(),
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: false,
                state: Some(kernel_store::apply::TX_OBJ_STATE_UPLOADED.into()),
                key_fingerprint: None,
                timestamp: "2026-02-08T03:05:00Z".into(),
            }],
        )
        .unwrap();

    // Replicate Control Plane OpLog from A -> B (distinct physical directory dp_dir_b).
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();
    let dp_b = resolve_ready_data_plane(&store_b).unwrap();
    assert!(!dp_b.matches_destination_id(&tilde_dest_id));
    for entry in ops_a {
        store_b
            .commit_ops(ActorRef::default(), Some(&entry.scope_id), vec![entry.payload])
            .unwrap();
    }

    // Purging on B MUST NOT claim ownership of the ambiguous legacy `~/archive` receipt or confirm delete!
    let purge_b =
        purge_transcript_session_with_remote(&store_b, "ses_tilde_iso", ActorRef::default())
            .await
            .unwrap();
    assert_eq!(purge_b.removed_remote_blobs, 0);
    assert_eq!(purge_b.retained_other_destinations, 1);
    assert_eq!(purge_b.unresolved_remote_blobs, 0);

    // Replay B's ops back to A: A's receipt MUST remain un-confirmed and A's physical blob remains intact.
    store_b.seal_wal().unwrap();
    let (ops_b, _, _) = OpLogManager::read_all_ops(store_b.store_dir()).unwrap();
    for entry in ops_b {
        store_a
            .commit_ops(ActorRef::default(), Some(&entry.scope_id), vec![entry.payload])
            .unwrap();
    }
    let a_objs = store_a.list_transcript_remote_objects("ses_tilde_iso").unwrap();
    assert_eq!(a_objs.len(), 1);
    assert_eq!(a_objs[0].destination_id, tilde_dest_id);
    assert_eq!(a_objs[0].state, kernel_store::apply::TX_OBJ_STATE_UPLOADED);
    assert!(dp_a.exists(&remote_key).await);
}


