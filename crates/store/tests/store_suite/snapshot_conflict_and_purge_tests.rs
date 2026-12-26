use kernel_core::models::{EdgeKind, MemorySetField, TodoAttachment};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::{SnapshotManager, Store};
use serde_json::json;
use std::fs;
use tempfile::tempdir;

fn mk_mem_op(
    id: &str,
    key: &str,
    title: &str,
    description: &str,
    body: &str,
    base_op_id: &str,
    ts: &str,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: description.into(),
        body: body.into(),
        base_op_id: base_op_id.into(),
        causality: None,
        pattern_key: String::new(),
        component: "demo-lab".into(),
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

fn collect_chunks(
    store_dir: &std::path::Path,
    manifest: &kernel_store::SnapshotManifest,
) -> Vec<(String, Vec<u8>)> {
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

#[test]
fn p1_01_snapshot_merge_matches_incremental_conflict_disjoint_and_causal_semantics() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let dir_inc = tempdir().unwrap();
    let dir_snap_ab = tempdir().unwrap();
    let dir_snap_ba = tempdir().unwrap();

    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    let ts0 = "2026-02-12T08:00:00Z";
    let ts1 = "2026-02-12T08:01:00Z";
    let ts2 = "2026-02-12T08:02:00Z";

    // Seed shared base memory on A, replicate segment to B
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_mem_op("mem_c1", "demo.conflict", "Shared", "SLA", "Max p99_ms 250", "", ts0),
                mk_mem_op(
                    "mem_d1",
                    "demo.disjoint",
                    "Disjoint",
                    "Runbook",
                    "Intro\n\n## Alpha\nKeep",
                    "",
                    ts0,
                ),
            ],
        )
        .unwrap();
    let base_rev_c = store_a.memory_base_op_id("demo.conflict", true).unwrap();
    let base_rev_d = store_a.memory_base_op_id("demo.disjoint", true).unwrap();
    let seg_base = store_a.seal_wal().unwrap().unwrap();
    store_b.ingest_remote_segments(&[seg_base.clone()]).unwrap();

    // Divergent edits on A (earlier HLC) and B (later HLC)
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_mem_op(
                    "mem_c1",
                    "demo.conflict",
                    "From A",
                    "SLA",
                    "Max p99_ms 180",
                    &base_rev_c,
                    ts1,
                ),
                mk_mem_op(
                    "mem_d1",
                    "demo.disjoint",
                    "Disjoint",
                    "Runbook",
                    "Intro\n\n## Alpha\nKeep\n\n## Beta\nFrom A",
                    &base_rev_d,
                    ts1,
                ),
            ],
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    store_b
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_mem_op(
                    "mem_c1",
                    "demo.conflict",
                    "From B",
                    "SLA",
                    "Max p99_ms 120",
                    &base_rev_c,
                    ts2,
                ),
                mk_mem_op(
                    "mem_d1",
                    "demo.disjoint",
                    "Disjoint",
                    "Runbook",
                    "Intro\n\n## Alpha\nKeep\n\n## Gamma\nFrom B",
                    &base_rev_d,
                    ts2,
                ),
            ],
        )
        .unwrap();

    let seg_a = store_a.seal_wal().unwrap().unwrap();
    let seg_b = store_b.seal_wal().unwrap().unwrap();

    // Reference 1: Incremental OpLog merge
    let inc_store = Store::open(dir_inc.path()).unwrap();
    inc_store
        .ingest_remote_segments(&[seg_base.clone(), seg_a.clone(), seg_b.clone()])
        .unwrap();
    let inc_c = inc_store.get_memory("demo.conflict").unwrap().unwrap();
    let inc_d = inc_store.get_memory("demo.disjoint").unwrap().unwrap();
    assert_eq!(inc_c.body, "Max p99_ms 120");
    assert_eq!(inc_c.conflict_branches.len(), 1);
    assert_eq!(inc_c.conflict_branches[0].body, "Max p99_ms 180");
    assert_eq!(inc_d.body, "Intro\n\n## Alpha\nKeep\n\n## Gamma\nFrom B");
    assert_eq!(inc_d.conflict_branches.len(), 1);
    assert_eq!(inc_d.conflict_branches[0].body, "Intro\n\n## Alpha\nKeep\n\n## Beta\nFrom A");

    // Compact both A and B independently
    let (snap_a, _) = store_a.compact_local(0, true).unwrap();
    let chunks_a = collect_chunks(&dir_a.path().join("store"), &snap_a);
    let (snap_b, _) = store_b.compact_local(0, true).unwrap();
    let chunks_b = collect_chunks(&dir_b.path().join("store"), &snap_b);

    // Reference 2: Merge(SnapA, SnapB)
    let ab = Store::open(dir_snap_ab.path()).unwrap();
    ab.restore_from_remote_snapshot(&snap_a, &chunks_a, true).unwrap();
    ab.merge_remote_snapshot(&snap_b, &chunks_b, &snap_a, true).unwrap();

    // Reference 3: Merge(SnapB, SnapA) (commutativity!)
    let ba = Store::open(dir_snap_ba.path()).unwrap();
    ba.restore_from_remote_snapshot(&snap_b, &chunks_b, true).unwrap();
    ba.merge_remote_snapshot(&snap_a, &chunks_a, &snap_b, true).unwrap();

    for (label, st) in [("Merge(A,B)", &ab), ("Merge(B,A)", &ba)] {
        let mc = st.get_memory("demo.conflict").unwrap().unwrap();
        let md = st.get_memory("demo.disjoint").unwrap().unwrap();
        assert_eq!(mc.body, inc_c.body, "{label} conflict winner body mismatch");
        assert_eq!(mc.conflict_branches, inc_c.conflict_branches, "{label} conflict branches mismatch");
        assert_eq!(mc.revision, inc_c.revision, "{label} conflict revision mismatch");
        assert_eq!(md.body, inc_d.body, "{label} disjoint body mismatch");
        assert_eq!(md.conflict_branches, inc_d.conflict_branches, "{label} disjoint conflicts mismatch");
        assert_eq!(md.revision, inc_d.revision, "{label} disjoint revision mismatch");
        assert!(st.doctor_verify().unwrap().ok, "{label} doctor_verify failed");
    }

    // Causal resolution on AB clears conflicts; merging AB's resolved snapshot onto BA must NOT resurrect conflicts!
    let resolved_base = ab.memory_base_op_id("demo.conflict", true).unwrap();
    ab.commit_ops(
        ActorRef::default(),
        Some("project:demo-lab"),
        vec![mk_mem_op(
            "mem_c1",
            "demo.conflict",
            "Resolved",
            "SLA",
            "Max p99_ms 150 (resolved)",
            &resolved_base,
            "2026-02-12T08:05:00Z",
        )],
    )
    .unwrap();
    let (snap_res, _) = ab.compact_local(0, true).unwrap();
    let chunks_res = collect_chunks(&dir_snap_ab.path().join("store"), &snap_res);
    let ba_local = ba.latest_local_snapshot().unwrap().unwrap();
    ba.merge_remote_snapshot(&snap_res, &chunks_res, &ba_local, true)
        .unwrap();
    let ba_after = ba.get_memory("demo.conflict").unwrap().unwrap();
    assert_eq!(ba_after.body, "Max p99_ms 150 (resolved)");
    assert!(ba_after.conflict_branches.is_empty());
}

#[test]
fn p1_07_transcript_purge_finality_blocks_out_of_order_chunks_and_late_ingest() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ts = "2026-02-12T09:00:00Z";

    // 1. Purge session first, then apply out-of-order TranscriptChunkRecorded with a stray blob on disk
    store
        .purge_transcript_session("ses_ooo_purged", ActorRef::default())
        .unwrap();
    let rel = "blobs/transcripts/ses_ooo_purged/000001-deadbeef01234567.jsonl.zst";
    let stray_blob = dir.path().join("store").join(rel);
    fs::create_dir_all(stray_blob.parent().unwrap()).unwrap();
    fs::write(&stray_blob, b"stray-compressed-bytes").unwrap();
    assert!(stray_blob.exists());

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TranscriptChunkRecorded {
                chunk_id: "tchk_late_ooo".into(),
                session_id: "ses_ooo_purged".into(),
                host: "generic".into(),
                workstream_id: None,
                cwd: "/ws/demo-lab".into(),
                repo_root: "/ws/demo-lab".into(),
                blob_rel_path: rel.into(),
                blake3_hash: "deadbeef".into(),
                start_turn_index: 0,
                end_turn_index: 0,
                turn_count: 1,
                user_turn_count: 1,
                signal_count: 0,
                user_turn_bitmap: String::new(),
                signal_turn_bitmap: String::new(),
                first_ts: ts.into(),
                last_ts: ts.into(),
                timestamp: ts.into(),
            }],
        )
        .unwrap();

    // Stray physical blob MUST be unlinked and ZERO chunk metadata rows may exist!
    assert!(!stray_blob.exists(), "out-of-order chunk blob must be deleted for purged session");
    let conn = crate::open_ro_index(&store);
    let chunk_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM transcript_chunks WHERE session_id = 'ses_ooo_purged'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(chunk_cnt, 0, "purged session must never insert zombie transcript_chunks metadata");
    assert!(store.doctor_verify().unwrap().ok);

    // 2. Live ingest against purged session must skip without writing any physical blob file
    let src = dir.path().join("late_src.jsonl");
    fs::write(
        &src,
        "{\"role\":\"user\",\"content\":\"late turn\",\"timestamp\":\"2026-02-12T09:05:00Z\"}\n",
    )
    .unwrap();
    let rep = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &src, host_hint: "generic", session_id_override: Some("ses_ooo_purged"), workstream_id: None, cwd: "/ws/demo-lab", repo_root: "/ws/demo-lab", actor: ActorRef::default() })
        .unwrap();
    assert!(rep.skipped);
    assert_eq!(rep.skip_reason, "session was purged");
    let blobs_dir = dir.path().join("store/blobs/transcripts/ses_ooo_purged");
    let remaining_blobs = fs::read_dir(&blobs_dir)
        .map(|it| it.count())
        .unwrap_or(0);
    assert_eq!(remaining_blobs, 0);
}

#[test]
fn p1_08a_todo_attachment_local_path_never_persists_to_wal() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let (blob_file, abs_blob) = store.write_todo_image_blob(b"png-demo-bytes", "png").unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::TodoUpsert {
                id: "tod_att_wal".into(),
                workstream_id: None,
                title: "Verify image privacy".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![TodoAttachment {
                    blob_file: blob_file.clone(),
                    filename: "screenshot.png".into(),
                    mime_type: "image/png".into(),
                    byte_size: 14,
                    local_path: abs_blob.to_string_lossy().to_string(),
                }],
                timestamp: "2026-02-12T09:10:00Z".into(),
            }],
        )
        .unwrap();

    let raw_wal = fs::read_to_string(dir.path().join("store/ops/current.wal")).unwrap();
    assert!(
        !raw_wal.contains(&abs_blob.to_string_lossy().to_string()),
        "machine-local attachment path must never enter WAL"
    );
    let loaded = store.get_todo("tod_att_wal").unwrap().unwrap();
    assert_eq!(loaded.attachments.len(), 1);
    assert_eq!(loaded.attachments[0].blob_file, blob_file);
    assert_eq!(loaded.attachments[0].local_path, abs_blob.to_string_lossy());
}

#[test]
fn p2_09_store_live_config_retains_last_hot_reloaded_valid_config() {
    let dir = tempdir().unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "[transcripts]\nexclude_paths = [\"/startup-only\"]\n",
    )
    .unwrap();
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.live_config().transcripts.exclude_paths, vec!["/startup-only"]);

    // Hot-edit valid config B and observe it via live_config()
    fs::write(
        dir.path().join("config.toml"),
        "[transcripts]\nexclude_paths = [\"/hot-reloaded\"]\n",
    )
    .unwrap();
    assert_eq!(store.live_config().transcripts.exclude_paths, vec!["/hot-reloaded"]);

    // Corrupt config.toml -> MUST retain B (last hot-reloaded valid), NOT startup A or empty default!
    fs::write(dir.path().join("config.toml"), "[transcripts\nbroken = [").unwrap();
    assert_eq!(store.live_config().transcripts.exclude_paths, vec!["/hot-reloaded"]);
}

#[test]
fn p2_11_doctor_verify_is_read_only_and_flags_dangling_active_edges() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let src = dir.path().join("diag_src.jsonl");
    fs::write(
        &src,
        "{\"role\":\"user\",\"content\":\"diag turn\",\"timestamp\":\"2026-02-12T10:00:00Z\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &src, host_hint: "generic", session_id_override: Some("ses_doc_ro"), workstream_id: None, cwd: "/ws/demo-lab", repo_root: "/ws/demo-lab", actor: ActorRef::default() })
        .unwrap();
    store
        .purge_transcript_session("ses_doc_ro", ActorRef::default())
        .unwrap();

    // Place a sentinel file at the purged session's directory; read-only doctor_verify MUST NOT delete it!
    let sentinel = dir.path().join("store/blobs/transcripts/ses_doc_ro/sentinel.txt");
    fs::create_dir_all(sentinel.parent().unwrap()).unwrap();
    fs::write(&sentinel, b"do-not-delete").unwrap();

    let clean_doc = store.doctor_verify().unwrap();
    assert!(clean_doc.ok);
    assert!(sentinel.exists(), "doctor_verify must be strictly read-only and never delete files");

    // Add an active memory with a dangling LoadNext edge -> doctor_verify.ok MUST become false!
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_mem_op("mem_src", "demo.src", "Src", "Desc", "Body", "", "2026-02-12T10:01:00Z"),
                OpPayload::EdgeAdd {
                    src_id: "mem_src".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "demo.nonexistent_target".into(),
                },
            ],
        )
        .unwrap();
    let bad_doc = store.doctor_verify().unwrap();
    assert!(!bad_doc.ok, "dangling active load_next edge must fail doctor_verify.ok");
    assert_eq!(bad_doc.dangling_active_load_next, vec!["demo.src -> demo.nonexistent_target"]);
}

#[test]
fn perf_7_5_list_memories_batch_parity_and_perf_7_6_single_pass_ref_buckets() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let ts = "2026-02-12T11:00:00Z";

    let mut ops = vec![
        mk_mem_op("mem_a", "demo.a", "Alpha", "D1", "Body A", "", ts),
        mk_mem_op("mem_b", "demo.b", "Beta", "D2", "Body B", "", ts),
        OpPayload::MemoryUpsert {
            id: "mem_inactive".into(),
            key: "demo.c_inactive".into(),
            name: "demo.c_inactive".into(),
            title: "Inactive".into(),
            layer: "detailed".into(),
            status: "archived".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "Old".into(),
            body: "Old body".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: ts.into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
        OpPayload::MemorySetAdd {
            memory_id: "mem_a".into(),
            field: MemorySetField::Tags,
            value: "team-alpha".into(),
        },
        OpPayload::MemorySetAdd {
            memory_id: "mem_a".into(),
            field: MemorySetField::Aliases,
            value: "alpha-alias".into(),
        },
        OpPayload::MemorySetAdd {
            memory_id: "mem_b".into(),
            field: MemorySetField::RelatedFiles,
            value: "src/metrics.rs".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "mem_a".into(),
            kind: EdgeKind::LoadNext,
            dst_id: "mem_b".into(),
        },
        OpPayload::EdgeAdd {
            src_id: "demo.b".into(),
            kind: EdgeKind::Related,
            dst_id: "mem_a".into(),
        },
    ];
    for i in 0..12 {
        let ws_id = format!("ws_bkt_{:02}", i);
        ops.push(OpPayload::WorkstreamUpsert {
            id: ws_id.clone(),
            slug: format!("demo-bkt-{:02}", i),
            title: format!("Bucket WS {}", i),
            status: "active".into(),
            goal: "Verify multi-bucket ref streaming".into(),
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
            timestamp: ts.into(),
        });
        for r in 0..2 {
            ops.push(OpPayload::WorkstreamAddRef {
                ref_id: format!("ref_{:02}_{}", i, r),
                workstream_id: ws_id.clone(),
                name: format!("doc_{}.md", r),
                description: "Ref doc".into(),
                kind: "reference".into(),
                content_md: format!("# Ref {} / {}\nservice_metrics p99_ms", i, r),
                metadata: json!({}),
                timestamp: ts.into(),
            });
        }
    }
    store.commit_ops(ActorRef::default(), Some("project:demo-lab"), ops).unwrap();

    // Perf 7.5: exact parity between single-connection batch list_memories() and per-id get_memory()
    for include_inactive in [false, true] {
        let listed = store.list_memories(include_inactive).unwrap();
        assert_eq!(listed.len(), if include_inactive { 3 } else { 2 });
        for mem in &listed {
            let direct = store.get_memory(&mem.id).unwrap().unwrap();
            assert_eq!(serde_json::to_value(mem).unwrap(), serde_json::to_value(&direct).unwrap());
        }
    }

    // Perf 7.6: multi-bucket workstream_refs snapshot streaming roundtrip + doctor parity
    let (manifest, _rep) = store.compact_local_with_chunk_limit(0, false, 1024).unwrap();
    assert_eq!(manifest.table_counts.get("workstream_refs").copied(), Some(24));
    let ref_chunks: Vec<_> = manifest.chunks.iter().filter(|c| c.kind == "refs").collect();
    assert!(ref_chunks.len() >= 2, "expected multiple ref buckets across 12 workstreams");
    assert!(store.doctor_verify().unwrap().ok);
}
