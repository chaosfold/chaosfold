use super::snapshot_tests::populate_all_18_tables;
use chrono::{Duration, Utc};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::{
    OpLogManager, SnapshotManager, Store,
    SNAPSHOT_FORMAT_VERSION,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;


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
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tp_purged, host_hint: "generic", session_id_override: Some("ses_purged_cov"), workstream_id: None, cwd: "/ws", repo_root: "/ws", actor: ActorRef::default() })
        .unwrap();
    let _ = store
        .purge_transcript_session("ses_purged_cov", ActorRef::default())
        .unwrap();
    {
        let raw_conn = rusqlite::Connection::open(store.home().join("cache").join("index.db")).unwrap();
        let recent_ts = kernel_core::models::now_utc_rfc3339();
        raw_conn
            .execute_batch(&format!(
                "UPDATE todos SET attachments_json = 'not-json', updated_at = '{recent_ts}' WHERE id = 'tod_tombstone';"
            ))
            .unwrap();
    }
    // Verify out-of-order workstream_refs row (parent workstream not yet arrived) AND recent soft-deleted
    // memory retention preservation cleanly via an isolated in-memory DB.
    {
        let orph_dir = tempdir().unwrap();
        let mem_conn = rusqlite::Connection::open_in_memory().unwrap();
        kernel_store::schema::configure_and_init(&mem_conn).unwrap();
        let recent_ts = kernel_core::models::now_utc_rfc3339();
        let recent_ms = chrono::Utc::now().timestamp_millis();
        let recent_hlc = format!("{:016}-00000000-rep", recent_ms);
        mem_conn
            .execute_batch(&format!(
                "INSERT INTO workstream_refs(
                    id, workstream_id, name, description, kind, content_md, metadata_json, created_at, updated_at
                 ) VALUES (
                    'ref_orphan_fk', 'ws_nonexistent_fk', 'orph.md', '', 'reference', 'orphan', '{{}}',
                    '2026-01-21T08:00:00Z', '2026-01-21T08:00:00Z'
                 );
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
        let om = SnapshotManager::create_local_snapshot(
            &mem_conn,
            orph_dir.path(),
            BTreeMap::new(),
            std::collections::BTreeSet::new(),
            None,
            4096,
        )
        .unwrap();
        assert_eq!(om.table_counts.get("workstream_refs").copied(), Some(1));
        assert_eq!(om.table_counts.get("memories").copied(), Some(1));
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
        min_cli_version: None,
        created_at: "2026-01-21T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        covered_segment_names: std::collections::BTreeSet::new(),
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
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
        min_cli_version: None,
        created_at: "2026-01-21T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        covered_segment_names: std::collections::BTreeSet::new(),
        chunks: vec![kernel_store::SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: bad_zst_hash,
            raw_bytes: 10,
            compressed_bytes: bad_zst_bytes.len() as u64,
            row_count: 1,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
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
        .contains("unsupported snapshot format_v"));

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

    assert_eq!(
        pure_reopened.diff_control_plane_with(&comp_reopened, true).unwrap(),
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
        min_cli_version: None,
        created_at: "2026-02-04T00:00:00Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        covered_segment_names: std::collections::BTreeSet::new(),
        chunks: Vec::new(),
        table_counts: BTreeMap::new(),
        retention: kernel_store::RetentionSummary::default(),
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

    // 5. Corrupt meta_state['applied_segments'] fails closed instead of silently resetting to {}
    {
        let raw_conn = rusqlite::Connection::open(dir.path().join("cache").join("index.db")).unwrap();
        raw_conn
            .execute(
                "INSERT OR REPLACE INTO meta_state(key, value) VALUES ('applied_segments', '{corrupt')",
                [],
            )
            .unwrap();
    }
    assert!(store
        .applied_frontier()
        .unwrap_err()
        .to_string()
        .contains("parse meta_state applied_segments"));
}
