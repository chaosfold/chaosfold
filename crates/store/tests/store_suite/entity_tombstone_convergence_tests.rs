use crate::convergence_harness::{
    assert_all_permutations_converge, assert_three_replica_snapshot_semilattice,
};
use chrono::{Duration, Utc};
use kernel_core::branding::OPLOG_SCHEMA_VERSION;
use kernel_core::hlc::Hlc;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::schema::configure_and_init;
use kernel_store::{SnapshotManager, Store, MAX_RAW_CHUNK_BYTES};
use rusqlite::{params, Connection};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;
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
        actor: ActorRef::default(),
        payload,
    }
}

fn mk_ws_upsert(op_id: &str, ms: i64, rep: &str, id: &str, slug: &str, title: &str, ts: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        OpPayload::WorkstreamUpsert {
            id: id.into(),
            slug: slug.into(),
            title: title.into(),
            status: "active".into(),
            goal: "demo-lab tombstone verification".into(),
            current_state: "running".into(),
            cautions: vec![],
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
    )
}

fn mk_ws_ref(op_id: &str, ms: i64, rep: &str, ref_id: &str, ws_id: &str, name: &str, body: &str, ts: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        OpPayload::WorkstreamAddRef {
            ref_id: ref_id.into(),
            workstream_id: ws_id.into(),
            name: name.into(),
            description: "ref desc".into(),
            kind: "reference".into(),
            content_md: body.into(),
            metadata: json!({}),
            timestamp: ts.into(),
        },
    )
}

fn mk_asset_upsert(op_id: &str, ms: i64, rep: &str, id: &str, uri: &str, title: &str, ts: &str) -> OpEnvelope {
    mk_op(
        op_id,
        ms,
        rep,
        OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: "service_metrics".into(),
            kind: "structured_dataset".into(),
            storage_mode: "managed".into(),
            source_url: "https://example.com/metrics.parquet".into(),
            mount_name: "managed_local".into(),
            remote_prefix: String::new(),
            local_blob_sha256: "deadbeef".into(),
            mime_type: "application/vnd.apache.parquet".into(),
            byte_size: 128,
            object_count: 1,
            etag: format!("etag-{op_id}"),
            schema: json!({}),
            descriptor: AssetDescriptor::default(),
            current_version: "v1".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({"versions": []}),
            verification_status: "verified".into(),
            timestamp: ts.into(),
        },
    )
}

#[test]
fn t01_delete_create_commutativity_fts_no_resurrection_and_natural_key_reuse() {
    let ops = vec![
        mk_ws_upsert("op_w1", 1000, "rep_a", "ws_t01", "reusable-slug", "Old SentinelWS", "2026-02-01T10:00:00Z"),
        mk_op("op_wd", 2000, "rep_b", OpPayload::WorkstreamDelete { id: "ws_t01".into(), timestamp: "2026-02-01T10:05:00Z".into() }),
        mk_op("op_t1", 1000, "rep_a", OpPayload::TodoUpsert {
            id: "tod_t01".into(),
            workstream_id: Some("ws_t01".into()),
            title: "Old Todo".into(),
            description: String::new(),
            status: "open".into(),
            priority: 1,
            due_at: None,
            source: "manual".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: "2026-02-01T10:00:00Z".into(),
        }),
        mk_op("op_td", 2000, "rep_b", OpPayload::TodoDelete { id: "tod_t01".into(), timestamp: "2026-02-01T10:05:00Z".into() }),
        mk_asset_upsert("op_a1", 1000, "rep_a", "ast_t01", "data://shared/t01/reusable", "Old Asset", "2026-02-01T10:00:00Z"),
        mk_op("op_ad", 2000, "rep_b", OpPayload::AssetDelete { id: "ast_t01".into(), timestamp: "2026-02-01T10:05:00Z".into() }),
    ];
    let baseline = assert_all_permutations_converge("T01-create-delete", &ops[0..2]);
    let _ = assert_all_permutations_converge("T01-todo", &ops[2..4]);
    let _ = assert_all_permutations_converge("T01-asset", &ops[4..6]);
    let full = assert_three_replica_snapshot_semilattice("T01-3rep", &ops[0..2], &ops[2..4], &ops[4..6]);

    // Live tables & FTS must be empty; tombstones must exist
    for tbl in ["workstreams", "todos", "assets", "workstreams_fts"] {
        let cnt: i64 = full.query_row(&format!("SELECT COUNT(*) FROM {tbl}"), [], |r| r.get(0)).unwrap();
        assert_eq!(cnt, 0, "{tbl} must have 0 live/FTS rows after delete");
    }
    let fts_hits: i64 = baseline
        .query_row("SELECT COUNT(*) FROM workstreams_fts WHERE workstreams_fts MATCH 'sentinelws'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fts_hits, 0);

    // Reusing the deleted slug & URI with a BRAND NEW entity ID must succeed cleanly without tombstone collision!
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_ws_upsert("x", 0, "r", "ws_old", "reusable-slug", "Old", "2026-02-01T10:00:00Z").payload,
                OpPayload::WorkstreamDelete { id: "ws_old".into(), timestamp: "2026-02-01T10:05:00Z".into() },
                mk_ws_upsert("y", 0, "r", "ws_new", "reusable-slug", "Fresh Reuse", "2026-02-01T10:10:00Z").payload,
                mk_asset_upsert("a", 0, "r", "ast_old", "data://shared/t01/reusable", "Old", "2026-02-01T10:00:00Z").payload,
                OpPayload::AssetDelete { id: "ast_old".into(), timestamp: "2026-02-01T10:05:00Z".into() },
                mk_asset_upsert("b", 0, "r", "ast_new", "data://shared/t01/reusable", "Fresh Asset", "2026-02-01T10:10:00Z").payload,
            ],
        )
        .unwrap();
    assert_eq!(store.get_workstream_by_id_or_slug("reusable-slug").unwrap().unwrap().id, "ws_new");
    assert_eq!(store.get_asset("data://shared/t01/reusable").unwrap().unwrap().id, "ast_new");
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn t02_aged_offline_replica_merge_never_resurrects_deleted_entities_after_compaction() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    let old_200d = (Utc::now() - Duration::days(200)).to_rfc3339();
    let old_199d = (Utc::now() - Duration::days(199)).to_rfc3339();

    // Seed shared ancient entity on BOTH replicas via identical older-HLC segment
    let create_ops = vec![
        mk_ws_upsert("op_t02_w", 1000, "rep_seed", "ws_t02", "t02-slug", "ZombieCandidate", &old_200d),
        mk_asset_upsert("op_t02_a", 1001, "rep_seed", "ast_t02", "data://shared/t02/zombie", "ZombieAsset", &old_200d),
    ];
    for s in [&store_a, &store_b] {
        let mut mgr = kernel_store::OpLogManager::open(s.store_dir(), "rep_seed".into()).unwrap();
        let segs = mgr.seal_envelopes_multi(&create_ops).unwrap();
        s.ingest_remote_segments(&segs).unwrap();
    }

    // Replica A deletes both entities 199 days ago and runs 90d retention compaction
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamDelete { id: "ws_t02".into(), timestamp: old_199d.clone() },
                OpPayload::AssetDelete { id: "ast_t02".into(), timestamp: old_199d },
            ],
        )
        .unwrap();
    let (man_a, _) = store_a.compact_local(90, true).unwrap();
    let (man_b, _) = store_b.compact_local(90, true).unwrap();

    let read_chunks = |s: &Store, m: &kernel_store::SnapshotManifest| -> Vec<(String, Vec<u8>)> {
        m.chunks
            .iter()
            .map(|c| (c.blake3_hash.clone(), fs::read(SnapshotManager::chunk_path(s.store_dir(), &c.blake3_hash)).unwrap()))
            .collect()
    };
    let chunks_a = read_chunks(&store_a, &man_a);
    let chunks_b = read_chunks(&store_b, &man_b);

    // Merge BOTH ways: A merges stale B, and stale B merges A
    store_a.merge_remote_snapshot(&man_b, &chunks_b, &man_a, false).unwrap();
    store_b.merge_remote_snapshot(&man_a, &chunks_a, &man_b, false).unwrap();

    for s in [&store_a, &store_b] {
        assert!(s.get_workstream_by_id_or_slug("ws_t02").unwrap().is_none());
        assert!(s.get_asset("ast_t02").unwrap().is_none());
        assert!(s.doctor_verify().unwrap().ok);
    }
    assert!(store_a.diff_control_plane_with(&store_b, false).unwrap().is_empty());
}

#[test]
fn t03_workstream_refs_out_of_order_and_lifecycle_gating_across_delete_and_recreate() {
    // 1. Lifecycle gating across all permutations:
    //    WS Create(10) + Ref R1(12) -> WS Delete(20) -> WS Recreate(30) + Ref R2(32)
    let ops = vec![
        mk_ws_upsert("op_c1", 1000, "rep_a", "ws_life", "life-ws", "V1", "2026-02-01T10:00:00Z"),
        mk_ws_ref("op_r1", 1200, "rep_a", "ref_old", "ws_life", "stale.md", "StaleZombieRefToken", "2026-02-01T10:01:00Z"),
        mk_op("op_d1", 2000, "rep_b", OpPayload::WorkstreamDelete { id: "ws_life".into(), timestamp: "2026-02-01T10:02:00Z".into() }),
        mk_ws_upsert("op_c2", 3000, "rep_c", "ws_life", "life-ws", "V2 Reborn", "2026-02-01T10:03:00Z"),
        mk_ws_ref("op_r2", 3200, "rep_c", "ref_new", "ws_life", "fresh.md", "FreshRebornRefToken", "2026-02-01T10:04:00Z"),
    ];
    let baseline = assert_all_permutations_converge("T03-ws-ref-lifecycle", &ops);
    let ref_names: Vec<String> = {
        let mut stmt = baseline.prepare("SELECT name FROM workstream_refs WHERE workstream_id = 'ws_life' ORDER BY name").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    assert_eq!(ref_names, vec!["fresh.md".to_string()]);
    let stale_fts: i64 = baseline
        .query_row("SELECT COUNT(*) FROM workstream_refs_fts WHERE workstream_refs_fts MATCH 'stalezombiereftoken'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stale_fts, 0);
    let fresh_fts: i64 = baseline
        .query_row("SELECT COUNT(*) FROM workstream_refs_fts WHERE workstream_refs_fts MATCH 'freshrebornreftoken'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(fresh_fts, 1);

    assert_three_replica_snapshot_semilattice("T03-3rep", &ops[0..2], &ops[2..3], &ops[3..5]);

    // 2. Out-of-order ref arriving BEFORE parent workstream: stored without FK error, hidden from
    //    `list_workstream_refs` until parent arrives, then visible!
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_ref("r", 0, "rep", "ref_early", "ws_late_parent", "early.md", "Early", "2026-02-01T10:00:00Z").payload],
        )
        .unwrap();
    assert!(store.list_workstream_refs("ws_late_parent").unwrap().is_empty());
    assert!(store.get_workstream_ref("ws_late_parent", "early.md").unwrap().is_none());
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_upsert("w", 0, "rep", "ws_late_parent", "late-parent", "Arrived", "2026-02-01T10:01:00Z").payload],
        )
        .unwrap();
    assert_eq!(store.list_workstream_refs("ws_late_parent").unwrap().len(), 1);
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn t04_stage_activate_precondition_prune_plan_never_deletes_concurrently_mutated_rows() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old_10d = (Utc::now() - Duration::days(12)).to_rfc3339();
    let old_9d = (Utc::now() - Duration::days(9)).to_rfc3339();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                // Codex B02-7 exact case: expired UNRESOLVED inbox learning preserved in staged snapshot
                OpPayload::LearningCapture {
                    id: "lrn_t04_inbox_to_promoted".into(),
                    external_dl_id: None,
                    timestamp: old_10d.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "obs".into(),
                    pattern_key: String::new(),
                    summary: "Inbox promoted during upload".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                // Planned for pruning at stage time
                OpPayload::LearningCapture {
                    id: "lrn_t04_pruned".into(),
                    external_dl_id: None,
                    timestamp: old_10d.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "obs".into(),
                    pattern_key: String::new(),
                    summary: "Already dismissed before stage".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "dismissed".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_t04_prune".into(),
                    session_id: None,
                    question: "old helpful".into(),
                    step: None,
                    outcome: Some("helpful".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: old_10d.clone(),
                },
            ],
        )
        .unwrap();

    // Stage snapshot with 10-day retention planning to prune ONLY `lrn_t04_pruned` and `trc_t04_prune`
    // (leaving `old_9d` newer than the 10-day cutoff).
    let staged = store.stage_local_snapshot(10).unwrap();
    assert_eq!(staged.prune_plan.learnings.len(), 1);
    assert_eq!(staged.prune_plan.learnings[0].id, "lrn_t04_pruned");
    assert_eq!(staged.prune_plan.recall_traces.len(), 1);

    // Concurrent mutations during remote upload window:
    // 1. Codex B02-7: resolve `lrn_t04_inbox_to_promoted` -> `promoted` (original timestamp still >10d old!)
    // 2. Insert a brand-new `trc_t04_late` with an old timestamp
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningUpdateStatus {
                    id: "lrn_t04_inbox_to_promoted".into(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["mem_x".into()],
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_t04_late".into(),
                    session_id: None,
                    question: "arrived during upload".into(),
                    step: None,
                    outcome: Some("helpful".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: old_9d,
                },
            ],
        )
        .unwrap();

    store.activate_staged_snapshot(&staged).unwrap();

    // Planned rows pruned; `lrn_t04_inbox_to_promoted` (promoted during upload) and `trc_t04_late` MUST survive with 100% doctor parity!
    assert!(store.get_learning("lrn_t04_pruned").unwrap().is_none());
    assert_eq!(
        store.get_learning("lrn_t04_inbox_to_promoted").unwrap().unwrap().status,
        "promoted"
    );
    let traces = store.list_recall_traces(50).unwrap();
    assert!(!traces.iter().any(|t| t.trace_id == "trc_t04_prune"));
    assert!(traces.iter().any(|t| t.trace_id == "trc_t04_late"));
    assert!(store.doctor_verify().unwrap().ok);

    // Also verify precondition-mismatch shadow rebuild path when a planned row is concurrently edited during upload!
    let staged2 = store.stage_local_snapshot(1).unwrap();
    assert!(staged2.prune_plan.recall_traces.iter().any(|(id, _)| id == "trc_t04_late"));
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_t04_late".into(),
                session_id: None,
                question: "mutated during upload".into(),
                step: None,
                outcome: Some("missed".into()),
                notes: None,
                missing_target: None,
                timestamp: Utc::now().to_rfc3339(),
            }],
        )
        .unwrap();
    // P1-02: Once staged2 records a monotonic `recall_trace` prune tombstone, activating staged2
    // triggers precondition-mismatch shadow rebuild (`staged2 + tail`), where `Tomb(trace) ⊔ missed`
    // converges deterministically to pruned on BOTH live and cold rebuild (`doctor_verify` == ok)!
    store.activate_staged_snapshot(&staged2).unwrap();
    assert!(!store.list_recall_traces(50).unwrap().iter().any(|t| t.trace_id == "trc_t04_late"));
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn t05_terminal_process_receipts_prevent_learning_proposal_and_trace_resurrection() {
    let old_100d = (Utc::now() - Duration::days(100)).to_rfc3339();
    let old_99d = (Utc::now() - Duration::days(99)).to_rfc3339();

    // 1. Out-of-order Capture vs UpdateStatus & ProposalUpsert vs Resolve permutations
    let ops_lrn = vec![
        mk_op("op_lc", 1000, "rep_a", OpPayload::LearningCapture {
            id: "lrn_t05".into(),
            external_dl_id: None,
            timestamp: old_100d.clone(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: "p1".into(),
            summary: "ResolvedSentinelLearning".into(),
            details: String::new(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        }),
        mk_op("op_lu", 2000, "rep_b", OpPayload::LearningUpdateStatus {
            id: "lrn_t05".into(),
            status: "promoted".into(),
            promoted_memory_ids: vec!["mem_target".into()],
        }),
    ];
    let ops_prp = vec![
        mk_op("op_pu", 1000, "rep_a", OpPayload::ReflectionProposalUpsert {
            id: "prp_t05".into(),
            kind: "add_alias".into(),
            status: "pending".into(),
            title: "Resolved proposal".into(),
            rationale: String::new(),
            target_memory_key: "demo.key".into(),
            payload: json!({}),
            source_trace_ids: vec![],
            source_learning_ids: vec![],
            source_turn_refs: vec![],
            dream_run_id: None,
            timestamp: old_100d.clone(),
        }),
        mk_op("op_pr", 2000, "rep_b", OpPayload::ReflectionProposalResolve {
            id: "prp_t05".into(),
            status: "applied".into(),
            timestamp: old_99d.clone(),
        }),
    ];
    let _ = assert_all_permutations_converge("T05-learning-receipt", &ops_lrn);
    let _ = assert_all_permutations_converge("T05-proposal-receipt", &ops_prp);

    // 2. Replica A resolves & prunes after 90d; offline Replica B still holds inbox/pending + old helpful trace.
    //    Merging in BOTH orders MUST keep all three pruned & non-resurrected!
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    let trace_old = mk_op("op_tr", 1000, "rep_a", OpPayload::RecallTraceUpsert {
        trace_id: "trc_t05_old".into(),
        session_id: None,
        question: "old".into(),
        step: None,
        outcome: Some("helpful".into()),
        notes: None,
        missing_target: None,
        timestamp: old_100d,
    });
    let seed = vec![ops_lrn[0].clone(), ops_prp[0].clone(), trace_old];
    for s in [&store_a, &store_b] {
        let mut mgr = kernel_store::OpLogManager::open(s.store_dir(), "rep_a".into()).unwrap();
        let segs = mgr.seal_envelopes_multi(&seed).unwrap();
        s.ingest_remote_segments(&segs).unwrap();
    }
    let mut mgr_b = kernel_store::OpLogManager::open(store_a.store_dir(), "rep_b".into()).unwrap();
    let res_segs = mgr_b.seal_envelopes_multi(&[ops_lrn[1].clone(), ops_prp[1].clone()]).unwrap();
    store_a.ingest_remote_segments(&res_segs).unwrap();

    let (man_a, _) = store_a.compact_local(90, true).unwrap();
    let (man_b, _) = store_b.compact_local(0, true).unwrap();
    assert!(man_a.retention.pruned_count >= 3);
    assert!(!man_a.retention.pruned_digest.is_empty());

    let read_chunks = |s: &Store, m: &kernel_store::SnapshotManifest| -> Vec<(String, Vec<u8>)> {
        m.chunks
            .iter()
            .map(|c| (c.blake3_hash.clone(), fs::read(SnapshotManager::chunk_path(s.store_dir(), &c.blake3_hash)).unwrap()))
            .collect()
    };
    let chunks_a = read_chunks(&store_a, &man_a);
    let chunks_b = read_chunks(&store_b, &man_b);

    store_a.merge_remote_snapshot(&man_b, &chunks_b, &man_a, false).unwrap();
    store_b.merge_remote_snapshot(&man_a, &chunks_a, &man_b, false).unwrap();

    for s in [&store_a, &store_b] {
        assert!(s.get_learning("lrn_t05").unwrap().is_none());
        assert!(s.list_reflection_proposals(None, 20, &ScopeFilter::All).unwrap().is_empty());
        assert!(s.list_recall_traces(20).unwrap().is_empty());
        let conn = crate::open_ro_index(s);
        let lrn_fts: i64 = conn
            .query_row("SELECT COUNT(*) FROM learnings_fts WHERE learnings_fts MATCH 'resolvedsentinellearning'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(lrn_fts, 0);
        assert!(s.doctor_verify().unwrap().ok);
    }
    assert!(store_a.diff_control_plane_with(&store_b, false).unwrap().is_empty());
}

#[test]
fn wave2_100k_synthetic_tombstones_scale_and_streaming_bounds() {
    let dir = tempdir().unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    const COUNT: usize = 100_000;
    {
        let tx = conn.transaction().unwrap();
        let mut stmt = tx
            .prepare(
                "INSERT INTO entity_tombstones(
                    entity_kind, entity_id, hlc_sort, source_op_id,
                    terminal_status, pruned_through_hlc, payload_json, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, 'deleted', ?3, '', '2026-02-01T10:00:00Z')",
            )
            .unwrap();
        for i in 0..COUNT {
            stmt.execute(params![
                "todo",
                format!("tod_bench_{:06}", i),
                format!("{:016}-00000000-rep_bench", 1_770_000_000_000i64 + i as i64),
                format!("op_bench_{:06}", i),
            ])
            .unwrap();
        }
        drop(stmt);
        tx.commit().unwrap();
    }

    let t_write = Instant::now();
    let (manifest, stats) = SnapshotManager::write_staged_local_snapshot_with_stats(
        &conn,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let write_ms = t_write.elapsed().as_millis();
    let compressed_bytes: u64 = manifest.chunks.iter().map(|c| c.compressed_bytes).sum();
    assert_eq!(manifest.table_counts.get("entity_tombstones").copied(), Some(COUNT as u64));
    assert!(
        stats.peak_buffered_bytes <= MAX_RAW_CHUNK_BYTES + 4096,
        "peak_buffered_bytes={} exceeded chunk streaming cap",
        stats.peak_buffered_bytes
    );
    assert!(
        compressed_bytes < 5 * 1024 * 1024,
        "100k tombstones compressed size {} bytes unexpectedly large",
        compressed_bytes
    );

    let t_restore = Instant::now();
    let mut restored = Connection::open_in_memory().unwrap();
    configure_and_init(&restored).unwrap();
    {
        let tx = restored.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, &manifest).unwrap();
        tx.commit().unwrap();
    }
    let restore_ms = t_restore.elapsed().as_millis();
    let restored_cnt: i64 = restored
        .query_row("SELECT COUNT(*) FROM entity_tombstones", [], |r| r.get(0))
        .unwrap();
    assert_eq!(restored_cnt, COUNT as i64);
    assert!(
        write_ms < 15_000 && restore_ms < 15_000,
        "100k tombstone write={write_ms}ms restore={restore_ms}ms exceeded budget"
    );
}

#[test]
fn p1_02_counterexamples_b_and_c_monotonic_pruned_through_hlc_converges_all_orders() {
    let old_100d = (Utc::now() - Duration::days(100)).to_rfc3339();
    let now_ts = Utc::now().to_rfc3339();

    // Counterexample B:
    // Learning & Proposal are captured at h1=1000, resolved at h2=2000, pruned on Replica A,
    // then a LATER status-only op arrives at h3=3000 (on B while live, on A after prune).
    // Merging A & B in BOTH orders MUST keep `pruned_through_hlc` intact and rows deleted!
    let cap_lrn = mk_op("op_b_lc", 1000, "rep_a", OpPayload::LearningCapture {
        id: "lrn_ce_b".into(),
        external_dl_id: None,
        timestamp: old_100d.clone(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: "ce.b".into(),
        summary: "Counterexample B Learning".into(),
        details: String::new(),
        why_reusable: String::new(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
    });
    let res_lrn_1 = mk_op("op_b_ls1", 2000, "rep_a", OpPayload::LearningUpdateStatus {
        id: "lrn_ce_b".into(),
        status: "promoted".into(),
        promoted_memory_ids: vec!["mem_1".into()],
    });
    let res_lrn_2 = mk_op("op_b_ls2", 3000, "rep_b", OpPayload::LearningUpdateStatus {
        id: "lrn_ce_b".into(),
        status: "dismissed".into(),
        promoted_memory_ids: vec![],
    });

    let cap_prp = mk_op("op_b_pu", 1000, "rep_a", OpPayload::ReflectionProposalUpsert {
        id: "prp_ce_b".into(),
        kind: "add_alias".into(),
        status: "pending".into(),
        title: "Counterexample B Proposal".into(),
        rationale: String::new(),
        target_memory_key: "demo.key".into(),
        payload: json!({}),
        source_trace_ids: vec![],
        source_learning_ids: vec![],
        source_turn_refs: vec![],
        dream_run_id: None,
        timestamp: old_100d.clone(),
    });
    let res_prp_1 = mk_op("op_b_pr1", 2000, "rep_a", OpPayload::ReflectionProposalResolve {
        id: "prp_ce_b".into(),
        status: "applied".into(),
        timestamp: old_100d.clone(),
    });
    let res_prp_2 = mk_op("op_b_pr2", 3000, "rep_b", OpPayload::ReflectionProposalResolve {
        id: "prp_ce_b".into(),
        status: "rejected".into(),
        timestamp: now_ts.clone(),
    });

    // Counterexample C:
    // Pending recall_trace is pruned on A before late `missed` feedback arrives;
    // B merges `pending + missed` first. Merging A and B in BOTH orders MUST converge!
    let trc_pending = mk_op("op_c_tp", 1000, "rep_a", OpPayload::RecallTraceUpsert {
        trace_id: "trc_ce_c".into(),
        session_id: None,
        question: "counterexample C trace".into(),
        step: Some(json!({ "kind": "locate", "query": "ce_c" })),
        outcome: Some("pending".into()),
        notes: None,
        missing_target: None,
        timestamp: old_100d,
    });
    let trc_missed = mk_op("op_c_tm", 3000, "rep_b", OpPayload::RecallTraceUpsert {
        trace_id: "trc_ce_c".into(),
        session_id: None,
        question: "counterexample C trace".into(),
        step: None,
        outcome: Some("missed".into()),
        notes: Some("late miss".into()),
        missing_target: Some("demo.missing".into()),
        timestamp: now_ts,
    });

    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    // Seed common base on both A and B
    let base_ops = vec![cap_lrn, res_lrn_1, cap_prp, res_prp_1, trc_pending];
    for s in [&store_a, &store_b] {
        let mut mgr = kernel_store::OpLogManager::open(s.store_dir(), "rep_a".into()).unwrap();
        let segs = mgr.seal_envelopes_multi(&base_ops).unwrap();
        s.ingest_remote_segments(&segs).unwrap();
    }

    // Replica A compacts with 30d retention -> prunes lrn_ce_b, prp_ce_b, AND trc_ce_c!
    let (man_a0, _) = store_a.compact_local(30, true).unwrap();
    assert_eq!(man_a0.retention.pruned_count, 3);

    // Late status/feedback ops arrive on BOTH A (post-prune) and B (pre-prune)
    let late_ops = vec![res_lrn_2, res_prp_2, trc_missed];
    for s in [&store_a, &store_b] {
        let mut mgr = kernel_store::OpLogManager::open(s.store_dir(), "rep_b".into()).unwrap();
        let segs = mgr.seal_envelopes_multi(&late_ops).unwrap();
        s.ingest_remote_segments(&segs).unwrap();
    }
    let (man_a, _) = store_a.compact_local(0, true).unwrap();
    let (man_b, _) = store_b.compact_local(0, true).unwrap();
    assert_eq!(man_a.retention.pruned_count, 3, "later status ops must NEVER clear pruned_through_hlc");
    assert_eq!(man_b.retention.pruned_count, 0);

    let read_chunks = |s: &Store, m: &kernel_store::SnapshotManifest| -> Vec<(String, Vec<u8>)> {
        m.chunks
            .iter()
            .map(|c| {
                (
                    c.blake3_hash.clone(),
                    fs::read(SnapshotManager::chunk_path(s.store_dir(), &c.blake3_hash)).unwrap(),
                )
            })
            .collect()
    };
    let chunks_a = read_chunks(&store_a, &man_a);
    let chunks_b = read_chunks(&store_b, &man_b);

    store_a.merge_remote_snapshot(&man_b, &chunks_b, &man_a, false).unwrap();
    store_b.merge_remote_snapshot(&man_a, &chunks_a, &man_b, false).unwrap();

    for s in [&store_a, &store_b] {
        assert!(s.get_learning("lrn_ce_b").unwrap().is_none());
        assert!(s.list_reflection_proposals(None, 20, &ScopeFilter::All).unwrap().is_empty());
        assert!(s.list_recall_traces(20).unwrap().is_empty());
        assert!(s.doctor_verify().unwrap().ok);
    }
    assert!(
        store_a.diff_control_plane_with(&store_b, false).unwrap().is_empty(),
        "P1-02 Counterexamples B & C must converge identically across merge orders"
    );
}
