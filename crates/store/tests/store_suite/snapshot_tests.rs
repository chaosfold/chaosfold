use chrono::{Duration, Utc};
use kernel_core::hlc::Hlc;
use kernel_core::models::{
    AssetDescriptor, EdgeKind, MemorySetField, TodoAttachment,
};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{
    OpLogManager, RevisionCheck, RevisionConflictError, RevisionTarget, SnapshotManager, Store,
    SNAPSHOT_FORMAT_VERSION,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

fn populate_all_18_tables(store: &Store) {
    let now = "2026-01-21T08:00:00.000Z".to_string();

    // 1. Transcript session + chunk + local blob so transcript_turns (table #19) is also populated
    let tp_path = store.home().join("raw-session.jsonl");
    fs::write(
        &tp_path,
        concat!(
            r#"{"role":"user","content":"Design chunked snapshot compaction","timestamp":"2026-01-21T07:50:00Z"}"#,
            "\n",
            r#"{"role":"assistant","content":"Using content-addressed zstd chunks and frontier watermarks.","timestamp":"2026-01-21T07:51:00Z"}"#,
            "\n"
        ),
    )
    .unwrap();
    let ing = store
        .ingest_transcript_file(
            &tp_path,
            "generic",
            Some("ses_snap_1"),
            None,
            "/workspace/chaosfold",
            "/workspace/chaosfold",
            ActorRef::default(),
        )
        .unwrap();
    assert!(!ing.skipped);

    store
        .commit_ops(
            ActorRef {
                kind: "agent".into(),
                client: "test".into(),
                session_id: Some("ses_snap_1".into()),
            },
            Some("project:github.com/example/demo-app"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_live".into(),
                    slug: "snap-engine".into(),
                    title: "Snapshot Engine".into(),
                    status: "active".into(),
                    goal: "Ship chunked snapshots".into(),
                    current_state: "## Status\n- Implementing store snapshot".into(),
                    cautions: vec!["Preserve cautions across snapshot restore".into()],
                    decisions: vec!["Use 8 hash buckets for refs".into()],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec!["Run llvm-cov".into()],
                    touched_files: vec!["crates/store/src/snapshot.rs".into()],
                    provenance: json!({"origin": "unit-test"}),
                    repo_refs: vec!["/workspace/chaosfold".into()],
                    canvas_layout: json!({}),
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_other".into(),
                    slug: "second-bucket".into(),
                    title: "Second Workstream".into(),
                    status: "active".into(),
                    goal: "Exercise multi-bucket refs".into(),
                    current_state: "Ready".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_deleted_recent".into(),
                    slug: "deleted-ws".into(),
                    title: "Deleted WS".into(),
                    status: "archived".into(),
                    goal: String::new(),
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
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamDelete {
                    id: "ws_deleted_recent".into(),
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_snap_1".into(),
                    workstream_id: "ws_live".into(),
                    name: "design.md".into(),
                    description: "Chunked snapshot architecture".into(),
                    kind: "reference".into(),
                    content_md: "# Chunked Snapshot\nZero re-upload on unchanged buckets.\n"
                        .repeat(8),
                    metadata: json!({"v": 1}),
                    timestamp: now.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_snap_2".into(),
                    workstream_id: "ws_other".into(),
                    name: "notes.md".into(),
                    description: "Bucket two notes".into(),
                    kind: "reference".into(),
                    content_md: "# Second Ref\nContent in another workstream bucket.\n".repeat(6),
                    metadata: json!({}),
                    timestamp: now.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_live".into(),
                    workstream_id: Some("ws_live".into()),
                    title: "Verify cross-machine restore".into(),
                    description: "Shadow DB swap".into(),
                    status: "active".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec!["snapshot".into()],
                    attachments: vec![TodoAttachment {
                        blob_file: format!("{}.png", "a".repeat(64)),
                        filename: "arch.png".into(),
                        mime_type: "image/png".into(),
                        byte_size: 128,
                        local_path: "/Users/mac_only/secret/path.png".into(),
                    }],
                    timestamp: now.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_tombstone".into(),
                    workstream_id: Some("ws_live".into()),
                    title: "Deleted todo".into(),
                    description: String::new(),
                    status: "inbox".into(),
                    priority: 3,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: now.clone(),
                },
                OpPayload::TodoDelete {
                    id: "tod_tombstone".into(),
                    timestamp: now.clone(),
                },
                OpPayload::MemoryUpsert {
                    id: "mem_router".into(),
                    key: "chaosfold.storage.router".into(),
                    name: "cf-storage-router".into(),
                    title: "Storage Router".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Router for storage & sync architecture".into(),
                    body: "## Overview\nRoutes to chunked snapshot details.".into(),
                    base_op_id: String::new(),
                    pattern_key: "chaosfold.storage".into(),
                    component: "store".into(),
                    kind: "architecture".into(),
                    stage: "prod".into(),
                    actionability: "high".into(),
                    recurrence_count: 2,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now.clone()),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "mem_leaf".into(),
                    key: "chaosfold.storage.chunked-snapshot".into(),
                    name: "chunked-snapshot".into(),
                    title: "Chunked Snapshot".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Content-addressed zstd chunks with per-replica frontier".into(),
                    body: "Full CRDT snapshot spec with BLAKE3 chunks.".into(),
                    base_op_id: String::new(),
                    pattern_key: "chaosfold.storage.snapshot".into(),
                    component: "store".into(),
                    kind: "workflow".into(),
                    stage: "prod".into(),
                    actionability: "high".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_leaf".into(),
                    field: MemorySetField::Aliases,
                    value: "full-chunked-snapshot".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_leaf".into(),
                    field: MemorySetField::Tags,
                    value: "obsolete-tag".into(),
                },
                OpPayload::MemorySetRemove {
                    memory_id: "mem_leaf".into(),
                    field: MemorySetField::Tags,
                    value: "obsolete-tag".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "chaosfold.storage.router".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "chaosfold.storage.chunked-snapshot".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "chaosfold.storage.router".into(),
                    kind: EdgeKind::Related,
                    dst_id: "chaosfold.storage.temp".into(),
                },
                OpPayload::EdgeRemove {
                    src_id: "chaosfold.storage.router".into(),
                    kind: EdgeKind::Related,
                    dst_id: "chaosfold.storage.temp".into(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_inbox_1".into(),
                    external_dl_id: Some("DL-101".into()),
                    timestamp: now.clone(),
                    source_workstream_id: Some("ws_live".into()),
                    source_slug: "snap-engine".into(),
                    source_sections: "design".into(),
                    learning_type: "architecture".into(),
                    pattern_key: "chaosfold.snapshot".into(),
                    summary: "Checkpoint WAL before renaming shadow SQLite DB".into(),
                    details: "PRAGMA wal_checkpoint(TRUNCATE) + journal_mode=DELETE".into(),
                    why_reusable: "Prevents losing WAL frames on rename".into(),
                    suggested_targets: vec!["chaosfold.storage.chunked-snapshot".into()],
                    related_files: vec!["crates/store/src/store.rs".into()],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::TimelineAppend {
                    id: "tml_1".into(),
                    timestamp: now.clone(),
                    workstream_id: Some("ws_live".into()),
                    todo_id: Some("tod_live".into()),
                    kind: "milestone".into(),
                    summary: "Built snapshot exporter".into(),
                    details: "18 logical tables".into(),
                    files: vec!["crates/store/src/snapshot.rs".into()],
                    commit_sha: "abc1234".into(),
                    metadata: json!({}),
                },
                OpPayload::AssetUpsert {
                    id: "ast_1".into(),
                    uri: "dataset://telemetry-s3/metrics-1m".into(),
                    title: "Metrics 1m".into(),
                    description: "S3 Parquet archive".into(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "external".into(),
                    source_url: "s3://telemetry-bkt/metrics/".into(),
                    mount_name: "telemetry_s3".into(),
                    remote_prefix: "metrics/".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "inode/directory".into(),
                    byte_size: 4096,
                    object_count: 10,
                    etag: "e1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec!["telemetry".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_1".into(),
                    uri: "recipe://telemetry/daily-latency".into(),
                    title: "Daily Latency".into(),
                    description: "Aggregate 1m service metrics".into(),
                    tier: "silver".into(),
                    version: 1,
                    body: "SELECT service, AVG(p99_ms) FROM metrics GROUP BY service".into(),
                    input_assets: vec!["dataset://telemetry-s3/metrics-1m".into()],
                    output_asset: "dataset://crystallized/daily_latency".into(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "evc_1".into(),
                    case_id: "snapshot-frontier-invariant".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "active".into(),
                    description: "Verify frontier semantics".into(),
                    question: "How does snapshot handle offline segments?".into(),
                    active_answer_id: "ans_1".into(),
                    current_answer: json!({"answer": "Per-replica frontier"}),
                    answer_history: json!([]),
                    evidence: json!({"source_memory_ids": ["chaosfold.storage.chunked-snapshot"]}),
                    diagnostics: json!({}),
                    tags: vec!["snapshot".into()],
                    timestamp: now.clone(),
                },
                OpPayload::EvalRunAppend {
                    run_id: "evr_1".into(),
                    case_id: "snapshot-frontier-invariant".into(),
                    verdict: "pass".into(),
                    trace_id: "trc_1".into(),
                    summary: json!({"verdict": "pass", "duration_ms": 4}),
                    ran_at: now.clone(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_1".into(),
                    session_id: Some("ses_snap_1".into()),
                    question: "chunked snapshot".into(),
                    step: Some(json!({"kind": "get", "key": "chaosfold.storage.chunked-snapshot"})),
                    outcome: Some("helpful".into()),
                    notes: Some("Exact hit".into()),
                    missing_target: None,
                    timestamp: now.clone(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_1".into(),
                    kind: "add_alias".into(),
                    status: "pending".into(),
                    title: "Add RDB+AOF alias".into(),
                    rationale: "User mental model".into(),
                    target_memory_key: "chaosfold.storage.chunked-snapshot".into(),
                    payload: json!({"aliases": ["RDB+AOF"]}),
                    source_trace_ids: vec!["trc_1".into()],
                    source_learning_ids: vec!["lrn_inbox_1".into()],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: now.clone(),
                },
                OpPayload::DreamRunUpsert {
                    run_id: "drm_1".into(),
                    mode: "host_cli".into(),
                    status: "completed".into(),
                    executor: "claude".into(),
                    lease_expires_at: String::new(),
                    sessions_covered: vec!["ses_snap_1".into()],
                    session_watermarks: BTreeMap::from([("ses_snap_1".to_string(), 1)]),
                    turns_scanned: 2,
                    proposals_created: 1,
                    notes: "consolidated".into(),
                    started_at: now.clone(),
                    completed_at: Some(now.clone()),
                },
                OpPayload::DailyNoteUpsert {
                    date: "2026-01-21".into(),
                    headline: "Shipped Chunked Snapshots".into(),
                    summary: "Full base + incremental tail".into(),
                    user_notes: String::new(),
                    highlights: vec!["Zero history bloat".into()],
                    tags: vec!["storage".into()],
                    timestamp: now,
                },
            ],
        )
        .unwrap();
}

#[test]
fn chunked_snapshot_full_19_table_parity_cross_machine_restore_and_offline_replay() {
    let dir_a = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    populate_all_18_tables(&store_a);
    let counts_before = store_a.table_counts().unwrap();
    let score_before = store_a.graph().nodes_by_key["chaosfold.storage.chunked-snapshot"].activation_score;

    // Mutate local-only recipe run cache on Store A before snapshot -> must NOT leak into snapshot or trigger doctor mismatch!
    store_a
        .update_recipe_run_status_local("rcp_1", "2026-01-21T08:05:00Z", "passed#fp_local_only")
        .unwrap();

    // Force multi-chunk splitting with tiny 512-byte raw chunk threshold + lossless retention_days=0
    let (manifest_1, rep_1) = store_a
        .compact_local_with_chunk_limit(0, true, 512)
        .unwrap();
    assert!(rep_1.chunks_total >= 3);
    assert!(rep_1.covered_segments_pruned >= 1);
    assert_eq!(rep_1.expired_rows_pruned, 0);
    assert_eq!(
        OpLogManager::list_sealed_segments(store_a.store_dir())
            .unwrap()
            .len(),
        0
    );

    // Doctor verifies 100% parity across all 20 tables (including locally hydrated transcript_turns!)
    let doc = store_a.doctor_verify().unwrap();
    assert!(doc.ok, "mismatches: {:?} {:?}", doc.count_mismatches, doc.content_mismatches);
    assert_eq!(doc.snapshot_id.as_deref(), Some(manifest_1.snapshot_id.as_str()));
    assert_eq!(doc.snapshot_chunks, rep_1.chunks_total);
    assert_eq!(doc.live_counts, counts_before);
    let manifest_1_digests =
        kernel_store::compute_control_plane_digests(&store_a.open_read_conn().unwrap(), false)
            .unwrap();

    // Append a post-snapshot sealed tail segment + unsealed WAL op on Store A
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_tail_1".into(),
                workstream_id: Some("ws_live".into()),
                title: "Post-snapshot sealed tail".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-21T09:00:00Z".into(),
            }],
        )
        .unwrap();
    store_a.seal_wal().unwrap();
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_wal_1".into(),
                workstream_id: Some("ws_live".into()),
                title: "Post-snapshot unsealed WAL".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-21T09:05:00Z".into(),
            }],
        )
        .unwrap();
    assert!(store_a.doctor_verify().unwrap().ok);

    // Wipe cache/index.db (simulating SQLITE_SCHEMA_VERSION bump!) -> reopen rebuilds from local snapshot + tail + WAL!
    drop(store_a);
    fs::remove_dir_all(dir_a.path().join("cache")).unwrap();
    let reopened = Store::open(dir_a.path()).unwrap();
    assert!(reopened.get_todo("tod_tail_1").unwrap().is_some());
    assert!(reopened.get_todo("tod_wal_1").unwrap().is_some());
    assert_eq!(
        reopened.graph().nodes_by_key["chaosfold.storage.chunked-snapshot"].activation_score,
        score_before
    );
    assert!(reopened.doctor_verify().unwrap().ok);

    // Reopen a second time without changes -> hits fast_wal_only path cleanly!
    drop(reopened);
    let fast_reopened = Store::open(dir_a.path()).unwrap();
    assert!(fast_reopened.get_todo("tod_wal_1").unwrap().is_some());

    // Cross-machine restore onto a brand-new Linux-like directory (no local transcript blobs!)
    let mut chunk_payloads = Vec::new();
    for ch in &manifest_1.chunks {
        let bytes = fs::read(SnapshotManager::chunk_path(
            fast_reopened.store_dir(),
            &ch.blake3_hash,
        ))
        .unwrap();
        chunk_payloads.push((ch.blake3_hash.clone(), bytes));
    }

    let dir_b = tempdir().unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();
    let res_b = store_b
        .restore_from_remote_snapshot(&manifest_1, &chunk_payloads, true)
        .unwrap();
    assert_eq!(res_b.snapshot_id, manifest_1.snapshot_id);
    assert_eq!(res_b.chunks_loaded, manifest_1.chunks.len());

    // Verify local_path was stripped from TodoAttachment, local recipe run cache was NOT exported into snapshot,
    // eval_runs survived cross-machine restore, & FTS5 search works immediately on Machine B!
    let rcp_b = store_b
        .get_recipe_by_id_or_uri("rcp_1")
        .unwrap()
        .unwrap();
    assert_eq!(rcp_b.last_run_at, None);
    assert_eq!(rcp_b.last_run_status, "never");
    assert_eq!(store_b.latest_eval_runs(10).unwrap().len(), 1);
    let conn_b = store_b.open_read_conn().unwrap();
    assert_eq!(
        kernel_store::compute_control_plane_digests(&conn_b, false).unwrap(),
        manifest_1_digests
    );

    let td_b = store_b.get_todo("tod_live").unwrap().unwrap();
    assert_eq!(td_b.attachments.len(), 1);
    assert_eq!(td_b.attachments[0].local_path, "");
    let unhydrated = store_b.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(unhydrated.len(), 1);
    assert!(!unhydrated[0].indexed_local);

    let mem_b = store_b
        .get_memory("chaosfold.storage.chunked-snapshot")
        .unwrap()
        .unwrap();
    assert_eq!(mem_b.aliases, vec!["full-chunked-snapshot".to_string()]);
    let (lrn_hits, _, _) = store_b
        .search_learnings(
            Some("wal_checkpoint"),
            None,
            None,
            None,
            5,
            0,
            &ScopeFilter::All,
        )
        .unwrap();
    assert_eq!(lrn_hits.len(), 1);

    // Simulate an offline third replica pushing an OLDER-HLC edit to deleted `tod_tombstone` -> tombstone prevents zombie resurrection!
    let dir_c = tempdir().unwrap();
    let store_c = Store::open(dir_c.path()).unwrap();
    // Inject a segment with older HLC (physical_ms = 1000) trying to resurrect tod_tombstone + add new tod_offline
    let rep_c = "rep_offline_c".to_string();
    let mut oplog_c = OpLogManager::open(store_c.store_dir(), rep_c.clone()).unwrap();
    oplog_c
        .append_batch(&[
            kernel_core::ops::OpEnvelope {
                op_id: "01AAA_OLD_ZOMBIE".into(),
                schema_v: 1,
                hlc: Hlc::new(1_000, 0, &rep_c),
                replica_id: rep_c.clone(),
                scope_id: "personal".into(),
                actor: ActorRef::default(),
                payload: OpPayload::TodoUpsert {
                    id: "tod_tombstone".into(),
                    workstream_id: None,
                    title: "Should NOT resurrect!".into(),
                    description: String::new(),
                    status: "active".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2020-01-01T00:00:00Z".into(),
                },
            },
            kernel_core::ops::OpEnvelope {
                op_id: "01AAA_OFFLINE_NEW".into(),
                schema_v: 1,
                hlc: Hlc::new(2_000, 0, &rep_c),
                replica_id: rep_c,
                scope_id: "personal".into(),
                actor: ActorRef::default(),
                payload: OpPayload::TodoUpsert {
                    id: "tod_from_plane".into(),
                    workstream_id: None,
                    title: "Written offline on airplane".into(),
                    description: String::new(),
                    status: "inbox".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-20T00:00:00Z".into(),
                },
            },
        ])
        .unwrap();
    let seg_c = oplog_c.seal_wal().unwrap().unwrap();
    store_b.ingest_remote_segments(&[seg_c]).unwrap();

    // Tombstone blocked resurrection, while new offline entity landed cleanly!
    assert!(store_b.get_todo("tod_tombstone").unwrap().is_none());
    assert!(store_b.get_todo("tod_from_plane").unwrap().is_some());
}

#[test]
fn ttl_retention_pruning_chunk_dedup_and_error_guards() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    populate_all_18_tables(&store);

    let old_200d = (Utc::now() - Duration::days(200)).to_rfc3339();
    let old_100d = (Utc::now() - Duration::days(100)).to_rfc3339();

    // Insert aged resolved process logs (100d old -> pruned under 90d TTL) + aged tombstones (200d old -> pruned under 180d TTL)
    // alongside aged UNRESOLVED items (`inbox` learning, `missed` trace, `pending` proposal -> MUST survive!)
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_old_promoted".into(),
                    external_dl_id: None,
                    timestamp: old_100d.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "obs".into(),
                    pattern_key: String::new(),
                    summary: "Old promoted learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["mem_leaf".into()],
                },
                OpPayload::LearningCapture {
                    id: "lrn_old_inbox".into(),
                    external_dl_id: None,
                    timestamp: old_100d.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "obs".into(),
                    pattern_key: String::new(),
                    summary: "Old unresolved inbox learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_old_helpful".into(),
                    session_id: None,
                    question: "old".into(),
                    step: None,
                    outcome: Some("helpful".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: old_100d.clone(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_old_missed".into(),
                    session_id: None,
                    question: "missed".into(),
                    step: None,
                    outcome: Some("missed".into()),
                    notes: None,
                    missing_target: Some("k".into()),
                    timestamp: old_100d.clone(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_old_applied".into(),
                    kind: "add_alias".into(),
                    status: "applied".into(),
                    title: "Old applied".into(),
                    rationale: String::new(),
                    target_memory_key: "chaosfold.storage.router".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: old_100d,
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_ancient_del".into(),
                    slug: "ancient-del".into(),
                    title: "Ancient Del".into(),
                    status: "archived".into(),
                    goal: String::new(),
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
                    timestamp: old_200d.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_ancient_del".into(),
                    workstream_id: "ws_ancient_del".into(),
                    name: "orphan.md".into(),
                    description: String::new(),
                    kind: "reference".into(),
                    content_md: "Should be cleaned with ancient deleted ws".into(),
                    metadata: json!({}),
                    timestamp: old_200d.clone(),
                },
                OpPayload::WorkstreamDelete {
                    id: "ws_ancient_del".into(),
                    timestamp: old_200d,
                },
            ],
        )
        .unwrap();

    // First compaction with 90d retention prunes expired rows and maintains 100% doctor parity!
    // Also exercise purged transcript session, soft-deleted recent memory, invalid todo attachments_json, and orphan workstream_ref safety:
    let tp_purged = store.home().join("purged-session.jsonl");
    fs::write(
        &tp_purged,
        r#"{"role":"user","content":"Purge me","timestamp":"2026-01-21T09:00:00Z"}"#,
    )
    .unwrap();
    store
        .ingest_transcript_file(
            &tp_purged,
            "generic",
            Some("ses_purged_cov"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    let _ = store
        .purge_transcript_session("ses_purged_cov", ActorRef::default())
        .unwrap();
    {
        let raw_conn = rusqlite::Connection::open(store.home().join("cache").join("index.db")).unwrap();
        let recent_ts = kernel_core::models::now_utc_rfc3339();
        let recent_ms = chrono::Utc::now().timestamp_millis();
        let recent_hlc = format!("{:017}-00000000-rep", recent_ms);
        raw_conn
            .execute_batch(&format!(
                "UPDATE todos SET attachments_json = 'not-json', updated_at = '{recent_ts}' WHERE id = 'tod_tombstone';
                 INSERT INTO memories(
                    id, scope_id, key, name, title, layer, status, is_init, freshness_profile,
                    description, body, pattern_key, component, kind, stage, actionability,
                    recurrence_count, last_updated_at, last_confirmed_at, verification_status,
                    provenance_json, body_base_op_id, conflict_branches_json, revision, hlc_sort, deleted
                 ) VALUES (
                    'mem_recent_del', 'personal', 'chaosfold.del.recent', 'del', 'Del', 'detailed', 'archived', 0,
                    'conceptual', '', '', '', '', '', '', '', 0, '{recent_ts}', NULL,
                    'unverified', '{{}}', '', '[]', 'rev', '{recent_hlc}', 1
                 );"
            ))
            .unwrap();
    }
    // Verify orphan workstream_refs row is skipped cleanly by create_local_snapshot on an isolated connection
    {
        let orph_dir = tempdir().unwrap();
        let mem_conn = rusqlite::Connection::open_in_memory().unwrap();
        kernel_store::schema::configure_and_init(&mem_conn).unwrap();
        mem_conn
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO workstream_refs(
                    id, workstream_id, name, description, kind, content_md, metadata_json, created_at, updated_at
                 ) VALUES (
                    'ref_orphan_fk', 'ws_nonexistent_fk', 'orph.md', '', 'reference', 'orphan', '{}',
                    '2026-01-21T08:00:00Z', '2026-01-21T08:00:00Z'
                 );
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();
        let om = SnapshotManager::create_local_snapshot(
            &mem_conn,
            orph_dir.path(),
            BTreeMap::new(),
            None,
            4096,
        )
        .unwrap();
        assert_eq!(om.table_counts.get("workstream_refs").copied(), Some(0));
    }
    let (m1, r1) = store.compact_local(90, true).unwrap();
    assert!(r1.expired_rows_pruned >= 4);
    assert!(store.doctor_verify().unwrap().ok);
    assert!(store.get_learning("lrn_old_promoted").unwrap().is_none());
    assert!(store.get_learning("lrn_old_inbox").unwrap().is_some());
    let traces = store.list_recall_traces(100).unwrap();
    assert!(!traces.iter().any(|t| t.trace_id == "trc_old_helpful"));
    assert!(traces.iter().any(|t| t.trace_id == "trc_old_missed"));
    let props = store
        .list_reflection_proposals(None, 100, &ScopeFilter::All)
        .unwrap();
    assert!(!props.iter().any(|p| p.id == "prp_old_applied"));

    // Second compaction after modifying ONLY a Todo -> `refs` bucket chunk hashes stay 100% identical!
    let refs_hashes_1: Vec<String> = m1
        .chunks
        .iter()
        .filter(|c| c.kind == "refs")
        .map(|c| c.blake3_hash.clone())
        .collect();
    assert!(!refs_hashes_1.is_empty());

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_delta".into(),
                workstream_id: None,
                title: "Small delta".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-21T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let (m2, r2) = store.compact_local(90, true).unwrap();
    assert!(r2.old_snapshots_pruned >= 1);
    let refs_hashes_2: Vec<String> = m2
        .chunks
        .iter()
        .filter(|c| c.kind == "refs")
        .map(|c| c.blake3_hash.clone())
        .collect();
    assert_eq!(refs_hashes_1, refs_hashes_2);

    // Also cover `compact_local(..., prune_local_segments = false)` branch & max_hlc carry-forward when applied_ops is empty
    let dir_empty = tempdir().unwrap();
    let store_empty = Store::open(dir_empty.path()).unwrap();
    let chunks_m2: Vec<(String, Vec<u8>)> = m2
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(store.store_dir(), &c.blake3_hash)).unwrap(),
            )
        })
        .collect();
    store_empty
        .restore_from_remote_snapshot(&m2, &chunks_m2, false)
        .unwrap();
    let (m3, r3) = store_empty.compact_local(0, false).unwrap();
    assert_eq!(r3.covered_segments_pruned, 0);
    assert_eq!(m3.max_hlc, m2.max_hlc);

    // Cover SnapshotManager error & edge guards
    // Calling save_remote_snapshot_locally when chunks already exist locally hits `!path.exists() == false`
    SnapshotManager::save_remote_snapshot_locally(store_empty.store_dir(), &m2, &chunks_m2).unwrap();

    // Calling restore_from_remote_snapshot with max_hlc: None covers None branch
    let empty_hlc_manifest = kernel_store::SnapshotManifest {
        snapshot_id: "snap-no-hlc".into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-01-21T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: BTreeMap::new(),
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
    };
    let dir_no_hlc = tempdir().unwrap();
    let store_no_hlc = Store::open(dir_no_hlc.path()).unwrap();
    store_no_hlc
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TodoDelete {
                    id: "tod_n1".into(),
                    timestamp: "2026-01-21T10:01:00Z".into(),
                },
                OpPayload::TodoDelete {
                    id: "tod_n2".into(),
                    timestamp: "2026-01-21T10:02:00Z".into(),
                },
            ],
        )
        .unwrap();
    store_no_hlc
        .restore_from_remote_snapshot(&empty_hlc_manifest, &[], false)
        .unwrap();

    // Calling restore_snapshot_in_tx with data_store_dir = None
    {
        let mut mem_conn = rusqlite::Connection::open_in_memory().unwrap();
        kernel_store::schema::configure_and_init(&mem_conn).unwrap();
        let tx = mem_conn.transaction().unwrap();
        let loaded =
            SnapshotManager::restore_snapshot_in_tx(&tx, store.store_dir(), None, &m2).unwrap();
        assert!(loaded > 0);
        tx.commit().unwrap();
    }

    // Malformed .seg.zst filename skipped cleanly in compute_sealed_frontier
    let bad_seg_dir = store_no_hlc.store_dir().join("ops").join("rep_bad");
    fs::create_dir_all(&bad_seg_dir).unwrap();
    fs::write(bad_seg_dir.join("malformed.seg.zst"), b"x").unwrap();
    assert!(OpLogManager::compute_sealed_frontier(store_no_hlc.store_dir())
        .unwrap()
        .is_empty());

    // gc_old_local_snapshots on nonexistent directories + non-chunk file in chunks/
    let uninit_dir = tempdir().unwrap();
    assert_eq!(
        SnapshotManager::gc_old_local_snapshots(uninit_dir.path(), "snap-none").unwrap(),
        0
    );
    fs::write(
        SnapshotManager::chunks_dir(store.store_dir()).join(".tmp-ignore"),
        b"tmp",
    )
    .unwrap();
    let _ = SnapshotManager::gc_old_local_snapshots(store.store_dir(), &m2.snapshot_id).unwrap();

    // Invalid zstd bytes with matching BLAKE3 hash fails decompression cleanly
    let bad_zst_bytes = b"not-valid-zstd-stream";
    let bad_zst_hash = blake3::hash(bad_zst_bytes).to_hex().to_string();
    fs::write(
        SnapshotManager::chunk_path(uninit_dir.path(), &bad_zst_hash),
        bad_zst_bytes,
    )
    .unwrap_or_else(|_| {
        fs::create_dir_all(SnapshotManager::chunks_dir(uninit_dir.path())).unwrap();
        fs::write(
            SnapshotManager::chunk_path(uninit_dir.path(), &bad_zst_hash),
            bad_zst_bytes,
        )
        .unwrap();
    });
    let bad_zst_manifest = kernel_store::SnapshotManifest {
        snapshot_id: "snap-bad-zst".into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-01-21T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: BTreeMap::new(),
        chunks: vec![kernel_store::SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: bad_zst_hash,
            raw_bytes: 10,
            compressed_bytes: bad_zst_bytes.len() as u64,
            row_count: 1,
        }],
        table_counts: BTreeMap::new(),
    };
    {
        let mut mem_conn = rusqlite::Connection::open_in_memory().unwrap();
        kernel_store::schema::configure_and_init(&mem_conn).unwrap();
        let tx = mem_conn.transaction().unwrap();
        assert!(SnapshotManager::restore_snapshot_in_tx(
            &tx,
            uninit_dir.path(),
            None,
            &bad_zst_manifest
        )
        .is_err());
    }

    let err_hash = SnapshotManager::save_remote_snapshot_locally(
        dir_empty.path(),
        &m3,
        &[("0".repeat(64), b"tampered".to_vec())],
    )
    .unwrap_err()
    .to_string();
    assert!(err_hash.contains("BLAKE3 mismatch"));

    // Missing manifest file when latest.json points to nonexistent id MUST fail closed
    let bog_dir = tempdir().unwrap();
    fs::create_dir_all(SnapshotManager::manifests_dir(bog_dir.path())).unwrap();
    fs::write(
        SnapshotManager::latest_pointer_path(bog_dir.path()),
        r#"{"snapshot_id":"snap-missing"}"#,
    )
    .unwrap();
    assert!(SnapshotManager::load_latest_local_manifest(bog_dir.path())
        .unwrap_err()
        .to_string()
        .contains("is missing"));

    // Future format_v rejected cleanly
    let mut future_m = m3.clone();
    future_m.snapshot_id = "snap-future".into();
    future_m.format_v = SNAPSHOT_FORMAT_VERSION + 10;
    fs::write(
        SnapshotManager::manifest_path(bog_dir.path(), "snap-future"),
        serde_json::to_vec(&future_m).unwrap(),
    )
    .unwrap();
    fs::write(
        SnapshotManager::latest_pointer_path(bog_dir.path()),
        r#"{"snapshot_id":"snap-future"}"#,
    )
    .unwrap();
    assert!(SnapshotManager::load_latest_local_manifest(bog_dir.path())
        .unwrap_err()
        .to_string()
        .contains("newer than supported"));

    // Corrupt local chunk file during restore_snapshot_in_tx -> fails closed with hash mismatch
    let first_hash = &m2.chunks[0].blake3_hash;
    fs::write(
        SnapshotManager::chunk_path(store_empty.store_dir(), first_hash),
        b"corrupt-zst-bytes",
    )
    .unwrap();
    assert!(store_empty.doctor_verify().is_err());
}

#[test]
fn sqlite_schema_classification_and_column_exhaustiveness_guard() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&conn).unwrap();
    kernel_store::verify_sqlite_schema_classification(&conn).unwrap();

    // 1. Adding an unregistered column to a Control Plane table fails closed immediately
    let col_conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&col_conn).unwrap();
    col_conn
        .execute_batch("ALTER TABLE todos ADD COLUMN unreplayable_agent_col TEXT DEFAULT ''")
        .unwrap();
    let col_err = kernel_store::verify_sqlite_schema_classification(&col_conn)
        .unwrap_err()
        .to_string();
    assert!(col_err.contains("unregistered column(s) on SQLite table 'todos'"));
    assert!(col_err.contains("unreplayable_agent_col"));

    // 2. Adding an unclassified SQLite table fails closed immediately
    let tbl_conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&tbl_conn).unwrap();
    tbl_conn
        .execute_batch("CREATE TABLE rogue_agent_state (id TEXT PRIMARY KEY, val TEXT NOT NULL)")
        .unwrap();
    let tbl_err = kernel_store::verify_sqlite_schema_classification(&tbl_conn)
        .unwrap_err()
        .to_string();
    assert!(tbl_err.contains("unclassified SQLite table(s) detected"));
    assert!(tbl_err.contains("rogue_agent_state"));

    // 3. Legacy Recipe snapshot record containing removed `last_run_at` / `last_run_status` fields deserializes cleanly
    let legacy_recipe_line = r#"{"t":"recipe","d":{"id":"rcp_leg","scope_id":"personal","uri":"view://shared/d/v","title":"V","description":"","tier":"view_v1","version":1,"body":"{}","input_assets_json":"[]","output_asset":"","assertions_json":"[]","last_run_at":"2026-01-22T00:00:00Z","last_run_status":"passed#old","provenance_json":"{}","verification_status":"verified","revision":"r1","updated_at":"2026-01-22T00:00:00Z","deleted":0}}"#;
    let parsed_rec: kernel_store::snapshot::SnapshotRecord =
        serde_json::from_str(legacy_recipe_line).unwrap();
    assert!(matches!(
        parsed_rec,
        kernel_store::snapshot::SnapshotRecord::Recipe(_)
    ));
}

#[test]
fn compaction_associativity_and_doctor_silent_column_or_fts_drift_detection() {
    // Verify Replay(O_1..O_n) == Restore(Snapshot(O_1..O_k)) + Replay(O_{k+1}..O_n) on the EXACT same OpEnvelope stream!
    let dir_comp = tempdir().unwrap();
    let store_comp = Store::open(dir_comp.path()).unwrap();
    populate_all_18_tables(&store_comp);
    store_comp.seal_wal().unwrap();

    // Clone raw sealed O_1..O_k segments + transcript blobs into `dir_pure` BEFORE compacting `store_comp`
    let dir_pure = tempdir().unwrap();
    let rep_id = store_comp.replica().replica_id;
    let pure_ops_rep_dir = dir_pure.path().join("store").join("ops").join(&rep_id);
    fs::create_dir_all(&pure_ops_rep_dir).unwrap();
    for seg in OpLogManager::list_sealed_segments(store_comp.store_dir()).unwrap() {
        fs::copy(
            &seg.path,
            pure_ops_rep_dir.join(seg.path.file_name().unwrap()),
        )
        .unwrap();
    }
    let src_tp_blobs = store_comp.data_store_dir().join("blobs").join("transcripts");
    let dst_tp_blobs = dir_pure.path().join("store").join("blobs").join("transcripts");
    for entry in fs::read_dir(&src_tp_blobs).unwrap() {
        let sub = entry.unwrap().path();
        let target_sub = dst_tp_blobs.join(sub.file_name().unwrap());
        fs::create_dir_all(&target_sub).unwrap();
        for f in fs::read_dir(&sub).unwrap() {
            let fp = f.unwrap().path();
            fs::copy(&fp, target_sub.join(fp.file_name().unwrap())).unwrap();
        }
    }

    // Compact `store_comp` (pruning O_1..O_k segments into chunked snapshot), then append tail O_{k+1}..O_n!
    store_comp.compact_local(0, true).unwrap();

    let tail_envelopes = store_comp
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_live".into(),
                    slug: "snap-engine".into(),
                    title: "Snapshot Engine v2".into(),
                    status: "active".into(),
                    goal: "Verify compaction associativity".into(),
                    current_state: "## Updated\n- Tail op applied".into(),
                    cautions: vec!["Never bypass OpLog".into()],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-22T10:00:00.000Z".into(),
                },
                OpPayload::EvalRunAppend {
                    run_id: "evr_tail_2".into(),
                    case_id: "snapshot-frontier-invariant".into(),
                    verdict: "pass".into(),
                    trace_id: "trc_1".into(),
                    summary: json!({"verdict": "pass", "tail": true}),
                    ran_at: "2026-01-22T10:01:00.000Z".into(),
                },
            ],
        )
        .unwrap();

    // Append those exact `tail_envelopes` into `dir_pure`'s WAL (so `dir_pure` has 0 snapshots and full O_1..O_n OpLog!)
    {
        let mut pure_oplog = OpLogManager::open(&dir_pure.path().join("store"), rep_id).unwrap();
        pure_oplog.append_batch(&tail_envelopes).unwrap();
    }

    // Wipe cache/index.db on `dir_comp` -> `pure_reopened` builds from pure OpLog, `comp_reopened` builds from Snapshot + Tail WAL!
    drop(store_comp);
    fs::remove_dir_all(dir_comp.path().join("cache")).unwrap();

    let pure_reopened = Store::open(dir_pure.path()).unwrap();
    let comp_reopened = Store::open(dir_comp.path()).unwrap();
    assert!(pure_reopened.latest_local_snapshot().unwrap().is_none());
    assert!(comp_reopened.latest_local_snapshot().unwrap().is_some());
    assert!(pure_reopened.doctor_verify().unwrap().ok);
    assert!(comp_reopened.doctor_verify().unwrap().ok);

    let c_pure = pure_reopened.open_read_conn().unwrap();
    let c_comp = comp_reopened.open_read_conn().unwrap();
    assert_eq!(
        kernel_store::diff_control_plane_state(&c_pure, &c_comp, true).unwrap(),
        Vec::<String>::new()
    );

    // Silent in-place column mutation (ROW COUNT UNCHANGED!) MUST fail doctor_verify via content_mismatches!
    {
        let raw_conn =
            rusqlite::Connection::open(dir_comp.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute(
                "UPDATE memories SET body = 'rogue unreplayable edit' WHERE key = 'chaosfold.storage.chunked-snapshot'",
                [],
            )
            .unwrap();
    }
    let drift_doc = comp_reopened.doctor_verify().unwrap();
    assert!(!drift_doc.ok);
    assert!(drift_doc.count_mismatches.is_empty());
    assert!(drift_doc
        .content_mismatches
        .iter()
        .any(|m| m.starts_with("memories:")));

    // Restore clean body, then corrupt FTS5 index -> doctor_verify catches FTS row drift too!
    {
        let raw_conn =
            rusqlite::Connection::open(dir_comp.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute(
                "UPDATE memories SET body = 'Full CRDT snapshot spec with BLAKE3 chunks.' WHERE key = 'chaosfold.storage.chunked-snapshot'",
                [],
            )
            .unwrap();
        raw_conn.execute("DELETE FROM memories_fts", []).unwrap();
    }
    let fts_doc = comp_reopened.doctor_verify().unwrap();
    assert!(!fts_doc.ok);
    assert!(fts_doc
        .content_mismatches
        .iter()
        .any(|m| m.starts_with("memories_fts:")));
}

#[test]
fn local_compact_error_handling_atomicity_gc_guards_and_staged_lifecycle() {
    // 1. Transactional rollback: if activate_local_snapshot fails after prune_expired_rows_in_conn,
    //    live SQLite retains expired rows, staged manifest is cleaned up, and doctor_verify stays green!
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let old_ts = (Utc::now() - Duration::days(30)).to_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_rollback_expired".into(),
                session_id: None,
                question: "Will rollback preserve me?".into(),
                step: None,
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: old_ts,
            }],
        )
        .unwrap();
    store.seal_wal().unwrap();

    // Create writable manifests/ & chunks/ dirs, then make snapshots/ read-only so
    // prune_expired_rows_in_conn + write_staged_local_snapshot run inside tx, and
    // activate_local_snapshot fails on latest.json creation -> tx rolls back & staged manifest is removed!
    fs::create_dir_all(SnapshotManager::manifests_dir(store.store_dir())).unwrap();
    fs::create_dir_all(SnapshotManager::chunks_dir(store.store_dir())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let snaps_dir = SnapshotManager::snapshots_dir(store.store_dir());
        fs::set_permissions(&snaps_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let err = store.compact_local(1, true);
        fs::set_permissions(&snaps_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.is_err());
    }
    // Staged manifest must have been removed on activation failure
    let manifests: Vec<_> = fs::read_dir(SnapshotManager::manifests_dir(store.store_dir()))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(manifests.is_empty());
    // Live SQLite MUST still contain the expired recall_trace (transaction rolled back!)
    assert_eq!(store.table_counts().unwrap()["recall_traces"], 1);
    assert!(store.doctor_verify().unwrap().ok);

    // Now real compact_local succeeds and prunes expired trace
    let (m1, r1) = store.compact_local(1, true).unwrap();
    assert_eq!(r1.expired_rows_pruned, 1);
    assert!(r1.warnings.is_empty());
    assert_eq!(store.table_counts().unwrap()["recall_traces"], 0);
    assert!(store.doctor_verify().unwrap().ok);

    // 2. activate_local_snapshot & gc_old_local_snapshots fail closed on nonexistent target manifest
    assert!(SnapshotManager::activate_local_snapshot(store.store_dir(), "snap-does-not-exist")
        .unwrap_err()
        .to_string()
        .contains("manifest file does not exist"));
    let gc_err = SnapshotManager::gc_old_local_snapshots(store.store_dir(), "snap-does-not-exist")
        .unwrap_err()
        .to_string();
    assert!(gc_err.contains("refusing to GC"));
    // Existing snapshot manifest & chunks must still be intact!
    assert!(SnapshotManager::manifest_path(store.store_dir(), &m1.snapshot_id).exists());

    // 3. stage_local_snapshot -> abort_staged_snapshot leaves latest.json unchanged;
    //    stage_local_snapshot -> activate_staged_snapshot commits cleanly!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_staged_1".into(),
                timestamp: "2026-02-04T00:00:00Z".into(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: "staged op".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();
    let staged_abort = store.stage_local_snapshot(90).unwrap();
    assert_ne!(staged_abort.manifest.snapshot_id, m1.snapshot_id);
    assert_eq!(
        store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        m1.snapshot_id
    );
    store.abort_staged_snapshot(&staged_abort.manifest.snapshot_id);
    assert!(!SnapshotManager::manifest_path(store.store_dir(), &staged_abort.manifest.snapshot_id).exists());

    let staged_ok = store.stage_local_snapshot(90).unwrap();
    let act_rep = store.activate_staged_snapshot(&staged_ok).unwrap();
    assert_eq!(act_rep.snapshot_id, staged_ok.manifest.snapshot_id);
    assert_eq!(
        store.latest_local_snapshot().unwrap().unwrap().snapshot_id,
        staged_ok.manifest.snapshot_id
    );
    assert!(store.doctor_verify().unwrap().ok);

    // 4. gc_old_local_snapshots surfaces unlink errors cleanly for both manifests and chunks
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m_dir = SnapshotManager::manifests_dir(store.store_dir());
        let c_dir = SnapshotManager::chunks_dir(store.store_dir());
        fs::write(m_dir.join("snap-stale.json"), b"{}").unwrap();
        fs::write(c_dir.join("0000stale.chunk.zst"), b"stale").unwrap();
        fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&c_dir, fs::Permissions::from_mode(0o555)).unwrap();
        let (removed, warns) = SnapshotManager::gc_old_local_snapshots_with_warnings(
            store.store_dir(),
            &staged_ok.manifest.snapshot_id,
        )
        .unwrap();
        assert_eq!(removed, 0);
        assert_eq!(warns.len(), 2);
        assert!(SnapshotManager::gc_old_local_snapshots(
            store.store_dir(),
            &staged_ok.manifest.snapshot_id,
        )
        .is_err());
        fs::set_permissions(&m_dir, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&c_dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            SnapshotManager::gc_old_local_snapshots(
                store.store_dir(),
                &staged_ok.manifest.snapshot_id,
            )
            .unwrap(),
            2
        );
    }

    // 4b. gc_old_local_snapshots works cleanly when manifests/ exists without a chunks/ directory
    let no_chunks_dir = tempdir().unwrap();
    fs::create_dir_all(SnapshotManager::manifests_dir(no_chunks_dir.path())).unwrap();
    let empty_snap = kernel_store::SnapshotManifest {
        snapshot_id: "snap-no-chunks".into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: BTreeMap::new(),
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
    };
    fs::write(
        SnapshotManager::manifest_path(no_chunks_dir.path(), "snap-no-chunks"),
        serde_json::to_vec(&empty_snap).unwrap(),
    )
    .unwrap();
    assert_eq!(
        SnapshotManager::gc_old_local_snapshots(no_chunks_dir.path(), "snap-no-chunks").unwrap(),
        0
    );

    // 5. Corrupt meta_state['covered_frontier'] fails closed instead of silently resetting to {}
    {
        let raw_conn = rusqlite::Connection::open(dir.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute(
                "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('covered_frontier', '{corrupt')",
                [],
            )
            .unwrap();
    }
    assert!(store
        .applied_frontier()
        .unwrap_err()
        .to_string()
        .contains("parse meta_state covered_frontier"));
}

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
    assert_eq!(comp_manifest.covered_frontier.get(&peer_rep), Some(&2));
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
    assert_eq!(staged.manifest.covered_frontier.get(&peer_rep), Some(&3));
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
    assert_eq!(manifest.covered_frontier.get(&peer_rep), Some(&2));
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
            schema_v: 1,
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
        schema_v: 1,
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
    assert!(merged_manifest.covered_frontier.get("rep_l").copied().unwrap_or(0) >= 1);
    assert!(merged_manifest.covered_frontier.get("rep_r").copied().unwrap_or(0) >= 1);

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
fn commit_ops_checked_covers_all_revision_targets_and_conflict_display() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = "2026-02-05T00:00:00Z".to_string();

    // Create initial Memory, Workstream, Todo, DailyNote with expected_revision == ""
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "m_cas".into(),
                key: "cas.mem".into(),
                name: "cas.mem".into(),
                title: "CAS Mem".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "workflow".into(),
                description: String::new(),
                body: "v1".into(),
                base_op_id: String::new(),
                pattern_key: String::new(),
                component: String::new(),
                kind: "memory".into(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("cas.mem".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    let dummy_op = OpPayload::TodoDelete {
        id: "tod_noop".into(),
        timestamp: now.clone(),
    };
    let m_rev = store.get_memory("cas.mem").unwrap().unwrap().revision;
    let err_m = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![dummy_op.clone()],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("cas.mem".into()),
                expected_revision: "wrong_rev".into(),
            }),
        )
        .unwrap_err();
    let conflict = err_m.downcast_ref::<RevisionConflictError>().unwrap();
    assert_eq!(conflict.expected, "wrong_rev");
    assert_eq!(conflict.actual, m_rev);
    assert!(conflict.to_string().contains("revision conflict"));

    // Workstream target
    store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::WorkstreamUpsert {
                    id: "ws_cas".into(),
                    slug: "cas-ws".into(),
                    title: "CAS WS".into(),
                    status: "active".into(),
                    goal: String::new(),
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
                    timestamp: now.clone(),
                },
            )],
            Some(&RevisionCheck {
                target: RevisionTarget::Workstream("cas-ws".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![("personal".into(), dummy_op.clone())],
            Some(&RevisionCheck {
                target: RevisionTarget::Workstream("cas-ws".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());

    // Todo target
    store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![(
                "personal".into(),
                OpPayload::TodoUpsert {
                    id: "tod_cas".into(),
                    workstream_id: Some("ws_cas".into()),
                    title: "CAS Todo".into(),
                    description: String::new(),
                    status: "next".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: now.clone(),
                },
            )],
            Some(&RevisionCheck {
                target: RevisionTarget::Todo("tod_cas".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_scoped_ops_checked(
            ActorRef::default(),
            vec![("personal".into(), dummy_op.clone())],
            Some(&RevisionCheck {
                target: RevisionTarget::Todo("tod_cas".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());

    // DailyNote target
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::DailyNoteUpsert {
                date: "2026-02-05".into(),
                headline: "CAS Daily".into(),
                summary: String::new(),
                user_notes: String::new(),
                highlights: vec![],
                tags: vec![],
                timestamp: now,
            }],
            Some(&RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-05".into()),
                expected_revision: String::new(),
            }),
        )
        .unwrap();
    assert!(store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![dummy_op],
            Some(&RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-05".into()),
                expected_revision: "stale".into(),
            }),
        )
        .unwrap_err()
        .downcast_ref::<RevisionConflictError>()
        .is_some());
}

#[test]
fn asset_upsert_lww_in_place_rename_and_snapshot_merge() {
    use kernel_core::models::AssetDescriptor;
    use kernel_core::ops::OpPayload;

    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let ts_created = "2026-01-27T00:00:00Z".to_string();
    let ts_renamed = "2026-01-28T00:00:00Z".to_string();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics_v1".into(),
                title: "Metrics".into(),
                description: "Latency series".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: "artifacts/shared/ops/metrics/v1-abc.parquet".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts_created.clone(),
            }],
        )
        .unwrap();

    // Newer AssetUpsert with the SAME id performs LWW in-place URI rename preserving id & created_at
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics".into(),
                title: "Metrics".into(),
                description: "Latency series".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: "artifacts/shared/ops/metrics/v1-abc.parquet".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts_renamed.clone(),
            }],
        )
        .unwrap();

    let renamed = store.get_asset("data://shared/ops/metrics").unwrap().unwrap();
    assert_eq!(renamed.id, "ast_lww_metrics");
    assert_eq!(renamed.created_at, ts_created);
    assert_eq!(renamed.uri, "data://shared/ops/metrics");
    assert!(store.get_asset("data://shared/ops/metrics_v1").unwrap().is_none());

    // Stale out-of-order replay of an older AssetUpsert with the SAME id MUST be ignored by LWW!
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics_v1".into(),
                title: "Stale Older Replay".into(),
                description: "stale".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "stale".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2020-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(
        store.get_asset("ast_lww_metrics").unwrap().unwrap().uri,
        "data://shared/ops/metrics"
    );

    assert!(store.doctor_verify().unwrap().ok);
    store.seal_wal().unwrap();
    let (local_manifest, _) = store.compact_local(30, true).unwrap();
    assert!(store.doctor_verify().unwrap().ok);

    // Older remote snapshot having the same asset id MUST NOT overwrite newer local Asset row
    let older_tmp = tempdir().unwrap();
    let older_store = Store::open(older_tmp.path()).unwrap();
    older_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_lww_metrics".into(),
                uri: "data://shared/ops/metrics_v1".into(),
                title: "Older Remote".into(),
                description: "old".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: String::new(),
                mount_name: "managed_local".into(),
                remote_prefix: String::new(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 128,
                object_count: 1,
                etag: "old".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2020-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    older_store.seal_wal().unwrap();
    let (older_manifest, _) = older_store.compact_local(30, true).unwrap();
    let older_chunks: Vec<(String, Vec<u8>)> = older_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &older_tmp.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();
    store
        .merge_remote_snapshot(&older_manifest, &older_chunks, &local_manifest, true)
        .unwrap();
    assert_eq!(
        store.get_asset("ast_lww_metrics").unwrap().unwrap().uri,
        "data://shared/ops/metrics"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn divergent_snapshot_merge_covers_all_21_variants_same_slug_fk_purged_transcripts_and_no_double_replay() {
    let local_dir = tempdir().unwrap();
    let remote_dir = tempdir().unwrap();
    let local_store = Store::open(local_dir.path()).unwrap();
    let remote_store = Store::open(remote_dir.path()).unwrap();

    let now = chrono::Utc::now();
    let ts_old = (now - chrono::Duration::hours(2)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let ts_new = (now - chrono::Duration::hours(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    // Seed remote (OLDER) state first so its HLCs are earlier than local's newer rows,
    // plus one remote-newer workstream colliding on slug ("slug-rem-wins") and one purged transcript!
    let tp_rem_keep = remote_store.home().join("rem-keep.jsonl");
    fs::write(
        &tp_rem_keep,
        "{\"role\":\"user\",\"content\":\"Purged on local, still present on remote\",\"timestamp\":\"2026-02-12T08:01:00Z\"}\n",
    )
    .unwrap();
    let ing_rk = remote_store
        .ingest_transcript_file(
            &tp_rem_keep,
            "generic",
            Some("ses_purged_local"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert!(!ing_rk.skipped);
    let tp_rem_purged = remote_store.home().join("rem-purged.jsonl");
    fs::write(
        &tp_rem_purged,
        "{\"role\":\"user\",\"content\":\"Will be purged on remote\",\"timestamp\":\"2026-02-12T08:02:00Z\"}\n",
    )
    .unwrap();
    let ing_rp = remote_store
        .ingest_transcript_file(
            &tp_rem_purged,
            "generic",
            Some("ses_purged_remote"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert!(!ing_rp.skipped);
    remote_store
        .purge_transcript_session("ses_purged_remote", ActorRef::default())
        .unwrap();

    remote_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_rem_slug_a".into(),
                    slug: "shared-slug-local-wins".into(),
                    title: "Older Remote WS".into(),
                    status: "active".into(),
                    goal: "old".into(),
                    current_state: "old".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_rem_shared".into(),
                    workstream_id: "ws_rem_slug_a".into(),
                    name: "shared.md".into(),
                    description: "older ref".into(),
                    kind: "reference".into(),
                    content_md: "Older remote ref".into(),
                    metadata: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_rem_only".into(),
                    workstream_id: "ws_rem_slug_a".into(),
                    name: "remote-only.md".into(),
                    description: "rem only".into(),
                    kind: "reference".into(),
                    content_md: "Preserved via ws_id_remap".into(),
                    metadata: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_merge".into(),
                    workstream_id: None,
                    title: "Old Todo".into(),
                    description: String::new(),
                    status: "inbox".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: ts_old.clone(),
                },
                OpPayload::MemoryUpsert {
                    id: "mem_merge_aaa".into(),
                    key: "merge.mem".into(),
                    name: "merge.mem".into(),
                    title: "Older Remote Mem".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "old".into(),
                    body: "old body".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: ts_old.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_merge_aaa".into(),
                    field: MemorySetField::Aliases,
                    value: "rem_alias".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem_merge_aaa".into(),
                    kind: EdgeKind::Related,
                    dst_id: "other.k".into(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_merge".into(),
                    external_dl_id: Some("DL-MERGE-1".into()),
                    timestamp: ts_old.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Inbox learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::TimelineAppend {
                    id: "tml_merge_1".into(),
                    timestamp: ts_old.clone(),
                    workstream_id: None,
                    todo_id: None,
                    kind: "note".into(),
                    summary: "Remote timeline".into(),
                    details: String::new(),
                    files: vec![],
                    commit_sha: String::new(),
                    metadata: json!({}),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_merge".into(),
                    uri: "view://shared/m/rcp".into(),
                    title: "Older Recipe".into(),
                    description: String::new(),
                    tier: "view".into(),
                    version: 1,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: ts_old.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "ev_merge".into(),
                    case_id: "CASE-MERGE".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "draft".into(),
                    description: "Older eval".into(),
                    question: "Q".into(),
                    active_answer_id: "a1".into(),
                    current_answer: json!({}),
                    answer_history: json!([]),
                    evidence: json!({}),
                    diagnostics: json!({}),
                    tags: vec![],
                    timestamp: ts_old.clone(),
                },
                OpPayload::EvalRunAppend {
                    run_id: "evr_merge".into(),
                    case_id: "CASE-MERGE".into(),
                    verdict: "pass".into(),
                    trace_id: String::new(),
                    summary: json!({}),
                    ran_at: ts_old.clone(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_merge".into(),
                    session_id: None,
                    question: "Q".into(),
                    step: Some(json!({"step": 1})),
                    outcome: Some("pending".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: ts_old.clone(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_merge".into(),
                    kind: "add_alias".into(),
                    status: "pending".into(),
                    title: "Pending prop".into(),
                    rationale: String::new(),
                    target_memory_key: "merge.mem".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: ts_old.clone(),
                },
                OpPayload::DreamRunUpsert {
                    run_id: "drm_merge".into(),
                    mode: "host_agent".into(),
                    status: "running".into(),
                    executor: "host".into(),
                    lease_expires_at: ts_new.clone(),
                    sessions_covered: vec![],
                    session_watermarks: BTreeMap::new(),
                    turns_scanned: 1,
                    proposals_created: 0,
                    notes: "running".into(),
                    started_at: ts_old.clone(),
                    completed_at: None,
                },
                OpPayload::TranscriptRemoteObjectRecorded {
                    session_id: "ses_purged_local".into(),
                    chunk_id: "chk_1".into(),
                    destination_id: "dest_1".into(),
                    remote_key: "k1".into(),
                    blake3_hash: "h1".into(),
                    encrypted: true,
                    timestamp: ts_old.clone(),
                },
                OpPayload::DailyNoteUpsert {
                    date: "2026-02-12".into(),
                    headline: "Old headline".into(),
                    summary: "old".into(),
                    user_notes: String::new(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: ts_old.clone(),
                },
                // Disjoint remote-only entities to exercise non-colliding merge insertion across all variants
                OpPayload::WorkstreamUpsert {
                    id: "ws_rem_disjoint".into(),
                    slug: "rem-disjoint".into(),
                    title: "Disjoint Remote WS".into(),
                    status: "active".into(),
                    goal: "disjoint".into(),
                    current_state: "disjoint".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_rem_disjoint".into(),
                    workstream_id: "ws_rem_disjoint".into(),
                    name: "disjoint.md".into(),
                    description: "disjoint".into(),
                    kind: "reference".into(),
                    content_md: "Disjoint ref".into(),
                    metadata: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_rem_disjoint".into(),
                    external_dl_id: None,
                    timestamp: ts_old.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Disjoint learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_rem_disjoint".into(),
                    uri: "view://shared/m/disjoint".into(),
                    title: "Disjoint Recipe".into(),
                    description: String::new(),
                    tier: "view".into(),
                    version: 1,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "draft".into(),
                    timestamp: ts_old.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "ev_rem_disjoint".into(),
                    case_id: "CASE-DISJOINT".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "draft".into(),
                    description: "Disjoint eval".into(),
                    question: "Q".into(),
                    active_answer_id: "a1".into(),
                    current_answer: json!({}),
                    answer_history: json!([]),
                    evidence: json!({}),
                    diagnostics: json!({}),
                    tags: vec![],
                    timestamp: ts_old.clone(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_rem_disjoint".into(),
                    session_id: None,
                    question: "Q".into(),
                    step: None,
                    outcome: Some("pending".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: ts_old.clone(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_rem_disjoint".into(),
                    kind: "add_alias".into(),
                    status: "pending".into(),
                    title: "Disjoint prop".into(),
                    rationale: String::new(),
                    target_memory_key: "merge.mem".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: ts_old.clone(),
                },
                OpPayload::DreamRunUpsert {
                    run_id: "drm_rem_disjoint".into(),
                    mode: "host_agent".into(),
                    status: "running".into(),
                    executor: "host".into(),
                    lease_expires_at: ts_new.clone(),
                    sessions_covered: vec![],
                    session_watermarks: BTreeMap::new(),
                    turns_scanned: 0,
                    proposals_created: 0,
                    notes: "disjoint".into(),
                    started_at: ts_old.clone(),
                    completed_at: None,
                },
            ],
        )
        .unwrap();

    // Wait a moment so local HLCs are strictly newer than remote HLCs
    std::thread::sleep(std::time::Duration::from_millis(5));

    // Seed local (NEWER) state across all tables + locally purged session + local unpurged session that remote purged
    let tp_loc_purged = local_store.home().join("loc-purged.jsonl");
    fs::write(
        &tp_loc_purged,
        "{\"role\":\"user\",\"content\":\"Locally purged\",\"timestamp\":\"2026-02-12T08:01:00Z\"}\n",
    )
    .unwrap();
    let ing_lp = local_store
        .ingest_transcript_file(
            &tp_loc_purged,
            "generic",
            Some("ses_purged_local"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert!(!ing_lp.skipped);
    local_store
        .purge_transcript_session("ses_purged_local", ActorRef::default())
        .unwrap();

    let tp_loc_will_be_purged = local_store.home().join("loc-to-purge.jsonl");
    fs::write(
        &tp_loc_will_be_purged,
        "{\"role\":\"user\",\"content\":\"Unpurged locally but remote purged it\",\"timestamp\":\"2026-02-12T08:02:00Z\"}\n",
    )
    .unwrap();
    let ing_lwp = local_store
        .ingest_transcript_file(
            &tp_loc_will_be_purged,
            "generic",
            Some("ses_purged_remote"),
            None,
            "/ws",
            "/ws",
            ActorRef::default(),
        )
        .unwrap();
    assert!(!ing_lwp.skipped);

    local_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_loc_slug_a".into(),
                    slug: "shared-slug-local-wins".into(),
                    title: "Newer Local WS".into(),
                    status: "active".into(),
                    goal: "new".into(),
                    current_state: "new".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts_new.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_loc_shared".into(),
                    workstream_id: "ws_loc_slug_a".into(),
                    name: "shared.md".into(),
                    description: "newer ref".into(),
                    kind: "reference".into(),
                    content_md: "Newer local ref".into(),
                    metadata: json!({}),
                    timestamp: ts_new.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_merge".into(),
                    workstream_id: None,
                    title: "Newer Local Todo".into(),
                    description: String::new(),
                    status: "done".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: ts_new.clone(),
                },
                OpPayload::MemoryUpsert {
                    id: "mem_merge_zzz".into(),
                    key: "merge.mem".into(),
                    name: "merge.mem".into(),
                    title: "Newer Local Mem".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "new".into(),
                    body: "new body".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: ts_new.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_merge_zzz".into(),
                    field: MemorySetField::Aliases,
                    value: "loc_alias".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_merge_zzz".into(),
                    field: MemorySetField::Aliases,
                    value: "rem_alias".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem_merge_zzz".into(),
                    kind: EdgeKind::Related,
                    dst_id: "other.k".into(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_merge_loc".into(),
                    external_dl_id: Some("DL-MERGE-1".into()),
                    timestamp: ts_new.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Promoted local learning".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["merge.mem".into()],
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_merge".into(),
                    uri: "view://shared/m/rcp".into(),
                    title: "Newer Local Recipe".into(),
                    description: String::new(),
                    tier: "view".into(),
                    version: 2,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts_new.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "ev_merge".into(),
                    case_id: "CASE-MERGE".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "verified".into(),
                    description: "Newer local eval".into(),
                    question: "Q".into(),
                    active_answer_id: "a2".into(),
                    current_answer: json!({}),
                    answer_history: json!([]),
                    evidence: json!({}),
                    diagnostics: json!({}),
                    tags: vec![],
                    timestamp: ts_new.clone(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_merge".into(),
                    session_id: None,
                    question: "Q".into(),
                    step: None,
                    outcome: Some("helpful".into()),
                    notes: Some("resolved locally".into()),
                    missing_target: None,
                    timestamp: ts_new.clone(),
                },
                OpPayload::ReflectionProposalUpsert {
                    id: "prp_merge".into(),
                    kind: "add_alias".into(),
                    status: "applied".into(),
                    title: "Applied prop".into(),
                    rationale: String::new(),
                    target_memory_key: "merge.mem".into(),
                    payload: json!({}),
                    source_trace_ids: vec![],
                    source_learning_ids: vec![],
                    source_turn_refs: vec![],
                    dream_run_id: None,
                    timestamp: ts_old.clone(),
                },
                OpPayload::ReflectionProposalResolve {
                    id: "prp_merge".into(),
                    status: "applied".into(),
                    timestamp: ts_new.clone(),
                },
                OpPayload::DreamRunUpsert {
                    run_id: "drm_merge".into(),
                    mode: "host_agent".into(),
                    status: "completed".into(),
                    executor: "host".into(),
                    lease_expires_at: ts_new.clone(),
                    sessions_covered: vec![],
                    session_watermarks: BTreeMap::new(),
                    turns_scanned: 5,
                    proposals_created: 1,
                    notes: "completed locally".into(),
                    started_at: ts_old.clone(),
                    completed_at: Some(ts_new.clone()),
                },
                OpPayload::TranscriptRemoteObjectDeleted {
                    destination_id: "dest_1".into(),
                    remote_key: "k1".into(),
                    timestamp: ts_new.clone(),
                },
                OpPayload::DailyNoteUpsert {
                    date: "2026-02-12".into(),
                    headline: "Newer local headline".into(),
                    summary: "new".into(),
                    user_notes: String::new(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: ts_new.clone(),
                },
            ],
        )
        .unwrap();

    // Also test remote-wins same-slug workstream collision (where local has older WS + ref, remote has newer WS + ref)
    local_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_loc_lose".into(),
                    slug: "shared-slug-remote-wins".into(),
                    title: "Older Local WS".into(),
                    status: "active".into(),
                    goal: "old".into(),
                    current_state: "old".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts_old.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_loc_keep".into(),
                    workstream_id: "ws_loc_lose".into(),
                    name: "local-kept.md".into(),
                    description: "kept".into(),
                    kind: "reference".into(),
                    content_md: "Kept on local id".into(),
                    metadata: json!({}),
                    timestamp: ts_old.clone(),
                },
            ],
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    remote_store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_rem_win".into(),
                    slug: "shared-slug-remote-wins".into(),
                    title: "Newer Remote WS".into(),
                    status: "active".into(),
                    goal: "new".into(),
                    current_state: "new".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: ts_new.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_rem_win".into(),
                    workstream_id: "ws_rem_win".into(),
                    name: "remote-win.md".into(),
                    description: "win".into(),
                    kind: "reference".into(),
                    content_md: "Remapped onto ws_loc_lose without FK error".into(),
                    metadata: json!({}),
                    timestamp: ts_new.clone(),
                },
            ],
        )
        .unwrap();

    // Seal remote WAL and save a copy of its sealed segment bytes before remote compaction prunes it.
    let rem_seg = remote_store.seal_wal().unwrap().unwrap();
    let rem_seg_name = rem_seg.file_name().unwrap().to_os_string();
    let rem_seg_bytes = fs::read(&rem_seg).unwrap();
    let rem_rep = remote_store.replica().replica_id;

    let (remote_manifest, _) = remote_store.compact_local(30, true).unwrap();
    let remote_chunks: Vec<(String, Vec<u8>)> = remote_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &remote_dir.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();

    local_store.seal_wal().unwrap();
    let (local_manifest, _) = local_store.compact_local(30, true).unwrap();

    // Place remote's sealed segment on local disk AFTER local compaction so build_shadow_merge_db
    // sees it on disk and proves it does NOT double-replay segments already covered by remote_manifest!
    let local_copy_dir = local_dir.path().join("store/ops").join(&rem_rep);
    fs::create_dir_all(&local_copy_dir).unwrap();
    fs::write(local_copy_dir.join(&rem_seg_name), &rem_seg_bytes).unwrap();

    let merge_rep = local_store
        .merge_remote_snapshot(&remote_manifest, &remote_chunks, &local_manifest, true)
        .unwrap();
    // Remote's sealed segment on local disk was already in remote_manifest.covered_frontier -> 0 tail segments replayed!
    assert_eq!(merge_rep.tail_segments_replayed, 0);

    // Verify every single merged invariant!
    assert_eq!(
        local_store.get_workstream_by_id_or_slug("shared-slug-local-wins").unwrap().unwrap().title,
        "Newer Local WS"
    );
    let refs_a = local_store.list_workstream_refs("ws_loc_slug_a").unwrap();
    assert_eq!(refs_a.len(), 2);
    let shared_ref = local_store
        .get_workstream_ref("ws_loc_slug_a", "shared.md")
        .unwrap()
        .unwrap();
    assert_eq!(shared_ref.content_md, "Newer local ref");
    assert!(local_store
        .get_workstream_ref("ws_loc_slug_a", "remote-only.md")
        .unwrap()
        .is_some());

    assert_eq!(
        local_store.get_workstream_by_id_or_slug("shared-slug-remote-wins").unwrap().unwrap().title,
        "Newer Remote WS"
    );
    let refs_b = local_store.list_workstream_refs("ws_loc_lose").unwrap();
    assert_eq!(refs_b.len(), 2);

    assert_eq!(local_store.get_todo("tod_merge").unwrap().unwrap().title, "Newer Local Todo");
    let merged_mem = local_store.get_memory("merge.mem").unwrap().unwrap();
    assert_eq!(merged_mem.id, "mem_merge_aaa"); // deterministic lexicographic convergence!
    assert_eq!(merged_mem.title, "Newer Local Mem");
    assert!(merged_mem.aliases.contains(&"loc_alias".to_string()));
    assert!(merged_mem.aliases.contains(&"rem_alias".to_string()));

    assert_eq!(
        local_store.get_learning("lrn_merge_loc").unwrap().unwrap().status,
        "promoted"
    );
    assert_eq!(
        local_store.get_recipe_by_id_or_uri("view://shared/m/rcp").unwrap().unwrap().title,
        "Newer Local Recipe"
    );
    assert_eq!(
        local_store.get_eval_case("CASE-MERGE").unwrap().unwrap().status,
        "verified"
    );
    let traces = local_store.list_recall_traces(50).unwrap();
    let trc = traces.iter().find(|t| t.trace_id == "trc_merge").unwrap();
    assert_eq!(trc.outcome, "helpful");
    let props = local_store
        .list_reflection_proposals(None, 50, &ScopeFilter::All)
        .unwrap();
    assert_eq!(
        props.iter().find(|p| p.id == "prp_merge").unwrap().status,
        "applied"
    );
    let dreams = local_store.list_dream_runs(20).unwrap();
    assert_eq!(
        dreams.iter().find(|d| d.run_id == "drm_merge").unwrap().status,
        "completed"
    );
    assert_eq!(
        local_store.get_daily_note("2026-02-12").unwrap().unwrap().headline,
        "Newer local headline"
    );
    // Purged sessions NEVER resurrect in either direction!
    let s_loc = local_store
        .get_transcript_session("ses_purged_local")
        .unwrap()
        .unwrap();
    assert!(s_loc.purged);
    assert_eq!(s_loc.turn_count, 0);
    let s_rem = local_store
        .get_transcript_session("ses_purged_remote")
        .unwrap()
        .unwrap();
    assert!(s_rem.purged);
    assert_eq!(s_rem.turn_count, 0);
    assert!(local_store.read_transcript_turns("ses_purged_remote", 0, 50).unwrap().is_empty());

    assert!(local_store.doctor_verify().unwrap().ok);

    // Also test symmetric reverse merge (remote_store merges local's newer merged snapshot over its older rows)
    // so BOTH (local_newer > remote_older) AND (remote_newer > local_older) branches are exercised for every entity!
    let merged_manifest = local_store.latest_local_snapshot().unwrap().unwrap();
    let merged_chunks: Vec<(String, Vec<u8>)> = merged_manifest
        .chunks
        .iter()
        .map(|c| {
            (
                c.blake3_hash.clone(),
                fs::read(SnapshotManager::chunk_path(
                    &local_dir.path().join("store"),
                    &c.blake3_hash,
                ))
                .unwrap(),
            )
        })
        .collect();
    remote_store
        .merge_remote_snapshot(&merged_manifest, &merged_chunks, &remote_manifest, true)
        .unwrap();
    assert_eq!(
        remote_store.get_workstream_by_id_or_slug("shared-slug-local-wins").unwrap().unwrap().title,
        "Newer Local WS"
    );
    assert_eq!(
        remote_store.get_recipe_by_id_or_uri("view://shared/m/rcp").unwrap().unwrap().title,
        "Newer Local Recipe"
    );
    assert_eq!(
        remote_store.get_eval_case("CASE-MERGE").unwrap().unwrap().status,
        "verified"
    );
    assert!(remote_store.get_transcript_session("ses_purged_local").unwrap().unwrap().purged);
    assert!(remote_store.doctor_verify().unwrap().ok);

    // Exercise default_empty_json_obj serde default for legacy DreamRunSnapRow lacking session_watermarks_json
    let legacy_drm: kernel_store::snapshot::DreamRunSnapRow = serde_json::from_value(json!({
        "run_id": "drm_legacy",
        "mode": "host_agent",
        "status": "completed",
        "executor": "host",
        "started_at": ts_old
    }))
    .unwrap();
    assert_eq!(legacy_drm.session_watermarks_json, "{}");
}

#[test]
fn compaction_heals_corrupted_local_snapshot_chunk_instead_of_reusing_it() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_chunk_heal".into(),
                    slug: "chunk-heal-ws".into(),
                    title: "Chunk Heal".into(),
                    status: "active".into(),
                    goal: "ensure corrupt chunk is overwritten on compaction".into(),
                    current_state: "ok".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_chunk_heal".into(),
                    workstream_id: "ws_chunk_heal".into(),
                    name: "notes.md".into(),
                    description: "unchanged ref bucket".into(),
                    kind: "reference".into(),
                    content_md: "# Stable Ref\nContent for chunk hash verification.".into(),
                    metadata: json!({}),
                    timestamp: kernel_core::models::now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();

    // 1. First compaction writes valid chunks
    let (m1, _) = store.compact_local(30, false).unwrap();
    let ref_chunk = m1
        .chunks
        .iter()
        .find(|c| c.kind == "refs")
        .expect("refs chunk must exist");
    let chunk_path = SnapshotManager::chunk_path(&store.store_dir(), &ref_chunk.blake3_hash);
    assert!(SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk.blake3_hash
    ));

    // 2. Corrupt the on-disk ref chunk file (same path, truncated garbage bytes) while SQLite remains healthy
    fs::write(&chunk_path, b"corrupted-truncated-chunk").unwrap();
    assert!(!SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk.blake3_hash
    ));

    // 3. Second compaction produces the identical ref chunk hash -> MUST detect mismatch and atomically heal the file!
    let (m2, _) = store.compact_local(30, true).unwrap();
    let ref_chunk2 = m2
        .chunks
        .iter()
        .find(|c| c.kind == "refs")
        .unwrap();
    assert_eq!(ref_chunk2.blake3_hash, ref_chunk.blake3_hash);
    assert!(SnapshotManager::has_valid_local_chunk(
        &store.store_dir(),
        &ref_chunk2.blake3_hash
    ));

    // 4. Wipe cache/index.db and reopen -> full snapshot rebuild MUST succeed cleanly!
    drop(store);
    fs::remove_file(dir.path().join("cache/index.db")).unwrap();
    let rebuilt = Store::open(dir.path()).unwrap();
    let r = rebuilt.get_workstream_ref("ws_chunk_heal", "ref_chunk_heal").unwrap().unwrap();
    assert!(r.content_md.contains("chunk hash verification"));
    assert!(rebuilt.doctor_verify().unwrap().ok);
}
