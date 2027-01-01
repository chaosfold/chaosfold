use super::*;

#[tokio::test]
async fn data_plane_status_resolution_covers_local_cloud_providers_and_errors() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let rt = DataPlaneRuntime::default();

    // 1. Default local mode
    let st = rt.status(&store).unwrap();
    assert!(!st.configured);
    assert!(!st.ready);
    assert_eq!(st.provider, "local");
    let noop = rt
        .sync(Arc::clone(&store), DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert!(noop.skipped);

    // Rekey against local-only data_plane must fail cleanly rather than reporting skipped
    assert!(rt
        .sync(
            Arc::clone(&store),
            DataPlaneSyncRequest {
                rekey: true,
                ..Default::default()
            }
        )
        .await
        .is_err());

    // 2. mode=opendal without mount or sync.opendal -> unavailable
    let mut cfg = Config::default();
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        share_sync_opendal: false,
        ..Default::default()
    };
    write_config(dir.path(), &cfg);
    assert!(!data_plane_status(&store).unwrap().ready);
    assert!(sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .is_err());

    // 3. Unknown mount_name
    cfg.data_plane.mount_name = "missing_mount".into();
    write_config(dir.path(), &cfg);
    assert!(data_plane_status(&store)
        .unwrap()
        .detail
        .contains("not found"));

    // 4. Unsupported provider + empty fs root
    cfg.mounts.insert("bad".into(), mk_mount("ftp", "", "", ""));
    cfg.data_plane.mount_name = "bad".into();
    write_config(dir.path(), &cfg);
    assert!(data_plane_status(&store)
        .unwrap()
        .detail
        .contains("unsupported"));

    cfg.mounts
        .insert("fs_empty".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane.mount_name = "fs_empty".into();
    cfg.data_plane.root = String::new().into();
    write_config(dir.path(), &cfg);
    assert!(!data_plane_status(&store).unwrap().ready);

    // 5. S3 / R2 provider resolution (missing creds -> unavailable; valid creds + virtual_host_style/disable_if_match -> ready)
    for (name, backend, region, endpoint, vhost, no_if_match) in [
        ("m_s3", "s3", "us-west-2", "https://s3.example.com", false, false),
        ("m_s3_default_ep", "s3", "us-east-1", "", false, false),
        ("m_r2_vhost", "r2", "auto", "https://storage.example.com", true, true),
    ] {
        let mut m = mk_mount(backend, "test-bucket-123", region, endpoint);
        m.virtual_host_style = vhost;
        m.disable_write_with_if_match = no_if_match;
        cfg.mounts.insert(name.into(), m);
        cfg.data_plane.mount_name = name.into();
        cfg.data_plane.root = "/cf/".into();
        write_config(dir.path(), &cfg);

        // Without credentials -> unavailable
        let missing = data_plane_status(&store).unwrap();
        assert!(!missing.ready);

        // With credentials.toml -> ready
        let mut creds = CredentialsFile::default();
        creds.mounts.insert(
            name.into(),
            MountCredentials {
                region: region.into(),
                endpoint: endpoint.into(),
                access_key_id: "test-access-key-id".into(),
                secret_access_key: "SECRET_DUMMY".into(),
            },
        );
        creds.save_secure(dir.path()).unwrap();
        let ok_st = data_plane_status(&store).unwrap();
        assert!(ok_st.ready, "expected ready for {name}: {}", ok_st.detail);
        let resolved_dp = resolve_ready_data_plane(&store).unwrap();
        assert_eq!(resolved_dp.destination_id().len(), 16);
        if name == "m_s3" {
            let mut alt_dp = resolved_dp;
            let id_a = alt_dp.destination_id();
            alt_dp.endpoint = "https://other-s3.example.com".into();
            assert_ne!(
                id_a,
                alt_dp.destination_id(),
                "cloud destination_id must include effective endpoint"
            );
        }
        fs::remove_file(dir.path().join("credentials.toml")).unwrap();
    }

    // S3 empty bucket branch
    cfg.mounts
        .insert("m_s3_nobkt".into(), mk_mount("s3", "", "", ""));
    cfg.data_plane.mount_name = "m_s3_nobkt".into();
    write_config(dir.path(), &cfg);
    assert!(!data_plane_status(&store).unwrap().ready);

    // share_sync_opendal fallback using fs
    let shared_root = dir.path().join("shared_dp");
    cfg.data_plane.mount_name = String::new();
    cfg.data_plane.share_sync_opendal = true;
    cfg.data_plane.root = String::new().into();
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = shared_root.to_string_lossy().to_string().into();
    write_config(dir.path(), &cfg);
    let shared_st = data_plane_status(&store).unwrap();
    assert!(shared_st.ready);
    assert_eq!(shared_st.mount_name, "sync_opendal");
    assert!(shared_root.join(".tmp").is_dir());

    // Guardrails: missing mount sentinel or missing parent directory fails closed!
    cfg.sync.opendal.mount_sentinel = ".cf-mounted".into();
    write_config(dir.path(), &cfg);
    assert!(!data_plane_status(&store).unwrap().ready);
    std::fs::write(shared_root.join(".cf-mounted"), b"ok").unwrap();
    assert!(data_plane_status(&store).unwrap().ready);

    cfg.sync.opendal.mount_sentinel = String::new().into();
    let unmounted_nested = dir.path().join("disconnected_nas/sub_dp");
    cfg.sync.opendal.root = unmounted_nested.to_string_lossy().to_string().into();
    write_config(dir.path(), &cfg);
    assert!(!data_plane_status(&store).unwrap().ready);
    assert!(!dir.path().join("disconnected_nas").exists());

    assert_eq!(normalize_key_prefix(""), "");
    assert_eq!(normalize_key_prefix("/a/b/"), "a/b/");
}

#[tokio::test]
async fn two_replica_encrypted_transcript_and_table_sync_roundtrip() {
    let remote_bucket = tempdir().unwrap();
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();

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

    write_config(home_a.path(), &make_cfg(false));
    write_config(home_b.path(), &make_cfg(false));

    let store_a = Store::open(home_a.path()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();

    // Replica A ingests a real transcript file + creates a crystallized table
    let transcript_src = home_a.path().join("session.jsonl");
    fs::write(
        &transcript_src,
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-01-18T01:00:00Z\",\"content\":\"We decided to use DataFusion for analytical SQL\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-01-18T01:00:05Z\",\"content\":\"Recorded decision: embedded Apache DataFusion.\"}\n"
        ),
    )
    .unwrap();
    let ingest = store_a
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &transcript_src, host_hint: "generic", session_id_override: Some("ses_cross_device"), workstream_id: None, cwd: "/tmp/repo", repo_root: "/tmp/repo", actor: ActorRef::default() })
        .unwrap();
    assert!(!ingest.skipped);
    assert_eq!(ingest.new_turns, 2);

    // Fail-closed check: without sync.key, transcript sync MUST error (never plaintext!)
    assert!(sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .is_err());

    // Provision identical 32-byte XChaCha20-Poly1305 key on Replica A and Replica B
    let key = generate_key_bytes();
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    // Replica A pushes encrypted transcript
    let rep_a = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_a.transcripts_pushed, 1);
    assert_eq!(rep_a.tables_pushed, 0);
    assert!(rep_a.bytes_uploaded > 0);

    // Second sync on Replica A is an idempotent no-op
    let rep_a2 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_a2.transcripts_pushed, 0);
    assert_eq!(rep_a2.tables_pushed, 0);

    // Replicate Control Plane sealed segment from Replica A -> Replica B (simulating Git sync)
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    store_b.commit_ops(
        ActorRef::default(),
        Some("personal"),
        ops_a.into_iter().map(|e| e.payload).collect(),
    )
    .unwrap();

    // Before Data Plane sync, Replica B has 1 remote unhydrated chunk
    let st_b_before = data_plane_status(&store_b).unwrap();
    assert_eq!(st_b_before.remote_unhydrated_chunks, 1);

    // Replica B runs Data Plane sync -> decrypts & hydrates transcript!
    let rep_b = sync_data_plane(&store_b, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep_b.transcripts_hydrated, 1);
    assert_eq!(rep_b.turns_hydrated, 2);
    assert_eq!(rep_b.tables_pulled, 0);
    assert!(rep_b.bytes_downloaded > 0);

    let st_b_after = data_plane_status(&store_b).unwrap();
    assert_eq!(st_b_after.remote_unhydrated_chunks, 0);
    assert_eq!(st_b_after.local_transcript_chunks, 1);
    assert_eq!(
        store_b
            .read_transcript_turns("ses_cross_device", 0, 10)
            .unwrap()
            .len(),
        2
    );
    // Golden Invariant stays 100% green on Replica B after hydration!
    assert!(store_b.doctor_verify().unwrap().ok);

    // Missing remote transcript chunk is noted gracefully without failing
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "chk_not_uploaded".into(),
                session_id: "ses_missing".into(),
                host: "codex".into(),
                cwd: "/tmp".into(),
                repo_root: "/tmp".into(),
                workstream_id: None,
                blob_rel_path: "blobs/transcripts/ses_missing/c1.jsonl.zst".into(),
                blake3_hash: "0123456789abcdef0123456789abcdef".into(),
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
            }],
        )
        .unwrap();
    let not_found_rep = sync_data_plane(
        &store_b,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: None,
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(not_found_rep.notes.len(), 1);
}
