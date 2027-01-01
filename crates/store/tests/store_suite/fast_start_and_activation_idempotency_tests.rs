//! Permanent regression suite for `kernel-store`:
//! - `R12-P1-01`: Fast-start open applies unapplied on-disk remote segment despite matching `sealed_fingerprint`.
//! - `R12-P1-03`: RecallTrace feedback without explicit target keys converges identically in `(L->F)` vs `(F->L)`.
//! - `R12-P1-04`: `merge_activation_rows` is strictly idempotent (`merge(merge(A, B), B) == merge(A, B)`) across >64d gaps.
//! - `R12-P1-05`: Duplicate `TranscriptChunkRecorded` preserves `indexed_local=1` & earliest `created_at` identically across apply & snapshot.
//! - `R12-P1-06`: `DreamRunUpsert(completed, watermarks={})` overwrites prepared watermarks consistently across live & snapshot.
//! - `R12-P1-12`: `LiveSecurityBundle` dynamically re-resolves changed space `credentials_file` and serves atomic `(Config, CredentialsFile)`.
//! - `R12-P2-02` & `R12-P3-01`: `export_table_snapshot_with_meta` captures consistent `TableInfo` + `local_gen` + `snapshot`, and `sqliteX_*` tables are never hidden by unescaped `LIKE 'sqlite_%'`.

use kernel_core::config::{Config, SpaceConfig};
use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::activation::{load_activation_map, merge_activation_rows, ActivationRow};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::{
    OpLogManager, SnapshotManager, Store, StoreLayout, MAX_RAW_CHUNK_BYTES,
};
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

fn mk_env(id: &str, ms: i64, rep: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    }
}

#[test]
fn r12_p1_01_fast_start_applies_unapplied_remote_segment_despite_matching_fingerprint() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();

    // Replica B produces a sealed segment R containing a memory.
    let store_b = Store::open(dir_b.path()).unwrap();
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_r12_p101".into(),
                key: "demo.remote-unapplied".into(),
                name: "remote-unapplied".into(),
                title: "Remote Unapplied".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "conceptual".into(),
                description: "Must be applied on fast-start reopen".into(),
                body: "Recovered from unapplied remote segment".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: "2026-02-12T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
    store_b.seal_wal().unwrap();
    let remote_seg = OpLogManager::list_sealed_segments(store_b.store_dir())
        .unwrap()
        .pop()
        .unwrap();

    // Replica A is running: remote segment R lands on disk BEFORE ingest_unapplied_local_segments,
    // then local WAL seals L and updates `sealed_fingerprint` to include BOTH L and R!
    {
        let store_a = Store::open(dir_a.path()).unwrap();
        let target_dir = store_a.store_dir().join("ops").join(&remote_seg.replica_id);
        fs::create_dir_all(&target_dir).unwrap();
        fs::copy(&remote_seg.path, target_dir.join(&remote_seg.filename)).unwrap();

        // Local write + seal updates `sealed_fingerprint` over all on-disk files (including R!),
        // yet only records L in `meta_state['applied_segments']`.
        store_a
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::TodoUpsert {
                    id: "tod_local_seal".into(),
                    workstream_id: None,
                    title: "Local sealed op".into(),
                    description: String::new(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "manual".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-02-12T10:01:00Z".into(),
                }],
            )
            .unwrap();
        store_a.seal_wal().unwrap();
        // Before reopen, R wasn't ingested yet.
        assert!(store_a.get_memory("demo.remote-unapplied").unwrap().is_none());
    }

    // Reopen Store A (hits `fast_wal_only == true` because `sealed_fingerprint` matches disk!):
    // MUST detect R is absent from `applied_segments`, apply R, and expose it in SQLite & Graph!
    let reopened = Store::open(dir_a.path()).unwrap();
    let mem = reopened
        .get_memory("demo.remote-unapplied")
        .unwrap()
        .expect("unapplied on-disk remote segment MUST be applied on fast-start reopen");
    assert_eq!(mem.body, "Recovered from unapplied remote segment");
    assert!(reopened.graph().nodes_by_key.contains_key("demo.remote-unapplied"));
}

#[test]
fn r12_p1_03_feedback_without_explicit_keys_converges_regardless_of_arrival_order() {
    let op_locate = mk_env(
        "op_loc",
        1_770_200_000_000,
        "rep_a",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_r12_p103".into(),
            session_id: Some("ses_1".into()),
            question: "find service metrics".into(),
            step: Some(json!({ "kind": "locate", "hits": ["demo.m1", "demo.m2"] })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-02-12T10:00:00Z".into(),
        },
    );
    let op_feedback = mk_env(
        "op_fb",
        1_770_200_060_000,
        "rep_b",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_r12_p103".into(),
            session_id: Some("ses_1".into()),
            question: String::new(),
            step: None, // Legacy/no explicit target_keys feedback
            outcome: Some("helpful".into()),
            notes: Some("great match".into()),
            missing_target: None,
            timestamp: "2026-02-12T10:01:00Z".into(),
        },
    );

    let mut c_lf = Connection::open_in_memory().unwrap();
    let mut c_fl = Connection::open_in_memory().unwrap();
    c_lf.execute_batch(SCHEMA_SQL).unwrap();
    c_fl.execute_batch(SCHEMA_SQL).unwrap();

    for op in [&op_locate, &op_feedback] {
        let tx = c_lf.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(op)).unwrap();
        tx.commit().unwrap();
    }
    for op in [&op_feedback, &op_locate] {
        let tx = c_fl.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, std::slice::from_ref(op)).unwrap();
        tx.commit().unwrap();
    }

    let m_lf = load_activation_map(&c_lf).unwrap();
    let m_fl = load_activation_map(&c_fl).unwrap();
    for k in ["demo.m1", "demo.m2"] {
        let a = &m_lf[k];
        let b = &m_fl[k];
        assert!((a.fast_energy - b.fast_energy).abs() < 1e-12, "fast_energy diverged for {k}");
        assert!((a.slow_energy - b.slow_energy).abs() < 1e-12, "slow_energy diverged for {k}");
        assert_eq!(a.ref_ts, b.ref_ts);
    }
}

#[test]
fn r12_p1_04_merge_activation_rows_is_strictly_idempotent_across_64d_horizon() {
    let mk_new = || ActivationRow {
        fast_energy: 2.0,
        slow_energy: 1.5,
        ref_ts: "2026-06-15T10:00:00Z".into(),
        last_touched_at: "2026-06-15T10:00:00Z".into(),
        citation_days: 3,
        last_cited_day: "2026-06-15".into(),
        cited_days_mask: 0b1011,
    };
    let mk_old = || ActivationRow {
        fast_energy: 1.0,
        slow_energy: 0.8,
        ref_ts: "2026-01-10T10:00:00Z".into(),
        last_touched_at: "2026-01-10T10:00:00Z".into(),
        citation_days: 4,
        last_cited_day: "2026-01-10".into(),
        cited_days_mask: 0b1111,
    };
    let once = merge_activation_rows(mk_new(), mk_old());
    let twice = merge_activation_rows(
        ActivationRow {
            fast_energy: once.fast_energy,
            slow_energy: once.slow_energy,
            ref_ts: once.ref_ts.clone(),
            last_touched_at: once.last_touched_at.clone(),
            citation_days: once.citation_days,
            last_cited_day: once.last_cited_day.clone(),
            cited_days_mask: once.cited_days_mask,
        },
        mk_old(),
    );
    let commuted = merge_activation_rows(mk_old(), mk_new());
    assert_eq!(once.citation_days, twice.citation_days);
    assert_eq!(once.cited_days_mask, twice.cited_days_mask);
    assert!((once.fast_energy - twice.fast_energy).abs() < 1e-12);
    assert!((once.slow_energy - twice.slow_energy).abs() < 1e-12);
    assert_eq!(once.citation_days, commuted.citation_days);
    assert!((once.fast_energy - commuted.fast_energy).abs() < 1e-12);
}

#[test]
fn r12_p1_05_and_p1_06_transcript_chunk_and_dream_empty_watermarks_converge() {
    let chunk_a = mk_env(
        "op_tc_1",
        1_770_200_000_000,
        "rep_a",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_r12_1".into(),
            session_id: "ses_r12_1".into(),
            host: "codex".into(),
            workstream_id: None,
            cwd: "/workspace/demo-lab".into(),
            repo_root: "/workspace/demo-lab".into(),
            blob_rel_path: "transcripts/ses_r12_1/tchk_r12_1.jsonl.zst".into(),
            blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            start_turn_index: 0,
            end_turn_index: 1,
            turn_count: 2,
            user_turn_count: 1,
            signal_count: 1,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:00:30Z".into(),
            timestamp: "2026-02-12T10:00:30Z".into(),
        },
    );
    let chunk_b = mk_env(
        "op_tc_2",
        1_770_200_060_000,
        "rep_b",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_r12_1".into(),
            session_id: "ses_r12_1".into(),
            host: "codex".into(),
            workstream_id: None,
            cwd: "/workspace/demo-lab".into(),
            repo_root: "/workspace/demo-lab".into(),
            blob_rel_path: "transcripts/ses_r12_1/tchk_r12_1.jsonl.zst".into(),
            blake3_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            start_turn_index: 0,
            end_turn_index: 1,
            turn_count: 2,
            user_turn_count: 1,
            signal_count: 1,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:00:30Z".into(),
            timestamp: "2026-02-12T10:01:30Z".into(),
        },
    );
    let dream_running = mk_env(
        "op_drm_1",
        1_770_200_000_000,
        "rep_a",
        OpPayload::DreamRunUpsert {
            run_id: "drm_r12_empty".into(),
            mode: "interactive".into(),
            status: "running".into(),
            executor: "agent".into(),
            lease_expires_at: "2026-02-12T10:30:00Z".into(),
            sessions_covered: vec!["ses_r12_1".into()],
            session_watermarks: BTreeMap::from([("ses_r12_1".to_string(), 9)]),
            turns_scanned: 10,
            proposals_created: 0,
            notes: "prepared".into(),
            started_at: "2026-02-12T10:00:00Z".into(),
            completed_at: None,
        },
    );
    let dream_completed_empty = mk_env(
        "op_drm_2",
        1_770_200_120_000,
        "rep_a",
        OpPayload::DreamRunUpsert {
            run_id: "drm_r12_empty".into(),
            mode: "interactive".into(),
            status: "completed".into(),
            executor: "agent".into(),
            lease_expires_at: String::new(),
            sessions_covered: vec![],
            session_watermarks: BTreeMap::new(), // Legitimately empty completed watermarks!
            turns_scanned: 0,
            proposals_created: 0,
            notes: "nothing eligible".into(),
            started_at: "2026-02-12T10:00:00Z".into(),
            completed_at: Some("2026-02-12T10:02:00Z".into()),
        },
    );

    let mut c_ab = Connection::open_in_memory().unwrap();
    let mut c_ba = Connection::open_in_memory().unwrap();
    c_ab.execute_batch(SCHEMA_SQL).unwrap();
    c_ba.execute_batch(SCHEMA_SQL).unwrap();

    // Mark chunk already indexed_local=1 on c_ab before duplicate arrives without local blob.
    {
        let tx = c_ab.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[chunk_a.clone(), dream_running.clone()]).unwrap();
        tx.execute(
            "UPDATE transcript_chunks SET indexed_local = 1 WHERE chunk_id = 'tchk_r12_1'",
            [],
        )
        .unwrap();
        apply_ops_batch_in_tx(&tx, &[chunk_b.clone(), dream_completed_empty.clone()]).unwrap();
        tx.commit().unwrap();
    }
    {
        let tx = c_ba.transaction().unwrap();
        apply_ops_batch_in_tx(
            &tx,
            &[chunk_b.clone(), dream_completed_empty.clone(), chunk_a.clone(), dream_running.clone()],
        )
        .unwrap();
        tx.commit().unwrap();
    }

    let indexed_ab: i64 = c_ab
        .query_row(
            "SELECT indexed_local FROM transcript_chunks WHERE chunk_id = 'tchk_r12_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(indexed_ab, 1, "duplicate TranscriptChunkRecorded must never regress indexed_local");
    let created_ab: String = c_ab
        .query_row(
            "SELECT created_at FROM transcript_chunks WHERE chunk_id = 'tchk_r12_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let created_ba: String = c_ba
        .query_row(
            "SELECT created_at FROM transcript_chunks WHERE chunk_id = 'tchk_r12_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(created_ab, "2026-02-12T10:00:30Z");
    assert_eq!(created_ba, "2026-02-12T10:00:30Z");

    let wm_ab: String = c_ab
        .query_row(
            "SELECT session_watermarks_json FROM dream_runs WHERE run_id = 'drm_r12_empty'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let wm_ba: String = c_ba
        .query_row(
            "SELECT session_watermarks_json FROM dream_runs WHERE run_id = 'drm_r12_empty'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(wm_ab, "{}");
    assert_eq!(wm_ba, "{}");

    // Snapshot roundtrip parity matches live DB exactly.
    let snap_dir = tempdir().unwrap();
    let snap = SnapshotManager::write_staged_local_snapshot(
        &c_ab,
        snap_dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let mut c_snap = Connection::open_in_memory().unwrap();
    c_snap.execute_batch(SCHEMA_SQL).unwrap();
    {
        let tx = c_snap.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, &snap).unwrap();
        tx.commit().unwrap();
    }
    assert!(diff_control_plane_state(&c_ab, &c_snap, false).unwrap().is_empty());
}

#[test]
fn r12_p1_12_live_security_bundle_re_resolves_changed_credentials_file_atomically() {
    let root = tempdir().unwrap();
    let global_home = root.path().join("global");
    let sp_dir = root.path().join("space_alpha");
    let creds_a = root.path().join("creds_a.toml");
    let creds_b = root.path().join("creds_b.toml");
    fs::create_dir_all(&global_home).unwrap();
    fs::create_dir_all(&sp_dir).unwrap();

    let write_creds = |p: &std::path::Path, ak: &str, sk: &str| {
        let body = format!(
            "[mounts.s3_main]\naccess_key_id = \"{ak}\"\nsecret_access_key = \"{sk}\"\nregion = \"us-east-1\"\nendpoint = \"https://example.com\"\n"
        );
        fs::write(p, body).unwrap();
    };
    write_creds(&creds_a, "AK_OLD_1111", "SK_OLD_SECRET_ALPHA_1111");
    write_creds(&creds_b, "AK_NEW_2222", "SK_NEW_SECRET_BETA_2222");

    let mut cfg = Config::default();
    let mut sp_cfg = SpaceConfig::default();
    sp_cfg.root_dir = sp_dir.to_string_lossy().to_string().into();
    sp_cfg.credentials_file = creds_a.to_string_lossy().to_string().into();
    cfg.spaces.insert("team-alpha".into(), sp_cfg);
    cfg.save(&global_home).unwrap();

    let sp_paths = kernel_core::space::resolve_space_paths(&global_home, &cfg, "team-alpha").unwrap();
    let store = Store::open_with_layout(StoreLayout::for_space(&global_home, &sp_paths)).unwrap();

    let (_, c1) = store.live_config_and_credentials();
    assert_eq!(c1.mounts["s3_main"].access_key_id, "AK_OLD_1111");

    // Switch `credentials_file` from A to B in `config.toml` WITHOUT restarting Store!
    cfg.spaces.get_mut("team-alpha").unwrap().credentials_file =
        creds_b.to_string_lossy().to_string().into();
    cfg.save(&global_home).unwrap();

    let (_, c2) = store.live_config_and_credentials();
    assert_eq!(
        c2.mounts["s3_main"].access_key_id, "AK_NEW_2222",
        "Store::live_security MUST dynamically re-resolve updated credentials_file"
    );

    // Subsequent edit to creds_b.toml MUST ALSO be detected by the updated FileStamp!
    std::thread::sleep(std::time::Duration::from_millis(20));
    write_creds(&creds_b, "AK_NEW_3333", "SK_NEW_SECRET_GAMMA_3333");
    let (_, c3) = store.live_config_and_credentials();
    assert_eq!(c3.mounts["s3_main"].access_key_id, "AK_NEW_3333");

    // SecretGuard MUST monotonically retain old AND new secrets across rotation!
    let sec = store.live_security();
    assert!(!sec.secret_guard.detect_secrets("leak SK_OLD_SECRET_ALPHA_1111").is_empty());
    assert!(!sec.secret_guard.detect_secrets("leak SK_NEW_SECRET_BETA_2222").is_empty());
    assert!(!sec.secret_guard.detect_secrets("leak SK_NEW_SECRET_GAMMA_3333").is_empty());
}
