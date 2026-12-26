//! Wave 4 (`P1-07`) adversarial test matrix (`P01–P06`):
//! - P01: Crash after `intent` before PUT -> ordinary sync still completes upload; cold peer ignores `intent`.
//! - P02: Cross-device `intent` -> Purge (`delete_recheck_pending`) -> late PUT + SIGKILL -> sweeper deletes leaked blob!
//! - P03: Atomic legacy `data_plane_uploads` promotion + purge survives offline cache wipe!
//! - P04: Same encryption mode, DIFFERENT keys (`Key1 -> Key2`) Rekey -> cold peer selects exact `key_fingerprint` & old key retired!
//! - P05: Bidirectional `Purge` vs `Chunk` + `DreamRunUpsert` convergence (Session canonicalization, ledger lattice, FTS parity).
//! - P06: All upload categories disabled -> decoupled sweeper still runs authorized deletes & preserves `report.incomplete` monotonically!

use super::*;
use crate::data_plane::sync_transcripts::{
    list_verified_remote_transcript_objects, mint_unique_transcript_remote_key,
};
use kernel_store::apply::{
    TX_OBJ_STATE_DELETE_CONFIRMED, TX_OBJ_STATE_DELETE_RECHECK, TX_OBJ_STATE_INTENT,
    TX_OBJ_STATE_RETIRING, TX_OBJ_STATE_UPLOADED,
};
use kernel_sync::crypto::key_fingerprint;
use std::collections::BTreeMap;

fn make_fs_dp_cfg(dp_root: &std::path::Path, tx_enc: TranscriptEncryptionMode) -> Config {
    let mut cfg = Config::default();
    cfg.mounts.insert("m_fs".into(), mk_mount("fs", "", "", ""));
    cfg.data_plane = DataPlaneConfig {
        mode: "opendal".into(),
        mount_name: "m_fs".into(),
        root: dp_root.to_string_lossy().to_string(),
        mount_sentinel: String::new(),
        share_sync_opendal: false,
        sync_transcripts: true,
        transcript_encryption: tx_enc,
        sync_tables: false,
        encrypt_tables: false,
        sync_todo_images: false,
        todo_image_encryption: TranscriptEncryptionMode::None,
        max_cache_gb: Some(2),
        ..Default::default()
    };
    cfg
}

fn ingest_demo_session(store: &Store, home: &std::path::Path, sid: &str, content: &str) {
    let f = home.join(format!("{sid}.jsonl"));
    fs::write(
        &f,
        format!(
            "{{\"role\":\"user\",\"timestamp\":\"2026-02-12T10:00:00Z\",\"content\":\"{content}\"}}\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &f,
            host_hint: "generic",
            session_id_override: Some(sid),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
}

/// P01: Recorded (`state = intent`) before PUT then crash -> ordinary sync (`rekey=false`) MUST
/// still upload the chunk under a fresh unique key and commit `uploaded`, and a cold device must
/// never treat an `intent`-only row as a valid remote copy.
#[tokio::test]
async fn p01_intent_without_put_crash_is_retried_by_ordinary_sync_and_ignored_by_cold_reader() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    ingest_demo_session(&store, home.path(), "ses_p01", "p01 crash before put");
    let chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();

    // Simulate crash right after writing `intent` (before remote PUT ever ran!)
    let crashed_key = mint_unique_transcript_remote_key(
        "",
        "ses_p01",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        false,
    );
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_p01".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: dest_id.clone(),
                remote_key: crashed_key.clone(),
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: false,
                state: Some(TX_OBJ_STATE_INTENT.into()),
                key_fingerprint: None,
                timestamp: "2026-02-12T10:01:00Z".into(),
            }],
        )
        .unwrap();

    // `list_verified_remote_transcript_objects` MUST NOT select the `intent`-only row!
    assert!(
        list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, false, "")
            .unwrap()
            .is_empty()
    );

    // Ordinary sync (`rekey=false`) MUST NOT skip upload — it mints a fresh key and uploads!
    let rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep.transcripts_pushed, 1);
    let verified = list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, false, "")
        .unwrap()
        .into_iter()
        .next()
        .expect("verified uploaded object must exist after ordinary sync");
    assert_eq!(verified.state, TX_OBJ_STATE_UPLOADED);
    assert_ne!(verified.remote_key, crashed_key);
    assert!(dp_dir.path().join(&verified.remote_key).is_file());
}

/// P02: Cross-device `intent` -> Purge on Device A marks `delete_recheck_pending` -> Device B's
/// late PUT lands AFTER A's DELETE and Device B crashes -> Device A's decoupled sweeper detects
/// the late blob and deletes it (confirming `delete_confirmed`), leaving ZERO invisible residue!
#[tokio::test]
async fn p02_cross_device_late_put_after_purge_is_caught_by_recheck_sweeper() {
    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    write_config(home_a.path(), &cfg);
    write_config(home_b.path(), &cfg);

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let store_b = Store::open(home_b.path()).unwrap();
    let rep_b = store_b.replica().replica_id;
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    ingest_demo_session(&store_a, home_a.path(), "ses_p02", "cross device race");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();

    // Device B recorded write-ahead `intent` for unique key `K_B`, synced OpLog to A, paused before PUT!
    let key_b = mint_unique_transcript_remote_key(
        "",
        "ses_p02",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_b,
        false,
    );
    store_a
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_p02".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: dest_id.clone(),
                remote_key: key_b.clone(),
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: false,
                state: Some(TX_OBJ_STATE_INTENT.into()),
                key_fingerprint: None,
                timestamp: "2026-02-12T10:02:00Z".into(),
            }],
        )
        .unwrap();

    // Device A purges via `DataPlaneRuntime` gate -> deletes K_B and marks `delete_recheck_pending`!
    let rt = DataPlaneRuntime::new();
    let purge_rep = rt
        .purge_transcript_session(store_a.clone(), "ses_p02", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(purge_rep.removed_remote_blobs, 0);
    assert_eq!(purge_rep.pending_remote_rechecks, 1);
    assert_eq!(purge_rep.unresolved_remote_blobs, 0);
    let after_purge = store_a.list_transcript_remote_objects("ses_p02").unwrap();
    assert_eq!(after_purge.len(), 1);
    assert_eq!(after_purge[0].state, TX_OBJ_STATE_DELETE_RECHECK);

    // P1-03: Repeated explicit purge BEFORE Device B's delayed PUT lands MUST keep
    // `delete_recheck_pending` and NEVER prematurely advance to `delete_confirmed`!
    let purge_rep_2 = rt
        .purge_transcript_session(store_a.clone(), "ses_p02", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(purge_rep_2.pending_remote_rechecks, 1);
    let after_purge_2 = store_a.list_transcript_remote_objects("ses_p02").unwrap();
    assert_eq!(after_purge_2.len(), 1);
    assert_eq!(after_purge_2[0].state, TX_OBJ_STATE_DELETE_RECHECK);

    // Late-arriving PUT from Device B lands on remote AFTER A's repeated DELETEs, then Device B SIGKILLs!
    let late_blob_path = dp_dir.path().join(&key_b);
    fs::create_dir_all(late_blob_path.parent().unwrap()).unwrap();
    fs::write(&late_blob_path, b"late-put-from-crashed-device-b").unwrap();
    assert!(late_blob_path.is_file());

    // Device A's background sweeper runs (even with all upload toggles OFF!) -> catches & deletes K_B!
    let sweep_rep = rt
        .sync(
            store_a.clone(),
            DataPlaneSyncRequest {
                sync_transcripts: Some(false),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey: false, verify_remote_budget: None
            },
        )
        .await
        .unwrap();
    assert!(!sweep_rep.incomplete);
    assert!(!late_blob_path.exists(), "sweeper must delete late-arriving blob");
    assert!(
        store_a
            .list_transcript_remote_objects("ses_p02")
            .unwrap()
            .is_empty(),
        "late blob deletion must advance state to delete_confirmed"
    );
}

/// P03: Pure-v2 durable `transcript_remote_objects` receipt survives offline purge + `cache/index.db`
/// wipe so reconnecting sweeps the remote copy, while missing/unfingerprinted receipts never fall back
/// to deterministic keys or empty `key_fingerprint` selection.
#[tokio::test]
async fn p03_durable_receipt_offline_purge_survives_cache_wipe_and_rejects_unfingerprinted_selection() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();
    ingest_demo_session(&store, home.path(), "ses_p03", "durable receipt purge");
    let chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let receipt_rk = mint_unique_transcript_remote_key(
        "",
        "ses_p03",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        false,
    );
    let remote_file = dp_dir.path().join(&receipt_rk);
    fs::create_dir_all(remote_file.parent().unwrap()).unwrap();
    fs::write(&remote_file, b"v2-receipt-blob").unwrap();

    // Unfingerprinted encrypted receipt MUST NOT match an encrypted key_fingerprint lookup!
    let empty_fp_rk = mint_unique_transcript_remote_key(
        "",
        "ses_p03",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        true,
    );
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p03".into(),
                    chunk_id: chunk.chunk_id.clone(),
                    destination_id: dest_id.clone(),
                    remote_key: receipt_rk.clone(),
                    blake3_hash: chunk.blake3_hash.clone(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p03".into(),
                    chunk_id: chunk.chunk_id.clone(),
                    destination_id: dest_id.clone(),
                    remote_key: empty_fp_rk.clone(),
                    blake3_hash: chunk.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    assert!(
        list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, true, "0123456789abcdef")
            .unwrap()
            .is_empty(),
        "empty key_fingerprint receipt must never match an encrypted key lookup in v2"
    );

    // Take Data Plane offline and purge -> durable receipts survive cache/index.db wipe!
    cfg.data_plane.mode = "local".into();
    write_config(home.path(), &cfg);
    let offline_rep = purge_transcript_session_with_remote(&store, "ses_p03", ActorRef::default())
        .await
        .unwrap();
    assert_eq!(offline_rep.unresolved_remote_blobs, 2);
    assert!(remote_file.is_file());

    // Wipe cache/index.db completely and reconnect Data Plane!
    drop(store);
    for ent in fs::read_dir(home.path().join("cache")).unwrap().flatten() {
        if ent.file_name().to_string_lossy().starts_with("index.db") {
            let _ = fs::remove_file(ent.path());
        }
    }
    cfg.data_plane.mode = "opendal".into();
    write_config(home.path(), &cfg);
    let rebuilt = Store::open(home.path()).unwrap();
    assert_eq!(rebuilt.list_transcript_remote_objects("ses_p03").unwrap().len(), 2);
    assert!(rebuilt.has_pending_remote_transcript_cleanup().unwrap());

    // Reconnected sweeper cleans up the durable remote blob automatically!
    let sweep = sync_data_plane(
        &rebuilt,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false, verify_remote_budget: None
        },
    )
    .await
    .unwrap();
    assert!(!sweep.incomplete);
    assert!(!remote_file.exists());
    assert!(!rebuilt.has_pending_remote_transcript_cleanup().unwrap());
}

/// P04: Same encryption mode (`xchacha20poly1305`), DIFFERENT encryption keys (`Key1 -> Key2`):
/// Two-phase rekey uploads new unique key with `fp(Key2)`, retires & sweeps `fp(Key1)` copy, and
/// a cold device with `Key2` selects the exact `fp(Key2)` object and hydrates cleanly!
#[tokio::test]
async fn p04_same_mode_different_key_rekey_retires_old_copy_and_cold_peer_selects_matching_fingerprint() {
    let home_a = tempdir().unwrap();
    let home_cold = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();

    let key1 = generate_key_bytes();
    let key2 = generate_key_bytes();
    let fp1 = key_fingerprint(&key1);
    let fp2 = key_fingerprint(&key2);
    assert_ne!(fp1, fp2);

    let cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::XChaCha20Poly1305);
    write_config(home_a.path(), &cfg);
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key1, true).unwrap();

    let store_a = Store::open(home_a.path()).unwrap();
    ingest_demo_session(&store_a, home_a.path(), "ses_p04", "rekey payload secret");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    // 1. Initial encrypted sync under Key 1
    let r1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.transcripts_pushed, 1);
    let obj_k1 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, true, &fp1)
        .unwrap()
        .into_iter()
        .next()
        .expect("Key1 object must be uploaded");
    assert_eq!(obj_k1.key_fingerprint, fp1);
    assert!(dp_dir.path().join(&obj_k1.remote_key).is_file());

    // 2. Rotate sync.key -> Key 2 and run rekey (two-phase retirement deletes old Key1 copy!)
    write_key_file(&resolve_key_path(home_a.path(), "sync.key"), &key2, true).unwrap();
    let r2 = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.transcripts_pushed, 1);
    assert!(!r2.incomplete);
    let obj_k2 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, true, &fp2)
        .unwrap()
        .into_iter()
        .next()
        .expect("Key2 object must be uploaded");
    assert_eq!(obj_k2.key_fingerprint, fp2);
    assert_ne!(obj_k2.remote_key, obj_k1.remote_key);
    assert!(dp_dir.path().join(&obj_k2.remote_key).is_file());
    assert!(
        !dp_dir.path().join(&obj_k1.remote_key).exists(),
        "two-phase rekey retirement must sweep superseded Key1 blob"
    );

    // 3. Cold device configured with Key 2 hydrates cleanly (even if a stale Key1 uploaded row were still present!)
    write_config(home_cold.path(), &cfg);
    write_key_file(&resolve_key_path(home_cold.path(), "sync.key"), &key2, true).unwrap();
    let store_cold = Store::open(home_cold.path()).unwrap();
    store_a.seal_wal().unwrap();
    let (ops_a, _, _) = OpLogManager::read_all_ops(store_a.store_dir()).unwrap();
    for env in ops_a {
        store_cold
            .commit_ops(ActorRef::default(), Some(&env.scope_id), vec![env.payload])
            .unwrap();
    }
    let hydrated = hydrate_transcript_session_on_demand(&store_cold, "ses_p04").await;
    assert_eq!(hydrated, 1);
    let turns = store_cold.read_transcript_turns("ses_p04", 0, 10).unwrap();
    assert_eq!(turns[0].content, "rekey payload secret");
}

/// P05: Bidirectional out-of-order `Purge` vs `Chunk` + `DreamRunUpsert` + 5-stage ledger lattice
/// produces 100% byte-identical Control Plane digests, canonical scrubbed session rows, and clean FTS!
#[test]
fn p05_purge_and_chunk_out_of_order_converge_identically_with_canonical_session_and_fts() {
    let dir_fwd = tempdir().unwrap();
    let dir_rev = tempdir().unwrap();
    let store_fwd = Store::open(dir_fwd.path()).unwrap();
    let store_rev = Store::open(dir_rev.path()).unwrap();

    let chunk_op = OpPayload::TranscriptChunkRecorded {
        chunk_id: "chk_p05".into(),
        session_id: "ses_p05".into(),
        host: "claude-code".into(),
        workstream_id: Some("ws_demo".into()),
        cwd: "/Users/dev/demo-lab".into(),
        repo_root: "/Users/dev/demo-lab".into(),
        blob_rel_path: "blobs/transcripts/ses_p05/chk_p05.jsonl.zst".into(),
        blake3_hash: "a".repeat(64),
        start_turn_index: 0,
        end_turn_index: 2,
        turn_count: 3,
        user_turn_count: 1,
        signal_count: 1,
        user_turn_bitmap: String::new(),
        signal_turn_bitmap: String::new(),
        first_ts: "2026-02-12T08:00:00Z".into(),
        last_ts: "2026-02-12T08:05:00Z".into(),
        timestamp: "2026-02-12T08:05:00Z".into(),
    };
    let dream_op = OpPayload::DreamRunUpsert {
        run_id: "drm_p05".into(),
        mode: "host_agent".into(),
        status: "completed".into(),
        executor: "host".into(),
        lease_expires_at: "2026-02-12T09:00:00Z".into(),
        sessions_covered: vec!["ses_p05".into()],
        session_watermarks: BTreeMap::from([("ses_p05".to_string(), 2)]),
        turns_scanned: 3,
        proposals_created: 0,
        notes: "done".into(),
        started_at: "2026-02-12T08:10:00Z".into(),
        completed_at: Some("2026-02-12T08:11:00Z".into()),
    };
    let purge_op = OpPayload::TranscriptSessionPurged {
        session_id: "ses_p05".into(),
        timestamp: "2026-02-12T08:20:00Z".into(),
    };
    let ledger_intent = OpPayload::TranscriptRemoteObjectRecorded {
        session_id: "ses_p05".into(),
        chunk_id: "chk_p05".into(),
        destination_id: "dest_p05".into(),
        remote_key: "transcripts/ses_p05/chk_p05-k1.jsonl.zst".into(),
        blake3_hash: "a".repeat(64),
        encrypted: false,
        state: Some(TX_OBJ_STATE_INTENT.into()),
        key_fingerprint: None,
        timestamp: "2026-02-12T08:06:00Z".into(),
    };
    let ledger_uploaded = OpPayload::TranscriptRemoteObjectRecorded {
        session_id: "ses_p05".into(),
        chunk_id: "chk_p05".into(),
        destination_id: "dest_p05".into(),
        remote_key: "transcripts/ses_p05/chk_p05-k1.jsonl.zst".into(),
        blake3_hash: "a".repeat(64),
        encrypted: false,
        state: Some(TX_OBJ_STATE_UPLOADED.into()),
        key_fingerprint: None,
        timestamp: "2026-02-12T08:07:00Z".into(),
    };
    let ledger_deleted = OpPayload::TranscriptRemoteObjectDeleted {
        destination_id: "dest_p05".into(),
        remote_key: "transcripts/ses_p05/chk_p05-k1.jsonl.zst".into(),
        state: Some(TX_OBJ_STATE_DELETE_CONFIRMED.into()),
        timestamp: "2026-02-12T08:21:00Z".into(),
    };

    // Order 1: Chunk -> DreamRun -> Intent -> Uploaded -> Purge -> Deleted
    store_fwd
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![chunk_op.clone()])
        .unwrap();
    store_fwd
        .commit_ops(ActorRef::default(), Some("personal"), vec![dream_op.clone()])
        .unwrap();
    store_fwd
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_intent.clone()])
        .unwrap();
    store_fwd
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_uploaded.clone()])
        .unwrap();
    store_fwd
        .commit_ops(ActorRef::default(), Some("personal"), vec![purge_op.clone()])
        .unwrap();
    store_fwd
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_deleted.clone()])
        .unwrap();

    // Order 2 (completely reversed!): Deleted -> Purge -> Uploaded -> Intent -> DreamRun -> Chunk
    store_rev
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_deleted])
        .unwrap();
    store_rev
        .commit_ops(ActorRef::default(), Some("personal"), vec![purge_op])
        .unwrap();
    store_rev
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_uploaded])
        .unwrap();
    store_rev
        .commit_ops(ActorRef::default(), Some("personal"), vec![ledger_intent])
        .unwrap();
    store_rev
        .commit_ops(ActorRef::default(), Some("personal"), vec![dream_op])
        .unwrap();
    store_rev
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![chunk_op])
        .unwrap();

    // Both stores MUST have 100% identical Control Plane digests & scrubbed session metadata!
    let diffs = store_fwd.diff_control_plane_with(&store_rev, false).unwrap();
    assert!(diffs.is_empty(), "Purge/Chunk arrival orders diverged: {diffs:?}");
    let sess = store_fwd.get_transcript_session("ses_p05").unwrap().unwrap();
    assert!(sess.purged);
    assert_eq!(sess.scope_id, "personal");
    assert_eq!(sess.host, "");
    assert_eq!(sess.cwd, "");
    assert_eq!(sess.repo_root, "");
    assert_eq!(sess.workstream_id, None);
    assert_eq!(sess.dreamed_up_to_turn, -1);
    assert!(store_fwd.doctor_verify().unwrap().ok);
    assert!(store_rev.doctor_verify().unwrap().ok);
}

/// P06: Even when ALL 3 upload categories (`sync_transcripts`, `sync_tables`, `sync_todo_images`)
/// are disabled, `auto_data_plane_sync_request_for_store` schedules cleanup and the decoupled
/// sweeper executes authorized remote deletes (`retiring` + purged sessions), preserving
/// `report.incomplete = true` monotonically if a remote delete fails!
#[tokio::test]
async fn p06_decoupled_sweeper_runs_when_all_uploads_disabled_and_aggregates_incomplete_monotonically() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.data_plane.sync_transcripts = false;
    cfg.data_plane.sync_tables = false;
    cfg.data_plane.sync_todo_images = false;
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();

    // No pending cleanup yet -> both config-only and store-aware helpers return None
    assert!(auto_data_plane_sync_request(&cfg).is_none());
    assert!(auto_data_plane_sync_request_for_store(&store, &cfg).is_none());

    // Plant one `retiring` object (deletable) AND one obstructed `retiring` dir (delete fails!)
    let ok_rk = "transcripts/ses_p06/ok.jsonl.zst";
    let fail_rk = "transcripts/ses_p06/blocked.jsonl.zst";
    let ok_path = dp_dir.path().join(ok_rk);
    let fail_path = dp_dir.path().join(fail_rk);
    fs::create_dir_all(ok_path.parent().unwrap()).unwrap();
    fs::write(&ok_path, b"retire-me").unwrap();
    fs::create_dir_all(fail_path.join("nonempty")).unwrap();
    fs::write(fail_path.join("nonempty/x"), b"block-delete").unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p06".into(),
                    chunk_id: "chk_ok".into(),
                    destination_id: dest_id.clone(),
                    remote_key: ok_rk.into(),
                    blake3_hash: "h1".into(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_RETIRING.into()),
                    key_fingerprint: None,
                    timestamp: "2026-02-12T11:00:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_p06".into(),
                    chunk_id: "chk_fail".into(),
                    destination_id: dest_id,
                    remote_key: fail_rk.into(),
                    blake3_hash: "h2".into(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_RETIRING.into()),
                    key_fingerprint: None,
                    timestamp: "2026-02-12T11:00:01Z".into(),
                },
            ],
        )
        .unwrap();

    // `auto_data_plane_sync_request_for_store` MUST return Some(...) even with all uploads disabled!
    let auto_req = auto_data_plane_sync_request_for_store(&store, &cfg)
        .expect("cleanup obligation must trigger auto sweep even with all uploads off");
    assert_eq!(auto_req.sync_transcripts, Some(false));

    // Sweeper deletes `ok_rk` AND sets `incomplete = true` monotonically for failed `fail_rk`!
    let rep1 = sync_data_plane(&store, auto_req).await.unwrap();
    assert!(!ok_path.exists());
    assert_eq!(rep1.skipped_missing_blobs, 0);
    assert!(
        rep1.incomplete,
        "failed remote delete must keep report.incomplete = true monotonically"
    );

    // Clear obstruction and re-run -> cleans remaining `fail_rk`, `incomplete == false`, queue empty!
    fs::remove_dir_all(&fail_path).unwrap();
    let req2 = auto_data_plane_sync_request_for_store(&store, &cfg).unwrap();
    let rep2 = sync_data_plane(&store, req2).await.unwrap();
    assert!(!rep2.incomplete);
    assert!(!store.has_pending_remote_transcript_cleanup().unwrap());
    assert!(auto_data_plane_sync_request_for_store(&store, &cfg).is_none());
}

/// P07 (`P1-06`): Crash-window plaintext `intent(K1)` whose remote PUT ACTUALLY landed before crash
/// (no `uploaded` receipt committed) -> user enables encryption -> sync uploads encrypted `K2`,
/// transitions superseded `intent(K1)` to `delete_recheck_pending`, and sweeper deletes leaked `K1`!
#[tokio::test]
async fn p07_crashed_plaintext_intent_whose_put_landed_is_retired_and_swept_on_encryption_upgrade() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cfg_plain = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    write_config(home.path(), &cfg_plain);

    let store = Store::open(home.path()).unwrap();
    ingest_demo_session(&store, home.path(), "ses_p07", "crashed plaintext intent secret");
    let chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();

    // Simulate crash AFTER remote PUT(K1) succeeded, BEFORE `uploaded(K1)` receipt was committed!
    let leaked_k1 = mint_unique_transcript_remote_key(
        "",
        "ses_p07",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        false,
    );
    let leaked_path = dp_dir.path().join(&leaked_k1);
    fs::create_dir_all(leaked_path.parent().unwrap()).unwrap();
    fs::write(&leaked_path, b"leaked-plaintext-from-crashed-put").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_p07".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: dest_id.clone(),
                remote_key: leaked_k1.clone(),
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: false,
                state: Some(TX_OBJ_STATE_INTENT.into()),
                key_fingerprint: None,
                timestamp: "2026-02-12T12:00:00Z".into(),
            }],
        )
        .unwrap();
    assert!(leaked_path.is_file());

    // User enables encryption -> sync uploads encrypted K2 AND retires/sweeps crashed plaintext intent K1!
    let key = generate_key_bytes();
    let fp = key_fingerprint(&key);
    let cfg_enc = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::XChaCha20Poly1305);
    write_config(home.path(), &cfg_enc);
    write_key_file(&resolve_key_path(home.path(), "sync.key"), &key, true).unwrap();

    let rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep.transcripts_pushed, 1);
    assert!(!rep.incomplete);
    assert!(
        !leaked_path.exists(),
        "P1-06: superseded crashed plaintext intent blob MUST be deleted from remote"
    );
    let live_objs = store.list_transcript_remote_objects("ses_p07").unwrap();
    assert_eq!(live_objs.len(), 1);
    assert_eq!(live_objs[0].state, TX_OBJ_STATE_UPLOADED);
    assert!(live_objs[0].encrypted);
    assert_eq!(live_objs[0].key_fingerprint, fp);
    assert_ne!(live_objs[0].remote_key, leaked_k1);
}
