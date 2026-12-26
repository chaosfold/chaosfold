use kernel_core::models::EdgeKind;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use rusqlite::StatementStatus;
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

fn mk_memory_op(id: &str, key: &str, layer: &str, is_init: bool, ts: &str) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: format!("Title {}", key),
        layer: layer.into(),
        status: "active".into(),
        is_init,
        freshness_profile: "workflow".into(),
        description: format!("Operational runbook for {}", key),
        body: format!("service_metrics telemetry body for {}", key),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: "telemetry".into(),
        kind: "rule".into(),
        stage: String::new(),
        actionability: "high".into(),
        recurrence_count: 1,
        last_updated_at: ts.into(),
        last_confirmed_at: Some(ts.into()),
        verification_status: "verified".into(),
        provenance: json!({}),
    }
}

#[test]
fn l1_store_metrics_enforce_zero_rebuild_on_locate_and_single_rebuild_on_batch() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "l1-contract".into(),
        session_id: None,
    };

    let m0 = store.metrics_snapshot();
    assert_eq!(m0.graph_rebuilds, 0);
    assert_eq!(m0.activation_patches, 0);

    // 1. Batched structural commit of 100 memories -> strictly 1 graph rebuild (never N)
    let mut batch = Vec::with_capacity(101);
    batch.push(mk_memory_op(
        "mem_root",
        "demo.root",
        "abstract",
        true,
        "2026-01-15T00:00:00Z",
    ));
    for i in 0..100 {
        let id = format!("mem_leaf_{:03}", i);
        let key = format!("demo.leaf_{:03}", i);
        batch.push(mk_memory_op(&id, &key, "detailed", false, "2026-01-15T00:01:00Z"));
        batch.push(OpPayload::EdgeAdd {
            src_id: "mem_root".into(),
            kind: EdgeKind::LoadNext,
            dst_id: id,
        });
    }
    store.commit_ops(actor.clone(), Some("project:demo-lab"), batch).unwrap();
    let m1 = store.metrics_snapshot();
    assert_eq!(m1.graph_rebuilds, 1, "batched structural commit must trigger exactly 1 graph rebuild");
    assert_eq!(m1.activation_patches, 0);

    // 2. Locate trace -> 0 graph rebuilds, 0 activation patches, identical Arc pointer
    let g_before = store.graph();
    store
        .commit_ops(
            actor.clone(),
            Some("project:demo-lab"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_l1_locate".into(),
                session_id: None,
                question: "find service_metrics".into(),
                step: Some(json!({ "kind": "locate", "query": "service_metrics", "hits": ["demo.leaf_001"] })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: "2026-01-15T00:02:00Z".into(),
            }],
        )
        .unwrap();
    let m2 = store.metrics_snapshot();
    assert_eq!(m2.graph_rebuilds, 1);
    assert_eq!(m2.activation_patches, 0);
    assert!(Arc::ptr_eq(&g_before, &store.graph()));

    // 3. Missed feedback -> 0 graph rebuilds, 0 activation patches
    store
        .commit_ops(
            actor.clone(),
            Some("project:demo-lab"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_l1_locate".into(),
                session_id: None,
                question: "find service_metrics".into(),
                step: None,
                outcome: Some("missed".into()),
                notes: Some("missing node".into()),
                missing_target: Some("demo.missing".into()),
                timestamp: "2026-01-15T00:02:05Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(store.metrics_snapshot(), m2);

    // 4. Get + helpful feedback -> 0 graph rebuilds, 1 incremental activation patch
    store
        .commit_ops(
            actor,
            Some("project:demo-lab"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_l1_get".into(),
                session_id: None,
                question: "".into(),
                step: Some(json!({ "kind": "get", "key": "demo.leaf_050" })),
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: "2026-01-15T00:03:00Z".into(),
            }],
        )
        .unwrap();
    let m3 = store.metrics_snapshot();
    assert_eq!(m3.graph_rebuilds, 1, "activation update must NOT trigger full graph rebuild");
    assert_eq!(m3.activation_patches, 1);
    let g_after = store.graph();
    assert!(!Arc::ptr_eq(&g_before, &g_after));
    // L1 Copy-on-Write structural sharing contract: indexes and untouched nodes share exact Arcs!
    assert!(
        Arc::ptr_eq(&g_before.indexes, &g_after.indexes),
        "patch_activations must share GraphIndexes via Arc without cloning maps"
    );
    assert!(
        Arc::ptr_eq(&g_before.nodes_by_key["demo.leaf_001"], &g_after.nodes_by_key["demo.leaf_001"]),
        "untouched nodes must share GraphNodeSummary Arc across activation patches"
    );
    assert!(
        !Arc::ptr_eq(&g_before.nodes_by_key["demo.leaf_050"], &g_after.nodes_by_key["demo.leaf_050"]),
        "touched node must be CoW-cloned with updated activation score"
    );
}

#[test]
fn l1_sqlite_point_lookups_have_zero_fullscan_steps_and_zero_sort_steps() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    let mut ops = Vec::new();
    for i in 0..250 {
        let ts = format!("2026-01-15T00:{:02}:{:02}Z", i / 60, i % 60);
        ops.push(mk_memory_op(
            &format!("mem_q_{:03}", i),
            &format!("demo.q_{:03}", i),
            "detailed",
            false,
            &ts,
        ));
    }
    for i in 0..20 {
        let ts = format!("2026-01-15T01:{:02}:00Z", i);
        ops.push(OpPayload::WorkstreamUpsert {
            id: format!("ws_q_{:02}", i),
            slug: format!("demo-ws-{:02}", i),
            title: format!("Demo WS {}", i),
            status: "active".into(),
            goal: "Keep p99_ms below 250ms".into(),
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
            timestamp: ts.clone(),
        });
        ops.push(OpPayload::TodoUpsert {
            id: format!("tod_q_{:02}", i),
            workstream_id: Some(format!("ws_q_{:02}", i)),
            title: format!("Demo Todo {}", i),
            description: String::new(),
            status: "inbox".into(),
            priority: 1,
            due_at: None,
            source: "agent_extracted".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: ts,
        });
    }
    store.commit_ops(actor, Some("project:demo-lab"), ops).unwrap();

    let conn = crate::open_ro_index(&store);
    let point_queries: &[(&str, &str)] = &[
        ("SELECT id, title FROM memories WHERE key = ?1", "demo.q_125"),
        ("SELECT id, title FROM workstreams WHERE slug = ?1", "demo-ws-10"),
        ("SELECT id, title FROM todos WHERE id = ?1", "tod_q_10"),
        (
            "SELECT citation_days, fast_energy FROM memory_activation_stats WHERE memory_key = ?1",
            "demo.q_125",
        ),
    ];

    for (sql, param) in point_queries {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows: Vec<(String,)> = stmt
            .query_map([param], |r| Ok((format!("{:?}", r.get_ref(0)?),)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), 1, "expected 1 hit for {}", sql);
        let fullscan = stmt.get_status(StatementStatus::FullscanStep);
        let sort = stmt.get_status(StatementStatus::Sort);
        assert_eq!(fullscan, 0, "point lookup must not full-scan: {}", sql);
        assert_eq!(sort, 0, "point lookup must not sort: {}", sql);
    }
}

#[test]
fn l1_frozen_v2_oplog_fixture_replays_all_28_ops_26_snap_tables_and_rejects_legacy_versions() {
    let fixture_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/compat_v2_oplog.jsonl");
    let raw_wal = fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("failed reading {}: {}", fixture_path.display(), e));

    // Verify fixture exercises ALL 28 OpPayload wire tags at exact schema_v == 2.
    let mut op_tags = std::collections::BTreeSet::new();
    let mut parsed_envs = Vec::new();
    for line in raw_wal.lines().filter(|l| !l.trim().is_empty()) {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["schema_v"], json!(kernel_core::branding::OPLOG_SCHEMA_VERSION));
        op_tags.insert(v["payload"]["op"].as_str().unwrap().to_string());
        parsed_envs.push(serde_json::from_str::<kernel_core::ops::OpEnvelope>(line).unwrap());
    }
    assert_eq!(
        op_tags.len(),
        28,
        "compat_v2_oplog.jsonl must cover all 28 OpPayload variants, got: {:?}",
        op_tags
    );

    // 1. Replay frozen raw WAL verbatim into fresh Store
    let dir = tempdir().unwrap();
    let ops_dir = dir.path().join("store/ops");
    fs::create_dir_all(&ops_dir).unwrap();
    fs::write(ops_dir.join("current.wal"), raw_wal.as_bytes()).unwrap();

    let store = Store::open(dir.path()).unwrap();
    let root = store.get_memory("demo-lab.root").unwrap().expect("compat root");
    let leaf = store
        .get_memory("demo-lab.latency-budget")
        .unwrap()
        .expect("compat leaf");
    assert_eq!(root.title, "Demo Lab Root Router");
    assert!(leaf.aliases.contains(&"slo-canary-alias".to_string()));
    assert_eq!(
        store.graph().nodes_by_key["demo-lab.root"].load_next,
        vec!["demo-lab.latency-budget".to_string()]
    );
    let ws = store
        .get_workstream_by_id_or_slug("demo-lab-slo-rollout")
        .unwrap()
        .expect("compat workstream");
    assert_eq!(ws.id, "ws_compat_a");
    assert_eq!(ws.cautions, vec!["Verify index usage before deploy".to_string()]);
    assert!(store.get_workstream_by_id_or_slug("demo-lab-drop").unwrap().is_none());
    let todos = store.list_all_todos_in_scope(&ScopeFilter::All).unwrap();
    assert_eq!(todos.len(), 1);
    assert_eq!(todos[0].workstream_id.as_deref(), Some(ws.id.as_str()));
    let eval = store
        .get_eval_case("demo-lab.slo-guard")
        .unwrap()
        .expect("compat eval");
    assert_eq!(eval.status, "active");

    // 2. Compact with retention_days=0 into format_v=3 snapshot and assert ALL 26 Control Plane tables are populated!
    let (manifest, _) = store.compact_local(0, false).unwrap();
    assert_eq!(manifest.format_v, kernel_store::SNAPSHOT_FORMAT_VERSION);
    let expected_tables = [
        "workstreams",
        "workstream_id_aliases",
        "workstream_refs",
        "todos",
        "memories",
        "memory_id_aliases",
        "memory_edges",
        "memory_set_items",
        "memory_activation_stats",
        "learnings",
        "learning_id_aliases",
        "timeline_events",
        "assets",
        "asset_id_aliases",
        "scope_redirects",
        "entity_tombstones",
        "recipes",
        "eval_cases",
        "eval_runs",
        "recall_traces",
        "reflection_proposals",
        "transcript_sessions",
        "transcript_chunks",
        "transcript_remote_objects",
        "dream_runs",
        "daily_notes",
    ];
    assert_eq!(expected_tables.len(), 26);
    for tbl in expected_tables {
        assert!(
            manifest.table_counts.get(tbl).copied().unwrap_or(0) > 0,
            "compat_v2 snapshot must exercise table '{tbl}' (counts={:?})",
            manifest.table_counts
        );
    }

    // 3. Wipe cache/index.db, cold restore from format_v=3 snapshot, verify doctor parity
    drop(store);
    fs::remove_file(dir.path().join("cache/index.db")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    let doc = reopened.doctor_verify().unwrap();
    assert!(doc.ok, "doctor parity failed on frozen v2 fixture: {:?}", doc);
    assert!(reopened.get_memory("demo-lab.latency-budget").unwrap().is_some());

    // 4. Verify WAL batch framing (append_batch + BLAKE3 checksum) produces identical state!
    let dir_batch = tempdir().unwrap();
    {
        let mut mgr = kernel_store::OpLogManager::open(&dir_batch.path().join("store"), "rep_compat_a".into()).unwrap();
        mgr.append_batch(&parsed_envs).unwrap();
    }
    let batch_store = Store::open(dir_batch.path()).unwrap();
    assert!(batch_store.doctor_verify().unwrap().ok);
    assert!(
        reopened
            .diff_control_plane_with(&batch_store, true)
            .unwrap()
            .is_empty(),
        "raw WAL replay and checksummed WAL batch replay must produce identical state"
    );

    // 5. Strict schema_v rejection: both legacy schema_v=1 and future schema_v=3 fail closed without truncating WAL.
    for bad_v in [1u16, 3u16] {
        let bad_dir = tempdir().unwrap();
        let bad_wal = bad_dir.path().join("store/ops/current.wal");
        fs::create_dir_all(bad_wal.parent().unwrap()).unwrap();
        let mut bad_env = parsed_envs[0].clone();
        bad_env.schema_v = bad_v;
        let bad_bytes = format!("{}\n", serde_json::to_string(&bad_env).unwrap());
        fs::write(&bad_wal, &bad_bytes).unwrap();
        let err = Store::open(bad_dir.path())
            .err()
            .expect("unsupported schema_v must fail closed")
            .to_string();
        assert!(
            err.contains(&format!("unsupported OpEnvelope schema_v {bad_v}")),
            "unexpected error for schema_v={bad_v}: {err}"
        );
        assert_eq!(
            fs::read_to_string(&bad_wal).unwrap(),
            bad_bytes,
            "preflight failure must never truncate or mutate WAL bytes"
        );
    }
}

#[test]
fn l1_additive_indexes_install_without_v18_wipe_and_eliminate_sort_on_bundled_sqlite() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    // Seed realistic rows across memories, workstreams, refs, todos, and recall_traces
    let mut ops = Vec::new();
    ops.push(OpPayload::WorkstreamUpsert {
        id: "ws_idx_1".into(),
        slug: "demo-idx-ws".into(),
        title: "Index Test WS".into(),
        status: "active".into(),
        goal: "Verify bundled SQLite indexes".into(),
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
        timestamp: "2026-01-15T00:00:00Z".into(),
    });
    for i in 0..120 {
        let ts = format!("2026-01-15T00:{:02}:{:02}Z", i / 60, i % 60);
        ops.push(mk_memory_op(
            &format!("mem_idx_{:03}", i),
            &format!("demo.idx_{:03}", i),
            "detailed",
            false,
            &ts,
        ));
        ops.push(OpPayload::WorkstreamAddRef {
            ref_id: format!("ref_idx_{:03}", i),
            workstream_id: "ws_idx_1".into(),
            name: format!("doc_{:03}.md", i),
            description: "Synthetic ref".into(),
            kind: "reference".into(),
            content_md: format!("# Doc {}", i),
            metadata: json!({}),
            timestamp: ts.clone(),
        });
        ops.push(OpPayload::TodoUpsert {
            id: format!("tod_idx_{:03}", i),
            workstream_id: Some("ws_idx_1".into()),
            title: format!("Todo {}", i),
            description: String::new(),
            status: "inbox".into(),
            priority: 1,
            due_at: None,
            source: "agent_extracted".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: ts.clone(),
        });
        ops.push(OpPayload::RecallTraceUpsert {
            trace_id: format!("trc_idx_{:03}", i),
            session_id: None,
            question: "service_metrics".into(),
            step: Some(json!({ "kind": "locate", "query": "service_metrics" })),
            outcome: None,
            notes: None,
            missing_target: None,
            timestamp: ts,
        });
    }
    store.commit_ops(actor, Some("project:demo-lab"), ops).unwrap();

    // Record a machine-local ephemeral session, then simulate opening a pre-index v18 DB
    store.record_session_exploration("ses_v18_preserve").unwrap();
    drop(store);

    let db_path = dir.path().join("cache/index.db");
    {
        let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
        raw_conn
            .execute_batch(
                "DROP INDEX IF EXISTS idx_refs_ws_updated_name;
                 DROP INDEX IF EXISTS idx_recall_traces_updated;
                 DROP INDEX IF EXISTS idx_todos_ws_updated_active;
                 DROP INDEX IF EXISTS idx_memories_scope_recent;",
            )
            .unwrap();
    }

    // Reopen v18 DB: must install all 4 indexes via configure_and_init WITHOUT wiping ephemeral session!
    let reopened = Store::open(dir.path()).unwrap();
    let conn = crate::open_ro_index(&reopened);
    let preserved: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sessions WHERE session_id = 'ses_v18_preserve'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(preserved, 1, "additive indexes must NOT wipe ephemeral v18 runtime tables");

    // Verify zero Sort steps (and zero FullscanStep on selective queries) in bundled SQLite
    let mut s_traces = conn
        .prepare("SELECT trace_id FROM recall_traces ORDER BY updated_at DESC LIMIT 20")
        .unwrap();
    let traces: Vec<String> = s_traces
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(traces.len(), 20);
    assert_eq!(s_traces.get_status(StatementStatus::Sort), 0);

    let selective_ordered: &[(&str, &str, usize)] = &[
        (
            "SELECT id FROM workstream_refs WHERE workstream_id = ?1 ORDER BY updated_at DESC, name ASC LIMIT 10",
            "ws_idx_1",
            10,
        ),
        (
            "SELECT id FROM todos WHERE workstream_id = ?1 AND deleted = 0 ORDER BY updated_at DESC LIMIT 20",
            "ws_idx_1",
            20,
        ),
        (
            "SELECT id FROM memories WHERE scope_id = ?1 AND deleted = 0 AND last_updated_at != '' ORDER BY last_updated_at DESC LIMIT 10",
            "project:demo-lab",
            10,
        ),
    ];
    for (sql, param, expected_len) in selective_ordered {
        let mut stmt = conn.prepare(sql).unwrap();
        let rows: Vec<String> = stmt
            .query_map([param], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows.len(), *expected_len, "unexpected row count for {}", sql);
        assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0, "unexpected FullscanStep for {}", sql);
        assert_eq!(stmt.get_status(StatementStatus::Sort), 0, "unexpected Sort for {}", sql);
    }
}

#[test]
fn l1_streaming_snapshot_writer_bounds_buffered_records_and_bytes() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    let mut ops = Vec::with_capacity(320);
    ops.push(OpPayload::WorkstreamUpsert {
        id: "ws_stream_1".into(),
        slug: "stream-snap-ws".into(),
        title: "Streaming Snapshot WS".into(),
        status: "active".into(),
        goal: "Verify bounded chunk streaming".into(),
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
        timestamp: "2026-01-15T00:00:00Z".into(),
    });
    for i in 0..300 {
        let ts = format!("2026-01-15T00:{:02}:{:02}Z", i / 60, i % 60);
        ops.push(mk_memory_op(
            &format!("mem_str_{:03}", i),
            &format!("demo.str_{:03}", i),
            "detailed",
            false,
            &ts,
        ));
    }
    for i in 0..10 {
        ops.push(OpPayload::WorkstreamAddRef {
            ref_id: format!("ref_str_{:02}", i),
            workstream_id: "ws_stream_1".into(),
            name: format!("report_{:02}.md", i),
            description: "Synthetic ref".into(),
            kind: "reference".into(),
            content_md: format!("# Report {}\n{}", i, "telemetry ".repeat(40)),
            metadata: json!({}),
            timestamp: "2026-01-15T00:10:00Z".into(),
        });
    }
    store.commit_ops(actor, Some("project:demo-lab"), ops).unwrap();

    let conn = crate::open_ro_index(&store);
    let chunk_limit = 2048usize;
    let (manifest, stats) = kernel_store::SnapshotManager::write_staged_local_snapshot_with_stats(
        &conn,
        store.store_dir(),
        Default::default(),
        Default::default(),
        None,
        chunk_limit,
    )
    .unwrap();
    assert!(manifest.chunks.len() > 20, "expected many streamed chunks, got {}", manifest.chunks.len());
    assert!(
        stats.peak_buffered_records < 20,
        "streaming snapshot buffered too many records at once: {}",
        stats.peak_buffered_records
    );
    assert!(
        stats.peak_buffered_bytes <= chunk_limit * 2,
        "streaming snapshot exceeded bounded chunk buffer: {} > {}",
        stats.peak_buffered_bytes,
        chunk_limit * 2
    );
    assert!(store.doctor_verify().unwrap().ok);
}
