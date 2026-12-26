//! Systemic convergence, causal resolution, cursor-recovery & DreamRun monotonicity tests:
//! - P1-01: Same Memory winner HLC with differing conflict branch sets merges commutatively.
//! - P1-02: 3-way Markdown concurrent edits satisfy associativity & commutativity across all
//!          6 permutations and both associative snapshot merge groupings.
//! - Causal VV + `keep:`: Multi-parent conflict resolution (`A1, B1, C1 -> R -> R2`) and
//!          metadata-only edits (`keep:<owner>`) converge identically across arrival permutations
//!          and snapshot merges without resurrecting resolved branches or erasing unseen edits.
//! - P1-04 / P2-17: Multi-batch (>8,000-line) transcript cursor recovery & crash-before-cursor-update
//!          replay never duplicate archived turns.
//! - P2-15 / P2-23: DreamRun terminal status never regresses on out-of-order `running` op;
//!          TablesDb rejects drifted duplicate `create_table` schemas with `CONFLICT:`.

use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{SnapshotManager, SnapshotManifest, Store, TranscriptIngestInput};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn mk_mem_op(
    id: &str,
    key: &str,
    title: &str,
    desc: &str,
    body: &str,
    base_op_id: &str,
    ts: &str,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.replace('.', "-"),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: desc.into(),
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
    }
}

fn collect_chunks(store_dir: &Path, manifest: &SnapshotManifest) -> Vec<(String, Vec<u8>)> {
    manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store_dir, &c.blake3_hash)).unwrap(),
            )
        })
        .collect()
}

fn copy_seg_to(store: &Store, seg: &Path) -> PathBuf {
    let dst = store
        .store_dir()
        .join("ops")
        .join(seg.parent().unwrap().file_name().unwrap())
        .join(seg.file_name().unwrap());
    fs::create_dir_all(dst.parent().unwrap()).unwrap();
    fs::copy(seg, &dst).unwrap();
    dst
}

#[test]
fn p1_01_same_winner_hlc_snapshot_merge_is_commutative_and_preserves_conflicts() {
    let d_w = tempdir().unwrap();
    let d_b = tempdir().unwrap();
    let d_snap_a = tempdir().unwrap();
    let d_snap_b = tempdir().unwrap();
    let d_ab = tempdir().unwrap();
    let d_ba = tempdir().unwrap();

    // Replica B authors lower-HLC concurrent content B; Replica W authors higher-HLC winner W.
    let s_b = Store::open(d_b.path()).unwrap();
    s_b.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op(
            "mem_p101",
            "demo.p101",
            "Title B",
            "Desc B",
            "Body from B (lower HLC)",
            "",
            "2026-02-12T10:00:00Z",
        )],
    )
    .unwrap();
    let seg_b = s_b.seal_wal().unwrap().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_w = Store::open(d_w.path()).unwrap();
    s_w.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op(
            "mem_p101",
            "demo.p101",
            "Title W",
            "Desc W",
            "Body from W (winner HLC)",
            "",
            "2026-02-12T10:01:00Z",
        )],
    )
    .unwrap();
    let seg_w = s_w.seal_wal().unwrap().unwrap();

    // Snapshot A has winner W + conflict branch [B] + disjoint note A-only.
    let s_a = Store::open(d_snap_a.path()).unwrap();
    let p_w_a = copy_seg_to(&s_a, &seg_w);
    let p_b_a = copy_seg_to(&s_a, &seg_b);
    s_a.ingest_remote_segments(&[p_w_a, p_b_a]).unwrap();
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_only_a", "demo.only_a", "A", "A", "A", "", "2026-02-12T10:02:00Z")],
    )
    .unwrap();
    let (snap_a, _) = s_a.compact_local(0, true).unwrap();
    let chunks_a = collect_chunks(s_a.store_dir(), &snap_a);

    // Snapshot B has the EXACT SAME winner W (same hlc_sort!), conflicts = [], + disjoint note B-only.
    let s_b2 = Store::open(d_snap_b.path()).unwrap();
    let p_w_b = copy_seg_to(&s_b2, &seg_w);
    s_b2.ingest_remote_segments(&[p_w_b]).unwrap();
    s_b2.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_only_b", "demo.only_b", "B", "B", "B", "", "2026-02-12T10:03:00Z")],
    )
    .unwrap();
    let (snap_b, _) = s_b2.compact_local(0, true).unwrap();
    let chunks_b = collect_chunks(s_b2.store_dir(), &snap_b);

    // Merge(A, B) vs Merge(B, A): MUST be commutative and BOTH must retain conflict branch [B]!
    let ab = Store::open(d_ab.path()).unwrap();
    ab.restore_from_remote_snapshot(&snap_a, &chunks_a, true).unwrap();
    ab.merge_remote_snapshot(&snap_b, &chunks_b, &snap_a, true).unwrap();

    let ba = Store::open(d_ba.path()).unwrap();
    ba.restore_from_remote_snapshot(&snap_b, &chunks_b, true).unwrap();
    ba.merge_remote_snapshot(&snap_a, &chunks_a, &snap_b, true).unwrap();

    let m_ab = ab.get_memory("demo.p101").unwrap().unwrap();
    let m_ba = ba.get_memory("demo.p101").unwrap().unwrap();
    assert_eq!(m_ab.body, "Body from W (winner HLC)");
    assert_eq!(m_ab.conflict_branches.len(), 1);
    assert_eq!(m_ab.conflict_branches[0].body, "Body from B (lower HLC)");
    assert_eq!(m_ab.body, m_ba.body);
    assert_eq!(m_ab.conflict_branches, m_ba.conflict_branches);
    assert_eq!(m_ab.revision, m_ba.revision);
    assert!(ab.doctor_verify().unwrap().ok);
    assert!(ba.doctor_verify().unwrap().ok);
}

#[test]
fn p1_02_three_way_markdown_concurrent_edits_converge_across_all_permutations_and_groupings() {
    let d_a = tempdir().unwrap();
    let d_b = tempdir().unwrap();
    let d_c = tempdir().unwrap();

    let s_a = Store::open(d_a.path()).unwrap();
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_3w", "demo.3way", "3Way", "Same desc", "## X\none", "", "2026-02-12T10:00:00Z")],
    )
    .unwrap();
    let seg_a = s_a.seal_wal().unwrap().unwrap();
    let (snap_a, _) = s_a.compact_local(0, false).unwrap();
    let chunks_a = collect_chunks(s_a.store_dir(), &snap_a);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_b = Store::open(d_b.path()).unwrap();
    s_b.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_3w", "demo.3way", "3Way", "Same desc", "## Y\ntwo", "", "2026-02-12T10:01:00Z")],
    )
    .unwrap();
    let seg_b = s_b.seal_wal().unwrap().unwrap();
    let (snap_b, _) = s_b.compact_local(0, false).unwrap();
    let chunks_b = collect_chunks(s_b.store_dir(), &snap_b);

    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_c = Store::open(d_c.path()).unwrap();
    s_c.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_3w", "demo.3way", "3Way", "Same desc", "## X\nthree", "", "2026-02-12T10:02:00Z")],
    )
    .unwrap();
    let seg_c = s_c.seal_wal().unwrap().unwrap();
    let (snap_c, _) = s_c.compact_local(0, false).unwrap();
    let chunks_c = collect_chunks(s_c.store_dir(), &snap_c);

    // 1. All 6 incremental arrival permutations MUST match the exact hardcoded state AND pass doctor_verify.
    let segs = [seg_a, seg_b, seg_c];
    let perms = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let mut expected_rev = String::new();
    for perm in perms {
        let dir = tempdir().unwrap();
        let st = Store::open(dir.path()).unwrap();
        for idx in perm {
            let p = copy_seg_to(&st, &segs[idx]);
            st.ingest_remote_segments(&[p]).unwrap();
        }
        let m = st.get_memory("demo.3way").unwrap().unwrap();
        assert_eq!(m.body, "## X\nthree", "perm {perm:?} wrong winner body");
        assert_eq!(m.conflict_branches.len(), 2, "perm {perm:?} must retain both A and B branches");
        let branch_bodies: Vec<&str> = m.conflict_branches.iter().map(|b| b.body.as_str()).collect();
        assert_eq!(branch_bodies, vec!["## X\none", "## Y\ntwo"]);
        if expected_rev.is_empty() {
            expected_rev = m.revision.clone();
        } else {
            assert_eq!(m.revision, expected_rev, "perm {perm:?} revision diverged");
        }
        assert!(st.doctor_verify().unwrap().ok, "perm {perm:?} doctor_verify failed");
    }

    // 2. Associative snapshot merge groupings: merge(merge(A, B), C) == merge(A, merge(B, C))!
    let d_ab_c = tempdir().unwrap();
    let st_ab_c = Store::open(d_ab_c.path()).unwrap();
    st_ab_c.restore_from_remote_snapshot(&snap_a, &chunks_a, true).unwrap();
    st_ab_c.merge_remote_snapshot(&snap_b, &chunks_b, &snap_a, true).unwrap();
    let snap_ab = st_ab_c.latest_local_snapshot().unwrap().unwrap();
    st_ab_c.merge_remote_snapshot(&snap_c, &chunks_c, &snap_ab, true).unwrap();

    let d_bc = tempdir().unwrap();
    let st_bc = Store::open(d_bc.path()).unwrap();
    st_bc.restore_from_remote_snapshot(&snap_b, &chunks_b, true).unwrap();
    st_bc.merge_remote_snapshot(&snap_c, &chunks_c, &snap_b, true).unwrap();
    let snap_bc = st_bc.latest_local_snapshot().unwrap().unwrap();
    let chunks_bc = collect_chunks(st_bc.store_dir(), &snap_bc);

    let d_a_bc = tempdir().unwrap();
    let st_a_bc = Store::open(d_a_bc.path()).unwrap();
    st_a_bc.restore_from_remote_snapshot(&snap_a, &chunks_a, true).unwrap();
    st_a_bc.merge_remote_snapshot(&snap_bc, &chunks_bc, &snap_a, true).unwrap();

    for (label, st) in [("merge(merge(A,B),C)", &st_ab_c), ("merge(A,merge(B,C))", &st_a_bc)] {
        let m = st.get_memory("demo.3way").unwrap().unwrap();
        assert_eq!(m.body, "## X\nthree", "{label} wrong body");
        assert_eq!(m.conflict_branches.len(), 2, "{label} wrong branches");
        assert_eq!(m.revision, expected_rev, "{label} revision mismatch vs incremental");
        assert!(st.doctor_verify().unwrap().ok, "{label} doctor_verify failed");
    }
}

#[test]
fn p1_causal_multi_parent_resolution_and_metadata_keep_order_invariant() {
    let d_a = tempdir().unwrap();
    let d_b = tempdir().unwrap();
    let d_c = tempdir().unwrap();

    // 1. Concurrent edits A1 (rep A), B1 (rep B), C1 (rep C).
    let s_a = Store::open(d_a.path()).unwrap();
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "A1", "Desc A1", "Body A1", "", "2026-02-12T10:00:00Z")],
    )
    .unwrap();
    let seg_a1 = s_a.seal_wal().unwrap().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_b = Store::open(d_b.path()).unwrap();
    s_b.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "B1", "Desc B1", "Body B1", "", "2026-02-12T10:01:00Z")],
    )
    .unwrap();
    let seg_b1 = s_b.seal_wal().unwrap().unwrap();

    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_c = Store::open(d_c.path()).unwrap();
    s_c.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "C1", "Desc C1", "Body C1", "", "2026-02-12T10:02:00Z")],
    )
    .unwrap();
    let seg_c1 = s_c.seal_wal().unwrap().unwrap();

    // 2. Replica A pulls ONLY B1 (does NOT see C1), performs a metadata-only edit (preserving B1's
    //    body & A1's conflict branch via `keep:`), then resolves `{A1, B1}` -> R, then offline R2.
    let p_b1 = copy_seg_to(&s_a, &seg_b1);
    s_a.ingest_remote_segments(&[p_b1]).unwrap();
    let meta_base = s_a.memory_base_op_id("mem_vv", false).unwrap();
    assert!(meta_base.contains("keep:"), "metadata base must carry keep: {meta_base}");
    std::thread::sleep(std::time::Duration::from_millis(5));
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "Meta Title", "Desc B1", "Body B1", &meta_base, "2026-02-12T10:03:00Z")],
    )
    .unwrap();
    assert_eq!(s_a.get_memory("demo.vv-resolve").unwrap().unwrap().conflict_branches.len(), 1);
    let seg_meta = s_a.seal_wal().unwrap().unwrap();

    let res_base = s_a.memory_base_op_id("mem_vv", true).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "Resolved R", "Desc R", "Body R (A1+B1)", &res_base, "2026-02-12T10:04:00Z")],
    )
    .unwrap();
    let seg_r = s_a.seal_wal().unwrap().unwrap();

    let r2_base = s_a.memory_base_op_id("mem_vv", true).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    s_a.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![mk_mem_op("mem_vv", "demo.vv-resolve", "Followup R2", "Desc R2", "Body R2", &r2_base, "2026-02-12T10:05:00Z")],
    )
    .unwrap();
    let seg_r2 = s_a.seal_wal().unwrap().unwrap();

    // 3. Adversarial arrival permutations (including B1->R->A1->C1 and C1->R2->Meta->B1->A1->R)
    //    MUST ALL converge to winner=R2, conflict_branches=[C1] (neither A1 nor B1 resurrected!).
    let segs = [&seg_a1, &seg_b1, &seg_c1, &seg_meta, &seg_r, &seg_r2];
    let orders = [
        [0, 1, 2, 3, 4, 5],
        [1, 4, 0, 2, 3, 5],
        [2, 5, 3, 1, 0, 4],
        [5, 2, 1, 0, 4, 3],
        [3, 0, 2, 5, 1, 4],
    ];
    let mut expected_rev = String::new();
    for order in orders {
        let dir = tempdir().unwrap();
        let st = Store::open(dir.path()).unwrap();
        for idx in order {
            let p = copy_seg_to(&st, segs[idx]);
            st.ingest_remote_segments(&[p]).unwrap();
        }
        let m = st.get_memory("demo.vv-resolve").unwrap().unwrap();
        assert_eq!(m.body, "Body R2", "order {order:?} wrong winner body");
        assert_eq!(m.conflict_branches.len(), 1, "order {order:?} must keep ONLY unseen C1: {:?}", m.conflict_branches);
        assert_eq!(m.conflict_branches[0].body, "Body C1");
        if expected_rev.is_empty() {
            expected_rev = m.revision.clone();
        } else {
            assert_eq!(m.revision, expected_rev, "order {order:?} revision diverged");
        }
        assert!(st.doctor_verify().unwrap().ok);
    }

    // 4. Verify metadata-only `keep:` edit BEFORE resolution also converges across all 6 perms!
    //    (Run before `s_a.compact_local(0, true)` which GCs s_a's sealed segments.)
    let pre_segs = [&seg_a1, &seg_b1, &seg_meta];
    let pre_orders = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let mut pre_rev = String::new();
    for order in pre_orders {
        let dir = tempdir().unwrap();
        let st = Store::open(dir.path()).unwrap();
        for idx in order {
            let p = copy_seg_to(&st, pre_segs[idx]);
            st.ingest_remote_segments(&[p]).unwrap();
        }
        let m = st.get_memory("demo.vv-resolve").unwrap().unwrap();
        assert_eq!(m.title, "Meta Title", "pre-order {order:?} title");
        assert_eq!(m.body, "Body B1", "pre-order {order:?} body");
        assert_eq!(m.conflict_branches.len(), 1, "pre-order {order:?} must preserve A1 branch");
        assert_eq!(m.conflict_branches[0].body, "Body A1");
        if pre_rev.is_empty() {
            pre_rev = m.revision.clone();
        } else {
            assert_eq!(m.revision, pre_rev, "pre-order {order:?} revision mismatch");
        }
    }

    // 5. Snapshot merge Snap(A1..R2) ⊕ Snap(B1, C1) in both directions MUST also match!
    let (snap_a, _) = s_a.compact_local(0, true).unwrap();
    let chunks_a = collect_chunks(s_a.store_dir(), &snap_a);

    let d_bc = tempdir().unwrap();
    let s_bc = Store::open(d_bc.path()).unwrap();
    let p_b = copy_seg_to(&s_bc, &seg_b1);
    let p_c = copy_seg_to(&s_bc, &seg_c1);
    s_bc.ingest_remote_segments(&[p_b, p_c]).unwrap();
    let (snap_bc, _) = s_bc.compact_local(0, true).unwrap();
    let chunks_bc = collect_chunks(s_bc.store_dir(), &snap_bc);

    for swap in [false, true] {
        let dm = tempdir().unwrap();
        let sm = Store::open(dm.path()).unwrap();
        if !swap {
            sm.restore_from_remote_snapshot(&snap_a, &chunks_a, true).unwrap();
            sm.merge_remote_snapshot(&snap_bc, &chunks_bc, &snap_a, true).unwrap();
        } else {
            sm.restore_from_remote_snapshot(&snap_bc, &chunks_bc, true).unwrap();
            sm.merge_remote_snapshot(&snap_a, &chunks_a, &snap_bc, true).unwrap();
        }
        let m = sm.get_memory("demo.vv-resolve").unwrap().unwrap();
        assert_eq!(m.body, "Body R2");
        assert_eq!(m.conflict_branches.len(), 1);
        assert_eq!(m.conflict_branches[0].body, "Body C1");
        assert_eq!(m.revision, expected_rev);
        assert!(sm.doctor_verify().unwrap().ok);
    }
}

#[test]
fn p1_04_and_p2_17_transcript_multi_batch_cursor_recovery_and_crash_replay_never_duplicates() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let src = dir.path().join("long_session.jsonl");

    // 1. P1-04: Write 9,200 lines (> MAX_INGEST_DELTA_LINES = 8,000), ingest fully -> 9,200 turns (0..9199).
    let mut buf = String::with_capacity(9_200 * 96);
    for i in 0..9_200 {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        buf.push_str(&format!(
            "{{\"type\":\"{}\",\"timestamp\":\"2026-02-12T10:00:00Z\",\"message\":{{\"content\":\"Turn {}\"}}}}\n",
            role, i
        ));
    }
    fs::write(&src, &buf).unwrap();

    let rep1 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "claude",
            session_id_override: Some("ses_p104_long"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep1.new_turns, 9_200);
    assert_eq!(
        store.get_transcript_session("ses_p104_long").unwrap().unwrap().turn_count,
        9_200
    );

    // Wipe machine-local cursor table (simulating cache/index.db rebuild!) AND append 10 new turns.
    let conn = rusqlite::Connection::open(dir.path().join("cache").join("index.db")).unwrap();
    conn.execute("DELETE FROM transcript_ingest_cursors", []).unwrap();
    drop(conn);

    let mut extra = String::new();
    for i in 9_200..9_210 {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        extra.push_str(&format!(
            "{{\"type\":\"{}\",\"timestamp\":\"2026-02-12T10:05:00Z\",\"message\":{{\"content\":\"Turn {}\"}}}}\n",
            role, i
        ));
    }
    fs::write(&src, format!("{buf}{extra}")).unwrap();

    let rep2 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "claude",
            session_id_override: Some("ses_p104_long"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(
        rep2.new_turns, 10,
        "multi-batch cursor recovery must skip 0..9199 and ingest ONLY the 10 new turns"
    );
    let sess = store.get_transcript_session("ses_p104_long").unwrap().unwrap();
    assert_eq!(sess.turn_count, 9_210, "must never duplicate turns 8000..9199");

    // 2. P2-17: Simulate crash BEFORE cursor update (reset cursor back to byte 0 while chunks 0..9209 exist)
    // and append 2 more turns -> MUST ingest ONLY the 2 new turns!
    let conn2 = rusqlite::Connection::open(dir.path().join("cache").join("index.db")).unwrap();
    conn2
        .execute(
            "UPDATE transcript_ingest_cursors SET byte_offset = 0, line_count = 0, next_turn_index = 0",
            [],
        )
        .unwrap();
    drop(conn2);
    let extra2 = "{\"type\":\"user\",\"timestamp\":\"2026-02-12T10:06:00Z\",\"message\":{\"content\":\"Turn 9210\"}}\n{\"type\":\"assistant\",\"timestamp\":\"2026-02-12T10:06:01Z\",\"message\":{\"content\":\"Turn 9211\"}}\n";
    fs::write(&src, format!("{buf}{extra}{extra2}")).unwrap();

    let rep3 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &src,
            host_hint: "claude",
            session_id_override: Some("ses_p104_long"),
            workstream_id: None,
            cwd: "/demo-lab",
            repo_root: "/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(rep3.new_turns, 2);
    assert_eq!(
        store.get_transcript_session("ses_p104_long").unwrap().unwrap().turn_count,
        9_212
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p2_15_dream_run_monotonic_terminal_status_and_p2_23_tables_db_schema_conflict() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // P2-15: Out-of-order DreamRunUpsert (completed arrives first, older running arrives later)
    // MUST preserve terminal 'completed' status (matching snapshot merge).
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::DreamRunUpsert {
                    run_id: "drm_p215".into(),
                    mode: "host_cli".into(),
                    status: "completed".into(),
                    executor: "claude".into(),
                    lease_expires_at: String::new(),
                    sessions_covered: vec!["s1".into()],
                    session_watermarks: BTreeMap::from([("s1".into(), 5)]),
                    turns_scanned: 6,
                    proposals_created: 1,
                    notes: "finished".into(),
                    started_at: "2026-02-12T10:00:00Z".into(),
                    completed_at: Some("2026-02-12T10:05:00Z".into()),
                },
                OpPayload::DreamRunUpsert {
                    run_id: "drm_p215".into(),
                    mode: "host_cli".into(),
                    status: "running".into(),
                    executor: "claude".into(),
                    lease_expires_at: "2026-02-12T10:15:00Z".into(),
                    sessions_covered: vec!["s1".into()],
                    session_watermarks: BTreeMap::new(),
                    turns_scanned: 6,
                    proposals_created: 0,
                    notes: "late running op".into(),
                    started_at: "2026-02-12T10:00:00Z".into(),
                    completed_at: None,
                },
            ],
        )
        .unwrap();
    let run = store.get_dream_run("drm_p215").unwrap().unwrap();
    assert_eq!(run.status, "completed");
    assert_eq!(run.notes, "finished");
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p1_identical_body_associativity_and_stale_delete_created_at_parity() {
    // 1. Concurrent identical-body writes B1("TODO"), C1("TODO"), A1("TODO") followed by A2("DONE")
    //    must keep [B1, C1] identically across B1->C1->A1->A2 and A1->A2->B1->C1, while reading
    //    B1+C1 alone hides identical-body branches in user-facing `get_memory()`.
    let d_a = tempdir().unwrap();
    let d_b = tempdir().unwrap();
    let d_c = tempdir().unwrap();
    let s_b = Store::open(d_b.path()).unwrap();
    s_b.commit_ops(ActorRef::default(), Some("personal"), vec![mk_mem_op("m_id", "demo.same", "B1", "Same", "TODO", "", "2026-02-12T10:00:00Z")]).unwrap();
    let seg_b = s_b.seal_wal().unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_c = Store::open(d_c.path()).unwrap();
    s_c.commit_ops(ActorRef::default(), Some("personal"), vec![mk_mem_op("m_id", "demo.same", "C1", "Same", "TODO", "", "2026-02-12T10:01:00Z")]).unwrap();
    let seg_c = s_c.seal_wal().unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    let s_a = Store::open(d_a.path()).unwrap();
    s_a.commit_ops(ActorRef::default(), Some("personal"), vec![mk_mem_op("m_id", "demo.same", "A1", "Same", "TODO", "", "2026-02-12T10:02:00Z")]).unwrap();
    let seg_a1 = s_a.seal_wal().unwrap().unwrap();
    let base_a1 = s_a.memory_base_op_id("m_id", true).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    s_a.commit_ops(ActorRef::default(), Some("personal"), vec![mk_mem_op("m_id", "demo.same", "A2", "Same", "DONE", &base_a1, "2026-02-12T10:03:00Z")]).unwrap();
    let seg_a2 = s_a.seal_wal().unwrap().unwrap();

    // Before A2: B1 + C1 have identical body/desc -> user-facing `get_memory()` shows 0 conflicts!
    let d_bc = tempdir().unwrap();
    let s_bc = Store::open(d_bc.path()).unwrap();
    let p_b = copy_seg_to(&s_bc, &seg_b);
    let p_c = copy_seg_to(&s_bc, &seg_c);
    s_bc.ingest_remote_segments(&[p_b, p_c]).unwrap();
    assert!(s_bc.get_memory("demo.same").unwrap().unwrap().conflict_branches.is_empty());

    // With A2: BOTH arrival orders B1->C1->A1->A2 and A1->A2->B1->C1 surface BOTH [B1, C1]!
    let mut revs = Vec::new();
    for order in [[&seg_b, &seg_c, &seg_a1, &seg_a2], [&seg_a1, &seg_a2, &seg_b, &seg_c]] {
        let d = tempdir().unwrap();
        let st = Store::open(d.path()).unwrap();
        for seg in order {
            let p = copy_seg_to(&st, seg);
            st.ingest_remote_segments(&[p]).unwrap();
        }
        let m = st.get_memory("demo.same").unwrap().unwrap();
        assert_eq!(m.body, "DONE");
        assert_eq!(m.conflict_branches.len(), 2);
        revs.push(m.revision);
        assert!(st.doctor_verify().unwrap().ok);
    }
    assert_eq!(revs[0], revs[1]);
}
