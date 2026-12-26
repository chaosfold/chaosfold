//! Full-entity 3-op convergence matrix & store boundary tests:
//! - P1-03: Memory 3-op causal chain (`A1 -> A2` concurrent with `B1`) across all 6 permutations
//!          and 3-replica snapshot cuts (winner, conflict_branches, revision all bit-identical).
//! - P1-04A: Activation same-day citation commutativity + disjoint-day snapshot merge.
//! - P1-04B: Transcript multi-chunk session count & metadata convergence across snapshot merges.
//! - P2-12: Bounded multi-chunk streaming ingest for multi-MiB deltas and oversized single lines.
//! - P2-14B: Unified `OpEnvelope.schema_v` version gate across WAL, sealed segments, and replay.

use crate::convergence_harness::{
    assert_all_permutations_converge, assert_three_replica_snapshot_semilattice,
};
use kernel_core::branding::OPLOG_SCHEMA_VERSION;
use kernel_core::hlc::Hlc;
use kernel_core::limits::zstd_encode_bounded;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::activation::{load_activation_map, merge_activation_rows, ActivationRow};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::oplog::OpLogManager;
use kernel_store::schema::configure_and_init;
use kernel_store::{Store, TranscriptIngestInput};
use rusqlite::Connection;
use serde_json::json;
use std::fs;
use tempfile::tempdir;

fn mk_op(op_id: &str, ms: i64, rep: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: OPLOG_SCHEMA_VERSION,
        hlc: Hlc {
            physical_ms: ms,
            logical: 0,
            replica_id: rep.into(),
        },
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef {
            kind: "user".into(),
            client: "test".into(),
            session_id: None,
        },
        payload,
    }
}

fn mk_mem_op(
    op_id: &str,
    ms: i64,
    rep: &str,
    id: &str,
    key: &str,
    body: &str,
    base_op_id: &str,
    ts: &str,
) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: "Demo Note".into(),
            layer: "domain".into(),
            status: "active".into(),
            is_init: true,
            freshness_profile: "conceptual".into(),
            description: "Shared description".into(),
            body: body.into(),
            base_op_id: base_op_id.into(),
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
        },
    )
}

#[test]
fn p1_03_memory_three_op_causal_chain_converges_across_all_permutations_and_snapshot_cuts() {
    let key = "demo.p103.note";
    let r0_ts = "2026-02-10T08:00:00Z";
    let a1_ts = "2026-02-10T09:00:00Z";
    let a2_ts = "2026-02-10T10:00:00Z";
    let b1_ts = "2026-02-10T11:00:00Z";

    // Case 1: A1(1000) -> A2(2000, dot:op_a1) concurrent with B1(3000) where B1 has highest HLC.
    let a1 = mk_mem_op("op_a1", 1000, "rep_a", "mem_p103", key, "alpha-v1", "", a1_ts);
    let a2 = mk_mem_op("op_a2", 2000, "rep_a", "mem_p103", key, "bravo-v2", "dot:op_a1", a2_ts);
    let b1 = mk_mem_op("op_b1", 3000, "rep_b", "mem_p103", key, "charlie-v1", "", b1_ts);
    // Verify both incremental permutations AND bidirectional snapshot merges converge identically on `memories`.
    let conn1 = assert_all_permutations_converge("P1-03-B1-wins", &[a1.clone(), a2.clone(), b1.clone()]);
    let dir_ab = tempdir().unwrap();
    let dir_ba = tempdir().unwrap();
    let dir_sa = tempdir().unwrap();
    let dir_sb = tempdir().unwrap();
    let sa = Store::open(dir_sa.path()).unwrap();
    let sb = Store::open(dir_sb.path()).unwrap();
    sa.ingest_remote_segments(&[write_temp_seg(dir_sa.path(), "rep_a", 1, &[a1.clone(), a2.clone()])]).unwrap();
    sb.ingest_remote_segments(&[write_temp_seg(dir_sb.path(), "rep_b", 1, &[b1.clone()])]).unwrap();
    let (man_a, _) = sa.compact_local(90, false).unwrap();
    let (man_b, _) = sb.compact_local(90, false).unwrap();
    let chunks_a = load_snap_chunks(sa.store_dir(), &man_a);
    let chunks_b = load_snap_chunks(sb.store_dir(), &man_b);

    let sab = Store::open(dir_ab.path()).unwrap();
    sab.restore_from_remote_snapshot(&man_a, &chunks_a, false).unwrap();
    sab.merge_remote_snapshot(&man_b, &chunks_b, &man_a, false).unwrap();
    let sba = Store::open(dir_ba.path()).unwrap();
    sba.restore_from_remote_snapshot(&man_b, &chunks_b, false).unwrap();
    sba.merge_remote_snapshot(&man_a, &chunks_a, &man_b, false).unwrap();

    let (perm_body, perm_branches, perm_rev): (String, String, String) = conn1
        .query_row(
            "SELECT body, conflict_branches_json, revision FROM memories WHERE key = ?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(perm_body, "charlie-v1");
    let branches: Vec<serde_json::Value> = serde_json::from_str(&perm_branches).unwrap();
    assert_eq!(branches.len(), 1, "superseded A1 must be pruned, leaving only A2");
    assert_eq!(branches[0]["body"], "bravo-v2");
    for merged_store in [&sab, &sba] {
        let m = merged_store.get_memory(key).unwrap().unwrap();
        assert_eq!(m.body, perm_body);
        assert_eq!(m.revision, perm_rev);
        assert_eq!(m.conflict_branches.len(), 1);
        assert_eq!(m.conflict_branches[0].body, "bravo-v2");
        assert!(merged_store.doctor_verify().unwrap().ok);
    }

    // Case 2: A1(1000) < B1(2000) < A2(3000, dot:op_2_a1) where A2 wins and must prune its ancestor A1.
    let a1_2 = mk_mem_op("op_2_a1", 1000, "rep_a", "mem_p103_2", "demo.p103.c2", "alpha-v1", "", a1_ts);
    let b1_2 = mk_mem_op("op_2_b1", 2000, "rep_b", "mem_p103_2", "demo.p103.c2", "charlie-v1", "", b1_ts);
    let a2_2 = mk_mem_op("op_2_a2", 3000, "rep_a", "mem_p103_2", "demo.p103.c2", "bravo-v2", "dot:op_2_a1", a2_ts);
    let conn2 = assert_all_permutations_converge("P1-03-A2-wins", &[a1_2, b1_2, a2_2]);
    let (body2, branches_json2): (String, String) = conn2
        .query_row(
            "SELECT body, conflict_branches_json FROM memories WHERE key = 'demo.p103.c2'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(body2, "bravo-v2");
    let branches2: Vec<serde_json::Value> = serde_json::from_str(&branches_json2).unwrap();
    assert_eq!(branches2.len(), 1, "ancestor A1 must be pruned, leaving only B1");
    assert_eq!(branches2[0]["body"], "charlie-v1");

    // Case 3: Root r0(500) arriving AFTER B1(2000, dot:op_3_r0) + A1(1000, dot:op_3_r0) never pollutes branches.
    let key3 = "demo.p103.c3";
    let r0_3 = mk_mem_op("op_3_r0", 500, "rep_a", "mem_p103_3", key3, "root-v0", "", r0_ts);
    let a1_3 = mk_mem_op("op_3_a1", 1000, "rep_a", "mem_p103_3", key3, "alpha-v1", "dot:op_3_r0", a1_ts);
    let b1_3 = mk_mem_op("op_3_b1", 2000, "rep_b", "mem_p103_3", key3, "charlie-v1", "dot:op_3_r0", b1_ts);
    let conn3 = assert_all_permutations_converge("P1-03-root-late", &[r0_3, a1_3, b1_3]);
    let branches_json: String = conn3
        .query_row(
            "SELECT conflict_branches_json FROM memories WHERE key = ?1",
            [key3],
            |r| r.get(0),
        )
        .unwrap();
    let branches: Vec<serde_json::Value> = serde_json::from_str(&branches_json).unwrap();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0]["body"], "alpha-v1");
}

#[test]
fn p1_04a_activation_same_day_citations_and_disjoint_day_snapshot_merge_converge() {
    // 1. Same-day citations from two replicas at 09:00 and 18:00 converge bit-for-bit across all orders.
    let cite_am = mk_op(
        "op_cite_am",
        1000,
        "rep_a",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_am".into(),
            session_id: None,
            question: "citation am".into(),
            step: Some(json!({"kind": "get_batch", "day": "2026-02-10", "keys": ["demo.act.key"]})),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-02-10T09:00:00Z".into(),
        },
    );
    let cite_pm = mk_op(
        "op_cite_pm",
        2000,
        "rep_b",
        OpPayload::RecallTraceUpsert {
            trace_id: "trc_pm".into(),
            session_id: None,
            question: "citation pm".into(),
            step: Some(json!({"kind": "get_batch", "day": "2026-02-10", "keys": ["demo.act.key"]})),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-02-10T18:00:00Z".into(),
        },
    );
    let conn = assert_all_permutations_converge("P1-04A-same-day", &[cite_am, cite_pm]);
    let map = load_activation_map(&conn).unwrap();
    let row = &map["demo.act.key"];
    assert_eq!(row.citation_days, 1);
    assert_eq!(row.ref_ts, "2026-02-10T00:00:00Z");

    // 2. Disjoint-day snapshot merge preserves BOTH replicas' citation days symmetrically.
    let row_a = ActivationRow {
        citation_days: 2,
        last_cited_day: "2026-02-08".into(),
        cited_days_mask: 0b101, // Feb 06 & Feb 08
        fast_energy: 1.5,
        slow_energy: 1.1,
        ref_ts: "2026-02-08T00:00:00Z".into(),
        last_touched_at: "2026-02-08T00:00:00Z".into(),
    };
    let row_b = ActivationRow {
        citation_days: 2,
        last_cited_day: "2026-02-10".into(),
        cited_days_mask: 0b10001, // Feb 06 & Feb 10
        fast_energy: 1.4,
        slow_energy: 1.1,
        ref_ts: "2026-02-10T00:00:00Z".into(),
        last_touched_at: "2026-02-10T00:00:00Z".into(),
    };
    let ab = merge_activation_rows(
        ActivationRow {
            citation_days: row_a.citation_days,
            last_cited_day: row_a.last_cited_day.clone(),
            cited_days_mask: row_a.cited_days_mask,
            fast_energy: row_a.fast_energy,
            slow_energy: row_a.slow_energy,
            ref_ts: row_a.ref_ts.clone(),
            last_touched_at: row_a.last_touched_at.clone(),
        },
        ActivationRow {
            citation_days: row_b.citation_days,
            last_cited_day: row_b.last_cited_day.clone(),
            cited_days_mask: row_b.cited_days_mask,
            fast_energy: row_b.fast_energy,
            slow_energy: row_b.slow_energy,
            ref_ts: row_b.ref_ts.clone(),
            last_touched_at: row_b.last_touched_at.clone(),
        },
    );
    let ba = merge_activation_rows(row_b, row_a);
    assert_eq!(ab.citation_days, 3);
    assert_eq!(ba.citation_days, 3);
    assert_eq!(ab.cited_days_mask, ba.cited_days_mask);
    assert_eq!(ab.last_cited_day, "2026-02-10");
    assert_eq!(ba.last_cited_day, "2026-02-10");
    assert!((ab.fast_energy - ba.fast_energy).abs() < 1e-12);
    assert!((ab.slow_energy - ba.slow_energy).abs() < 1e-12);
}

#[test]
fn p1_04b_transcript_multi_replica_chunks_converge_across_incremental_and_snapshot_merge() {
    let chunk_a = mk_op(
        "op_tc_a",
        1000,
        "rep_a",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_a".into(),
            session_id: "ses_shared_p104b".into(),
            host: "host-beta".into(),
            workstream_id: Some("ws_b".into()),
            cwd: "/demo-lab/b".into(),
            repo_root: "/demo-lab/b".into(),
            blob_rel_path: "blobs/transcripts/ses_shared_p104b/000001-aaaaaaaaaaaaaaaa.jsonl.zst".into(),
            blake3_hash: "a".repeat(64),
            start_turn_index: 0,
            end_turn_index: 1,
            turn_count: 2,
            user_turn_count: 1,
            signal_count: 1,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-10T09:00:00Z".into(),
            last_ts: "2026-02-10T09:05:00Z".into(),
            timestamp: "2026-02-10T09:05:00Z".into(),
        },
    );
    let chunk_b = mk_op(
        "op_tc_b",
        2000,
        "rep_b",
        OpPayload::TranscriptChunkRecorded {
            chunk_id: "tchk_b".into(),
            session_id: "ses_shared_p104b".into(),
            host: "host-alpha".into(),
            workstream_id: Some("ws_a".into()),
            cwd: "/demo-lab/a".into(),
            repo_root: "/demo-lab/a".into(),
            blob_rel_path: "blobs/transcripts/ses_shared_p104b/000002-bbbbbbbbbbbbbbbb.jsonl.zst".into(),
            blake3_hash: "b".repeat(64),
            start_turn_index: 2,
            end_turn_index: 4,
            turn_count: 3,
            user_turn_count: 2,
            signal_count: 1,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-10T10:00:00Z".into(),
            last_ts: "2026-02-10T10:10:00Z".into(),
            timestamp: "2026-02-10T10:10:00Z".into(),
        },
    );
    let inc = assert_all_permutations_converge("P1-04B-inc", &[chunk_a.clone(), chunk_b.clone()]);
    let snap = assert_three_replica_snapshot_semilattice("P1-04B-snap", &[chunk_a], &[chunk_b], &[]);
    for c in [&inc, &snap] {
        let (tc, uc, sc, host): (i64, i64, i64, String) = c
            .query_row(
                "SELECT turn_count, user_turn_count, signal_count, host
                 FROM transcript_sessions WHERE session_id = 'ses_shared_p104b'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!((tc, uc, sc), (5, 3, 2));
        assert_eq!(host, "host-alpha");
    }
}

#[test]
fn p2_12_transcript_large_delta_streams_in_bounded_chunks_and_skips_oversized_line() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let src = tmp.path().join("large_session.jsonl");

    // Build a >4.5 MiB delta (>2x MAX_INGEST_DELTA_READ_BYTES) PLUS a single >2.2 MiB line.
    let pad = "x".repeat(4000);
    let mut content = String::new();
    for i in 0..1200 {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        content.push_str(&format!(
            "{{\"type\":\"{role}\",\"message\":{{\"role\":\"{role}\",\"content\":\"turn-{i} {pad}\"}},\"timestamp\":\"2026-02-10T10:00:00Z\"}}\n"
        ));
    }
    // Append one single >2.2 MiB garbage line followed by a final normal turn.
    content.push_str(&"z".repeat(2_300_000));
    content.push('\n');
    content.push_str(
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"final-turn-after-giant\"},\"timestamp\":\"2026-02-10T11:00:00Z\"}\n",
    );
    fs::write(&src, &content).unwrap();

    let rep = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "claude",
            session_id_override: Some("ses_large_p212"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!rep.skipped);
    assert_eq!(rep.byte_offset, content.len() as i64);
    assert_eq!(rep.new_turns, 1201);
    let chunks: Vec<_> = store
        .list_transcript_chunks_for_sync()
        .unwrap()
        .into_iter()
        .filter(|c| c.session_id == "ses_large_p212")
        .collect();
    assert!(chunks.len() >= 3, "expected multiple bounded chunks, got {}", chunks.len());
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p2_14b_op_envelope_future_and_zero_schema_v_rejected_across_wal_segment_and_apply() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let mut bad_future = mk_mem_op(
        "op_future",
        1000,
        "rep_a",
        "mem_fut",
        "demo.fut",
        "body",
        "",
        "2026-02-10T10:00:00Z",
    );
    bad_future.schema_v = OPLOG_SCHEMA_VERSION + 1;
    let mut bad_zero = bad_future.clone();
    bad_zero.op_id = "op_zero".into();
    bad_zero.schema_v = 0;

    // 1. Direct apply_ops_batch_in_tx rejects both future and zero schema_v.
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    assert!(apply_ops_batch_in_tx(&tx, &[bad_future.clone()])
        .unwrap_err()
        .to_string()
        .contains("unsupported OpEnvelope schema_v"));
    assert!(apply_ops_batch_in_tx(&tx, &[bad_zero.clone()])
        .unwrap_err()
        .to_string()
        .contains("unsupported OpEnvelope schema_v"));
    drop(tx);

    // 2. Sealed segment reader rejects future schema_v.
    let seg_dir = store.store_dir().join("ops").join("rep_future");
    fs::create_dir_all(&seg_dir).unwrap();
    let raw = format!("{}\n", serde_json::to_string(&bad_future).unwrap());
    let zst = zstd_encode_bounded(raw.as_bytes(), 1024 * 1024, 3, "test").unwrap();
    let h16 = &blake3::hash(&zst).to_hex()[..16];
    let seg_path = seg_dir.join(format!("000001-{h16}.seg.zst"));
    fs::write(&seg_path, &zst).unwrap();
    assert!(OpLogManager::read_segments(&[seg_path])
        .unwrap_err()
        .to_string()
        .contains("unsupported OpEnvelope schema_v"));

    // 3. WAL reader rejects future schema_v.
    let wal_path = store.store_dir().join("ops").join("current.wal");
    fs::create_dir_all(wal_path.parent().unwrap()).unwrap();
    fs::write(&wal_path, &raw).unwrap();
    assert!(OpLogManager::read_wal_only(store.store_dir())
        .unwrap_err()
        .to_string()
        .contains("unsupported OpEnvelope schema_v"));
}

fn write_temp_seg(base: &std::path::Path, rep: &str, seq: u64, ops: &[OpEnvelope]) -> std::path::PathBuf {
    let dir = base.join("tmp_segs").join(rep);
    fs::create_dir_all(&dir).unwrap();
    let mut raw = String::new();
    for op in ops {
        raw.push_str(&serde_json::to_string(op).unwrap());
        raw.push('\n');
    }
    let zst = zstd_encode_bounded(raw.as_bytes(), 1024 * 1024, 3, "test_seg").unwrap();
    let h16 = &blake3::hash(&zst).to_hex()[..16];
    let path = dir.join(format!("{seq:06}-{h16}.seg.zst"));
    fs::write(&path, &zst).unwrap();
    path
}

fn load_snap_chunks(
    store_dir: &std::path::Path,
    man: &kernel_store::SnapshotManifest,
) -> Vec<(String, Vec<u8>)> {
    man.chunks
        .iter()
        .map(|c| {
            let p = kernel_store::SnapshotManager::chunk_path(store_dir, &c.blake3_hash);
            (c.blake3_hash.clone(), fs::read(p).unwrap())
        })
        .collect()
}
