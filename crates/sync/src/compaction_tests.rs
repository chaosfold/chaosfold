use super::*;

#[test]
fn select_segments_for_remote_gc_covers_cipher_seq_frontier_and_grace_window() {
    let cipher = SyncCipher::XChaCha20Poly1305([7u8; 32]);
    let now_ms = Utc::now().timestamp_millis();
    let mut frontier = BTreeMap::new();
    frontier.insert("rep_a".to_string(), 5);
    let covered_names: std::collections::BTreeSet<String> = [
        "rep_a/00000001-aaaaaaaaaaaaaaaa.seg.zst",
        "rep_a/00000002-0123456789abcdef.seg.zst",
        "rep_a/00000003-0123456789abcdef.seg.zst",
        "rep_a/00000004-0123456789abcdef.seg.zst",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let snap = SnapshotManifest {
        snapshot_id: "snap-gc-test".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: frontier.into(),
        covered_segment_names: covered_names,
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
    };

    let entries = vec![
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000001-0123456789abcdef.seg.zst".into(),
            replica_id: "rep_a".into(),
            filename: "00000001-0123456789abcdef.seg.zst".into(),
            modified_ms: Some(now_ms - 900_000),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/notaseq.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "notaseq.seg.zst.enc".into(),
            modified_ms: Some(now_ms - 900_000),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000006-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000006-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: Some(now_ms - 900_000),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000004-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000004-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: Some(now_ms),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000003-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000003-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: Some(now_ms - 900_000),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000002-0123456789abcdef.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000002-0123456789abcdef.seg.zst.enc".into(),
            modified_ms: None,
        },
    ];

    let gc = select_segments_for_remote_gc(&entries, &cipher, &snap, 600);
    // Unknown-age (`modified_ms: None`) entries MUST be retained when `grace_secs > 0` (`P2-14C`).
    let expected = vec!["ops/rep_a/00000003-0123456789abcdef.seg.zst.enc".to_string()];
    assert_eq!(gc, expected);
    let gc_now = select_segments_for_remote_gc(&entries, &cipher, &snap, 0);
    assert_eq!(gc_now.len(), 3);

    // P1-09: Same `(replica_id, seq)` with >1 distinct remote filename (colliding fork)
    // MUST NEVER be selected for remote GC even when `seq <= covered_seq` and `grace_secs == 0`.
    let colliding = vec![
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000001-aaaaaaaaaaaaaaaa.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000001-aaaaaaaaaaaaaaaa.seg.zst.enc".into(),
            modified_ms: Some(now_ms - 900_000),
        },
        RemoteSegmentEntry {
            rel_path: "ops/rep_a/00000001-bbbbbbbbbbbbbbbb.seg.zst.enc".into(),
            replica_id: "rep_a".into(),
            filename: "00000001-bbbbbbbbbbbbbbbb.seg.zst.enc".into(),
            modified_ms: Some(now_ms - 900_000),
        },
    ];
    assert!(select_segments_for_remote_gc(&colliding, &cipher, &snap, 0).is_empty());

    // R12-P0-02: Even when `00000001-aaaa` has ALREADY been deleted from remote, a late lone
    // fork `00000001-bbbb` NOT present in `covered_segment_names` MUST NEVER be GC'd!
    let late_lone_fork = vec![RemoteSegmentEntry {
        rel_path: "ops/rep_a/00000001-bbbbbbbbbbbbbbbb.seg.zst.enc".into(),
        replica_id: "rep_a".into(),
        filename: "00000001-bbbbbbbbbbbbbbbb.seg.zst.enc".into(),
        modified_ms: Some(now_ms - 900_000),
    }];
    assert!(select_segments_for_remote_gc(&late_lone_fork, &cipher, &snap, 0).is_empty());
}

#[test]
fn p1_05_and_p3_01_prepare_compaction_chunks_fails_closed_on_corrupt_local_and_verifies_encrypted_remote() {
    let tmp = tempfile::tempdir().unwrap();
    let store_dir = tmp.path();
    let key = crate::crypto::generate_key_bytes();
    let cipher = SyncCipher::XChaCha20Poly1305(key);
    let good_plain = b"valid-zst-chunk-payload";
    let good_hash = blake3::hash(good_plain).to_hex().to_string();
    let chunk_path = SnapshotManager::chunk_path(store_dir, &good_hash);
    fs::create_dir_all(chunk_path.parent().unwrap()).unwrap();
    // Genuine local chunk corruption kept in place when prepare_compaction_chunks runs!
    fs::write(&chunk_path, b"corrupt-local-bytes").unwrap();
    let mut snap = SnapshotManifest {
        snapshot_id: "snap-corrupt-local".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: kernel_store::ClaimedFrontier::new(),
        covered_segment_names: std::collections::BTreeSet::new(),
        chunks: vec![kernel_store::SnapshotChunkMeta {
            kind: "refs".into(),
            bucket: None,
            seq: 0,
            blake3_hash: good_hash.clone(),
            raw_bytes: good_plain.len() as u64,
            compressed_bytes: good_plain.len() as u64,
            row_count: 1,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
    };
    let err = prepare_compaction_chunks(store_dir, &cipher, &mut snap, 2, &HashMap::new())
        .err()
        .expect("corrupt local chunk MUST fail closed in prepare_compaction_chunks");
    assert!(
        err.to_string().contains("failed BLAKE3 verification before upload"),
        "unexpected error: {err}"
    );

    // Verify fetch_candidate_chunk_blobs NotFound fallback + AEAD & BLAKE3 mismatch handling
    struct PartialChunkRemote {
        manifest_bytes: Vec<u8>,
        chunks: HashMap<String, Result<Vec<u8>, &'static str>>,
    }
    impl ControlPlaneRemote for PartialChunkRemote {
        fn remote_url(&self) -> &str { "mem://partial" }
        fn branch(&self) -> &str { "main" }
        fn probe_remote_head(&self) -> Result<Option<String>> { Ok(None) }
        fn fetch_and_reset(&self) -> Result<Option<String>> { Ok(None) }
        fn read_manifest(&self) -> Result<Option<SyncManifest>> { Ok(None) }
        fn list_segments(&self) -> Result<Vec<RemoteSegmentEntry>> { Ok(vec![]) }
        fn read_segment(&self, _: &str) -> Result<Vec<u8>> { Err(anyhow!("unused")) }
        fn list_snapshot_chunks(&self) -> Result<Vec<String>> { Ok(self.chunks.keys().cloned().collect()) }
        fn read_snapshot_manifest(&self, _: &str) -> Result<Vec<u8>> { Ok(self.manifest_bytes.clone()) }
        fn read_snapshot_chunks_batch(&self, names: &[String], _: usize) -> Result<Vec<Vec<u8>>> {
            let mut out = Vec::with_capacity(names.len());
            for n in names {
                match self.chunks.get(n) {
                    Some(Ok(b)) => out.push(b.clone()),
                    Some(Err("not_found")) | None => {
                        return Err(anyhow::Error::new(crate::transport::SyncRemoteError::NotFound {
                            path: n.clone(),
                        }));
                    }
                    Some(Err(msg)) => return Err(anyhow!("{msg}")),
                }
            }
            Ok(out)
        }
        fn push_segments(&self, _: &SyncManifest, _: &[crate::transport::PendingUpload], _: &str) -> Result<crate::transport::PushOutcome> { Err(anyhow!("unused")) }
        fn push_compaction(&self, _: Option<&str>, _: &SyncManifest, _: &SnapshotUpload, _: &[String], _: &str) -> Result<CompactionPushOutcome> { Err(anyhow!("unused")) }
    }

    let h_ok = blake3::hash(b"ok-chunk").to_hex().to_string();
    let h_bad_aead = blake3::hash(b"bad-aead-chunk").to_hex().to_string();
    let h_bad_blake3 = blake3::hash(b"expected-blake3-chunk").to_hex().to_string();
    let h_gone = blake3::hash(b"vanished-chunk").to_hex().to_string();
    let h_unused = blake3::hash(b"unused-chunk").to_hex().to_string();
    let prev_snap = SnapshotManifest {
        snapshot_id: "snap-prev".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: kernel_store::ClaimedFrontier::new(),
        covered_segment_names: std::collections::BTreeSet::new(),
        chunks: vec![
            kernel_store::SnapshotChunkMeta {
                kind: "core".into(), bucket: Some(0), seq: 0, blake3_hash: h_ok.clone(),
                raw_bytes: 8, compressed_bytes: 8, row_count: 1, remote_epoch: 1, origin_snapshot_id: "snap-prev".into(),
            },
            kernel_store::SnapshotChunkMeta {
                kind: "core".into(), bucket: Some(1), seq: 0, blake3_hash: h_bad_aead.clone(),
                raw_bytes: 14, compressed_bytes: 14, row_count: 1, remote_epoch: 1, origin_snapshot_id: "snap-prev".into(),
            },
            kernel_store::SnapshotChunkMeta {
                kind: "core".into(), bucket: Some(2), seq: 0, blake3_hash: h_bad_blake3.clone(),
                raw_bytes: 21, compressed_bytes: 21, row_count: 1, remote_epoch: 1, origin_snapshot_id: "snap-prev".into(),
            },
            kernel_store::SnapshotChunkMeta {
                kind: "refs".into(), bucket: None, seq: 0, blake3_hash: h_gone.clone(),
                raw_bytes: 14, compressed_bytes: 14, row_count: 1, remote_epoch: 1, origin_snapshot_id: "snap-prev".into(),
            },
            kernel_store::SnapshotChunkMeta {
                kind: "refs".into(), bucket: None, seq: 1, blake3_hash: h_unused.clone(),
                raw_bytes: 12, compressed_bytes: 12, row_count: 1, remote_epoch: 1, origin_snapshot_id: "snap-prev".into(),
            },
        ],
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
    };
    let plain_m_name = cipher.plain_snapshot_manifest_name(1, "snap-prev").unwrap();
    let m_wire = cipher
        .encode_segment(&format!("snapshots/manifests/{plain_m_name}"), &serde_json::to_vec(&prev_snap).unwrap())
        .unwrap();
    let ok_plain_name = cipher.plain_chunk_name(1, "snap-prev", &h_ok).unwrap();
    let ok_rname = cipher.remote_chunk_name(1, "snap-prev", &h_ok).unwrap();
    let ok_wire = cipher.encode_segment(&format!("snapshots/chunks/{ok_plain_name}"), b"ok-chunk").unwrap();
    let bad_rname = cipher.remote_chunk_name(1, "snap-prev", &h_bad_aead).unwrap();
    let bad_blake_plain = cipher.plain_chunk_name(1, "snap-prev", &h_bad_blake3).unwrap();
    let bad_blake_rname = cipher.remote_chunk_name(1, "snap-prev", &h_bad_blake3).unwrap();
    // Valid AEAD ciphertext wrapping wrong plaintext -> passes decrypt, MUST fail BLAKE3 check!
    let bad_blake_wire = cipher
        .encode_segment(&format!("snapshots/chunks/{bad_blake_plain}"), b"wrong-plaintext-payload")
        .unwrap();
    let gone_rname = cipher.remote_chunk_name(1, "snap-prev", &h_gone).unwrap();
    let mut chunks_map = HashMap::new();
    chunks_map.insert(ok_rname.clone(), Ok(ok_wire));
    chunks_map.insert(bad_rname.clone(), Ok(b"tampered-ciphertext".to_vec()));
    chunks_map.insert(bad_blake_rname.clone(), Ok(bad_blake_wire));
    chunks_map.insert(gone_rname.clone(), Err("not_found"));
    let remote = PartialChunkRemote { manifest_bytes: m_wire, chunks: chunks_map };
    let cur_manifest = SyncManifest {
        protocol_v: SYNC_PROTOCOL_VERSION,
        min_cli_version: None,
        cipher: cipher.name().to_string(),
        key_fingerprint: cipher.key_fingerprint(),
        latest_snapshot: Some("snap-prev".into()),
        manifest_epoch: 1,
        created_at: "2026-02-04T00:00:00Z".into(),
    };
    let existing: HashSet<String> = [ok_rname, bad_rname, bad_blake_rname, gone_rname]
        .into_iter()
        .collect();
    let needed: HashSet<&str> = [
        h_ok.as_str(),
        h_bad_aead.as_str(),
        h_bad_blake3.as_str(),
        h_gone.as_str(),
    ]
    .into_iter()
    .collect();
    let inh = load_inheritable_chunks(&remote, &cipher, &cur_manifest, &existing, &needed, 2).unwrap();
    assert_eq!(inh.len(), 1, "ONLY the cryptographically verified healthy chunk may be inherited");
    assert!(inh.contains_key(&h_ok));
    assert!(!inh.contains_key(&h_bad_aead));
    assert!(!inh.contains_key(&h_bad_blake3));
    assert!(!inh.contains_key(&h_gone));

    // Non-NotFound transport errors must propagate cleanly (fail closed, not silently ignored)
    let mut io_err_map = HashMap::new();
    io_err_map.insert("x".into(), Err("network_reset"));
    let io_remote = PartialChunkRemote { manifest_bytes: vec![], chunks: io_err_map };
    assert!(fetch_candidate_chunk_blobs(&io_remote, &["x".into()], 1).is_err());
    let mut mixed_map = HashMap::new();
    mixed_map.insert("nf".into(), Err("not_found"));
    mixed_map.insert("io".into(), Err("network_reset"));
    let mixed_remote = PartialChunkRemote { manifest_bytes: vec![], chunks: mixed_map };
    assert!(fetch_candidate_chunk_blobs(&mixed_remote, &["nf".into(), "io".into()], 2).is_err());
}
