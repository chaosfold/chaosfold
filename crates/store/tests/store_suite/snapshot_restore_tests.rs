use chrono::Utc;
use kernel_core::hlc::Hlc;
use kernel_core::models::{
    EdgeKind, MemorySetField,
};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::{
    OpLogManager, SnapshotManager, Store,
};
use serde_json::json;
use std::fs;
use tempfile::tempdir;



fn upsert_mem(store: &Store, id: &str, key: &str, title: &str, body: &str) {
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.into(),
                title: title.into(),
                layer: "domain".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "evergreen".into(),
                description: title.into(),
                body: body.into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: "2026-02-04T14:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
}

#[test]
fn remote_restore_stages_before_activating_and_unapplied_segments_recover_before_compact() {
    // 1. Failed remote restore MUST NOT activate snapshots/latest.json or break cache-wipe rebuild
    let target_dir = tempdir().unwrap();
    let target = Store::open(target_dir.path()).unwrap();
    upsert_mem(&target, "m_healthy", "restore.healthy", "Healthy", "Keep me");
    let (healthy_snap, _) = target.compact_local(30, true).unwrap();

    let source_dir = tempdir().unwrap();
    let source = Store::open(source_dir.path()).unwrap();
    upsert_mem(&source, "m_source", "restore.source", "Source", "From source");
    let (source_snap, _) = source.compact_local(30, false).unwrap();
    let source_chunk_hash = source_snap.chunks[0].blake3_hash.clone();
    let source_chunk_bytes =
        fs::read(SnapshotManager::chunk_path(source.store_dir(), &source_chunk_hash)).unwrap();

    // Corrupt cached chunk on target before restore_from_remote_snapshot (passing empty chunks simulates trusting cache)
    let corrupt_path = SnapshotManager::chunk_path(target.store_dir(), &source_chunk_hash);
    fs::create_dir_all(corrupt_path.parent().unwrap()).unwrap();
    fs::write(&corrupt_path, b"corrupt-cached-chunk-bytes").unwrap();
    assert!(!SnapshotManager::has_valid_local_chunk(
        target.store_dir(),
        &source_chunk_hash
    ));

    let err = target
        .restore_from_remote_snapshot(&source_snap, &[], false)
        .unwrap_err();
    assert!(err.to_string().contains("corrupt snapshot chunk"));
    // Pointer MUST still point to healthy_snap, staged manifest removed, live DB intact
    assert_eq!(
        target.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        healthy_snap.snapshot_id
    );
    assert!(!SnapshotManager::manifest_path(target.store_dir(), &source_snap.snapshot_id).exists());
    assert!(target.get_memory("restore.healthy").unwrap().is_some());

    // Wipe disposable cache/index.db -> Store::open MUST rebuild cleanly from healthy_snap
    drop(target);
    fs::remove_file(target_dir.path().join("cache").join("index.db")).unwrap();
    let reopened = Store::open(target_dir.path()).unwrap();
    assert!(reopened.get_memory("restore.healthy").unwrap().is_some());
    assert!(reopened.doctor_verify().unwrap().ok);

    // 1a. Failed re-restore of the ALREADY-ACTIVE snapshot id must preserve its active manifest
    let healthy_chunk_hash = healthy_snap.chunks[0].blake3_hash.clone();
    let healthy_chunk_path = SnapshotManager::chunk_path(reopened.store_dir(), &healthy_chunk_hash);
    let healthy_chunk_backup = fs::read(&healthy_chunk_path).unwrap();
    fs::write(&healthy_chunk_path, b"corrupt-active-chunk-temporarily").unwrap();
    assert!(reopened
        .restore_from_remote_snapshot(&healthy_snap, &[], false)
        .is_err());
    assert!(SnapshotManager::manifest_path(reopened.store_dir(), &healthy_snap.snapshot_id).exists());
    fs::write(&healthy_chunk_path, &healthy_chunk_backup).unwrap();

    // 1b. Passing healthy chunk bytes overwrites the corrupt cached file cleanly
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let snaps_dir = SnapshotManager::snapshots_dir(reopened.store_dir());
        fs::set_permissions(&snaps_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let act_err = reopened.restore_from_remote_snapshot(
            &source_snap,
            &[(source_chunk_hash.clone(), source_chunk_bytes.clone())],
            false,
        );
        fs::set_permissions(&snaps_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(act_err.is_err());
        assert_eq!(
            reopened.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            healthy_snap.snapshot_id
        );
        assert!(!SnapshotManager::manifest_path(
            reopened.store_dir(),
            &source_snap.snapshot_id
        )
        .exists());
    }
    assert!(SnapshotManager::has_valid_local_chunk(
        reopened.store_dir(),
        &source_chunk_hash
    ));

    // 2. Unapplied segment on disk MUST NOT advance applied_frontier, and recovers via ingest_unapplied & compact_local
    let peer_dir = tempdir().unwrap();
    let peer = Store::open(peer_dir.path()).unwrap();
    let peer_rep = peer.replica().replica_id;
    upsert_mem(&peer, "m_p1", "peer.unapplied.1", "Peer 1", "First peer mem");
    let seg1_path = peer.seal_wal().unwrap().unwrap();
    upsert_mem(&peer, "m_p2", "peer.unapplied.2", "Peer 2", "Second peer mem");
    let seg2_path = peer.seal_wal().unwrap().unwrap();

    // Drop seg1 into reopened's store/ops/<peer_rep>/ WITHOUT ingesting
    let dst_peer_dir = reopened.store_dir().join("ops").join(&peer_rep);
    fs::create_dir_all(&dst_peer_dir).unwrap();
    let dst_seg1 = dst_peer_dir.join(seg1_path.file_name().unwrap());
    fs::copy(&seg1_path, &dst_seg1).unwrap();

    // applied_frontier MUST NOT claim peer_rep yet
    assert!(!reopened.applied_frontier().unwrap().contains_key(&peer_rep));
    // ingest_unapplied_local_segments applies seg1 and advances applied_frontier
    let rep1 = reopened.ingest_unapplied_local_segments().unwrap();
    assert_eq!(rep1.segments_ingested, 1);
    assert!(reopened.get_memory("peer.unapplied.1").unwrap().is_some());
    assert_eq!(reopened.applied_frontier().unwrap().get(&peer_rep), Some(&1));
    // Second call is a clean no-op
    assert_eq!(
        reopened.ingest_unapplied_local_segments().unwrap().segments_ingested,
        0
    );

    // Drop seg2 unapplied on disk, then run compact_local(..., false) -> MUST ingest seg2 BEFORE exporting snapshot,
    // and leaving covered local segments on disk must NOT cause ingest_unapplied_local_segments to re-ingest them!
    let dst_seg2 = dst_peer_dir.join(seg2_path.file_name().unwrap());
    fs::copy(&seg2_path, &dst_seg2).unwrap();
    let (comp_manifest, _) = reopened.compact_local(30, false).unwrap();
    assert_eq!(comp_manifest.covered_frontier.claimed_seq_for(&peer_rep), 2);
    assert!(reopened.get_memory("peer.unapplied.2").unwrap().is_some());
    assert_eq!(
        reopened.ingest_unapplied_local_segments().unwrap().segments_ingested,
        0
    );
    assert!(reopened.doctor_verify().unwrap().ok);

    // Also cover stage_local_snapshot ingesting an unapplied segment on disk
    upsert_mem(&peer, "m_p3", "peer.unapplied.3", "Peer 3", "Third peer mem");
    let seg3_path = peer.seal_wal().unwrap().unwrap();
    fs::create_dir_all(&dst_peer_dir).unwrap();
    let dst_seg3 = dst_peer_dir.join(seg3_path.file_name().unwrap());
    fs::copy(&seg3_path, &dst_seg3).unwrap();
    let staged = reopened.stage_local_snapshot(30).unwrap();
    assert_eq!(staged.manifest.covered_frontier.claimed_seq_for(&peer_rep), 3);
    assert!(reopened.get_memory("peer.unapplied.3").unwrap().is_some());
    reopened.abort_staged_snapshot(&staged.manifest.snapshot_id);

    // Cover ingest_remote_segments with a segment path outside store/ops (segment_rel_key -> None)
    assert_eq!(reopened.ingest_remote_segments(&[seg3_path]).unwrap().segments_ingested, 1);

    // Cover fast_wal_only upgrade backfill when meta_state['applied_segments'] is absent
    drop(reopened);
    {
        let raw_conn =
            rusqlite::Connection::open(target_dir.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute("DELETE FROM meta_state WHERE key = 'applied_segments'", [])
            .unwrap();
    }
    let upgraded = Store::open(target_dir.path()).unwrap();
    assert_eq!(upgraded.applied_frontier().unwrap().get(&peer_rep), Some(&3));

    // Cover corrupt meta_state['applied_segments'] fail-closed error
    {
        let raw_conn =
            rusqlite::Connection::open(target_dir.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute(
                "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('applied_segments', '{bad')",
                [],
            )
            .unwrap();
    }
    assert!(upgraded
        .applied_frontier()
        .unwrap_err()
        .to_string()
        .contains("parse meta_state applied_segments"));
}

#[test]
fn legacy_upgrade_backfill_replays_missing_uncovered_segments_before_marking_applied() {
    let peer_dir = tempdir().unwrap();
    let peer = Store::open(peer_dir.path()).unwrap();
    let peer_rep = peer.replica().replica_id;
    upsert_mem(&peer, "m_leg_1", "legacy.missing.1", "Legacy 1", "Stranded segment 1");
    let seg1_path = peer.seal_wal().unwrap().unwrap();
    upsert_mem(&peer, "m_leg_2", "legacy.present.2", "Legacy 2", "Applied segment 2");
    let seg2_path = peer.seal_wal().unwrap().unwrap();

    // Recreate legacy state before applied-segments tracking: both segments exist on disk, only seg2 was ingested
    // (which wrote sealed_fingerprint covering both), and meta_state['applied_segments'] is absent.
    let target_dir = tempdir().unwrap();
    let target = Store::open(target_dir.path()).unwrap();
    let dst_peer_dir = target.store_dir().join("ops").join(&peer_rep);
    fs::create_dir_all(&dst_peer_dir).unwrap();
    let dst_seg1 = dst_peer_dir.join(seg1_path.file_name().unwrap());
    let dst_seg2 = dst_peer_dir.join(seg2_path.file_name().unwrap());
    fs::copy(&seg1_path, &dst_seg1).unwrap();
    fs::copy(&seg2_path, &dst_seg2).unwrap();
    assert_eq!(target.ingest_remote_segments(&[dst_seg2]).unwrap().segments_ingested, 1);
    assert!(target.get_memory("legacy.missing.1").unwrap().is_none());
    assert!(target.get_memory("legacy.present.2").unwrap().is_some());
    drop(target);

    {
        let raw_conn =
            rusqlite::Connection::open(target_dir.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute("DELETE FROM meta_state WHERE key = 'applied_segments'", [])
            .unwrap();
    }

    // Reopen takes fast_wal_only -> MUST replay uncovered seg1 before recording applied_segments!
    let upgraded = Store::open(target_dir.path()).unwrap();
    assert!(upgraded.get_memory("legacy.missing.1").unwrap().is_some());
    assert!(upgraded.get_memory("legacy.present.2").unwrap().is_some());
    assert_eq!(
        upgraded.ingest_unapplied_local_segments().unwrap().segments_ingested,
        0
    );
    assert!(upgraded.doctor_verify().unwrap().ok);

    // Compaction preserves BOTH memories cleanly
    let (manifest, _) = upgraded.compact_local(30, true).unwrap();
    assert_eq!(manifest.covered_frontier.claimed_seq_for(&peer_rep), 2);
    assert!(upgraded.get_memory("legacy.missing.1").unwrap().is_some());
    assert!(upgraded.get_memory("legacy.present.2").unwrap().is_some());
    assert!(upgraded.doctor_verify().unwrap().ok);
}

#[cfg(target_os = "macos")]
#[test]
fn remote_restore_rename_failure_preserves_pointer_and_live_writer() {
    struct ImmutableGuard(std::path::PathBuf);
    impl ImmutableGuard {
        fn lock(path: &std::path::Path) -> Self {
            let status = std::process::Command::new("chflags")
                .args(["uchg", &path.to_string_lossy()])
                .status()
                .expect("run chflags uchg");
            assert!(status.success(), "chflags uchg failed");
            Self(path.to_path_buf())
        }
    }
    impl Drop for ImmutableGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("chflags")
                .args(["nouchg", &self.0.to_string_lossy()])
                .status();
        }
    }

    let source_dir = tempdir().unwrap();
    let source = Store::open(source_dir.path()).unwrap();
    upsert_mem(&source, "m_src_swap", "swap.source", "Source", "Incoming snapshot");
    let (source_snap, _) = source.compact_local(30, false).unwrap();
    let chunk_hash = source_snap.chunks[0].blake3_hash.clone();
    let chunk_bytes = fs::read(SnapshotManager::chunk_path(source.store_dir(), &chunk_hash)).unwrap();

    // Case A: target already has a healthy local snapshot pointer -> rollback restores prev pointer
    let target_dir = tempdir().unwrap();
    let target = Store::open(target_dir.path()).unwrap();
    upsert_mem(&target, "m_tgt_old", "swap.healthy", "Healthy", "Must survive rename error");
    let (healthy_snap, _) = target.compact_local(30, true).unwrap();
    let index_db = target_dir.path().join("cache").join("index.db");
    {
        let _guard = ImmutableGuard::lock(&index_db);
        let err = target
            .restore_from_remote_snapshot(
                &source_snap,
                &[(chunk_hash.clone(), chunk_bytes.clone())],
                false,
            )
            .unwrap_err();
        assert!(err.to_string().contains("rename shadow restore db"));
    }
    assert_eq!(
        target.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        healthy_snap.snapshot_id
    );
    assert!(!SnapshotManager::manifest_path(target.store_dir(), &source_snap.snapshot_id).exists());
    // Live writer MUST remain usable immediately without reopening Store!
    upsert_mem(&target, "m_tgt_after", "swap.after_err", "After Err", "Writer still alive");
    assert!(target.get_memory("swap.healthy").unwrap().is_some());
    assert!(target.get_memory("swap.after_err").unwrap().is_some());
    assert!(target.get_memory("swap.source").unwrap().is_none());
    assert!(target.doctor_verify().unwrap().ok);

    // Case B: target has NO prior snapshot pointer -> rollback removes latest.json cleanly
    let fresh_dir = tempdir().unwrap();
    let fresh = Store::open(fresh_dir.path()).unwrap();
    upsert_mem(&fresh, "m_fresh_1", "swap.fresh", "Fresh", "No prior snapshot");
    let fresh_index = fresh_dir.path().join("cache").join("index.db");
    {
        let _guard = ImmutableGuard::lock(&fresh_index);
        assert!(fresh
            .restore_from_remote_snapshot(
                &source_snap,
                &[(chunk_hash, chunk_bytes)],
                false,
            )
            .is_err());
    }
    assert!(fresh.latest_local_snapshot().unwrap().is_none());
    upsert_mem(&fresh, "m_fresh_2", "swap.fresh_after", "Fresh After", "Writer still alive");
    assert!(fresh.get_memory("swap.fresh").unwrap().is_some());
    assert!(fresh.get_memory("swap.fresh_after").unwrap().is_some());
    assert!(fresh.doctor_verify().unwrap().ok);
}

fn write_sealed_ops_segment(store_dir: &std::path::Path, replica_id: &str, seq: u64, ops: &[OpEnvelope]) {
    let rep_dir = store_dir.join("ops").join(replica_id);
    fs::create_dir_all(&rep_dir).unwrap();
    let mut text = String::new();
    for op in ops {
        text.push_str(&serde_json::to_string(op).unwrap());
        text.push('\n');
    }
    let zst = zstd::encode_all(text.as_bytes(), 3).unwrap();
    let hash = blake3::hash(&zst).to_hex();
    let filename = format!("{:06}-{}.seg.zst", seq, &hash[..16]);
    fs::write(rep_dir.join(filename), zst).unwrap();
}

#[test]
fn fast_wal_only_startup_restores_max_applied_hlc() {
    let dir = tempdir().unwrap();
    let future_ms = Utc::now().timestamp_millis() + 120_000;
    let remote_hlc = Hlc::new(future_ms, 7, "rep_future");

    // Seed store and apply a remote sealed segment with HLC +120s in the future
    {
        let store = Store::open(dir.path()).unwrap();
        let remote_op = OpEnvelope {
            op_id: "op_future_1".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: remote_hlc.clone(),
            replica_id: "rep_future".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::MemoryUpsert {
                id: "m_future".into(),
                key: "hlc.future.seed".into(),
                name: "hlc.future.seed".into(),
                title: "Future Seed".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "workflow".into(),
                description: String::new(),
                body: "Seeded from future clock".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "memory".into(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-02-05T00:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            },
        };
        write_sealed_ops_segment(store.store_dir(), "rep_future", 1, &[remote_op]);
    }
    // First reopen ingests the sealed segment and leaves current.wal empty
    {
        let store = Store::open(dir.path()).unwrap();
        assert!(store.get_memory("hlc.future.seed").unwrap().is_some());
        assert!(OpLogManager::read_wal_only(store.store_dir()).unwrap().is_empty());
    }
    // Second reopen takes `fast_wal_only` path -> MUST restore max applied HLC from SQLite!
    {
        let store = Store::open(dir.path()).unwrap();
        upsert_mem(&store, "m_local_after", "hlc.local.after", "Local After", "Must advance HLC");
        let wal_ops = OpLogManager::read_wal_only(store.store_dir()).unwrap();
        assert_eq!(wal_ops.len(), 1);
        assert!(
            wal_ops[0].hlc > remote_hlc,
            "local HLC {:?} must advance past future applied HLC {:?}",
            wal_ops[0].hlc,
            remote_hlc
        );
    }
}

#[test]
fn merge_remote_snapshot_preserves_disjoint_rows_and_lww_hlc_across_all_types() {
    let local_dir = tempdir().unwrap();
    let remote_dir = tempdir().unwrap();

    let make_env = |op_id: &str, ms: i64, rep: &str, payload: OpPayload| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    };
    let mem_op = |id: &str, key: &str, title: &str| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "workflow".into(),
        description: String::new(),
        body: title.into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: "memory".into(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: "2026-02-05T00:00:00Z".into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };
    let ws_op = |id: &str, slug: &str, title: &str| OpPayload::WorkstreamUpsert {
        id: id.into(),
        slug: slug.into(),
        title: title.into(),
        status: "active".into(),
        goal: title.into(),
        current_state: String::new(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: "2026-02-05T00:00:00Z".into(),
    };
    let todo_op = |id: &str, title: &str| OpPayload::TodoUpsert {
        id: id.into(),
        workstream_id: None,
        title: title.into(),
        description: String::new(),
        status: "next".into(),
        priority: 2,
        due_at: None,
        source: "user".into(),
        blocker_reason: String::new(),
        tags: vec![],
        attachments: vec![],
        timestamp: "2026-02-05T00:00:00Z".into(),
    };
    let daily_op = |date: &str, headline: &str| OpPayload::DailyNoteUpsert {
        date: date.into(),
        headline: headline.into(),
        summary: String::new(),
        user_notes: String::new(),
        highlights: vec![],
        tags: vec![],
        timestamp: "2026-02-05T00:00:00Z".into(),
    };

    // Seed local replica via deterministic HLC segment so local wins on *_lw and loses on *_rw
    let base_ms = Utc::now().timestamp_millis() - 60_000;
    let older_ms = base_ms + 1_000;
    let mid_ms = base_ms + 1_500;
    let newer_ms = base_ms + 2_000;
    {
        let s = Store::open(local_dir.path()).unwrap();
        let local_ops = vec![
            make_env("l1", older_ms, "rep_l", mem_op("m_l_only", "merge.local.only", "Local Only")),
            make_env("l2", newer_ms, "rep_l", mem_op("m_lw", "merge.mem.lw", "Local Newer Mem")),
            make_env("l3", older_ms, "rep_l", mem_op("m_rw", "merge.mem.rw", "Local Older Mem")),
            make_env("l4", newer_ms, "rep_l", ws_op("ws_lw", "merge-ws-lw", "Local Newer WS")),
            make_env("l5", older_ms, "rep_l", ws_op("ws_rw", "merge-ws-rw", "Local Older WS")),
            make_env("l6", newer_ms, "rep_l", todo_op("tod_lw", "Local Newer Todo")),
            make_env("l7", older_ms, "rep_l", todo_op("tod_rw", "Local Older Todo")),
            make_env("l8", newer_ms, "rep_l", daily_op("2026-01-27", "Local Newer Daily")),
            make_env("l9", older_ms, "rep_l", daily_op("2026-01-28", "Local Older Daily")),
            make_env("l10", newer_ms, "rep_l", OpPayload::EdgeRemove {
                src_id: "m_lw".into(),
                kind: EdgeKind::Related,
                dst_id: "merge.dst.lw".into(),
            }),
            make_env("l11", older_ms, "rep_l", OpPayload::EdgeRemove {
                src_id: "m_rw".into(),
                kind: EdgeKind::Related,
                dst_id: "merge.dst.rw".into(),
            }),
            make_env("l12", newer_ms, "rep_l", OpPayload::MemorySetRemove {
                memory_id: "m_lw".into(),
                field: MemorySetField::Aliases,
                value: "alias_lw".into(),
            }),
            make_env("l13", older_ms, "rep_l", OpPayload::MemorySetRemove {
                memory_id: "m_rw".into(),
                field: MemorySetField::Aliases,
                value: "alias_rw".into(),
            }),
            make_env("l14", mid_ms, "rep_l", OpPayload::TimelineAppend {
                id: "tml_local_only".into(),
                timestamp: "2026-02-05T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "milestone".into(),
                summary: "Local milestone".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }),
        ];
        write_sealed_ops_segment(s.store_dir(), "rep_l", 1, &local_ops);
    }
    let local_store = Store::open(local_dir.path()).unwrap();
    let (local_snap, _) = local_store.compact_local(30, true).unwrap();

    // Seed remote replica with opposite HLCs + remote-only rows
    {
        let s = Store::open(remote_dir.path()).unwrap();
        let remote_ops = vec![
            make_env("r1", older_ms, "rep_r", mem_op("m_r_only", "merge.remote.only", "Remote Only")),
            make_env("r2", older_ms, "rep_r", mem_op("m_lw", "merge.mem.lw", "Remote Older Mem")),
            make_env("r3", newer_ms, "rep_r", mem_op("m_rw", "merge.mem.rw", "Remote Newer Mem")),
            make_env("r4", older_ms, "rep_r", ws_op("ws_lw", "merge-ws-lw", "Remote Older WS")),
            make_env("r5", newer_ms, "rep_r", ws_op("ws_rw", "merge-ws-rw", "Remote Newer WS")),
            make_env("r6", older_ms, "rep_r", todo_op("tod_lw", "Remote Older Todo")),
            make_env("r7", newer_ms, "rep_r", todo_op("tod_rw", "Remote Newer Todo")),
            make_env("r8", older_ms, "rep_r", daily_op("2026-01-27", "Remote Older Daily")),
            make_env("r9", newer_ms, "rep_r", daily_op("2026-01-28", "Remote Newer Daily")),
            make_env("r10", older_ms, "rep_r", OpPayload::EdgeAdd {
                src_id: "m_lw".into(),
                kind: EdgeKind::Related,
                dst_id: "merge.dst.lw".into(),
            }),
            make_env("r11", newer_ms, "rep_r", OpPayload::EdgeAdd {
                src_id: "m_rw".into(),
                kind: EdgeKind::Related,
                dst_id: "merge.dst.rw".into(),
            }),
            make_env("r12", older_ms, "rep_r", OpPayload::MemorySetAdd {
                memory_id: "m_lw".into(),
                field: MemorySetField::Aliases,
                value: "alias_lw".into(),
            }),
            make_env("r13", newer_ms, "rep_r", OpPayload::MemorySetAdd {
                memory_id: "m_rw".into(),
                field: MemorySetField::Aliases,
                value: "alias_rw".into(),
            }),
            make_env("r14", mid_ms, "rep_r", OpPayload::TimelineAppend {
                id: "tml_remote_only".into(),
                timestamp: "2026-02-05T00:01:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "milestone".into(),
                summary: "Remote milestone".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }),
        ];
        write_sealed_ops_segment(s.store_dir(), "rep_r", 1, &remote_ops);
    }
    let remote_store = Store::open(remote_dir.path()).unwrap();
    let (remote_snap, _) = remote_store.compact_local(30, true).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_snap
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(remote_store.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();

    // Add a post-compaction tail segment (2 ops so sort_by executes) AND unsealed WAL op on local_store before merging!
    upsert_mem(&local_store, "m_tail_seg", "merge.tail.seg", "Tail Seg", "Survives merge");
    upsert_mem(&local_store, "m_tail_seg_2", "merge.tail.seg2", "Tail Seg 2", "Survives merge too");
    local_store.seal_wal().unwrap();
    upsert_mem(&local_store, "m_tail_wal", "merge.tail.wal", "Tail WAL", "Survives merge");

    // Merge remote snapshot into local snapshot -> preserves ALL disjoint rows, LWW winners, tail seg, and WAL!
    let merged_rep = local_store
        .merge_remote_snapshot(&remote_snap, &remote_chunks, &local_snap, false)
        .unwrap();
    assert!(merged_rep.rows_loaded >= 14);
    assert!(merged_rep.tail_segments_replayed >= 1);
    let merged_manifest = local_store.latest_local_snapshot().unwrap().unwrap();
    assert!(merged_manifest.covered_frontier.claimed_seq_for("rep_l") >= 1);
    assert!(merged_manifest.covered_frontier.claimed_seq_for("rep_r") >= 1);

    assert!(local_store.get_memory("merge.local.only").unwrap().is_some());
    assert!(local_store.get_memory("merge.remote.only").unwrap().is_some());
    assert!(local_store.get_memory("merge.tail.seg").unwrap().is_some());
    assert!(local_store.get_memory("merge.tail.wal").unwrap().is_some());

    let m_lw = local_store.get_memory("merge.mem.lw").unwrap().unwrap();
    assert_eq!(m_lw.title, "Local Newer Mem");
    assert!(m_lw.edges.is_empty(), "newer local edge removal must beat older remote add");
    assert!(m_lw.aliases.is_empty(), "newer local set removal must beat older remote add");

    let m_rw = local_store.get_memory("merge.mem.rw").unwrap().unwrap();
    assert_eq!(m_rw.title, "Remote Newer Mem");
    assert_eq!(m_rw.edges.len(), 1, "newer remote edge add must beat older local removal");
    assert_eq!(m_rw.aliases, vec!["alias_rw".to_string()]);

    assert_eq!(local_store.get_workstream_by_id_or_slug("merge-ws-lw").unwrap().unwrap().title, "Local Newer WS");
    assert_eq!(local_store.get_workstream_by_id_or_slug("merge-ws-rw").unwrap().unwrap().title, "Remote Newer WS");
    assert_eq!(local_store.get_todo("tod_lw").unwrap().unwrap().title, "Local Newer Todo");
    assert_eq!(local_store.get_todo("tod_rw").unwrap().unwrap().title, "Remote Newer Todo");
    assert_eq!(local_store.get_daily_note("2026-01-27").unwrap().unwrap().headline, "Local Newer Daily");
    assert_eq!(local_store.get_daily_note("2026-01-28").unwrap().unwrap().headline, "Remote Newer Daily");
    let doc = local_store.doctor_verify().unwrap();
    assert!(
        doc.ok,
        "count_mismatches={:?} content_mismatches={:?}",
        doc.count_mismatches,
        doc.content_mismatches
    );

    // Failed merge (corrupt/missing chunk) cleans up staging and preserves live writer
    let mut broken_snap = remote_snap.clone();
    broken_snap.snapshot_id = "snap-broken-merge".into();
    broken_snap.chunks[0].blake3_hash = "0000000000000000000000000000000000000000000000000000000000000000".into();
    assert!(local_store
        .merge_remote_snapshot(&broken_snap, &[], &merged_manifest, false)
        .is_err());
    let doc = local_store.doctor_verify().unwrap();
    assert!(
        doc.ok,
        "count_mismatches={:?} content_mismatches={:?}",
        doc.count_mismatches,
        doc.content_mismatches
    );
}

#[test]
fn h1_s2_01_concurrent_abort_vs_activate_staged_snapshot_never_dangles_latest() {
    use std::sync::{Arc, Barrier};
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    upsert_mem(&store, "m_s201_base", "s201.base", "Base", "Initial row");
    let (base_snap, _) = store.compact_local(30, false).unwrap();

    for round in 0..8 {
        upsert_mem(
            &store,
            &format!("m_s201_r{round}"),
            &format!("s201.r{round}"),
            "Round",
            "Body",
        );
        let staged = store.stage_local_snapshot(30).unwrap();
        let snap_id = staged.manifest.snapshot_id.clone();
        let barrier = Arc::new(Barrier::new(2));

        let s_abort = Arc::clone(&store);
        let b_abort = Arc::clone(&barrier);
        let id_abort = snap_id.clone();
        let t_abort = std::thread::spawn(move || {
            b_abort.wait();
            s_abort.abort_staged_snapshot(&id_abort);
        });

        let s_act = Arc::clone(&store);
        let b_act = Arc::clone(&barrier);
        let t_act = std::thread::spawn(move || {
            b_act.wait();
            let _ = s_act.activate_staged_snapshot(&staged);
        });

        t_abort.join().unwrap();
        t_act.join().unwrap();

        let latest = store
            .latest_local_snapshot()
            .expect("latest.json must always resolve to an existing manifest")
            .expect("active snapshot must exist");
        assert!(
            SnapshotManager::manifest_path(store.store_dir(), &latest.snapshot_id).is_file(),
            "S2_01: active manifest {} must exist on disk (base={})",
            latest.snapshot_id,
            base_snap.snapshot_id
        );
        assert!(store.doctor_verify().unwrap().ok);
    }
}

#[test]
fn h1_s2_08_plan_expired_prunes_huge_retention_days_errors_without_panic() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let err = store.compact_local(u32::MAX, false).unwrap_err();
    assert!(
        err.to_string().contains("out of supported date range"),
        "expected checked overflow error, got: {err}"
    );
    // Store::writer MUST remain healthy and unpoisoned after overflow error!
    upsert_mem(&store, "m_s208_ok", "s208.ok", "Healthy", "Still writable");
    assert!(store.get_memory("s208.ok").unwrap().is_some());
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn h1_seam_01_staged_tail_bag_spill_and_prepare_or_publish_crash_boundaries() {
    let peer_dir = tempdir().unwrap();
    let peer = Store::open(peer_dir.path()).unwrap();
    upsert_mem(&peer, "m_s01_base", "seam01.base", "Base", "Snap base");
    let (remote_snap, _) = peer.compact_local(30, true).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_snap
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(peer.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();
    upsert_mem(&peer, "m_s01_tail", "seam01.tail", "Tail", "Post-snap tail");
    let tail_path = peer.seal_wal().unwrap().unwrap();
    let tail_rep = peer.replica().replica_id;
    let tail_fname = tail_path.file_name().unwrap().to_string_lossy().to_string();
    let tail_bytes = fs::read(&tail_path).unwrap();

    // 1. StagedTailBag spills cleanly to store/tmp/bootstrap-* and cleans up on Drop
    let spill_home = tempdir().unwrap();
    let spill_store_dir = spill_home.path().join("store");
    fs::create_dir_all(&spill_store_dir).unwrap();
    {
        let mut bag = kernel_store::StagedTailBag::with_spill_threshold(spill_store_dir.clone(), 4);
        bag.push(tail_rep.clone(), tail_fname.clone(), tail_bytes.clone())
            .unwrap();
        assert_eq!(bag.len(), 1);
        assert!(spill_store_dir.join("tmp").is_dir());
        assert!(!spill_store_dir.join("ops").exists());
    }
    let remaining_tmp: usize = fs::read_dir(spill_store_dir.join("tmp"))
        .map(|rd| rd.count())
        .unwrap_or(0);
    assert_eq!(remaining_tmp, 0, "StagedTailBag drop must clean spill dir");

    // 2. Failure in Prepare with staged tails MUST leave latest.json unchanged and ZERO files in store/ops/
    let target_dir = tempdir().unwrap();
    let target = Store::open(target_dir.path()).unwrap();
    upsert_mem(&target, "m_loc", "seam01.local", "Local", "Stay intact");
    let (local_snap, _) = target.compact_local(30, true).unwrap();
    let ops_before = OpLogManager::list_sealed_segments(target.store_dir()).unwrap().len();

    let mut bad_bag = kernel_store::StagedTailBag::new(target.store_dir().to_path_buf());
    bad_bag
        .push(tail_rep.clone(), tail_fname.clone(), b"corrupt-zst".to_vec())
        .unwrap();
    assert!(target
        .restore_or_merge_remote_snapshot_with_staged_tails(
            &remote_snap,
            &remote_chunks,
            bad_bag.entries(),
            Some(&local_snap.snapshot_id),
            true,
        )
        .is_err());
    assert_eq!(
        target.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        local_snap.snapshot_id
    );
    assert_eq!(
        OpLogManager::list_sealed_segments(target.store_dir()).unwrap().len(),
        ops_before,
        "failed prepare must publish ZERO staged tails into store/ops/"
    );
    assert!(!target.is_projection_dirty());

    // 3. Forward-only Point-of-No-Return during Stage 3 partial tail publication:
    //    Tail 1 publishes cleanly to store/ops/<tail_rep>/, then Tail 2 hits a cross-platform
    //    regular-file blocker at store/ops/rep_blocked -> fails partway AFTER latest.json activates ->
    //    latest.json MUST stay on remote_snap, published prefix stays on disk, projection_dirty_for_reads
    //    fences all reads, and Store::open recovers forward cleanly!
    {
        let blocker_file = target.store_dir().join("ops").join("rep_blocked");
        fs::create_dir_all(target.store_dir().join("ops")).unwrap();
        fs::write(&blocker_file, b"regular-file-blocks-mkdir").unwrap();

        let mut good_bag = kernel_store::StagedTailBag::new(target.store_dir().to_path_buf());
        good_bag
            .push(tail_rep.clone(), tail_fname.clone(), tail_bytes.clone())
            .unwrap();
        good_bag
            .push("rep_blocked".into(), "00000001.seg.zst".into(), tail_bytes.clone())
            .unwrap();
        let pub_err = target
            .restore_or_merge_remote_snapshot_with_staged_tails(
                &remote_snap,
                &remote_chunks,
                good_bag.entries(),
                Some(&local_snap.snapshot_id),
                false,
            )
            .unwrap_err();
        let _ = fs::remove_file(&blocker_file);
        assert!(!pub_err.to_string().is_empty());

        assert_eq!(
            target.latest_local_snapshot().unwrap().unwrap().snapshot_id,
            remote_snap.snapshot_id,
            "SEAM_01: partial tail publication failure after latest.json activation must NEVER revert latest.json"
        );
        assert!(
            target.store_dir().join("ops").join(&tail_rep).join(&tail_fname).exists(),
            "first tail in partial publication prefix must remain preserved on disk"
        );
        assert!(target.is_projection_dirty());
        assert!(target.try_graph().is_err(), "dirty projection must fence try_graph");
        assert!(
            target.try_resolve_scope_filter(kernel_core::scope::ScopeFilter::All).is_err(),
            "dirty projection must fence try_resolve_scope_filter"
        );
        assert!(
            target.get_memory("seam01.base").is_err(),
            "dirty projection must fence open_read_conn reads"
        );
        drop(target);

        let recovered = Store::open(target_dir.path()).unwrap();
        assert!(!recovered.is_projection_dirty());
        assert!(recovered.get_memory("seam01.base").unwrap().is_some());
        assert!(recovered.get_memory("seam01.tail").unwrap().is_some());
        assert!(recovered.doctor_verify().unwrap().ok);
    }
}

#[test]
fn wave_a_inconsistent_manifest_rejected_by_restore_and_shadow_merge() {
    let dir_a = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    upsert_mem(&store_a, "m_wa_a", "wa.a", "A", "Body A");
    let (local_snap, _) = store_a.compact_local(30, false).unwrap();

    let dir_b = tempdir().unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();
    upsert_mem(&store_b, "m_wa_b", "wa.b", "B", "Body B");
    let (remote_snap, _) = store_b.compact_local(30, false).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_snap
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_b.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();

    // 1. Remote manifest claiming frontier ahead of covered_segment_names fails closed on restore & merge.
    let mut bad_remote = remote_snap.clone();
    bad_remote.snapshot_id = "snap-bad-remote-claim".into();
    let rep_b = store_b.replica().replica_id;
    bad_remote.covered_frontier = kernel_store::ClaimedFrontier::from(
        std::collections::BTreeMap::from([(rep_b.clone(), 5)]),
    );

    let restore_err = store_a
        .restore_from_remote_snapshot(&bad_remote, &remote_chunks, false)
        .unwrap_err();
    assert!(
        restore_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent manifest error on restore, got: {restore_err}"
    );
    let merge_err = store_a
        .merge_remote_snapshot(&bad_remote, &remote_chunks, &local_snap, false)
        .unwrap_err();
    assert!(
        merge_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent manifest error on remote merge, got: {merge_err}"
    );

    // 2. Remote manifest with unclaimed extra segment (seq > claimed) also fails closed.
    let mut extra_remote = remote_snap.clone();
    extra_remote.snapshot_id = "snap-bad-remote-extra".into();
    extra_remote
        .covered_segment_names
        .insert(format!("{rep_b}/000009-abcdef0123456789.seg.zst"));
    assert!(store_a
        .merge_remote_snapshot(&extra_remote, &remote_chunks, &local_snap, false)
        .is_err());

    // 3. Corrupted local manifest on disk (non-empty covered_segment_names at seq 1, but claimed
    //    frontier jumped to seq 5) passes parser non-empty check yet MUST fail continuity validation
    //    in shadow merge & absorb_uncovered_tails!
    let mut bad_local = local_snap.clone();
    let rep_a = store_a.replica().replica_id;
    bad_local.covered_frontier = kernel_store::ClaimedFrontier::from(
        std::collections::BTreeMap::from([(rep_a, 5)]),
    );
    let local_manifest_path = SnapshotManager::manifest_path(store_a.store_dir(), &local_snap.snapshot_id);
    fs::write(&local_manifest_path, serde_json::to_vec_pretty(&bad_local).unwrap()).unwrap();
    let local_merge_err = store_a
        .merge_remote_snapshot(&remote_snap, &remote_chunks, &bad_local, false)
        .unwrap_err();
    assert!(
        local_merge_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent local manifest error on shadow merge, got: {local_merge_err}"
    );
    let absorb_err = store_a
        .absorb_uncovered_tails_into_local_snapshot(&bad_local, false)
        .unwrap_err();
    assert!(
        absorb_err.to_string().contains("inconsistent snapshot manifest"),
        "expected inconsistent local manifest error on absorb_uncovered_tails, got: {absorb_err}"
    );
    // Restore original valid manifest on disk so doctor remains clean.
    fs::write(&local_manifest_path, serde_json::to_vec_pretty(&local_snap).unwrap()).unwrap();
    assert!(store_a.doctor_verify().unwrap().ok);
}

#[test]
fn same_snapshot_id_shadow_merge_preserves_active_local_manifest_before_activation() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    upsert_mem(&store, "m_same_snap_1", "same.snap.1", "Seed", "Body");
    let (local_snap, _) = store.compact_local(30, false).unwrap();
    let local_manifest_path =
        SnapshotManager::manifest_path(store.store_dir(), &local_snap.snapshot_id);
    assert!(local_manifest_path.exists());

    let local_chunks: Vec<(String, Vec<u8>)> = local_snap
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();

    // 1. Prepare failure during same-snapshot_id gap-heal must preserve the active local manifest.
    let mut bad_bag = kernel_store::StagedTailBag::new(store.store_dir().to_path_buf());
    bad_bag
        .push("rep_bad".into(), "000001-0000000000000000.seg.zst".into(), b"corrupt".to_vec())
        .unwrap();
    assert!(store
        .merge_remote_snapshot_with_staged_tails(
            &local_snap,
            &local_chunks,
            &local_snap,
            bad_bag.entries(),
            false,
        )
        .is_err());
    assert!(
        local_manifest_path.exists(),
        "failed same-snapshot_id prepare must never unlink the active local manifest"
    );

    // 2. Successful same-snapshot_id shadow merge with prune_covered_local=false must not eagerly
    //    unlink the previous active manifest before shadow DB activation completes.
    let report = store
        .merge_remote_snapshot_with_staged_tails(
            &local_snap,
            &local_chunks,
            &local_snap,
            &[],
            false,
        )
        .unwrap();
    assert!(!report.snapshot_id.is_empty());
    assert_ne!(report.snapshot_id, local_snap.snapshot_id);
    assert!(
        local_manifest_path.exists(),
        "same-snapshot_id merge must keep prior active manifest intact until post-activation pruning"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

