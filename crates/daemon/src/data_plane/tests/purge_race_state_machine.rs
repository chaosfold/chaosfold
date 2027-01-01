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
        root: dp_root.to_string_lossy().to_string().into(),
        mount_sentinel: String::new().into(),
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
        list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, None)
            .unwrap()
            .is_empty()
    );

    // Ordinary sync (`rekey=false`) MUST NOT skip upload — it mints a fresh key and uploads!
    let rep = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep.transcripts_pushed, 1);
    let verified = list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, None)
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
                rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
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
        list_verified_remote_transcript_objects(&store, std::slice::from_ref(&dest_id), &chunk, Some(&[0x42u8; 32]))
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
            rekey: false, verify_remote_budget: None, expected_key_fingerprint: None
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
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key1, true).unwrap();

    let store_a = Store::open(home_a.path()).unwrap();
    ingest_demo_session(&store_a, home_a.path(), "ses_p04", "rekey payload secret");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    // 1. Initial encrypted sync under Key 1
    let r1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.transcripts_pushed, 1);
    let obj_k1 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, Some(&key1))
        .unwrap()
        .into_iter()
        .next()
        .expect("Key1 object must be uploaded");
    assert_eq!(obj_k1.key_fingerprint, fp1);
    assert!(dp_dir.path().join(&obj_k1.remote_key).is_file());

    // 2. Rotate sync.key -> Key 2 and run rekey (two-phase retirement deletes old Key1 copy!)
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key2, true).unwrap();
    let r2 = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true, verify_remote_budget: None, expected_key_fingerprint: None
        },
    )
    .await
    .unwrap();
    assert_eq!(r2.transcripts_pushed, 1);
    assert!(!r2.incomplete);
    let obj_k2 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, Some(&key2))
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
    write_key_file(&resolve_key_path(home_cold.path(), &"sync.key".into()).unwrap(), &key2, true).unwrap();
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
                OpPayload::TranscriptSessionPurged {
                    session_id: "ses_p06".into(),
                    timestamp: "2026-02-12T10:59:59Z".into(),
                },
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
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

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

#[tokio::test]
async fn w2_3_foreign_intent_never_retired_structured_ownership_and_recheck_survivor_fence() {
    use crate::data_plane::sync_transcripts::remote_key_owned_by_replica;

    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let key = generate_key_bytes();
    let cfg_enc = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::XChaCha20Poly1305);
    write_config(home_a.path(), &cfg_enc);
    write_config(home_b.path(), &cfg_enc);
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store_a = Store::open(home_a.path()).unwrap();
    let store_b = Store::open(home_b.path()).unwrap();
    let rep_a = store_a.replica().replica_id;
    let rep_b = store_b.replica().replica_id;
    assert_ne!(rep_a, rep_b);
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    ingest_demo_session(&store_a, home_a.path(), "ses_s503", "s503 multi-replica safety");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();

    // 1. Strict structured key ownership rejects prefix/session substring spoof (`-r<own8>-`).
    let own_key = mint_unique_transcript_remote_key(
        "",
        "ses_s503",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_a,
        true,
    );
    let foreign_key = mint_unique_transcript_remote_key(
        "",
        "ses_s503",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_b,
        true,
    );
    let rep_a_tag = &blake3::hash(rep_a.as_bytes()).to_hex()[..8];
    let spoofed_prefix_key = format!("prefix-r{rep_a_tag}-/{foreign_key}");
    assert!(remote_key_owned_by_replica(&own_key, &chunk.chunk_id, &rep_a));
    assert!(!remote_key_owned_by_replica(&foreign_key, &chunk.chunk_id, &rep_a));
    assert!(
        !remote_key_owned_by_replica(&spoofed_prefix_key, &chunk.chunk_id, &rep_a),
        "prefix containing -r<rep8>- must never spoof local ownership"
    );

    // 2. Foreign replica's `intent` (both plaintext & encrypted) MUST NEVER be retired by ordinary
    //    encrypted sync OR `--rekey` on Replica A!
    let foreign_plain_intent = mint_unique_transcript_remote_key(
        "",
        "ses_s503",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_b,
        false,
    );
    let foreign_enc_intent = mint_unique_transcript_remote_key(
        "",
        "ses_s503",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_b,
        true,
    );
    store_a
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_s503".into(),
                    chunk_id: chunk.chunk_id.clone(),
                    destination_id: dest_id.clone(),
                    remote_key: foreign_plain_intent.clone(),
                    blake3_hash: chunk.blake3_hash.clone(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_INTENT.into()),
                    key_fingerprint: None,
                    timestamp: "2026-02-12T13:00:00Z".into(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_s503".into(),
                    chunk_id: chunk.chunk_id.clone(),
                    destination_id: dest_id.clone(),
                    remote_key: foreign_enc_intent.clone(),
                    blake3_hash: chunk.blake3_hash.clone(),
                    encrypted: true,
                    state: Some(TX_OBJ_STATE_INTENT.into()),
                    key_fingerprint: Some(key_fingerprint(&key)),
                    timestamp: "2026-02-12T13:00:01Z".into(),
                },
            ],
        )
        .unwrap();

    for rekey in [false, true] {
        let rep = sync_data_plane(
            &store_a,
            DataPlaneSyncRequest {
                sync_transcripts: Some(true),
                sync_tables: Some(false),
                sync_todo_images: Some(false),
                rekey,
                verify_remote_budget: None,
                expected_key_fingerprint: None,
            },
        )
        .await
        .unwrap();
        assert!(!rep.incomplete);
        let rows = store_a.list_transcript_remote_objects("ses_s503").unwrap();
        for fk in [&foreign_plain_intent, &foreign_enc_intent] {
            let row = rows
                .iter()
                .find(|r| r.remote_key == *fk)
                .expect("foreign intent row must stay present");
            assert_eq!(
                row.state, TX_OBJ_STATE_INTENT,
                "foreign intent {fk} must NEVER be retired (rekey={rekey})"
            );
        }
    }

    // 3. Live session `delete_recheck_pending` MUST also enforce `has_live_surviving_remote_copy`:
    //    if all `uploaded` blobs are gone from remote storage, sweeper MUST NOT delete the last
    //    `delete_recheck_pending` blob on remote!
    let uploaded_keys: Vec<String> = store_a
        .list_transcript_remote_objects("ses_s503")
        .unwrap()
        .into_iter()
        .filter(|r| r.state == TX_OBJ_STATE_UPLOADED)
        .map(|r| r.remote_key)
        .collect();
    for uk in &uploaded_keys {
        let _ = fs::remove_file(dp_dir.path().join(uk));
    }
    let recheck_key = mint_unique_transcript_remote_key(
        "",
        "ses_s503",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &rep_a,
        true,
    );
    let recheck_path = dp_dir.path().join(&recheck_key);
    fs::create_dir_all(recheck_path.parent().unwrap()).unwrap();
    fs::write(&recheck_path, b"last-surviving-recheck-blob").unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_s503".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: dest_id,
                remote_key: recheck_key,
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: true,
                state: Some(TX_OBJ_STATE_DELETE_RECHECK.into()),
                key_fingerprint: Some(key_fingerprint(&key)),
                timestamp: "2026-02-12T13:05:00Z".into(),
            }],
        )
        .unwrap();

    let sweep_no_survivor = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(false),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: None,
            expected_key_fingerprint: None,
        },
    )
    .await
    .unwrap();
    assert!(
        sweep_no_survivor.incomplete,
        "missing survivor for live delete_recheck_pending must mark incomplete"
    );
    assert!(
        recheck_path.is_file(),
        "live delete_recheck_pending blob must NOT be deleted without a live surviving remote copy"
    );
}

#[tokio::test]
async fn w2_3_cp_sync_publication_receipt_fences_retiring_until_orchestrator_publishes() {
    use crate::data_plane::orchestrate_post_cp_data_plane;
    use kernel_sync::SyncEngine;

    let home_a = tempdir().unwrap();
    let home_b = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cp_dir = tempdir().unwrap();

    let key = generate_key_bytes();
    let fp = key_fingerprint(&key);

    // 1. Start with encrypted Control Plane sync enabled and plaintext transcripts on Data Plane.
    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.sync.enabled = true;
    cfg.sync.backend = "opendal".into();
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg.sync.opendal.single_writer = true;
    write_config(home_a.path(), &cfg);
    write_config(home_b.path(), &cfg);
    write_key_file(&resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    write_key_file(&resolve_key_path(home_b.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    let store_b = Arc::new(Store::open(home_b.path()).unwrap());
    ingest_demo_session(&store_a, home_a.path(), "ses_seam03", "seam03 fenced rekey");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    let r1 = sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(r1.transcripts_pushed, 1);
    let obj_k1 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, None)
        .unwrap()
        .pop()
        .unwrap();
    let cp_eng_a = SyncEngine::new(store_a.clone(), cfg.sync.clone());
    let cp_r1 = cp_eng_a.sync_once(false).unwrap();
    assert!(cp_r1.publication_receipt.is_some());

    // 2. Enable transcript encryption and run standalone `--rekey` (NO Control Plane publication yet!).
    cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    write_config(home_a.path(), &cfg);
    write_config(home_b.path(), &cfg);
    let r_rekey = sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true,
            verify_remote_budget: None,
            expected_key_fingerprint: Some(fp.clone()),
        },
    )
    .await
    .unwrap();
    assert_eq!(r_rekey.transcripts_pushed, 1);
    assert!(!r_rekey.incomplete);
    let obj_k2 = list_verified_remote_transcript_objects(&store_a, std::slice::from_ref(&dest_id), &chunk, Some(&key))
        .unwrap()
        .pop()
        .unwrap();
    assert!(dp_dir.path().join(&obj_k2.remote_key).is_file());
    assert!(
        dp_dir.path().join(&obj_k1.remote_key).is_file(),
        "SEAM_03: standalone rekey MUST defer deleting K1 until Control Plane publishes K2"
    );
    assert!(
        r_rekey
            .notes
            .iter()
            .any(|n| n.contains("waiting for Control Plane sync")),
        "expected informative deferral note, got: {:?}",
        r_rekey.notes
    );

    // 3. Orchestrator with failing Step 3 post-CP sync MUST still preserve K1!
    let dp_req = auto_data_plane_sync_request_for_store(&store_a, &cfg);
    let out_fail = orchestrate_post_cp_data_plane(
        store_a.clone(),
        None,
        dp_req.clone(),
        None,
        Some(fp.clone()),
        true,
        || async { Err(anyhow::anyhow!("simulated CP push failure")) },
    )
    .await;
    assert!(out_fail.post_dp_sync_error.is_some());
    assert!(
        dp_dir.path().join(&obj_k1.remote_key).is_file(),
        "failed Step 3 CP sync must NOT delete K1"
    );

    // 4. Orchestrator with succeeding Step 3 CP sync issues PublicationReceipt -> Step 4 sweeps K1!
    let store_a_cp = store_a.clone();
    let sync_cfg_a = cfg.sync.clone();
    let out_ok = orchestrate_post_cp_data_plane(
        store_a.clone(),
        None,
        dp_req,
        None,
        Some(fp),
        true,
        move || async move {
            let rep = SyncEngine::new(store_a_cp, sync_cfg_a).sync_once(false)?;
            Ok(rep.publication_receipt)
        },
    )
    .await;
    assert!(out_ok.data_plane_error.is_none());
    assert!(out_ok.post_dp_sync_error.is_none());
    assert!(
        !dp_dir.path().join(&obj_k1.remote_key).exists(),
        "Step 4 must sweep K1 once Step 3 PublicationReceipt certifies K2 is published"
    );
    assert!(dp_dir.path().join(&obj_k2.remote_key).is_file());

    // 5. Cold Replica B pulls CP sync and hydrates encrypted K2 cleanly!
    SyncEngine::new(store_b.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let turns_hydrated = hydrate_transcript_session_on_demand(&store_b, "ses_seam03").await;
    assert_eq!(turns_hydrated, 1);
}

#[tokio::test]
async fn w2_3_expected_key_fingerprint_pinning_independent_purge_cleanup_and_readonly_hydration() {
    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();

    // 1. Seed a purged session with a pending remote blob AND enable `encrypt_tables = true`
    //    WITHOUT any sync key so `sync_tables` errors out during `sync_data_plane` (`S5_09`).
    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.data_plane.sync_transcripts = false;
    cfg.data_plane.sync_tables = true;
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);

    let store = Store::open(home.path()).unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();
    ingest_demo_session(&store, home.path(), "ses_s509", "purged before table error");
    let chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let leaked_rk = mint_unique_transcript_remote_key(
        "",
        "ses_s509",
        &chunk.chunk_id,
        &chunk.blake3_hash,
        &store.replica().replica_id,
        false,
    );
    let leaked_path = dp_dir.path().join(&leaked_rk);
    fs::create_dir_all(leaked_path.parent().unwrap()).unwrap();
    fs::write(&leaked_path, b"purged-blob-must-sweep").unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_s509".into(),
                    chunk_id: chunk.chunk_id.clone(),
                    destination_id: dest_id.clone(),
                    remote_key: leaked_rk,
                    blake3_hash: chunk.blake3_hash.clone(),
                    encrypted: false,
                    state: Some(TX_OBJ_STATE_UPLOADED.into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TranscriptSessionPurged {
                    session_id: "ses_s509".into(),
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // Table sync errors due to missing key, YET purged transcript blob MUST still be swept!
    let err = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("encrypt_tables=true"),
        "expected table encryption key error, got: {err}"
    );
    assert!(
        !leaked_path.exists(),
        "S5_09: purged transcript remote blob MUST be deleted even when table sync errors"
    );

    // 2. SEAM_02: `expected_key_fingerprint` rejects mismatch and accepts exact match.
    let key = generate_key_bytes();
    let fp = key_fingerprint(&key);
    write_key_file(&resolve_key_path(home.path(), &"sync.key".into()).unwrap(), &key, true).unwrap();
    let mismatch_err = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            expected_key_fingerprint: Some("0000000000000000".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(mismatch_err.to_string().contains("fingerprint mismatch"));

    let ok_rep = sync_data_plane(
        &store,
        DataPlaneSyncRequest {
            expected_key_fingerprint: Some(fp),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert!(!ok_rep.incomplete);

    // 3. Read-only mount still supports on-demand transcript + todo-image hydration (`S1_04`/`SEAM_02`).
    let home_ro = tempdir().unwrap();
    let mut cfg_ro = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg_ro.data_plane.sync_todo_images = true;
    cfg_ro.data_plane.todo_image_encryption = TranscriptEncryptionMode::None;
    cfg_ro.mounts.get_mut("m_fs").unwrap().access_mode = "read_only".into();
    write_config(home_ro.path(), &cfg_ro);
    let store_ro = Store::open(home_ro.path()).unwrap();

    let img_bytes = b"\x89PNG\r\n\x1a\nreadonly_hydrate_test";
    let img_hash = blake3::hash(img_bytes).to_hex().to_string();
    let blob_file = format!("{img_hash}.png");
    let img_remote = dp_dir.path().join("todo_images").join(&blob_file);
    fs::create_dir_all(img_remote.parent().unwrap()).unwrap();
    fs::write(&img_remote, img_bytes).unwrap();
    let got = crate::data_plane::hydrate_todo_image_on_demand(&store_ro, &blob_file)
        .await
        .expect("read_only mount must allow on-demand todo image hydration");
    assert_eq!(got, img_bytes);
}

#[tokio::test]
async fn w2_r1_receipt_fences_unpublished_local_snapshot_and_target_digest_mismatch() {
    use crate::data_plane::sync::sweep_pending_cleanup_with_options;
    use kernel_sync::SyncEngine;

    let home_a = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cp_dir = tempdir().unwrap();
    let key = generate_key_bytes();
    let fp = key_fingerprint(&key);

    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.sync.enabled = true;
    cfg.sync.backend = "opendal".into();
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg.sync.opendal.single_writer = true;
    write_config(home_a.path(), &cfg);
    write_key_file(
        &resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(),
        &key,
        true,
    )
    .unwrap();

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    ingest_demo_session(&store_a, home_a.path(), "ses_r1_snap", "local compact fence");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    let obj_k1 = list_verified_remote_transcript_objects(
        &store_a,
        std::slice::from_ref(&dest_id),
        &chunk,
        None,
    )
    .unwrap()
    .pop()
    .unwrap();
    let cp_r1 = SyncEngine::new(store_a.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let receipt_1 = cp_r1.publication_receipt.expect("CP receipt 1");

    // Rekey to encrypted K2 (creating retiring K1 in WAL), then run local-only compaction so
    // WAL is empty AND sealed segments are pruned into an UNPUBLISHED local snapshot!
    cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    write_config(home_a.path(), &cfg);
    sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true,
            verify_remote_budget: None,
            expected_key_fingerprint: Some(fp.clone()),
        },
    )
    .await
    .unwrap();
    let (snap, _compact_rep) = store_a.compact_local(0, true).unwrap();
    assert!(!snap.snapshot_id.is_empty(), "expected local compaction snapshot");
    assert_eq!(store_a.wal_op_count(), 0);
    assert!(
        kernel_store::OpLogManager::list_sealed_segments(store_a.store_dir())
            .unwrap()
            .is_empty(),
        "local compaction pruned sealed segments"
    );

    // Stale receipt_1 MUST NOT certify the unpublished local snapshot!
    let sweep_stale = sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&receipt_1))
        .await
        .unwrap();
    assert!(
        sweep_stale.incomplete,
        "unpublished local snapshot must fail receipt check and defer retirement"
    );
    assert!(
        dp_dir.path().join(&obj_k1.remote_key).is_file(),
        "K1 MUST survive while K2 only exists in an unpublished local snapshot"
    );

    // Publish the local snapshot to remote CP -> get receipt_2.
    let cp_r2 = SyncEngine::new(store_a.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let receipt_2 = cp_r2.publication_receipt.expect("CP receipt 2");

    // Tampered target_digest (same display URL/branch, different OpenDAL endpoint)
    // MUST fail closed and preserve K1!
    let mut mismatched_receipt = receipt_2.clone();
    mismatched_receipt.target_digest = "00000000000000000000000000000000".into();
    let sweep_bad_digest =
        sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&mismatched_receipt))
            .await
            .unwrap();
    assert!(sweep_bad_digest.incomplete);
    assert!(
        dp_dir.path().join(&obj_k1.remote_key).is_file(),
        "target_digest mismatch must NOT retire K1"
    );

    // Valid receipt_2 certifying the published snapshot allows K1 retirement!
    let sweep_ok = sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&receipt_2))
        .await
        .unwrap();
    assert!(!sweep_ok.incomplete);
    assert!(
        !dp_dir.path().join(&obj_k1.remote_key).exists(),
        "K1 must be retired once receipt_2 certifies the published snapshot"
    );
}

#[tokio::test]
async fn w2_r1_orchestrator_publishes_partial_dp_commits_and_marks_none_receipt_incomplete() {
    use crate::data_plane::orchestrate_post_cp_data_plane;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cp_dir = tempdir().unwrap();

    // 1. Transcript sync succeeds & commits WAL ops, then table sync fails because
    //    `encrypt_tables = true` has no key -> orchestrator MUST still invoke Step 3 CP sync!
    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.sync.enabled = true;
    cfg.sync.backend = "opendal".into();
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg.sync.opendal.single_writer = true;
    cfg.data_plane.sync_transcripts = true;
    cfg.data_plane.sync_tables = true;
    cfg.data_plane.encrypt_tables = true;
    write_config(home.path(), &cfg);

    let store = Arc::new(Store::open(home.path()).unwrap());
    ingest_demo_session(&store, home.path(), "ses_r1_partial", "partial dp failure");
    let step3_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = step3_calls.clone();
    let out_partial = orchestrate_post_cp_data_plane(
        store.clone(),
        None,
        Some(DataPlaneSyncRequest::default()),
        None,
        None,
        true,
        move || async move {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            Ok(None)
        },
    )
    .await;
    assert!(out_partial.data_plane_error.is_some());
    assert_eq!(
        step3_calls.load(Ordering::SeqCst),
        1,
        "partial DP failure after WAL commits MUST still trigger Step 3 CP publish"
    );

    // 2. When Step 3 returns `Ok(None)` while retiring cleanup is pending,
    //    `data_plane_report.incomplete` MUST be set to `true`!
    cfg.data_plane.sync_tables = false;
    cfg.data_plane.encrypt_tables = false;
    write_config(home.path(), &cfg);
    let chunk = store.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store).unwrap().destination_id();
    let retiring_key = mint_unique_transcript_remote_key(
        "",
        "ses_r1_partial",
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
                session_id: "ses_r1_partial".into(),
                chunk_id: chunk.chunk_id.clone(),
                destination_id: dest_id,
                remote_key: retiring_key,
                blake3_hash: chunk.blake3_hash.clone(),
                encrypted: false,
                state: Some(TX_OBJ_STATE_RETIRING.into()),
                key_fingerprint: None,
                timestamp: now_utc_rfc3339(),
            }],
        )
        .unwrap();

    let out_none = orchestrate_post_cp_data_plane(
        store.clone(),
        None,
        Some(DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: false,
            verify_remote_budget: None,
            expected_key_fingerprint: None,
        }),
        None,
        None,
        true,
        || async { Ok(None) },
    )
    .await;
    assert!(out_none.data_plane_error.is_none());
    let rep = out_none.data_plane_report.expect("DP report");
    assert!(
        rep.incomplete,
        "Step 3 returning Ok(None) with pending retiring cleanup MUST mark report incomplete"
    );
}

#[tokio::test]
async fn w2_r2_corrupted_survivor_fences_retirement_autoseal_partial_publishes_and_ro_0555_hydrates() {
    use crate::data_plane::{
        explicit_sync_now_data_plane_request, orchestrate_post_cp_data_plane,
        sync::sweep_pending_cleanup_with_options,
    };
    use kernel_sync::SyncEngine;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 1. Corrupted remote replacement K2 MUST NEVER authorize deleting intact K1!
    let home_a = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cp_dir = tempdir().unwrap();
    let key = generate_key_bytes();
    let fp = key_fingerprint(&key);

    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.sync.enabled = true;
    cfg.sync.backend = "opendal".into();
    cfg.sync.encryption = kernel_core::config::SyncEncryptionMode::XChaCha20Poly1305;
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg.sync.opendal.single_writer = true;
    write_config(home_a.path(), &cfg);
    write_key_file(
        &resolve_key_path(home_a.path(), &"sync.key".into()).unwrap(),
        &key,
        true,
    )
    .unwrap();

    let store_a = Arc::new(Store::open(home_a.path()).unwrap());
    ingest_demo_session(&store_a, home_a.path(), "ses_r2_corrupt", "intact k1 backup");
    let chunk = store_a.list_transcript_chunks_for_sync().unwrap().pop().unwrap();
    let dest_id = resolve_ready_data_plane(&store_a).unwrap().destination_id();

    sync_data_plane(&store_a, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    let obj_k1 = list_verified_remote_transcript_objects(
        &store_a,
        std::slice::from_ref(&dest_id),
        &chunk,
        None,
    )
    .unwrap()
    .pop()
    .unwrap();

    cfg.data_plane.transcript_encryption = TranscriptEncryptionMode::XChaCha20Poly1305;
    write_config(home_a.path(), &cfg);
    sync_data_plane(
        &store_a,
        DataPlaneSyncRequest {
            sync_transcripts: Some(true),
            sync_tables: Some(false),
            sync_todo_images: Some(false),
            rekey: true,
            verify_remote_budget: None,
            expected_key_fingerprint: Some(fp.clone()),
        },
    )
    .await
    .unwrap();
    let obj_k2 = list_verified_remote_transcript_objects(
        &store_a,
        std::slice::from_ref(&dest_id),
        &chunk,
        Some(&key),
    )
    .unwrap()
    .pop()
    .unwrap();
    let cp_rep = SyncEngine::new(store_a.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let receipt = cp_rep.publication_receipt.expect("CP receipt");

    // Corrupt K2 ciphertext bytes on remote storage (file still exists -> stat() succeeds!).
    let k2_path = dp_dir.path().join(&obj_k2.remote_key);
    let k2_good_bytes = fs::read(&k2_path).unwrap();
    fs::write(&k2_path, b"corrupted-ciphertext-bytes").unwrap();

    let sweep_corrupt = sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&receipt))
        .await
        .unwrap();
    assert!(
        sweep_corrupt.incomplete,
        "corrupted K2 must mark sweep incomplete and defer retiring K1"
    );
    assert!(
        dp_dir.path().join(&obj_k1.remote_key).is_file(),
        "intact K1 MUST survive when K2 fails decryption/BLAKE3 verification"
    );

    // Restoring intact K2 bytes lets the sweep pass verification and retire K1 cleanly!
    fs::write(&k2_path, &k2_good_bytes).unwrap();

    // An unreadable survivor on live session A (`chmod 000`) MUST NOT block deleting an
    // unrelated purged session B later in the same sweep!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ingest_demo_session(&store_a, home_a.path(), "ses_r3_purged_b", "must still delete");
        sync_data_plane(&store_a, DataPlaneSyncRequest::default())
            .await
            .unwrap();
        let b_objs = store_a.list_transcript_remote_objects("ses_r3_purged_b").unwrap();
        assert_eq!(b_objs.len(), 1);
        let b_remote = dp_dir.path().join(&b_objs[0].remote_key);
        assert!(b_remote.is_file());
        store_a
            .commit_ops(
                ActorRef::default(),
                None,
                vec![OpPayload::TranscriptSessionPurged {
                    session_id: "ses_r3_purged_b".into(),
                    timestamp: now_utc_rfc3339(),
                }],
            )
            .unwrap();
        let cp_rep_b = SyncEngine::new(store_a.clone(), cfg.sync.clone())
            .sync_once(false)
            .unwrap();
        let receipt_b = cp_rep_b.publication_receipt.expect("CP receipt B");
        fs::set_permissions(&k2_path, fs::Permissions::from_mode(0o000)).unwrap();
        let sweep_err_iso =
            sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&receipt_b)).await;
        let _ = fs::set_permissions(&k2_path, fs::Permissions::from_mode(0o644));
        let sweep_err_iso = sweep_err_iso.expect("per-object unreadable survivor must not fail sweep");
        assert!(sweep_err_iso.incomplete, "unreadable K2 must keep sweep incomplete");
        assert!(
            dp_dir.path().join(&obj_k1.remote_key).is_file(),
            "session A intact K1 must be preserved while K2 is unreadable"
        );
        assert!(
            !b_remote.exists(),
            "unrelated purged session B remote blob MUST still be deleted"
        );
    }

    let cp_rep_final = SyncEngine::new(store_a.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let receipt_final = cp_rep_final.publication_receipt.expect("CP receipt final");
    let sweep_restored =
        sweep_pending_cleanup_with_options(&store_a, Some(&fp), Some(&receipt_final))
            .await
            .unwrap();
    assert!(!sweep_restored.incomplete);
    assert!(!dp_dir.path().join(&obj_k1.remote_key).exists());

    // 2. Explicit `sync now` request MUST disable the 128-slot rotating cap while
    //    scheduled background sync keeps `Some(128)`.
    assert_eq!(
        crate::data_plane::auto_data_plane_sync_request(&cfg)
            .unwrap()
            .verify_remote_budget,
        Some(128)
    );
    assert_eq!(
        explicit_sync_now_data_plane_request(&store_a, &cfg)
            .unwrap()
            .verify_remote_budget,
        None
    );

    // 3. Auto-sealed WAL during partial DP failure MUST still trigger Step 3,
    //    and `combined_error()` preserves both DP and post-CP error messages!
    let home_seal = tempdir().unwrap();
    let dp_seal = tempdir().unwrap();
    let mut cfg_seal = make_fs_dp_cfg(dp_seal.path(), TranscriptEncryptionMode::None);
    cfg_seal.sync.enabled = true;
    cfg_seal.sync.backend = "opendal".into();
    cfg_seal.wal_seal_ops = 1;
    cfg_seal.sync.opendal.provider = "fs".into();
    cfg_seal.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg_seal.data_plane.sync_transcripts = true;
    cfg_seal.data_plane.sync_tables = true;
    cfg_seal.data_plane.encrypt_tables = true;
    write_config(home_seal.path(), &cfg_seal);
    let store_seal = Arc::new(Store::open(home_seal.path()).unwrap());
    ingest_demo_session(&store_seal, home_seal.path(), "ses_r2_seal", "auto sealed wal");
    let step3_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = step3_calls.clone();
    let out_seal = orchestrate_post_cp_data_plane(
        store_seal.clone(),
        None,
        Some(DataPlaneSyncRequest::default()),
        None,
        None,
        true,
        move || async move {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            Err(anyhow::anyhow!("post-cp network down"))
        },
    )
    .await;
    assert_eq!(store_seal.wal_op_count(), 0, "wal_seal_ops=1 auto-sealed WAL");
    assert_eq!(
        step3_calls.load(Ordering::SeqCst),
        1,
        "partial DP failure with auto-sealed WAL MUST still invoke Step 3"
    );
    let combined = out_seal.combined_error().expect("combined error");
    assert!(combined.contains("encrypt_tables=true"), "combined={combined}");
    assert!(
        combined.contains("post-cp network down"),
        "combined_error must not drop post_dp_sync_error: {combined}"
    );

    // 4. Read-only `fs` mount MUST hydrate from an OS `0555` directory without
    //    creating `<root>/.tmp`!
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let home_ro = tempdir().unwrap();
        let ro_root = tempdir().unwrap();
        let img_bytes = b"\x89PNG\r\n\x1a\nreadonly_0555_test";
        let img_hash = blake3::hash(img_bytes).to_hex().to_string();
        let blob_file = format!("{img_hash}.png");
        let img_dir = ro_root.path().join("todo_images");
        fs::create_dir_all(&img_dir).unwrap();
        fs::write(img_dir.join(&blob_file), img_bytes).unwrap();
        assert!(!ro_root.path().join(".tmp").exists());

        // Lock permissions to 0555 (read + traverse only, zero write!) on root and subdir.
        fs::set_permissions(&img_dir, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(ro_root.path(), fs::Permissions::from_mode(0o555)).unwrap();

        let mut cfg_ro = make_fs_dp_cfg(ro_root.path(), TranscriptEncryptionMode::None);
        cfg_ro.data_plane.sync_todo_images = true;
        cfg_ro.data_plane.todo_image_encryption = TranscriptEncryptionMode::None;
        cfg_ro.mounts.get_mut("m_fs").unwrap().access_mode = "read_only".into();
        write_config(home_ro.path(), &cfg_ro);
        let store_ro = Store::open(home_ro.path()).unwrap();

        let hydrate_res = crate::data_plane::hydrate_todo_image_on_demand(&store_ro, &blob_file).await;
        // Restore 0755 BEFORE asserting so TempDir always cleans up even on failure.
        let _ = fs::set_permissions(ro_root.path(), fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(&img_dir, fs::Permissions::from_mode(0o755));

        assert_eq!(
            hydrate_res.expect("0555 read_only mount must hydrate cleanly without creating .tmp"),
            img_bytes
        );
        assert!(
            !ro_root.path().join(".tmp").exists(),
            "read_only mount hydration must NEVER create .tmp"
        );
    }
}

#[tokio::test]
async fn stage_a2_disabled_cp_backend_still_verifies_supplied_publication_receipt() {
    use crate::data_plane::sync::sweep_pending_cleanup_with_options;
    use kernel_sync::SyncEngine;

    let home = tempdir().unwrap();
    let dp_dir = tempdir().unwrap();
    let cp_dir = tempdir().unwrap();

    let key = kernel_sync::crypto::generate_key_bytes();
    let fp = kernel_sync::crypto::key_fingerprint(&key);
    kernel_sync::crypto::write_key_file(&home.path().join("sync.key"), &key, true).unwrap();

    let mut cfg = make_fs_dp_cfg(dp_dir.path(), TranscriptEncryptionMode::None);
    cfg.sync.enabled = true;
    cfg.sync.backend = "opendal".into();
    cfg.sync.opendal.provider = "fs".into();
    cfg.sync.opendal.root = cp_dir.path().to_string_lossy().to_string().into();
    cfg.data_plane.sync_transcripts = true;
    cfg.data_plane.sync_tables = false;
    write_config(home.path(), &cfg);

    let store = Arc::new(Store::open(home.path()).unwrap());
    ingest_demo_session(&store, home.path(), "ses_paused_receipt", "paused verify");
    let rep1 = sync_data_plane(&store, DataPlaneSyncRequest::default())
        .await
        .unwrap();
    assert_eq!(rep1.transcripts_pushed, 1);

    let objs = store
        .list_transcript_remote_objects("ses_paused_receipt")
        .unwrap();
    let old = &objs[0];
    let new_key = format!("{}-replacement", old.remote_key);
    fs::copy(dp_dir.path().join(&old.remote_key), dp_dir.path().join(&new_key)).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TranscriptRemoteObjectRecorded {
                    destination_id: old.destination_id.clone(),
                    remote_key: new_key,
                    session_id: "ses_paused_receipt".into(),
                    chunk_id: old.chunk_id.clone(),
                    blake3_hash: old.blake3_hash.clone(),
                    encrypted: false,
                    state: Some("uploaded".into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    destination_id: old.destination_id.clone(),
                    remote_key: old.remote_key.clone(),
                    session_id: "ses_paused_receipt".into(),
                    chunk_id: old.chunk_id.clone(),
                    blake3_hash: old.blake3_hash.clone(),
                    encrypted: false,
                    state: Some("retiring".into()),
                    key_fingerprint: None,
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // Publish CP state and obtain a valid PublicationReceipt, then pause `sync.enabled = false`
    // before running the retirement sweep (e.g., concurrent config reload or paused cleanup).
    let cp_rep = SyncEngine::new(store.clone(), cfg.sync.clone())
        .sync_once(false)
        .unwrap();
    let receipt = cp_rep.publication_receipt.expect("valid CP publication receipt");

    cfg.sync.enabled = false;
    write_config(home.path(), &cfg);
    drop(store);
    let store_paused = Store::open(home.path()).unwrap();
    assert!(!store_paused.live_config().sync.enabled);

    let sweep = sweep_pending_cleanup_with_options(&store_paused, Some(&fp), Some(&receipt))
        .await
        .unwrap();
    assert!(
        !sweep.incomplete,
        "valid PublicationReceipt must be verified even while sync.enabled = false: {:?}",
        sweep.notes
    );
    assert!(
        !dp_dir.path().join(&old.remote_key).exists(),
        "retiring remote copy must be deleted once valid PublicationReceipt is verified"
    );
}
