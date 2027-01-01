use kernel_core::hlc::Hlc;
use kernel_core::models::{
    AssetDescriptor, EdgeKind, MemorySetField, TodoAttachment,
};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{
    OpLogManager, SnapshotManager, Store,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;


pub(super) fn populate_all_18_tables(store: &Store) {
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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tp_path, host_hint: "generic", session_id_override: Some("ses_snap_1"), workstream_id: None, cwd: "/workspace/chaosfold", repo_root: "/workspace/chaosfold", actor: ActorRef::default() })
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
                    causality: None,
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
                    causality: None,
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
    let rcp_rev = store_a
        .get_recipe_by_id_or_uri("rcp_1")
        .unwrap()
        .unwrap()
        .revision;
    assert!(store_a
        .update_recipe_run_status_local(
            "rcp_1",
            &rcp_rev,
            "2026-01-21T08:05:00Z",
            "passed#fp_local_only",
        )
        .unwrap());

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
    let manifest_1_digests = store_a.control_plane_digests(false).unwrap();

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
    assert_eq!(
        store_b.control_plane_digests(false).unwrap(),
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
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("wal_checkpoint"), status: None, learning_type: None, source_slug: None, limit: 5, offset: 0 }, &ScopeFilter::All)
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
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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
                schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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
fn validate_manifest_contract_rejects_frontier_without_covered_segment_names() {
    let mut covered_frontier = BTreeMap::new();
    covered_frontier.insert("rep_demo".into(), 3);
    let invalid = kernel_store::SnapshotManifest {
        snapshot_id: "snap_missing_seg_names".into(),
        format_v: kernel_store::snapshot::SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-10T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: covered_frontier.into(),
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
        covered_segment_names: std::collections::BTreeSet::new(),
        retention: kernel_store::snapshot::RetentionSummary::default(),
    };
    let err = SnapshotManager::validate_manifest_contract(&invalid)
        .expect_err("non-empty covered_frontier without covered_segment_names must fail");
    assert!(
        err.to_string().contains("requires exact covered_segment_names"),
        "unexpected error: {err:#}"
    );
}

