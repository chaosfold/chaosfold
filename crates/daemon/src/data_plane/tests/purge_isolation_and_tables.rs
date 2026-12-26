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
    cfg.data_plane.root = dp_dir.path().to_string_lossy().to_string();
    cfg.data_plane.sync_transcripts = true;
    cfg.data_plane.transcript_encryption =
        kernel_core::config::TranscriptEncryptionMode::XChaCha20Poly1305;
    cfg.data_plane.sync_tables = false;
    write_config(home_a.path(), &cfg);
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key, true).unwrap();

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
    fail_cfg.data_plane.root = dp_tx_fail.path().to_string_lossy().to_string();
    write_config(home_b.path(), &fail_cfg);
    assert!(sync_data_plane(
        &store_b,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None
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

