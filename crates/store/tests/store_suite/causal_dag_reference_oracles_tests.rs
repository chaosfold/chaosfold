//! Independent Reference Oracles for causal DAG, activation, and convergence closure.
//!
//! ZERO production merge, fork, or activation helpers are called inside the Oracles:
//! - Cluster A Oracle: pure causal DAG `Heads(E) = { e in E | not exists f in E: e in Ancestors(f) }`.
//! - Cluster B Oracle: pure event-ledger `ActivationFacts(days, pulses, targets, feedbacks)`.
//! - LWW Oracle: strict total order across identical full-HLC `(ms, log, rep)` collisions.

use anyhow::Result;
use kernel_core::hlc::Hlc;
use kernel_core::models::EdgeKind;
use kernel_core::ops::{ActorRef, MemoryCausality, MemoryContentIntent, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::compute_control_plane_digests;
use kernel_store::schema::configure_and_init;
use kernel_store::{OpLogManager, SnapshotManager, Store};
use rusqlite::Connection;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tempfile::tempdir;

#[derive(Debug, Clone)]
struct OracleMemoryEvent {
    op_id: String,
    hlc_sort: String,
    parents: BTreeSet<String>,
    body: String,
}

/// Independent causal DAG oracle (no production helpers!).
/// Computes exact surviving head bodies and winner purely from parent-reachability.
fn oracle_memory_surviving_bodies(events: &[OracleMemoryEvent]) -> (String, BTreeSet<String>) {
    let by_id: BTreeMap<&str, &OracleMemoryEvent> =
        events.iter().map(|e| (e.op_id.as_str(), e)).collect();
    let mut retired: BTreeSet<&str> = BTreeSet::new();
    for ev in events {
        let mut stack: Vec<&str> = ev.parents.iter().map(String::as_str).collect();
        while let Some(p) = stack.pop() {
            if retired.insert(p) {
                if let Some(parent_ev) = by_id.get(p) {
                    stack.extend(parent_ev.parents.iter().map(String::as_str));
                }
            }
        }
    }
    let heads: Vec<&OracleMemoryEvent> = events
        .iter()
        .filter(|e| !retired.contains(e.op_id.as_str()))
        .collect();
    let winner = heads
        .iter()
        .max_by(|a, b| a.hlc_sort.cmp(&b.hlc_sort).then_with(|| a.op_id.cmp(&b.op_id)))
        .expect("at least one head");
    let bodies: BTreeSet<String> = heads.iter().map(|h| h.body.clone()).collect();
    (winner.body.clone(), bodies)
}

fn new_mem_db() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure_and_init(&conn)?;
    Ok(conn)
}

fn apply_seq(conn: &mut Connection, batches: &[Vec<OpEnvelope>]) -> Result<()> {
    for batch in batches {
        let tx = conn.transaction()?;
        apply_ops_batch_in_tx(&tx, batch)?;
        tx.commit()?;
    }
    Ok(())
}

fn raw_memory_env(
    op_id: &str,
    ms: i64,
    rep: &str,
    id: &str,
    key: &str,
    body: &str,
    base_op_id: &str,
) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: key.into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: format!("desc {body}"),
            body: body.into(),
            base_op_id: base_op_id.into(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: "2026-02-12T00:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    }
}

/// Cluster B P1-03 independent oracle: >64-day duplicate day citation from two replicas + D+70
/// MUST produce identical exact unique `citation_days == 2` across all 6 permutations.
#[test]
fn r7_oracle_p1_03_activation_citation_days_over_64d_is_permutation_invariant() -> Result<()> {
    let mk_cite = |op_id: &str, ms: i64, rep: &str, trace: &str, day: &str, ts: &str| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: trace.into(),
            session_id: None,
            question: "q".into(),
            step: Some(json!({ "kind": "get_batch", "day": day, "keys": ["demo.k"] })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: ts.into(),
        },
    };
    let ops = [
        mk_cite("op_d1", 1000, "rep_a", "tr_1", "2026-01-01", "2026-01-01T10:00:00Z"),
        mk_cite("op_d2", 1001, "rep_b", "tr_2", "2026-01-01", "2026-01-01T12:00:00Z"),
        mk_cite("op_d70", 2000, "rep_a", "tr_3", "2026-03-12", "2026-03-12T10:00:00Z"),
    ];
    let perms = [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]];
    let mut baseline = None;
    for perm in perms {
        let mut conn = new_mem_db()?;
        let batches: Vec<Vec<OpEnvelope>> = perm.iter().map(|&i| vec![ops[i].clone()]).collect();
        apply_seq(&mut conn, &batches)?;
        let row = kernel_store::activation::load_activation_row(&conn, "demo.k")?
            .expect("activation row");
        assert_eq!(row.citation_days, 2, "perm {perm:?} must yield exact 2 unique citation days");
        let dig = compute_control_plane_digests(&conn, false)?;
        if let Some(ref base) = baseline {
            assert_eq!(&dig, base, "perm {perm:?} diverged from baseline");
        } else {
            baseline = Some(dig);
        }
    }
    Ok(())
}

/// Cluster B P1-04 + Feedback non-commutativity + Key/ID drift.
#[test]
fn r7_oracle_p1_04_activation_feedback_and_key_id_drift_are_commutative() -> Result<()> {
    // 1. Key/ID drift: Pulse(target=mem_id) before vs after MemoryUpsert(id=mem_id, key=demo.k)
    let mem_op = raw_memory_env("op_m1", 1000, "rep_a", "mem_id_01", "demo.k", "body", "");
    let cite_by_id = OpEnvelope {
        op_id: "op_c1".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1005, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "tr_id_drift".into(),
            session_id: None,
            question: "q".into(),
            step: Some(json!({ "kind": "get", "key": "mem_id_01" })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-01-10T10:00:00Z".into(),
        },
    };
    let mut c1 = new_mem_db()?;
    apply_seq(&mut c1, &[vec![mem_op.clone()], vec![cite_by_id.clone()]])?;
    let mut c2 = new_mem_db()?;
    apply_seq(&mut c2, &[vec![cite_by_id], vec![mem_op]])?;
    assert_eq!(
        compute_control_plane_digests(&c1, false)?,
        compute_control_plane_digests(&c2, false)?,
        "P->M vs M->P activation key/id drift"
    );

    // 2. Feedback non-commutativity: L -> F1(helpful) -> F2(stale) vs F1 -> F2 -> L
    let loc = OpEnvelope {
        op_id: "op_loc".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "tr_fb".into(),
            session_id: None,
            question: "q".into(),
            step: Some(json!({ "kind": "locate", "hits": ["demo.fb"] })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-01-15T10:00:00Z".into(),
        },
    };
    let f1 = OpEnvelope {
        op_id: "op_f1".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2001, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "tr_fb".into(),
            session_id: None,
            question: "q".into(),
            step: None,
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: "2026-01-15T10:01:00Z".into(),
        },
    };
    let f2 = OpEnvelope {
        op_id: "op_f2".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2002, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "tr_fb".into(),
            session_id: None,
            question: "q".into(),
            step: None,
            outcome: Some("stale".into()),
            notes: None,
            missing_target: None,
            timestamp: "2026-01-15T10:02:00Z".into(),
        },
    };
    let mut cf1 = new_mem_db()?;
    apply_seq(&mut cf1, &[vec![loc.clone()], vec![f1.clone()], vec![f2.clone()]])?;
    let mut cf2 = new_mem_db()?;
    apply_seq(&mut cf2, &[vec![f1], vec![f2], vec![loc]])?;
    assert_eq!(
        compute_control_plane_digests(&cf1, false)?,
        compute_control_plane_digests(&cf2, false)?,
        "L->F1->F2 vs F1->F2->L diverged"
    );
    Ok(())
}

/// Same full-HLC `(ms, log, rep)` LWW tie-break on `memory_edges` (`EdgeAdd` vs `EdgeRemove`).
#[test]
fn r7_oracle_same_full_hlc_edge_add_vs_remove_is_commutative() -> Result<()> {
    let add = OpEnvelope {
        op_id: "op_edge_a".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(3000, 0, "rep_cloned"),
        replica_id: "rep_cloned".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::EdgeAdd {
            src_id: "demo.src".into(),
            kind: EdgeKind::Related,
            dst_id: "demo.dst".into(),
        },
    };
    let rem = OpEnvelope {
        op_id: "op_edge_b".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(3000, 0, "rep_cloned"),
        replica_id: "rep_cloned".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::EdgeRemove {
            src_id: "demo.src".into(),
            kind: EdgeKind::Related,
            dst_id: "demo.dst".into(),
        },
    };
    let mut c1 = new_mem_db()?;
    apply_seq(&mut c1, &[vec![add.clone()], vec![rem.clone()]])?;
    let mut c2 = new_mem_db()?;
    apply_seq(&mut c2, &[vec![rem], vec![add]])?;
    assert_eq!(
        compute_control_plane_digests(&c1, false)?,
        compute_control_plane_digests(&c2, false)?,
        "same full-HLC EdgeAdd vs EdgeRemove diverged"
    );
    Ok(())
}

/// Verify independent DAG oracle + symmetric dual snapshot merge on same-replica concurrent ops.
#[test]
fn r7_oracle_dag_self_check_and_same_replica_concurrent_heads() -> Result<()> {
    let evs = vec![
        OracleMemoryEvent {
            op_id: "op_x".into(),
            hlc_sort: Hlc::new(100, 0, "rep_clone").sort_key(),
            parents: BTreeSet::new(),
            body: "X".into(),
        },
        OracleMemoryEvent {
            op_id: "op_y".into(),
            hlc_sort: Hlc::new(150, 0, "rep_clone").sort_key(),
            parents: BTreeSet::new(),
            body: "Y".into(),
        },
        OracleMemoryEvent {
            op_id: "op_z".into(),
            hlc_sort: Hlc::new(300, 0, "rep_clone").sort_key(),
            parents: ["op_y".to_string()].into_iter().collect(),
            body: "Z".into(),
        },
    ];
    let (winner, bodies) = oracle_memory_surviving_bodies(&evs);
    assert_eq!(winner, "Z");
    assert_eq!(bodies, ["X".to_string(), "Z".to_string()].into_iter().collect());

    let op_x = raw_memory_env("op_x", 100, "rep_clone", "mem_k", "demo.k", "X", "");
    let op_y = raw_memory_env("op_y", 200, "rep_clone", "mem_k", "demo.k", "Y", "");

    let tmp = tempdir()?;
    let store_dir = tmp.path();
    let mut ca = new_mem_db()?;
    apply_seq(&mut ca, &[vec![op_x]])?;
    let ma = SnapshotManager::write_staged_local_snapshot(
        &ca,
        store_dir,
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        1024 * 1024,
    )?;

    let mut cb = new_mem_db()?;
    apply_seq(&mut cb, &[vec![op_y]])?;
    let mb = SnapshotManager::write_staged_local_snapshot(
        &cb,
        store_dir,
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        1024 * 1024,
    )?;

    // Merge S_A into B and S_B into A (WITHOUT external fork flags!)
    let mut m_ab = new_mem_db()?;
    {
        let tx = m_ab.transaction()?;
        SnapshotManager::restore_snapshot_in_tx(&tx, store_dir, None, &ma)?;
        SnapshotManager::merge_snapshot_in_tx(&tx, store_dir, None, &mb)?;
        tx.commit()?;
    }

    let mut m_ba = new_mem_db()?;
    {
        let tx = m_ba.transaction()?;
        SnapshotManager::restore_snapshot_in_tx(&tx, store_dir, None, &mb)?;
        SnapshotManager::merge_snapshot_in_tx(&tx, store_dir, None, &ma)?;
        tx.commit()?;
    }

    assert_eq!(
        compute_control_plane_digests(&m_ab, false)?,
        compute_control_plane_digests(&m_ba, false)?,
        "merge(S_A, S_B) != merge(S_B, S_A)"
    );
    let (body, cj): (String, String) = m_ab.query_row(
        "SELECT body, conflict_branches_json FROM memories WHERE key = 'demo.k'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let branches: Vec<kernel_core::models::MemoryConflictBranch> = serde_json::from_str(&cj)?;
    let mut got_bodies: BTreeSet<String> = [body].into_iter().collect();
    for br in branches {
        got_bodies.insert(br.body);
    }
    assert_eq!(
        got_bodies,
        ["X".to_string(), "Y".to_string()].into_iter().collect(),
        "symmetric dual snapshot merge of concurrent same-replica ops MUST preserve both X and Y"
    );
    Ok(())
}

/// Compaction Equivalence Oracle for Trace Retention Decoupling (`Wave 3`):
/// `L -> prune(recall_traces) -> late F` MUST produce BIT-FOR-BIT identical activation facts
/// and `memory_activation_stats` as `L -> F -> prune(recall_traces)`.
#[test]
fn r7_oracle_trace_retention_decoupled_from_activation_facts() -> Result<()> {
    let old_ts = "2025-01-10T10:00:00Z";
    let late_ts = "2025-01-10T10:05:00Z";
    let loc_op = OpEnvelope {
        op_id: "op_ret_loc".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_736_503_200_000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "trc_expired_act".into(),
            session_id: None,
            question: "old recall".into(),
            step: Some(json!({"kind": "locate", "hits": ["demo.ret_act"]})),
            outcome: Some("helpful".into()),
            notes: None,
            missing_target: None,
            timestamp: old_ts.into(),
        },
    };
    let late_fb = OpEnvelope {
        op_id: "op_ret_fb2".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1_736_503_500_000, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: "trc_expired_act".into(),
            session_id: None,
            question: String::new(),
            step: None,
            outcome: Some("stale".into()),
            notes: Some("late stale feedback after trace TTL prune".into()),
            missing_target: None,
            timestamp: late_ts.into(),
        },
    };

    let dir_a = tempdir()?;
    let dir_b = tempdir()?;
    let sa = kernel_store::Store::open(dir_a.path())?;
    let sb = kernel_store::Store::open(dir_b.path())?;

    let write_seg = |store: &kernel_store::Store, rep: &str, seq: u64, ops: &[OpEnvelope]| -> Result<std::path::PathBuf> {
        let mut raw = String::new();
        for op in ops {
            raw.push_str(&serde_json::to_string(op)?);
            raw.push('\n');
        }
        let zst = kernel_core::limits::zstd_encode_bounded(
            raw.as_bytes(),
            kernel_core::limits::MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES,
            3,
            "test seg",
        )?;
        let hash = &blake3::hash(&zst).to_hex()[..16];
        let dir = store.store_dir().join("ops").join(rep);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{seq:06}-{hash}.seg.zst"));
        std::fs::write(&path, zst)?;
        Ok(path)
    };

    // Store A: L -> compact/prune(90d) -> late F!
    let seg_a_loc = write_seg(&sa, "rep_a", 1, std::slice::from_ref(&loc_op))?;
    sa.ingest_remote_segments(&[seg_a_loc])?;
    let (_, rep_a) = sa.compact_local(90, false)?;
    assert!(rep_a.expired_rows_pruned >= 1);
    let seg_a_fb = write_seg(&sa, "rep_b", 1, std::slice::from_ref(&late_fb))?;
    sa.ingest_remote_segments(&[seg_a_fb])?;

    // Store B: L -> F -> compact/prune(90d)!
    let seg_b_loc = write_seg(&sb, "rep_a", 1, std::slice::from_ref(&loc_op))?;
    let seg_b_fb = write_seg(&sb, "rep_b", 1, std::slice::from_ref(&late_fb))?;
    sb.ingest_remote_segments(&[seg_b_loc, seg_b_fb])?;
    sb.compact_local(90, false)?;

    let da = sa.control_plane_digests(false)?;
    let db = sb.control_plane_digests(false)?;
    for tbl in [
        "memory_activation_stats",
        "activation_citation_days",
        "activation_pulses",
        "activation_trace_targets",
        "activation_trace_feedbacks",
    ] {
        assert_eq!(da[tbl], db[tbl], "retention pruning broke activation parity on '{tbl}'");
    }
    assert!(sa.doctor_verify()?.ok);
    assert!(sb.doctor_verify()?.ok);
    Ok(())
}

/// Timezone UTC normalization & out-of-range validation in `parse_utc_day` (`Wave 3`).
#[test]
fn r7_oracle_parse_utc_day_timezone_normalization_and_validation() -> Result<()> {
    assert_eq!(
        kernel_store::activation::parse_utc_day("2026-02-10T23:30:00-05:00")
            .unwrap()
            .format("%Y-%m-%d")
            .to_string(),
        "2026-02-11"
    );
    assert!(kernel_store::activation::parse_utc_day("not-a-date").is_none());
    assert!(kernel_store::activation::parse_utc_day("1965-01-01").is_none());
    assert!(kernel_store::activation::parse_utc_day("2250-01-01").is_none());

    // Two citations representing the SAME UTC day (2026-02-11) via different offsets MUST dedup to 1 day!
    let mk_cite = |op_id: &str, ms: i64, rep: &str, key: &str, ts: &str| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::RecallTraceUpsert {
            trace_id: format!("trc_{op_id}"),
            session_id: None,
            question: "tz".into(),
            step: Some(json!({"kind": "get_batch", "day": ts, "keys": [key]})),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: "2026-02-11T04:30:00Z".into(),
        },
    };
    let c1 = mk_cite("op_tz_1", 1000, "rep_a", "demo.tz", "2026-02-10T23:30:00-05:00");
    let c2 = mk_cite("op_tz_2", 2000, "rep_b", "demo.tz", "2026-02-11T04:30:00Z");
    let bad = mk_cite("op_tz_bad", 3000, "rep_c", "demo.tz", "invalid-day");
    let mut db = new_mem_db()?;
    apply_seq(&mut db, &[vec![c1, c2, bad]])?;
    let row = kernel_store::activation::load_activation_row(&db, "demo.tz")?.unwrap();
    assert_eq!(row.citation_days, 1);
    assert_eq!(row.last_cited_day, "2026-02-11");
    Ok(())
}

/// Lossless hex BLOB hashing in `replay_guard` (`Wave 3`): distinct invalid-UTF-8 BLOBs MUST NOT collide.
#[test]
fn r7_oracle_replay_guard_lossless_blob_hex_digest() -> Result<()> {
    let c1 = new_mem_db()?;
    let c2 = new_mem_db()?;
    c1.execute(
        "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
         VALUES ('todo', 't1', '', '0000000000000001-00000000-r', 'op1', 'deleted', '', ?1, '2026-02-01T00:00:00Z')",
        rusqlite::params![&[0xffu8, 0x00u8][..]],
    )?;
    c2.execute(
        "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
         VALUES ('todo', 't1', '', '0000000000000001-00000000-r', 'op1', 'deleted', '', ?1, '2026-02-01T00:00:00Z')",
        rusqlite::params![&[0xfeu8, 0x00u8][..]],
    )?;
    let diffs = kernel_store::replay_guard::diff_control_plane_state(&c1, &c2, false)?;
    assert!(
        diffs.iter().any(|d| d.starts_with("entity_tombstones")),
        "distinct non-UTF8 BLOBs MUST produce distinct replay_guard digests, got: {diffs:?}"
    );
    Ok(())
}

/// Same full-HLC `(ms, log, rep)` commutativity across `memory_set_items`, `learnings`,
/// `reflection_proposals`, and `eval_cases` (`Wave 3`).
#[test]
fn r7_oracle_same_full_hlc_set_learning_proposal_and_eval_are_commutative() -> Result<()> {
    let hlc = Hlc::new(4000, 0, "rep_cloned");
    let mk = |op_id: &str, payload: OpPayload| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: hlc.clone(),
        replica_id: "rep_cloned".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    };
    let a_ops = vec![
        mk("op_s1", OpPayload::MemorySetAdd {
            memory_id: "mem_tie".into(),
            field: kernel_core::models::MemorySetField::Tags,
            value: "hot".into(),
        }),
        mk("op_l1", OpPayload::LearningCapture {
            id: "lrn_tie".into(),
            external_dl_id: None,
            timestamp: "2026-02-01T00:00:00Z".into(),
            source_workstream_id: None,
            source_slug: "s".into(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: String::new(),
            summary: "Alpha learning".into(),
            details: "A".into(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        }),
        mk("op_p1", OpPayload::ReflectionProposalUpsert {
            id: "prp_tie".into(),
            kind: "memory_update".into(),
            status: "pending".into(),
            title: "Alpha prop".into(),
            rationale: "RA".into(),
            target_memory_key: "demo.k".into(),
            payload: json!({"v": 1}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: "2026-02-01T00:00:00Z".into(),
        }),
        mk("op_e1", OpPayload::EvalCaseUpsert {
            id: "ev_tie".into(),
            case_id: "case.tie".into(),
            suite: "core".into(),
            case_type: "qa".into(),
            status: "active".into(),
            description: "d".into(),
            question: "q".into(),
            active_answer_id: "a1".into(),
            current_answer: json!({"v": 1}),
            answer_history: json!([]),
            evidence: json!({}),
            diagnostics: json!({}),
            tags: vec![],
            timestamp: "2026-02-01T00:00:00Z".into(),
        }),
    ];
    let b_ops = vec![
        mk("op_s2", OpPayload::MemorySetRemove {
            memory_id: "mem_tie".into(),
            field: kernel_core::models::MemorySetField::Tags,
            value: "hot".into(),
        }),
        mk("op_l2", OpPayload::LearningCapture {
            id: "lrn_tie".into(),
            external_dl_id: None,
            timestamp: "2026-02-01T00:00:00Z".into(),
            source_workstream_id: None,
            source_slug: "s".into(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: String::new(),
            summary: "Beta learning".into(),
            details: "B".into(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        }),
        mk("op_p2", OpPayload::ReflectionProposalUpsert {
            id: "prp_tie".into(),
            kind: "memory_update".into(),
            status: "pending".into(),
            title: "Beta prop".into(),
            rationale: "RB".into(),
            target_memory_key: "demo.k".into(),
            payload: json!({"v": 2}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: "2026-02-01T00:00:00Z".into(),
        }),
        mk("op_e2", OpPayload::EvalCaseUpsert {
            id: "ev_tie".into(),
            case_id: "case.tie".into(),
            suite: "core".into(),
            case_type: "qa".into(),
            status: "active".into(),
            description: "d".into(),
            question: "q".into(),
            active_answer_id: "a1".into(),
            current_answer: json!({"v": 2}),
            answer_history: json!([]),
            evidence: json!({}),
            diagnostics: json!({}),
            tags: vec![],
            timestamp: "2026-02-01T00:00:00Z".into(),
        }),
    ];

    let mut c_ab = new_mem_db()?;
    apply_seq(&mut c_ab, &[a_ops.clone(), b_ops.clone()])?;
    let mut c_ba = new_mem_db()?;
    apply_seq(&mut c_ba, &[b_ops, a_ops])?;
    assert_eq!(
        compute_control_plane_digests(&c_ab, false)?,
        compute_control_plane_digests(&c_ba, false)?,
        "same full-HLC set/learning/proposal/eval diverged across A->B vs B->A"
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn mk_mem_op(
    op_id: &str,
    id: &str,
    key: &str,
    body: &str,
    base_op_id: &str,
    causality: Option<MemoryCausality>,
    ms: i64,
    rep: &str,
) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: format!("Title {op_id}"),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: format!("Desc {op_id}"),
            body: body.into(),
            base_op_id: base_op_id.into(),
            causality,
            pattern_key: String::new(),
            component: String::new(),
            kind: "knowledge".into(),
            stage: String::new(),
            actionability: "reference".into(),
            recurrence_count: 1,
            last_updated_at: "2026-02-01T00:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    }
}

/// Legacy `vv:` causality commutativity, unsupported `MemoryCausality` version guard, `EdgeAdd`
/// raw-target alias commutativity, trace feedback dedup across id+key, oversized recall step
/// truncation, and `hydrate_local_transcript_chunk` outcome classification (`Wave 1-4`).
#[test]
fn r7_oracle_mv_legacy_vv_edge_alias_feedback_dedup_and_hydrate_guards() -> Result<()> {
    // 1. Legacy `vv:rep=hlc` MUST commute in both forward (op1 -> op2) and reverse (op2 -> op1) order!
    let op1 = mk_mem_op("op_vv_1", "mem_vv", "demo.vv", "v1", "", None, 1000, "rep_a");
    let vv_tok = format!("vv:rep_a={}", op1.hlc.sort_key());
    let op2 = mk_mem_op("op_vv_2", "mem_vv", "demo.vv", "v2", &vv_tok, None, 2000, "rep_b");
    let op_keep = mk_mem_op(
        "op_vv_keep",
        "mem_vv",
        "demo.vv",
        "ignored",
        "keep:meta",
        None,
        3000,
        "rep_c",
    );
    let mut db_fwd = new_mem_db()?;
    apply_seq(&mut db_fwd, &[vec![op1.clone(), op2.clone(), op_keep.clone()]])?;
    let mut db_rev = new_mem_db()?;
    apply_seq(&mut db_rev, &[vec![op_keep, op2, op1]])?;
    assert_eq!(
        compute_control_plane_digests(&db_fwd, false)?,
        compute_control_plane_digests(&db_rev, false)?,
        "legacy vv: + keep: ops MUST converge identically in forward and reverse orders"
    );

    // 2. Unsupported MemoryCausality version MUST fail closed; metadata-only empty-heads memory projects cleanly.
    let mut db_err = new_mem_db()?;
    let bad_c = mk_mem_op(
        "op_bad_v",
        "mem_bad",
        "demo.bad",
        "x",
        "",
        Some(MemoryCausality {
            v: 99,
            intent: MemoryContentIntent::ContentUpdate,
            observed_heads: vec![],
        }),
        1000,
        "rep_a",
    );
    let err = apply_seq(&mut db_err, &[vec![bad_c]]).unwrap_err();
    assert!(err.to_string().contains("unsupported MemoryCausality version"));

    let meta_only_new = mk_mem_op(
        "op_meta_empty",
        "mem_meta_only",
        "demo.meta-only",
        "seed",
        "",
        Some(MemoryCausality {
            v: 1,
            intent: MemoryContentIntent::MetadataOnly,
            observed_heads: vec![],
        }),
        1000,
        "rep_a",
    );
    apply_seq(&mut db_err, &[vec![meta_only_new]])?;

    // 3. EdgeAdd raw dst_id MUST produce identical `activation_pulses` & `memory_activation_stats`
    //    whether alias convergence runs BEFORE or AFTER EdgeAdd.
    let m_hi = mk_mem_op("op_m_hi", "mem_z_alias", "demo.edge-alias", "A", "", None, 1000, "rep_a");
    let m_lo = mk_mem_op("op_m_lo", "mem_a_canon", "demo.edge-alias", "B", "", None, 2000, "rep_b");
    let edge = OpEnvelope {
        op_id: "op_edge_alias".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2500, 0, "rep_c"),
        replica_id: "rep_c".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::EdgeAdd {
            src_id: "mem_root".into(),
            kind: kernel_core::models::EdgeKind::LoadNext,
            dst_id: "mem_z_alias".into(),
        },
    };
    let mut ea_db1 = new_mem_db()?;
    apply_seq(&mut ea_db1, &[vec![edge.clone(), m_hi.clone(), m_lo.clone()]])?;
    let mut ea_db2 = new_mem_db()?;
    apply_seq(&mut ea_db2, &[vec![m_hi, m_lo, edge]])?;
    assert_eq!(
        compute_control_plane_digests(&ea_db1, false)?,
        compute_control_plane_digests(&ea_db2, false)?,
        "EdgeAdd raw dst_id MUST commute with alias convergence across activation_pulses & stats"
    );

    // 4. Trace referencing BOTH raw id & key + feedback + >8 KiB step truncation.
    let big_payload = "x".repeat(9000);
    let trc_steps = vec![
        OpEnvelope {
            op_id: "op_trc_big".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(3000, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::RecallTraceUpsert {
                trace_id: "trc_dedup_1".into(),
                session_id: None,
                question: "q".into(),
                step: Some(json!({
                    "kind": "get",
                    "key": "demo.edge-alias",
                    "keys": ["mem_a_canon", "demo.edge-alias"],
                    "blob": big_payload
                })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: "2026-02-02T00:00:00Z".into(),
            },
        },
        OpEnvelope {
            op_id: "op_trc_fb".into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(3100, 0, "rep_b"),
            replica_id: "rep_b".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::RecallTraceUpsert {
                trace_id: "trc_dedup_1".into(),
                session_id: None,
                question: "q".into(),
                step: Some(json!({"kind": "feedback_target", "explicit": false, "target_keys": ["demo.edge-alias"]})),
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: "2026-02-02T01:00:00Z".into(),
            },
        },
    ];
    apply_seq(&mut ea_db1, &[trc_steps.clone()])?;
    let mut rev_steps = trc_steps;
    rev_steps.reverse();
    apply_seq(&mut ea_db2, &[rev_steps])?;
    assert_eq!(
        compute_control_plane_digests(&ea_db1, false)?,
        compute_control_plane_digests(&ea_db2, false)?
    );

    // 5. Hydrate outcome guards: path traversal Err, SkippedMissing, and SkippedPurged via remote_objects.
    let td = tempfile::tempdir()?;
    let store = Store::open(td.path())?;
    assert!(store
        .hydrate_local_transcript_chunk("chk_bad", "../escape.zst", "0000", b"x")
        .is_err());
    assert_eq!(
        store.hydrate_local_transcript_chunk(
            "chk_absent",
            "blobs/transcripts/ses_unknown/chk_absent.zst",
            "0000",
            b"x"
        )?,
        kernel_store::HydrateChunkOutcome::SkippedMissing
    );
    store.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::TranscriptRemoteObjectRecorded {
                session_id: "ses_purged_rem".into(),
                chunk_id: "chk_purged_rem".into(),
                destination_id: "dest_a".into(),
                remote_key: "transcripts/ses_purged_rem/chk_purged_rem.zst".into(),
                blake3_hash: "0123456789abcdef".into(),
                encrypted: false,
                state: Some("uploaded".into()),
                key_fingerprint: None,
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
            OpPayload::TranscriptSessionPurged {
                session_id: "ses_purged_rem".into(),
                timestamp: "2026-02-01T01:00:00Z".into(),
            },
        ],
    )?;
    assert_eq!(
        store.hydrate_local_transcript_chunk(
            "chk_purged_rem",
            "blobs/transcripts/other_path/chk_purged_rem.zst",
            "0123456789abcdef",
            b"x"
        )?,
        kernel_store::HydrateChunkOutcome::SkippedPurged
    );
    Ok(())
}

/// Coverage for activation step/feedback variants, legacy row merge edges, and `P2-06` segment
/// compression budget splitting (`Wave 3-4`).
#[test]
fn r7_oracle_activation_variants_legacy_merge_and_p2_06_segment_split() -> Result<()> {
    use kernel_store::activation::{
        apply_recall_trace_activation, merge_activation_rows, ActivationRow,
        RecallTraceActivationInput,
    };

    let mut conn = new_mem_db()?;
    let tx = conn.transaction()?;
    // Navigate expand (start_ids + returned), explicit true feedback, stale & miss outcomes, and invalid ts/empty keys.
    let t1 = apply_recall_trace_activation(
        &tx,
        &RecallTraceActivationInput {
            op_id: "op_nav_1",
            trace_id: "trc_nav",
            new_step: Some(&json!({
                "kind": "navigate",
                "mode": "expand",
                "start_ids": ["demo.nav-root"],
                "returned": ["demo.nav-child"]
            })),
            new_outcome: Some("miss"),
            timestamp: "2026-02-05T10:00:00Z",
        },
    )?;
    assert!(t1.contains("demo.nav-root"));
    let t2 = apply_recall_trace_activation(
        &tx,
        &RecallTraceActivationInput {
            op_id: "op_exp_fb",
            trace_id: "trc_nav",
            new_step: Some(&json!({
                "kind": "feedback_target",
                "explicit": true,
                "target_keys": ["demo.nav-child"]
            })),
            new_outcome: Some("stale"),
            timestamp: "2026-02-05T12:00:00Z",
        },
    )?;
    assert!(t2.contains("demo.nav-child"));
    let t3 = apply_recall_trace_activation(
        &tx,
        &RecallTraceActivationInput {
            op_id: "op_fb_imp",
            trace_id: "trc_nav",
            new_step: Some(&json!({"kind": "other_step", "key": "demo.nav-child"})),
            new_outcome: Some("helpful"),
            timestamp: "2026-02-05T13:00:00Z",
        },
    )?;
    assert!(t3.contains("demo.nav-child"));
    // Empty/invalid inputs are clean no-ops.
    assert!(apply_recall_trace_activation(
        &tx,
        &RecallTraceActivationInput {
            op_id: "op_bad_ts",
            trace_id: "trc_nav",
            new_step: Some(&json!({"kind": "get", "key": "   "})),
            new_outcome: Some("helpful"),
            timestamp: "not-a-timestamp",
        },
    )?
    .is_empty());
    tx.commit()?;

    // Legacy merge_activation_rows edge paths: empty/invalid last_cited_day, mask==0, >64d jump, older backfill, ev_ms < ref_ms.
    let m_invalid = merge_activation_rows(
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-02-01".into(),
            cited_days_mask: 1,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-02-01T00:00:00Z".into(),
            last_touched_at: "2026-02-01T00:00:00Z".into(),
        },
        ActivationRow {
            citation_days: 2,
            last_cited_day: String::new(),
            cited_days_mask: 0,
            fast_energy: 0.5,
            slow_energy: 0.3,
            ref_ts: "2026-01-20T00:00:00Z".into(),
            last_touched_at: "2026-02-02T00:00:00Z".into(),
        },
    );
    assert_eq!(m_invalid.citation_days, 2);
    assert_eq!(m_invalid.last_touched_at, "2026-02-02T00:00:00Z");

    let m_jump = merge_activation_rows(
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-01-01".into(),
            cited_days_mask: 1,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-06-01T00:00:00Z".into(),
            last_touched_at: "2026-01-01T00:00:00Z".into(),
        },
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-05-01".into(),
            cited_days_mask: 0,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-05-01T00:00:00Z".into(),
            last_touched_at: "2026-05-01T00:00:00Z".into(),
        },
    );
    assert_eq!(m_jump.last_cited_day, "2026-05-01");
    assert_eq!(m_jump.cited_days_mask, 1);

    let m_backfill = merge_activation_rows(
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-02-10".into(),
            cited_days_mask: 1,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-02-10T00:00:00Z".into(),
            last_touched_at: "2026-02-10T00:00:00Z".into(),
        },
        ActivationRow {
            citation_days: 2,
            last_cited_day: "2026-02-10".into(),
            cited_days_mask: 0b101,
            fast_energy: 1.5,
            slow_energy: 0.9,
            ref_ts: "2026-02-08T00:00:00Z".into(),
            last_touched_at: "2026-02-08T00:00:00Z".into(),
        },
    );
    assert_eq!(m_backfill.cited_days_mask, 0b101);

    // P2-06: OpLogManager configured compressed ceiling splits multi-op seal cleanly + empty rescue no-op.
    let td = tempfile::tempdir()?;
    let mut mgr = OpLogManager::open_with_rotation(td.path(), "rep_split".into(), true)?;
    mgr.set_max_sealed_compressed_bytes(64 * 1024);
    assert!(mgr.seal_envelopes_multi(&[])?.is_empty());
    std::fs::remove_file(td.path().join("ops").join("current.wal"))?;
    assert!(mgr.seal_wal_multi()?.is_empty());
    let mut rng_state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut rand_ascii = |len: usize| -> String {
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            rng_state = rng_state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let b = b'!' + ((rng_state >> 33) % 90) as u8;
            s.push(b as char);
        }
        s
    };
    let ops: Vec<OpEnvelope> = (0..4)
        .map(|i| {
            mk_mem_op(
                &format!("op_split_{i}"),
                &format!("mem_split_{i}"),
                &format!("demo.split.{i}"),
                &rand_ascii(40 * 1024),
                "",
                None,
                1000 + i as i64,
                "rep_split",
            )
        })
        .collect();
    let sealed = mgr.seal_envelopes_multi(&ops)?;
    assert!(
        sealed.len() >= 2,
        "64 KiB compressed ceiling MUST split ~160 KiB incompressible batch into >=2 segments, got {}",
        sealed.len()
    );
    for p in &sealed {
        assert!(
            std::fs::metadata(p)?.len() <= 64 * 1024,
            "sealed segment {:?} exceeded configured 64 KiB cap",
            p
        );
    }

    // Oversized single OpPayload rejected pre-sanitization (`validate_payload_fits_segment_budget`).
    let huge_payload = OpPayload::DailyNoteUpsert {
        date: "2026-02-01".into(),
        headline: "huge".into(),
        summary: "a".repeat(kernel_core::limits::MAX_DECOMPRESSED_OPLOG_SEGMENT_BYTES + 16),
        user_notes: String::new(),
        highlights: vec![],
        tags: vec![],
        timestamp: "2026-02-01T00:00:00Z".into(),
    };
    assert!(OpLogManager::validate_payload_fits_segment_budget(&huge_payload).is_err());

    // validate_envelopes_fit_segment_budget: oversized raw fails; compressible near-ceiling passes.
    let huge_env = OpEnvelope {
        op_id: "op_huge_raw".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(5000, 0, "rep_split"),
        replica_id: "rep_split".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: huge_payload,
    };
    assert!(OpLogManager::validate_envelopes_fit_segment_budget(&[huge_env]).is_err());
    let compressible_env = OpEnvelope {
        op_id: "op_near_cap".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(5001, 0, "rep_split"),
        replica_id: "rep_split".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-02-01".into(),
            headline: "comp".into(),
            summary: "a".repeat(
                kernel_core::limits::MAX_SEALED_OPLOG_SEGMENT_COMPRESSED_BYTES - 1024,
            ),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-02-01T00:00:00Z".into(),
        },
    };
    OpLogManager::validate_envelopes_fit_segment_budget(&[compressible_env])?;

    // Empty seal.state.json replica_id fails closed; empty append_batch is a no-op.
    mgr.append_batch(&[])?;
    std::fs::write(
        td.path().join("ops").join("seal.state.json"),
        r#"{"replica_id":"","last_sealed_seq":0,"last_sealed_op_id":null}"#,
    )?;
    assert!(mgr.seal_envelopes_multi(&ops[..1]).is_err());
    Ok(())
}

/// Additional pure boundary checks for legacy activation fallback, recall step cap (>64 steps),
/// proposal tombstone overlay, receipt fallback lookups, and manifest load validation (`Wave 3-4`).
#[test]
fn r7_oracle_activation_fallback_receipt_alias_recall_cap_and_manifest_guards() -> Result<()> {
    use kernel_store::activation::{
        compute_activation_score, merge_activation_rows, upsert_activation_pulses, ActivationRow,
    };

    // 1. compute_activation_score bad ref_ts + upsert_activation_pulses actor tiers.
    assert_eq!(compute_activation_score(1.0, 1.0, "not-a-ts", 10_000), 0.0);
    assert_eq!(upsert_activation_pulses("importer", "cli", &json!({})), (0.0, 0.15));
    assert_eq!(upsert_activation_pulses("dream", "daemon", &json!({})), (0.25, 0.25));

    // 2. merge_activation_rows: empty base ref_ts & last_cited_day + older ev_ms < ref_ms + diff < 64.
    let m_empty_base = merge_activation_rows(
        ActivationRow {
            citation_days: 0,
            last_cited_day: String::new(),
            cited_days_mask: 0,
            fast_energy: 0.0,
            slow_energy: 0.0,
            ref_ts: String::new(),
            last_touched_at: "2026-02-20T00:00:00Z".into(),
        },
        ActivationRow {
            citation_days: 2,
            last_cited_day: "2026-02-15".into(),
            cited_days_mask: 0b101,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-02-15T00:00:00Z".into(),
            last_touched_at: "2026-02-15T00:00:00Z".into(),
        },
    );
    assert_eq!(m_empty_base.last_cited_day, "2026-02-15");
    assert_eq!(m_empty_base.cited_days_mask, 0b101);

    let m_advance = merge_activation_rows(
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-02-05".into(),
            cited_days_mask: 1,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-02-12T00:00:00Z".into(),
            last_touched_at: "2026-02-05T00:00:00Z".into(),
        },
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-02-10".into(),
            cited_days_mask: 1,
            fast_energy: 1.0,
            slow_energy: 0.6,
            ref_ts: "2026-02-10T00:00:00Z".into(),
            last_touched_at: "2026-02-10T00:00:00Z".into(),
        },
    );
    assert_eq!(m_advance.last_cited_day, "2026-02-10");
    assert_eq!(m_advance.cited_days_mask, (1u64 << 5) | 1u64);

    // 3. Recall trace > 64 steps triggers deterministic MAX_RECALL_TRACE_STEPS truncation + nested arrays.
    let mut db = new_mem_db()?;
    let many_steps: Vec<OpEnvelope> = (0..70)
        .map(|i| OpEnvelope {
            op_id: format!("op_cap_{i:03}"),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(10_000 + i as i64, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: "personal".into(),
            actor: ActorRef::default(),
            payload: OpPayload::RecallTraceUpsert {
                trace_id: "trc_cap_70".into(),
                session_id: Some("ses_cap".into()),
                question: "cap test".into(),
                step: Some(json!({
                    "kind": "locate",
                    "ts": format!("2026-02-01T00:{:02}:{:02}Z", i / 60, i % 60),
                    "arr": [{"b": 2, "a": i}]
                })),
                outcome: Some("pending".into()),
                notes: None,
                missing_target: None,
                timestamp: format!("2026-02-01T00:{:02}:{:02}Z", i / 60, i % 60),
            },
        })
        .collect();
    apply_seq(&mut db, &[many_steps])?;
    let steps_json: String = db.query_row(
        "SELECT steps_json FROM recall_traces WHERE trace_id = 'trc_cap_70'",
        [],
        |r| r.get(0),
    )?;
    let parsed_steps: Vec<serde_json::Value> = serde_json::from_str(&steps_json)?;
    assert_eq!(parsed_steps.len(), kernel_store::apply::MAX_RECALL_TRACE_STEPS);

    // 4. Proposal resolved tombstone overlaid on late out-of-order ReflectionProposalUpsert.
    let prop_resolve = OpEnvelope {
        op_id: "op_prp_res".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(20_000, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::ReflectionProposalResolve {
            id: "prp_late_1".into(),
            status: "rejected".into(),
            timestamp: "2026-02-02T00:00:00Z".into(),
        },
    };
    let prop_late = OpEnvelope {
        op_id: "op_prp_up".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(15_000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::ReflectionProposalUpsert {
            id: "prp_late_1".into(),
            kind: "memory_update".into(),
            status: "pending".into(),
            title: "Late".into(),
            rationale: "R".into(),
            target_memory_key: "demo.k".into(),
            payload: json!({}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: "2026-02-01T00:00:00Z".into(),
        },
    };
    apply_seq(&mut db, &[vec![prop_resolve, prop_late]])?;
    let eff_status: String = db.query_row(
        "SELECT status FROM reflection_proposals WHERE id = 'prp_late_1'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(eff_status, "rejected");

    // 5. CommitOutcome receipt slug/uri fallback when colliding IDs converge onto existing canonical ID.
    let td = tempdir()?;
    let store = Store::open(td.path())?;
    store.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_aaa_canon".into(),
                slug: "shared-slug".into(),
                title: "First".into(),
                status: "active".into(),
                goal: "g".into(),
                current_state: "s".into(),
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                cautions: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
            OpPayload::RecipeUpsert {
                id: "rcp_aaa_canon".into(),
                uri: "recipe://shared/alias-test".into(),
                title: "First R".into(),
                description: "d".into(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "draft".into(),
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
        ],
    )?;
    let out = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::WorkstreamUpsert {
                id: "ws_zzz_alias".into(),
                slug: "shared-slug".into(),
                title: "Second".into(),
                status: "active".into(),
                goal: "g2".into(),
                current_state: "s2".into(),
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                cautions: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-02-01T00:01:00Z".into(),
            },
            OpPayload::RecipeUpsert {
                id: "rcp_zzz_alias".into(),
                uri: "recipe://shared/alias-test".into(),
                title: "Second R".into(),
                description: "d2".into(),
                tier: "sql_view".into(),
                version: 2,
                body: "SELECT 2".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "draft".into(),
                timestamp: "2026-02-01T00:01:00Z".into(),
            },
        ],
    )?;
    assert_eq!(out.workstreams["ws_zzz_alias"].id, "ws_aaa_canon");
    assert_eq!(out.recipe_records["rcp_zzz_alias"].id, "rcp_aaa_canon");

    // 5a-2. CommitOutcome transactional AssetRecord receipts (direct, URI-collision alias, and deleted suppression).
    let asset_seed = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![OpPayload::AssetUpsert {
            id: "ast_aaa_canon".into(),
            uri: "data://shared/demo/receipt_test".into(),
            title: "First Asset".into(),
            description: "d1".into(),
            kind: "parquet".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: "a".repeat(64),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 128,
            object_count: 1,
            etag: String::new(),
            schema: json!([]),
            descriptor: kernel_core::models::AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec!["demo".into()],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: "2026-02-01T00:00:00Z".into(),
        }],
    )?;
    let seeded_rec = asset_seed
        .asset_record("ast_aaa_canon")
        .expect("direct asset_record receipt by id");
    assert_eq!(seeded_rec.id, "ast_aaa_canon");
    assert_eq!(seeded_rec.title, "First Asset");
    assert_eq!(
        asset_seed
            .asset_record("data://shared/demo/receipt_test")
            .expect("direct asset_record receipt by uri")
            .revision,
        seeded_rec.revision
    );

    let asset_alias_out = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![OpPayload::AssetUpsert {
            id: "ast_zzz_alias".into(),
            uri: "data://shared/demo/receipt_test".into(),
            title: "Merged Asset".into(),
            description: "d2".into(),
            kind: "parquet".into(),
            storage_mode: "managed".into(),
            source_url: String::new(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: "b".repeat(64),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 256,
            object_count: 1,
            etag: String::new(),
            schema: json!([]),
            descriptor: kernel_core::models::AssetDescriptor::default(),
            current_version: "v2".into(),
            tags: vec!["demo".into()],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: "verified".into(),
            timestamp: "2026-02-01T00:02:00Z".into(),
        }],
    )?;
    assert_eq!(
        asset_alias_out
            .asset_record("ast_zzz_alias")
            .expect("aliased asset receipt")
            .id,
        "ast_aaa_canon"
    );
    assert_eq!(
        asset_alias_out.asset_records["data://shared/demo/receipt_test"].title,
        "Merged Asset"
    );
    assert_ne!(
        asset_alias_out.asset_records["ast_aaa_canon"].revision,
        seeded_rec.revision
    );

    // Same-batch AssetUpsert + AssetDelete must not emit a phantom active AssetRecord receipt.
    let asset_del_out = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::AssetUpsert {
                id: "ast_ephemeral".into(),
                uri: "data://shared/demo/ephemeral_receipt".into(),
                title: "Temp".into(),
                description: String::new(),
                kind: "parquet".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/octet-stream".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!([]),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T00:03:00Z".into(),
            },
            OpPayload::AssetDelete {
                id: "ast_ephemeral".into(),
                timestamp: "2026-02-01T00:03:01Z".into(),
            },
        ],
    )?;
    assert!(asset_del_out.asset_record("ast_ephemeral").is_none());

    // Moving + deleting asset A while asset B takes over A's old URI in the same batch must
    // NEVER map deleted asset A's ID to unrelated asset B.
    let asset_uri_reuse_out = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::AssetUpsert {
                id: "ast_reuse_a".into(),
                uri: "data://shared/demo/uri_u".into(),
                title: "A on U".into(),
                description: String::new(),
                kind: "parquet".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/octet-stream".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!([]),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T00:04:00Z".into(),
            },
            OpPayload::AssetUpsert {
                id: "ast_reuse_a".into(),
                uri: "data://shared/demo/uri_v".into(),
                title: "A moved to V".into(),
                description: String::new(),
                kind: "parquet".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/octet-stream".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!([]),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v2".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T00:04:01Z".into(),
            },
            OpPayload::AssetUpsert {
                id: "ast_reuse_b".into(),
                uri: "data://shared/demo/uri_u".into(),
                title: "B claims U".into(),
                description: String::new(),
                kind: "parquet".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "application/octet-stream".into(),
                byte_size: 0,
                object_count: 0,
                etag: String::new(),
                schema: json!([]),
                descriptor: kernel_core::models::AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-01T00:04:02Z".into(),
            },
            OpPayload::AssetDelete {
                id: "ast_reuse_a".into(),
                timestamp: "2026-02-01T00:04:03Z".into(),
            },
        ],
    )?;
    assert!(asset_uri_reuse_out.asset_record("ast_reuse_a").is_none());
    assert_eq!(
        asset_uri_reuse_out
            .asset_record("ast_reuse_b")
            .expect("B receipt present")
            .uri,
        "data://shared/demo/uri_u"
    );
    assert_eq!(
        asset_uri_reuse_out
            .asset_record("data://shared/demo/uri_u")
            .expect("URI U maps strictly to B")
            .id,
        "ast_reuse_b"
    );

    // 5b. CommitOutcome receipts for DailyNote, Todo, EvalCase + post-commit WAL auto-seal warning.
    let out_more = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::DailyNoteUpsert {
                date: "2026-02-01".into(),
                headline: "H".into(),
                summary: "S".into(),
                user_notes: "U".into(),
                highlights: vec![],
                tags: vec![],
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
            OpPayload::TodoUpsert {
                id: "tod_rcpt_1".into(),
                workstream_id: None,
                title: "T".into(),
                description: "D".into(),
                status: "next".into(),
                priority: 1,
                due_at: None,
                source: "manual".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
            OpPayload::EvalCaseUpsert {
                id: "ev_rcpt_1".into(),
                case_id: "case.rcpt".into(),
                suite: "core".into(),
                case_type: "qa".into(),
                status: "active".into(),
                description: "d".into(),
                question: "q".into(),
                active_answer_id: "a1".into(),
                current_answer: json!({}),
                answer_history: json!([]),
                evidence: json!({}),
                diagnostics: json!({}),
                tags: vec![],
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
        ],
    )?;
    assert!(out_more.daily_notes.contains_key("2026-02-01"));
    assert!(out_more.todos.contains_key("tod_rcpt_1"));
    assert!(out_more.eval_cases.contains_key("case.rcpt"));

    // Post-commit WAL auto-seal failure emits maintenance warning without failing durable commit.
    std::fs::write(td.path().join("config.toml"), "wal_seal_ops = 1\n")?;
    std::fs::write(
        store.store_dir().join("ops").join("seal.state.json"),
        r#"{"replica_id":"","last_sealed_seq":0,"last_sealed_op_id":null}"#,
    )?;
    let out_warn = store.commit_ops_with_outcome(
        ActorRef::default(),
        Some("personal"),
        vec![OpPayload::DailyNoteUpsert {
            date: "2026-02-02".into(),
            headline: "H2".into(),
            summary: "S2".into(),
            user_notes: "U2".into(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-02-02T00:00:00Z".into(),
        }],
    )?;
    assert!(out_warn
        .maintenance_warnings
        .iter()
        .any(|w| w.contains("wal_auto_seal_failed")));

    // PurgeFilePlan::execute tolerates non-NotFound unlink error (e.g., removing a directory).
    let non_empty_dir = td.path().join("purge_dir_err");
    std::fs::create_dir_all(&non_empty_dir)?;
    std::fs::write(non_empty_dir.join("keep"), b"1")?;
    kernel_store::apply::PurgeFilePlan {
        files: vec![non_empty_dir.clone()],
        dirs: vec![non_empty_dir],
        ..Default::default()
    }
    .execute();

    // 6. SnapshotManager::load_latest_local_manifest / activate / gc error guards.
    let empty_td = tempdir()?;
    assert_eq!(
        SnapshotManager::gc_old_local_snapshots_with_warnings(empty_td.path(), "snap_none")?,
        (0, Vec::new())
    );
    assert!(SnapshotManager::activate_local_snapshot(empty_td.path(), "snap_missing").is_err());
    let snap_dir = store.store_dir().join("snapshots");
    std::fs::create_dir_all(snap_dir.join("manifests"))?;
    assert!(SnapshotManager::gc_old_local_snapshots_with_warnings(
        store.store_dir(),
        "snap_missing"
    )
    .is_err());
    std::fs::write(snap_dir.join("latest.json"), r#"{"snapshot_id":"snap_missing"}"#)?;
    assert!(SnapshotManager::load_latest_local_manifest(store.store_dir()).is_err());
    std::fs::write(
        snap_dir.join("manifests").join("snap_mismatch.json"),
        serde_json::json!({
            "snapshot_id": "snap_other",
            "format_v": kernel_store::SNAPSHOT_FORMAT_VERSION,
            "created_at": "2026-02-01T00:00:00Z",
            "covered_frontier": {},
            "covered_segment_names": [],
            "max_hlc": null,
            "chunks": [],
            "table_counts": {}
        })
        .to_string(),
    )?;
    std::fs::write(snap_dir.join("latest.json"), r#"{"snapshot_id":"snap_mismatch"}"#)?;
    assert!(SnapshotManager::load_latest_local_manifest(store.store_dir()).is_err());
    std::fs::write(snap_dir.join("latest.json"), "{corrupt")?;
    assert!(SnapshotManager::load_latest_local_manifest(store.store_dir()).is_err());

    // 7. Reopen with valid index.db + corrupt latest.json fails shadow rebuild cleanly;
    //    overwriting index.db with non-SQLite bytes triggers clean rebuild.
    drop(store);
    assert!(Store::open(td.path()).is_err());
    std::fs::remove_file(snap_dir.join("latest.json"))?;
    let idx_path = td.path().join("cache").join("index.db");
    std::fs::write(&idx_path, b"not-a-valid-sqlite-database")?;
    let reopened = Store::open(td.path())?;
    assert!(reopened.get_daily_note("2026-02-01")?.is_some());

    // 8. Ingesting into a purged session skips cleanly (`is_purged` branch),
    //    and disabling transcripts in config.toml skips preflight (`check_transcript_ingest_skip`),
    //    and self-redirect ScopeMerged is a clean no-op.
    reopened.commit_ops(
        ActorRef::default(),
        Some("personal"),
        vec![
            OpPayload::TranscriptSessionPurged {
                session_id: "ses_ing_purged".into(),
                timestamp: "2026-02-01T00:00:00Z".into(),
            },
            OpPayload::ScopeMerged {
                from_scope: "personal".into(),
                to_scope: "personal".into(),
                timestamp: "2026-02-01T00:00:01Z".into(),
            },
        ],
    )?;
    let log_file = td.path().join("sample_session.jsonl");
    std::fs::write(
        &log_file,
        "{\"type\":\"user\",\"timestamp\":\"2026-02-01T00:05:00Z\",\"message\":{\"role\":\"user\",\"content\":\"hello demo\"}}\n",
    )?;
    let rep_purged = reopened.ingest_transcript_file(kernel_store::TranscriptIngestInput {
        source_path: &log_file,
        host_hint: "claude",
        session_id_override: Some("ses_ing_purged"),
        workstream_id: None,
        cwd: "/workspace/demo-lab",
        repo_root: "/workspace/demo-lab",
        actor: ActorRef::default(),
    })?;
    assert!(rep_purged.skipped);
    assert!(rep_purged.skip_reason.contains("purged"));

    std::fs::write(td.path().join("config.toml"), "[transcripts]\nenabled = false\n")?;
    let rep_disabled = reopened.ingest_transcript_file(kernel_store::TranscriptIngestInput {
        source_path: &log_file,
        host_hint: "claude",
        session_id_override: Some("ses_ing_off"),
        workstream_id: None,
        cwd: "/workspace/demo-lab",
        repo_root: "/workspace/demo-lab",
        actor: ActorRef::default(),
    })?;
    assert!(rep_disabled.skipped);
    assert!(rep_disabled.skip_reason.contains("disabled"));
    Ok(())
}
