//! Permanent Regressions & 3 Systemic Anti-Regression Oracle Suites:
//! - `P1-01`: Single `PersistenceBudget` across OpLog pre-commit, WAL sealing, snapshot record
//!   pre-commit, and streaming snapshot chunk emission (including binary splitting under `max_segment_mb=1`).
//! - `P1-02` (Systemic Oracle C): Real-blob dual-path transcript chunk merge migration + cold
//!   snapshot restore parity, plus live-proof revocation (`indexed_local = 0`) when blobs are missing.
//! - `P1-03` (Systemic Oracle B): All-scoped-tables 3-op `{Op(project:a), Op(project:b),
//!   ScopeMerged(project:a -> project:z)}` across all 6 permutations & 2-snapshot split merges.
//! - `P1-04` (Systemic Oracle A): `DreamRunUpsert` same-ms colliding watermarks AND all-LWW-tables
//!   equal-(HLC, timestamp) colliding-payload commutativity across live apply & snapshot merges.
//! - `P2-07`: Multi-chunk `ingest_transcript_file` RAII `StagedBlobGuard` removes all newly staged
//!   blobs if WAL commit fails before durability.

use kernel_core::hlc::Hlc;
use kernel_core::limits::{zstd_encode_bounded, PersistenceBudget, MAX_RAW_SNAPSHOT_CHUNK_BYTES};
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::{SnapshotManager, Store, MAX_RAW_CHUNK_BYTES};
use rusqlite::Connection;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use tempfile::tempdir;

const PERMS_3: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn new_mem_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

fn apply_all(conn: &mut Connection, ops: &[OpEnvelope]) {
    let tx = conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, ops).unwrap();
    tx.commit().unwrap();
}

fn mk_env(id: &str, ms: i64, rep: &str, scope: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: scope.into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn incompressible_ascii(seed: u64, len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut state = seed;
    let mut out = String::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_add(0x9e3779b97f4a7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^= z >> 31;
        out.push(ALPHABET[(z as usize) & 63] as char);
    }
    out
}

fn mk_memory_upsert(id: &str, key: &str, title: &str, body: &str, ts: &str) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: "Demo".into(),
        body: body.into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: "knowledge".into(),
        stage: String::new(),
        actionability: "reference".into(),
        recurrence_count: 1,
        last_updated_at: ts.into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    }
}

fn assert_3op_all_perms_and_snapshots(label: &str, ops: &[OpEnvelope; 3]) -> Connection {
    let mut base = new_mem_db();
    apply_all(&mut base, ops);
    for perm in &PERMS_3[1..] {
        let mut c = new_mem_db();
        let ordered = [ops[perm[0]].clone(), ops[perm[1]].clone(), ops[perm[2]].clone()];
        apply_all(&mut c, &ordered);
        let diffs = diff_control_plane_state(&base, &c, false).unwrap();
        assert!(diffs.is_empty(), "{label}: perm {perm:?} diverged: {diffs:?}");
    }
    let dir = tempdir().unwrap();
    let mut left = new_mem_db();
    apply_all(&mut left, &[ops[0].clone()]);
    let mut right = new_mem_db();
    apply_all(&mut right, &[ops[1].clone(), ops[2].clone()]);
    let ml = SnapshotManager::write_staged_local_snapshot(
        &left,
        dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let mr = SnapshotManager::write_staged_local_snapshot(
        &right,
        dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    for (tag, first, second) in [("L⊔R", &ml, &mr), ("R⊔L", &mr, &ml)] {
        let mut merged = new_mem_db();
        {
            let tx = merged.transaction().unwrap();
            SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, first).unwrap();
            SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, second).unwrap();
            tx.commit().unwrap();
        }
        let diffs = diff_control_plane_state(&base, &merged, false).unwrap();
        assert!(diffs.is_empty(), "{label}: snapshot {tag} diverged: {diffs:?}");
    }
    base
}

fn assert_2op_commutes_live_and_snap(label: &str, a: OpEnvelope, b: OpEnvelope) {
    let mut ab = new_mem_db();
    apply_all(&mut ab, &[a.clone(), b.clone()]);
    let mut ba = new_mem_db();
    apply_all(&mut ba, &[b.clone(), a.clone()]);
    let live_diffs = diff_control_plane_state(&ab, &ba, false).unwrap();
    assert!(live_diffs.is_empty(), "{label}: live A->B vs B->A diverged: {live_diffs:?}");

    let dir = tempdir().unwrap();
    let mut ca = new_mem_db();
    apply_all(&mut ca, &[a]);
    let mut cb = new_mem_db();
    apply_all(&mut cb, &[b]);
    let ma = SnapshotManager::write_staged_local_snapshot(
        &ca,
        dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let mb = SnapshotManager::write_staged_local_snapshot(
        &cb,
        dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    for (tag, first, second) in [("snap(A)⊔snap(B)", &ma, &mb), ("snap(B)⊔snap(A)", &mb, &ma)] {
        let mut merged = new_mem_db();
        {
            let tx = merged.transaction().unwrap();
            SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, first).unwrap();
            SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, second).unwrap();
            tx.commit().unwrap();
        }
        let diffs = diff_control_plane_state(&ab, &merged, false).unwrap();
        assert!(diffs.is_empty(), "{label}: {tag} diverged from live A->B: {diffs:?}");
    }
}

#[test]
fn p1_01_unified_persistence_budget_rejects_unsealable_and_splits_segments_and_snapshots() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("config.toml"), "[sync.git]\nmax_segment_mb = 1\n").unwrap();
    let store = Store::open(dir.path()).unwrap();
    let budget = store.persistence_budget();
    assert_eq!(budget, PersistenceBudget::from_max_segment_mb(1));
    assert_eq!(budget.max_oplog_compressed_bytes, 983_040);
    assert_eq!(budget.max_snapshot_compressed_bytes, 983_040);

    // 1. Single incompressible ~1.4 MiB op compresses to > 1 MiB -> MUST fail pre-WAL and NEVER brick sealing!
    let huge_body = incompressible_ascii(0x1111, 1_450_000);
    let err = store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_memory_upsert(
                "mem_huge",
                "demo.huge",
                "Too Huge",
                &huge_body,
                "2026-02-12T10:00:00Z",
            )],
        )
        .expect_err("oversized incompressible op must fail before WAL append");
    assert!(
        err.to_string().contains("compressed") || err.to_string().contains("budget"),
        "expected budget rejection error, got: {err}"
    );
    // Sealing right after rejected commit must succeed cleanly with zero ops bricked.
    assert!(store.seal_wal().unwrap().is_none());

    // 2. Commit 3 incompressible ~480 KiB memories (each fits <= 960 KiB compressed, total > 1 MiB compressed):
    //    OpLog sealing splits into multiple segments <= 960 KiB AND snapshot StreamingChunkWriter binary-splits chunks <= 960 KiB!
    for i in 0..3u64 {
        let body = incompressible_ascii(0x2000 + i, 480_000);
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![mk_memory_upsert(
                    &format!("mem_split_{i}"),
                    &format!("demo.split_{i}"),
                    &format!("Split {i}"),
                    &body,
                    "2026-02-12T10:01:00Z",
                )],
            )
            .unwrap();
    }
    let sealed = store.seal_wal().unwrap();
    assert!(sealed.is_some());
    let segs = kernel_store::OpLogManager::list_sealed_segments(store.store_dir()).unwrap();
    assert!(segs.len() >= 2, "expected >= 2 split sealed segments, got {}", segs.len());
    for seg in &segs {
        let sz = fs::metadata(&seg.path).unwrap().len() as usize;
        assert!(
            sz <= budget.max_oplog_compressed_bytes,
            "sealed segment {:?} ({sz} bytes) exceeded budget {}",
            seg.filename,
            budget.max_oplog_compressed_bytes
        );
    }

    let (manifest, _) = store.compact_local(90, true).unwrap();
    assert!(
        manifest.chunks.len() >= 2,
        "StreamingChunkWriter must binary-split incompressible snapshot chunks under 1 MB cap (got {})",
        manifest.chunks.len()
    );
    for ch in &manifest.chunks {
        let ch_path = SnapshotManager::chunk_path(store.store_dir(), &ch.blake3_hash);
        let ch_sz = fs::metadata(&ch_path).unwrap().len() as usize;
        assert!(
            ch_sz <= budget.max_snapshot_compressed_bytes,
            "snapshot chunk {} ({ch_sz} bytes) exceeded compressed budget {}",
            ch.blake3_hash,
            budget.max_snapshot_compressed_bytes
        );
    }
    assert!(store.doctor_verify().unwrap().ok);

    // 3. Cumulative row growth across two valid ops exceeding compressed snapshot record budget (`check_record_budget`)
    let mk_big_ver_asset = |ver: &str, seed: u64, ts: &str| OpPayload::AssetUpsert {
        id: "ast_budget_cumul".into(),
        uri: "data://shared/demo/budget_cumul".into(),
        title: format!("Budget Cumul {ver}"),
        description: String::new(),
        kind: "structured_dataset".into(),
        storage_mode: "managed".into(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: format!("h_{ver}"),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: ver.into(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: ver.into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({
            "head_publication_id": format!("pub_{ver}"),
            "versions": [{
                "publication_id": format!("pub_{ver}"),
                "version": ver,
                "blake3": format!("h_{ver}"),
                "local_blob_sha256": format!("h_{ver}"),
                "byte_size": 128,
                "row_count": 1,
                "note": incompressible_ascii(seed, 720_000),
                "created_at": ts
            }]
        }),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_big_ver_asset("v1", 0x3001, "2026-02-12T10:02:00Z")],
        )
        .unwrap();
    let snap_rec_err = store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_big_ver_asset("v2", 0x3002, "2026-02-12T10:02:05Z")],
        )
        .expect_err("cumulative merged row exceeding compressed snapshot record limit must fail pre-WAL");
    assert!(
        snap_rec_err.to_string().contains("exceeds configured snapshot chunk limit"),
        "unexpected cumulative snapshot budget error: {snap_rec_err}"
    );

    // 4. Direct StreamingChunkWriter single-record-over-compressed-cap rejection branch
    let conn = crate::open_ro_index(&store);
    let tmp_snap = tempdir().unwrap();
    let tiny_err = SnapshotManager::write_staged_local_snapshot_with_budget(
        &conn,
        tmp_snap.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
        64,
    )
    .expect_err("single record exceeding compressed snapshot limit must fail closed");
    assert!(
        tiny_err.to_string().contains("exceeds configured snapshot chunk limit"),
        "unexpected error: {tiny_err}"
    );
}

#[test]
fn p1_02_systemic_c_real_blob_dual_path_migration_cold_restore_and_missing_blob_revocation() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Build real compressed transcript chunk payload with 2 turns
    let raw_jsonl = concat!(
        r#"{"turn_id":"trn_dual_0","session_id":"ses_dual_blob","workstream_id":null,"host":"generic","turn_index":0,"source_seq":0,"role":"user","phase":"","timestamp":"2026-02-12T10:00:00Z","content":"First real blob turn","tool_calls":[],"signal_tags":[],"redacted":false,"char_len":20}"#,
        "\n",
        r#"{"turn_id":"trn_dual_1","session_id":"ses_dual_blob","workstream_id":null,"host":"generic","turn_index":1,"source_seq":1,"role":"assistant","phase":"","timestamp":"2026-02-12T10:00:05Z","content":"Second real blob turn","tool_calls":[],"signal_tags":[],"redacted":false,"char_len":21}"#,
        "\n"
    );
    let compressed = zstd_encode_bounded(
        raw_jsonl.as_bytes(),
        MAX_RAW_SNAPSHOT_CHUNK_BYTES,
        3,
        "test_tx_chunk",
    )
    .unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();

    let high_rel = "blobs/transcripts/ses_dual_blob/000003-same.jsonl.zst";
    let low_rel = "blobs/transcripts/ses_dual_blob/000002-same.jsonl.zst";
    let high_abs = store.data_store_dir().join(high_rel);
    let low_abs = store.data_store_dir().join(low_rel);
    fs::create_dir_all(high_abs.parent().unwrap()).unwrap();
    fs::write(&high_abs, &compressed).unwrap();

    let mk_chunk_op = |rel: &str, ts: &str| OpPayload::TranscriptChunkRecorded {
        chunk_id: "chk_dual_blob".into(),
        session_id: "ses_dual_blob".into(),
        host: "generic".into(),
        workstream_id: None,
        cwd: "/demo-lab".into(),
        repo_root: "/demo-lab".into(),
        blob_rel_path: rel.into(),
        blake3_hash: hash.clone(),
        start_turn_index: 0,
        end_turn_index: 1,
        turn_count: 2,
        user_turn_count: 1,
        signal_count: 0,
        user_turn_bitmap: String::new(),
        signal_turn_bitmap: String::new(),
        first_ts: "2026-02-12T10:00:00Z".into(),
        last_ts: ts.into(),
        timestamp: ts.into(),
    };

    // 1. Apply higher path first (blob exists only at high_rel)
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![mk_chunk_op(high_rel, "2026-02-12T10:00:05Z")],
        )
        .unwrap();
    assert_eq!(store.read_transcript_turns("ses_dual_blob", 0, 10).unwrap().len(), 2);

    // 2. Apply lower path second -> winning path shifts to low_rel AND verified blob migrates to low_rel!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![mk_chunk_op(low_rel, "2026-02-12T10:00:06Z")],
        )
        .unwrap();
    assert!(low_abs.is_file(), "verified blob must be atomically migrated to winning path");
    // 2b. Re-apply higher path when winning low_rel already exists on disk -> live verification succeeds directly!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![mk_chunk_op(high_rel, "2026-02-12T10:00:06Z")],
        )
        .unwrap();
    {
        let ro = crate::open_ro_index(&store);
        let (path, idx): (String, i64) = ro
            .query_row(
                "SELECT blob_rel_path, indexed_local FROM transcript_chunks WHERE chunk_id = 'chk_dual_blob'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(path, low_rel);
        assert_eq!(idx, 1);
    }

    // 3. Compact snapshot, delete cache/index.db, remove losing path, cold restore -> turns MUST rehydrate cleanly!
    let _ = store.compact_local(90, true).unwrap();
    drop(store);
    fs::remove_file(&high_abs).unwrap();
    fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    let turns = reopened.read_transcript_turns("ses_dual_blob", 0, 10).unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].content, "First real blob turn");
    assert_eq!(turns[1].content, "Second real blob turn");
    assert!(reopened.doctor_verify().unwrap().ok);

    // 4. Missing-blob revocation: remove winning file, apply even lower path -> indexed_local MUST revoke to 0!
    fs::remove_file(&low_abs).unwrap();
    let lower_rel = "blobs/transcripts/ses_dual_blob/000001-same.jsonl.zst";
    reopened
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![mk_chunk_op(lower_rel, "2026-02-12T10:00:07Z")],
        )
        .unwrap();
    let ro2 = crate::open_ro_index(&reopened);
    let (path2, idx2): (String, i64) = ro2
        .query_row(
            "SELECT blob_rel_path, indexed_local FROM transcript_chunks WHERE chunk_id = 'chk_dual_blob'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(path2, lower_rel);
    assert_eq!(
        idx2, 0,
        "when neither winning nor losing blob exists on disk, indexed_local MUST be revoked to 0"
    );
}

#[test]
fn p1_03_systemic_b_all_scoped_tables_3op_scope_merged_6_perms_and_snapshots() {
    let merge_op = mk_env(
        "op_scope_merge",
        2500,
        "rep_m",
        "personal",
        OpPayload::ScopeMerged {
            from_scope: "project:a".into(),
            to_scope: "project:z".into(),
            timestamp: "2026-02-12T10:05:00Z".into(),
        },
    );

    // 1. Exact P1-03 proof: transcript_sessions {Chunk(project:a), Chunk(project:b), ScopeMerged(a -> z)}
    let mk_tx = |cid: &str, start: i64| OpPayload::TranscriptChunkRecorded {
        chunk_id: cid.into(),
        session_id: "ses_scope_p103".into(),
        host: "generic".into(),
        workstream_id: None,
        cwd: "/demo".into(),
        repo_root: "/demo".into(),
        blob_rel_path: format!("blobs/transcripts/ses_scope_p103/{cid}.jsonl.zst"),
        blake3_hash: "a".repeat(64),
        start_turn_index: start,
        end_turn_index: start,
        turn_count: 1,
        user_turn_count: 1,
        signal_count: 0,
        user_turn_bitmap: String::new(),
        signal_turn_bitmap: String::new(),
        first_ts: "2026-02-12T10:00:00Z".into(),
        last_ts: "2026-02-12T10:01:00Z".into(),
        timestamp: "2026-02-12T10:01:00Z".into(),
    };
    let tx_db = assert_3op_all_perms_and_snapshots(
        "P1-03 transcript_sessions 3-op ScopeMerged",
        &[
            mk_env("op_tx_a", 1000, "rep_a", "project:a", mk_tx("chk_a", 0)),
            mk_env("op_tx_b", 2000, "rep_b", "project:b", mk_tx("chk_b", 1)),
            merge_op.clone(),
        ],
    );
    let (raw_sc, eff_sc): (String, String) = tx_db
        .query_row(
            "SELECT raw_scope_id, scope_id FROM transcript_sessions WHERE session_id = 'ses_scope_p103'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(raw_sc, "project:a");
    assert_eq!(eff_sc, "project:z");

    // 2. Systemic sweep across ALL other scoped Control Plane entity tables
    let scoped_cases: Vec<(&str, OpPayload, OpPayload)> = vec![
        (
            "memories",
            mk_memory_upsert("mem_sc_1", "demo.sc", "A", "body a", "2026-02-12T10:00:01Z"),
            mk_memory_upsert("mem_sc_1", "demo.sc", "B", "body b", "2026-02-12T10:00:02Z"),
        ),
        (
            "workstreams",
            OpPayload::WorkstreamUpsert {
                id: "ws_sc_1".into(),
                slug: "ws-sc".into(),
                title: "A".into(),
                status: "active".into(),
                goal: "G".into(),
                current_state: "S1".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::WorkstreamUpsert {
                id: "ws_sc_1".into(),
                slug: "ws-sc".into(),
                title: "B".into(),
                status: "active".into(),
                goal: "G".into(),
                current_state: "S2".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "todos",
            OpPayload::TodoUpsert {
                id: "tod_sc_1".into(),
                workstream_id: None,
                title: "A".into(),
                description: String::new(),
                status: "open".into(),
                priority: 1,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::TodoUpsert {
                id: "tod_sc_1".into(),
                workstream_id: None,
                title: "B".into(),
                description: String::new(),
                status: "done".into(),
                priority: 2,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "learnings",
            OpPayload::LearningCapture {
                id: "lrn_sc_1".into(),
                external_dl_id: None,
                timestamp: "2026-02-12T10:00:01Z".into(),
                source_workstream_id: None,
                source_slug: "s".into(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "p".into(),
                summary: "A".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
            OpPayload::LearningCapture {
                id: "lrn_sc_1".into(),
                external_dl_id: None,
                timestamp: "2026-02-12T10:00:02Z".into(),
                source_workstream_id: None,
                source_slug: "s".into(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: "p".into(),
                summary: "B".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "promoted".into(),
                promoted_memory_ids: vec![],
            },
        ),
        (
            "assets",
            OpPayload::AssetUpsert {
                id: "ast_sc_1".into(),
                uri: "asset://demo/sc".into(),
                title: "A".into(),
                description: String::new(),
                kind: "dataset".into(),
                storage_mode: "reference".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/plain".into(),
                byte_size: 1,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::AssetUpsert {
                id: "ast_sc_1".into(),
                uri: "asset://demo/sc".into(),
                title: "B".into(),
                description: String::new(),
                kind: "dataset".into(),
                storage_mode: "reference".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/plain".into(),
                byte_size: 2,
                object_count: 1,
                etag: "e2".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v2".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "recipes",
            OpPayload::RecipeUpsert {
                id: "rcp_sc_1".into(),
                uri: "recipe://demo/sc".into(),
                title: "A".into(),
                description: String::new(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::RecipeUpsert {
                id: "rcp_sc_1".into(),
                uri: "recipe://demo/sc".into(),
                title: "B".into(),
                description: String::new(),
                tier: "sql_view".into(),
                version: 2,
                body: "SELECT 2".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "eval_cases",
            OpPayload::EvalCaseUpsert {
                id: "ev_sc_1".into(),
                case_id: "case.sc".into(),
                suite: "s1".into(),
                case_type: "behavior".into(),
                status: "draft".into(),
                description: "A".into(),
                question: "Q?".into(),
                active_answer_id: "a1".into(),
                current_answer: json!({}),
                answer_history: json!([]),
                evidence: json!({}),
                diagnostics: json!({}),
                tags: vec![],
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::EvalCaseUpsert {
                id: "ev_sc_1".into(),
                case_id: "case.sc".into(),
                suite: "s2".into(),
                case_type: "behavior".into(),
                status: "verified".into(),
                description: "B".into(),
                question: "Q?".into(),
                active_answer_id: "a2".into(),
                current_answer: json!({}),
                answer_history: json!([]),
                evidence: json!({}),
                diagnostics: json!({}),
                tags: vec![],
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "reflection_proposals",
            OpPayload::ReflectionProposalUpsert {
                id: "prp_sc_1".into(),
                kind: "add_alias".into(),
                status: "pending".into(),
                title: "A".into(),
                rationale: "R".into(),
                target_memory_key: "demo.k".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: "2026-02-12T10:00:01Z".into(),
            },
            OpPayload::ReflectionProposalUpsert {
                id: "prp_sc_1".into(),
                kind: "add_alias".into(),
                status: "applied".into(),
                title: "B".into(),
                rationale: "R".into(),
                target_memory_key: "demo.k".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: "2026-02-12T10:00:02Z".into(),
            },
        ),
        (
            "dream_runs",
            OpPayload::DreamRunUpsert {
                run_id: "drm_sc_1".into(),
                mode: "host_cli".into(),
                status: "running".into(),
                executor: "a".into(),
                lease_expires_at: "2026-02-12T11:00:00Z".into(),
                sessions_covered: vec!["s1".into()],
                session_watermarks: BTreeMap::from([("s1".into(), 1)]),
                turns_scanned: 1,
                proposals_created: 0,
                notes: "a".into(),
                started_at: "2026-02-12T10:00:01Z".into(),
                completed_at: None,
            },
            OpPayload::DreamRunUpsert {
                run_id: "drm_sc_1".into(),
                mode: "host_cli".into(),
                status: "completed".into(),
                executor: "b".into(),
                lease_expires_at: String::new(),
                sessions_covered: vec!["s1".into()],
                session_watermarks: BTreeMap::from([("s1".into(), 2)]),
                turns_scanned: 2,
                proposals_created: 1,
                notes: "b".into(),
                started_at: "2026-02-12T10:00:01Z".into(),
                completed_at: Some("2026-02-12T10:00:02Z".into()),
            },
        ),
    ];

    for (tbl, p_a, p_b) in scoped_cases {
        assert_3op_all_perms_and_snapshots(
            &format!("Systemic B {tbl} 3-op ScopeMerged"),
            &[
                mk_env(&format!("op_{tbl}_a"), 1000, "rep_a", "project:a", p_a),
                mk_env(&format!("op_{tbl}_b"), 2000, "rep_b", "project:b", p_b),
                merge_op.clone(),
            ],
        );
    }
}

#[test]
fn p1_04_systemic_a_dream_run_and_all_lww_tables_equal_hlc_colliding_payload_commute() {
    let ts = "2026-02-12T10:00:00Z";
    // 1. Exact P1-04 proof: same-ms completed DreamRunUpsert colliding ONLY on session_watermarks & sessions_covered
    assert_2op_commutes_live_and_snap(
        "P1-04 dream_runs equal-ms colliding watermarks",
        mk_env(
            "op_drm_a",
            5000,
            "rep_a",
            "personal",
            OpPayload::DreamRunUpsert {
                run_id: "drm_tie_p104".into(),
                mode: "host_cli".into(),
                status: "completed".into(),
                executor: "host".into(),
                lease_expires_at: String::new(),
                sessions_covered: vec!["ses_1".into()],
                session_watermarks: BTreeMap::from([("ses_1".into(), 20)]),
                turns_scanned: 10,
                proposals_created: 1,
                notes: "done".into(),
                started_at: ts.into(),
                completed_at: Some(ts.into()),
            },
        ),
        mk_env(
            "op_drm_b",
            5000,
            "rep_a",
            "personal",
            OpPayload::DreamRunUpsert {
                run_id: "drm_tie_p104".into(),
                mode: "host_cli".into(),
                status: "completed".into(),
                executor: "host".into(),
                lease_expires_at: String::new(),
                sessions_covered: vec!["ses_1".into(), "ses_2".into()],
                session_watermarks: BTreeMap::from([("ses_1".into(), 80)]),
                turns_scanned: 10,
                proposals_created: 1,
                notes: "done".into(),
                started_at: ts.into(),
                completed_at: Some(ts.into()),
            },
        ),
    );

    // 2. Systemic Oracle A: ALL LWW tables under identical (ms, log=0, replica_id="rep_a") & identical timestamp
    let lww_pairs: Vec<(&str, OpPayload, OpPayload)> = vec![
        (
            "daily_notes",
            OpPayload::DailyNoteUpsert {
                date: "2026-02-12".into(),
                headline: "Alpha".into(),
                summary: "Sum A".into(),
                user_notes: "Notes A".into(),
                highlights: vec!["h1".into()],
                tags: vec!["t1".into()],
                timestamp: ts.into(),
            },
            OpPayload::DailyNoteUpsert {
                date: "2026-02-12".into(),
                headline: "Zeta".into(),
                summary: "Sum Z".into(),
                user_notes: "Notes Z".into(),
                highlights: vec!["h2".into()],
                tags: vec!["t2".into()],
                timestamp: ts.into(),
            },
        ),
        (
            "workstreams",
            OpPayload::WorkstreamUpsert {
                id: "ws_lww".into(),
                slug: "ws-lww".into(),
                title: "A".into(),
                status: "active".into(),
                goal: "G1".into(),
                current_state: "S1".into(),
                cautions: vec!["c1".into()],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: ts.into(),
            },
            OpPayload::WorkstreamUpsert {
                id: "ws_lww".into(),
                slug: "ws-lww".into(),
                title: "Z".into(),
                status: "done".into(),
                goal: "G2".into(),
                current_state: "S2".into(),
                cautions: vec!["c2".into()],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: ts.into(),
            },
        ),
        (
            "todos",
            OpPayload::TodoUpsert {
                id: "tod_lww".into(),
                workstream_id: None,
                title: "A".into(),
                description: "D1".into(),
                status: "open".into(),
                priority: 1,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec!["a".into()],
                attachments: vec![],
                timestamp: ts.into(),
            },
            OpPayload::TodoUpsert {
                id: "tod_lww".into(),
                workstream_id: None,
                title: "Z".into(),
                description: "D2".into(),
                status: "done".into(),
                priority: 2,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec!["z".into()],
                attachments: vec![],
                timestamp: ts.into(),
            },
        ),
        (
            "memories",
            mk_memory_upsert("mem_lww", "demo.lww", "A", "Body A", ts),
            mk_memory_upsert("mem_lww", "demo.lww", "Z", "Body Z", ts),
        ),
        (
            "recipes",
            OpPayload::RecipeUpsert {
                id: "rcp_lww".into(),
                uri: "recipe://demo/lww".into(),
                title: "A".into(),
                description: String::new(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts.into(),
            },
            OpPayload::RecipeUpsert {
                id: "rcp_lww".into(),
                uri: "recipe://demo/lww".into(),
                title: "Z".into(),
                description: String::new(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 2".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "disabled".into(),
                timestamp: ts.into(),
            },
        ),
        (
            "eval_cases",
            OpPayload::EvalCaseUpsert {
                id: "ev_lww".into(),
                case_id: "case.lww".into(),
                suite: "s1".into(),
                case_type: "behavior".into(),
                status: "draft".into(),
                description: "A".into(),
                question: "Q?".into(),
                active_answer_id: "a1".into(),
                current_answer: json!({"v": 1}),
                answer_history: json!([]),
                evidence: json!({}),
                diagnostics: json!({}),
                tags: vec!["a".into()],
                timestamp: ts.into(),
            },
            OpPayload::EvalCaseUpsert {
                id: "ev_lww".into(),
                case_id: "case.lww".into(),
                suite: "s2".into(),
                case_type: "behavior".into(),
                status: "verified".into(),
                description: "Z".into(),
                question: "Q?".into(),
                active_answer_id: "a2".into(),
                current_answer: json!({"v": 2}),
                answer_history: json!([]),
                evidence: json!({}),
                diagnostics: json!({}),
                tags: vec!["z".into()],
                timestamp: ts.into(),
            },
        ),
        (
            "reflection_proposals",
            OpPayload::ReflectionProposalUpsert {
                id: "prp_lww".into(),
                kind: "add_alias".into(),
                status: "pending".into(),
                title: "A".into(),
                rationale: "R1".into(),
                target_memory_key: "demo.k".into(),
                payload: json!({"a": 1}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: ts.into(),
            },
            OpPayload::ReflectionProposalUpsert {
                id: "prp_lww".into(),
                kind: "add_alias".into(),
                status: "pending".into(),
                title: "Z".into(),
                rationale: "R2".into(),
                target_memory_key: "demo.k".into(),
                payload: json!({"z": 2}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
                dream_run_id: None,
                timestamp: ts.into(),
            },
        ),
        (
            "transcript_remote_objects",
            OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_lww".into(),
                chunk_id: "chk_lww".into(),
                destination_id: "dest_1".into(),
                remote_key: "tx/ses_lww/k1.enc".into(),
                blake3_hash: "a".repeat(64),
                encrypted: false,
                state: Some("intent".into()),
                key_fingerprint: Some("fp1".into()),
                timestamp: ts.into(),
            },
            OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_lww".into(),
                chunk_id: "chk_lww".into(),
                destination_id: "dest_1".into(),
                remote_key: "tx/ses_lww/k1.enc".into(),
                blake3_hash: "a".repeat(64),
                encrypted: true,
                state: Some("uploaded".into()),
                key_fingerprint: Some("fp2".into()),
                timestamp: ts.into(),
            },
        ),
    ];

    for (tbl, p1, p2) in lww_pairs {
        assert_2op_commutes_live_and_snap(
            &format!("Systemic A {tbl} equal-HLC/ts colliding payload"),
            mk_env(&format!("op_{tbl}_1"), 7000, "rep_a", "personal", p1),
            mk_env(&format!("op_{tbl}_2"), 7000, "rep_a", "personal", p2),
        );
    }
}

fn count_zst_files(dir: &Path) -> usize {
    if !dir.exists() {
        return 0;
    }
    let mut total = 0usize;
    for ent in fs::read_dir(dir).unwrap().flatten() {
        let p = ent.path();
        if p.is_dir() {
            total += count_zst_files(&p);
        } else if p.extension().and_then(|s| s.to_str()) == Some("zst") {
            total += 1;
        }
    }
    total
}

#[test]
fn p2_07_multi_chunk_transcript_ingest_raii_cleans_all_staged_blobs_on_wal_failure() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Generate 130 turns (> 2 chunks of 60 turns -> stages 3 chunk blobs before commit)
    let tx_path = dir.path().join("multi_chunk.jsonl");
    let mut lines = String::new();
    for i in 0..130usize {
        lines.push_str(&format!(
            "{{\"role\":\"user\",\"timestamp\":\"2026-02-12T10:{:02}:{:02}Z\",\"content\":\"Turn {i} multi-chunk staging test\"}}\n",
            i / 60,
            i % 60
        ));
    }
    fs::write(&tx_path, lines).unwrap();

    // Obstruct current.wal so commit_scoped_ops fails BEFORE WAL durability
    let wal_path = store.store_dir().join("ops").join("current.wal");
    let _ = fs::remove_file(&wal_path);
    fs::create_dir_all(&wal_path).unwrap();

    let err = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &tx_path,
            host_hint: "generic",
            session_id_override: Some("ses_raii_cleanup"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .expect_err("obstructed WAL must fail transcript ingest");
    assert!(!err.to_string().is_empty());

    let orphan_blobs = count_zst_files(&store.data_store_dir().join("blobs").join("transcripts"));
    assert_eq!(
        orphan_blobs, 0,
        "StagedBlobGuard RAII must remove ALL newly staged chunk blobs on pre-WAL failure"
    );

    // Cover RemoteObjectState exhaustive mapping and earliest_undreamed_signaled_turn_after guard
    use kernel_store::apply::RemoteObjectState;
    for (raw, expected, retire_target) in [
        ("intent", RemoteObjectState::Intent, Some(RemoteObjectState::DeleteRecheckPending)),
        ("uploaded", RemoteObjectState::Uploaded, Some(RemoteObjectState::Retiring)),
        ("retiring", RemoteObjectState::Retiring, None),
        ("delete_recheck_pending", RemoteObjectState::DeleteRecheckPending, None),
        ("delete_confirmed", RemoteObjectState::DeleteConfirmed, None),
    ] {
        let parsed = RemoteObjectState::parse(raw).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(parsed.as_str(), raw);
        assert_eq!(parsed.superseded_retirement_target(), retire_target);
    }
    assert!(RemoteObjectState::parse("bogus_state").is_err());
    assert!(store
        .list_undreamed_signaled_turn_indices_in_range("ses_none", 10, 5)
        .unwrap()
        .is_empty());
    assert!(store
        .list_undreamed_signaled_turns_for_sessions(&std::collections::BTreeMap::new(), 10)
        .unwrap()
        .is_empty());
}
