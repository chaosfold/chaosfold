use kernel_core::ops::ActorRef;
use kernel_store::Store;
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::{Arc, Barrier};
use std::thread;
use tempfile::tempdir;

#[test]
fn p1_01_post_commit_auto_seal_failure_preserves_committed_transcript_blob() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("config.toml"), "wal_seal_ops = 1\n").unwrap();
    let store = Store::open(dir.path()).unwrap();

    let tx_path = dir.path().join("demo_post_commit.jsonl");
    fs::write(
        &tx_path,
        concat!(
            "{\"role\":\"user\",\"content\":\"Verify post-commit blob durability\",\"timestamp\":\"2026-02-12T10:00:00Z\"}\n",
            "{\"role\":\"assistant\",\"content\":\"Committed blob must remain on disk\",\"timestamp\":\"2026-02-12T10:00:05Z\"}\n"
        ),
    )
    .unwrap();

    // Corrupt ops/seal.state.json so auto-seal fails AFTER WAL append + SQLite tx.commit() succeed.
    let seal_state_path = store.store_dir().join("ops").join("seal.state.json");
    fs::create_dir_all(seal_state_path.parent().unwrap()).unwrap();
    fs::write(&seal_state_path, "{ invalid seal json").unwrap();

    let rep = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_path, host_hint: "generic", session_id_override: Some("ses_p1_01_durable"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
        .expect("durably committed transcript ingest must not return Err on post-commit auto-seal failure");
    assert!(!rep.skipped);
    assert_eq!(rep.new_turns, 2);

    // The TranscriptChunkRecorded op was durably committed; its blob MUST NOT have been deleted!
    let chunks = store.list_transcript_chunks_for_sync().unwrap();
    assert_eq!(chunks.len(), 1);
    let blob_path = store.data_store_dir().join(&chunks[0].blob_rel_path);
    assert!(
        blob_path.is_file(),
        "durably committed transcript blob was mistakenly deleted: {:?}",
        blob_path
    );
    let turns = store
        .read_transcript_turns("ses_p1_01_durable", 0, 20)
        .unwrap();
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].content, "Verify post-commit blob durability");

    // Once seal.state.json is repaired, re-ingesting must NOT duplicate chunks (cursor stayed aligned)
    fs::remove_file(&seal_state_path).unwrap();
    let replay_rep = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tx_path, host_hint: "generic", session_id_override: Some("ses_p1_01_durable"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
        .unwrap();
    assert!(replay_rep.skipped);
    assert_eq!(replay_rep.skip_reason, "no new bytes");
    assert_eq!(store.list_transcript_chunks_for_sync().unwrap().len(), 1);
}

#[test]
fn p1_08_concurrent_transcript_ingest_cursor_cas_prevents_overlap_and_rollback() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let tx_path = dir.path().join("demo_concurrent.jsonl");

    let mut initial = String::new();
    for i in 0..20 {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        initial.push_str(&format!(
            "{{\"role\":\"{}\",\"content\":\"turn {} payload\",\"timestamp\":\"2026-02-12T10:00:{:02}Z\"}}\n",
            role, i, i
        ));
    }
    fs::write(&tx_path, &initial).unwrap();

    // Wave 1: 6 threads race to ingest the initial 20 turns simultaneously
    let threads = 6usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);
    for _ in 0..threads {
        let s = store.clone();
        let p = tx_path.clone();
        let b = barrier.clone();
        handles.push(thread::spawn(move || {
            b.wait();
            s.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &p, host_hint: "generic", session_id_override: Some("ses_p1_08_cas"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .unwrap()
        }));
    }
    let reports_w1: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let committed_w1: usize = reports_w1.iter().filter(|r| !r.skipped).count();
    assert_eq!(committed_w1, 1, "exactly one thread must commit wave 1");

    // Wave 2: append 10 more turns + non-dialogue noise lines and race 6 threads again
    {
        let mut f = OpenOptions::new().append(true).open(&tx_path).unwrap();
        writeln!(f, "{{\"type\":\"system_heartbeat\",\"ok\":true}}").unwrap();
        for i in 20..30 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            writeln!(
                f,
                "{{\"role\":\"{}\",\"content\":\"turn {} payload\",\"timestamp\":\"2026-02-12T10:01:{:02}Z\"}}",
                role, i, i
            )
            .unwrap();
        }
    }
    let barrier2 = Arc::new(Barrier::new(threads));
    let mut handles2 = Vec::with_capacity(threads);
    for _ in 0..threads {
        let s = store.clone();
        let p = tx_path.clone();
        let b = barrier2.clone();
        handles2.push(thread::spawn(move || {
            b.wait();
            s.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &p, host_hint: "generic", session_id_override: Some("ses_p1_08_cas"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .unwrap()
        }));
    }
    let reports_w2: Vec<_> = handles2.into_iter().map(|h| h.join().unwrap()).collect();
    let committed_w2: usize = reports_w2.iter().filter(|r| !r.skipped).count();
    assert_eq!(committed_w2, 1, "exactly one thread must commit wave 2");

    // Verify zero overlapping chunks, zero duplicate turns, exact contiguous turn indices 0..30
    let conn = crate::open_ro_index(&store);
    let mut stmt = conn
        .prepare(
            "SELECT start_turn_index, end_turn_index FROM transcript_chunks
             WHERE session_id = 'ses_p1_08_cas' ORDER BY start_turn_index ASC",
        )
        .unwrap();
    let ranges: Vec<(i64, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(ranges, vec![(0, 19), (20, 29)]);

    let turns = store.read_transcript_turns("ses_p1_08_cas", 0, 50).unwrap();
    assert_eq!(turns.len(), 30);
    let unique_indices: BTreeSet<i64> = turns.iter().map(|t| t.turn_index).collect();
    assert_eq!(unique_indices.len(), 30);
    assert_eq!(*unique_indices.first().unwrap(), 0);
    assert_eq!(*unique_indices.last().unwrap(), 29);

    // Wave 3: 0-turn noise append raced across threads advances cursor monotonically with zero regressions
    {
        let mut f = OpenOptions::new().append(true).open(&tx_path).unwrap();
        writeln!(f, "{{\"type\":\"progress\",\"pct\":100}}").unwrap();
    }
    let final_len = fs::metadata(&tx_path).unwrap().len() as i64;
    let barrier3 = Arc::new(Barrier::new(4));
    let mut handles3 = Vec::new();
    for _ in 0..4 {
        let s = store.clone();
        let p = tx_path.clone();
        let b = barrier3.clone();
        handles3.push(thread::spawn(move || {
            b.wait();
            s.ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &p, host_hint: "generic", session_id_override: Some("ses_p1_08_cas"), workstream_id: None, cwd: "/Users/dev/demo-lab", repo_root: "/Users/dev/demo-lab", actor: ActorRef::default() })
            .unwrap()
        }));
    }
    for h in handles3 {
        let rep = h.join().unwrap();
        assert!(rep.skipped);
        assert_eq!(rep.byte_offset, final_len);
    }
    assert_eq!(store.list_transcript_chunks_for_sync().unwrap().len(), 2);
}

#[test]
fn p1_08_post_commit_auto_seal_failure_keeps_memory_graph_synced() {
    use kernel_core::ops::OpPayload;
    use serde_json::json;

    let dir = tempdir().unwrap();
    fs::write(dir.path().join("config.toml"), "wal_seal_ops = 1\n").unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Corrupt ops/seal.state.json so post-commit auto-seal fails AFTER SQLite tx.commit().
    let seal_state_path = store.store_dir().join("ops").join("seal.state.json");
    fs::create_dir_all(seal_state_path.parent().unwrap()).unwrap();
    fs::write(&seal_state_path, "{ corrupt seal json").unwrap();

    let outcome = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::MemoryUpsert {
                id: "mem_p1_08_seal".into(),
                key: "personal.p108-seal-graph".into(),
                name: "p108-seal-graph".into(),
                title: "Post-commit graph sync".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "workflow".into(),
                description: "Must be visible in MemoryGraph even if auto-seal fails".into(),
                body: "SQLite and MemoryGraph must never diverge on seal error.".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "memory".into(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-02-12T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .expect("durably committed write must return Ok with maintenance warnings on auto-seal failure");
    assert_eq!(outcome.envelopes.len(), 1);
    assert!(
        outcome
            .maintenance_warnings
            .iter()
            .any(|w| w.contains("wal_auto_seal_failed") && w.contains("seal.state.json")),
        "expected wal_auto_seal_failed warning, got {:?}",
        outcome.maintenance_warnings
    );

    // Both durable SQLite projection AND live ArcSwap MemoryGraph MUST see the committed node.
    let mem = store
        .get_memory("personal.p108-seal-graph")
        .unwrap()
        .expect("committed memory must exist in SQLite");
    assert_eq!(mem.title, "Post-commit graph sync");

    let graph = store.graph();
    let node = graph
        .nodes_by_key
        .get("personal.p108-seal-graph")
        .expect("committed memory must immediately appear in live MemoryGraph");
    assert_eq!(node.title, "Post-commit graph sync");
}

fn make_workstream_op(
    op_id: &str,
    hlc_ms: i64,
    replica: &str,
    ws_id: &str,
    slug: &str,
    status: &str,
    provenance: serde_json::Value,
) -> kernel_core::ops::OpEnvelope {
    kernel_core::ops::OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: op_id.into(),
        hlc: kernel_core::hlc::Hlc {
            physical_ms: hlc_ms,
            logical: 0,
            replica_id: replica.into(),
        },
        replica_id: replica.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: kernel_core::ops::OpPayload::WorkstreamUpsert {
            id: ws_id.into(),
            slug: slug.into(),
            title: format!("Title {}", slug),
            status: status.into(),
            goal: "Goal".into(),
            current_state: "State".into(),
            cautions: Vec::new(),
            decisions: Vec::new(),
            blockers: Vec::new(),
            open_questions: Vec::new(),
            next_steps: Vec::new(),
            touched_files: Vec::new(),
            provenance,
            repo_refs: Vec::new(),
            canvas_layout: serde_json::json!({}),
            timestamp: format!("2026-02-12T10:00:{:02}Z", (hlc_ms % 60).max(0)),
        },
    }
}

struct TxChunkSpec<'a> {
    op_id: &'a str,
    hlc_ms: i64,
    replica: &'a str,
    chunk_id: &'a str,
    session_id: &'a str,
    ws_id: Option<&'a str>,
    range: (i64, i64),
    counts: (i64, i64, i64),
    bitmaps: (&'a str, &'a str),
}

fn make_tx_chunk_op(s: TxChunkSpec<'_>) -> kernel_core::ops::OpEnvelope {
    kernel_core::ops::OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: s.op_id.into(),
        hlc: kernel_core::hlc::Hlc {
            physical_ms: s.hlc_ms,
            logical: 0,
            replica_id: s.replica.into(),
        },
        replica_id: s.replica.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: kernel_core::ops::OpPayload::TranscriptChunkRecorded {
            chunk_id: s.chunk_id.into(),
            session_id: s.session_id.into(),
            host: "codex".into(),
            workstream_id: s.ws_id.map(str::to_string),
            cwd: "/Users/dev/demo-lab".into(),
            repo_root: "/Users/dev/demo-lab".into(),
            blob_rel_path: format!("blobs/transcripts/{}/{}.jsonl.zst", s.session_id, s.chunk_id),
            blake3_hash: blake3::hash(s.chunk_id.as_bytes()).to_hex().to_string(),
            start_turn_index: s.range.0,
            end_turn_index: s.range.1,
            turn_count: s.counts.0,
            user_turn_count: s.counts.1,
            signal_count: s.counts.2,
            user_turn_bitmap: s.bitmaps.0.into(),
            signal_turn_bitmap: s.bitmaps.1.into(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:05:00Z".into(),
            timestamp: "2026-02-12T10:05:00Z".into(),
        },
    }
}

fn ingest_remote_ops(store: &Store, tag: &str, ops: &[kernel_core::ops::OpEnvelope]) {
    let mut mgr = kernel_store::oplog::OpLogManager::open(store.store_dir(), tag.into()).unwrap();
    let segs = mgr.seal_envelopes_multi(ops).unwrap();
    store.ingest_remote_segments(&segs).unwrap();
}

fn read_snapshot_chunks(
    store_dir: &std::path::Path,
    manifest: &kernel_store::snapshot::SnapshotManifest,
) -> Vec<(String, Vec<u8>)> {
    manifest
        .chunks
        .iter()
        .map(|c| {
            let bytes = fs::read(kernel_store::snapshot::SnapshotManager::chunk_path(
                store_dir,
                &c.blake3_hash,
            ))
            .unwrap();
            (c.blake3_hash.clone(), bytes)
        })
        .collect()
}

#[test]
fn p0_01_transcript_workstream_attribution_converges_across_all_permutations_and_snapshot_cuts() {
    use kernel_store::replay_guard::compute_control_plane_digests;
    use rusqlite::Connection;
    use serde_json::json;

    // A < B < C; A and C collide on natural slug "shared-slug" -> alias C -> A.
    // Session has chunk1 bound to B and chunk2 bound to C. Every arrival order & snapshot cut
    // MUST converge to transcript_sessions.workstream_id == Some("ws_a").
    let ws_c = make_workstream_op("op_ws_c", 1_700_000_001_000, "rep_c", "ws_c", "shared-slug", "active", json!({}));
    let ws_b = make_workstream_op("op_ws_b", 1_700_000_002_000, "rep_b", "ws_b", "other-slug", "active", json!({}));
    let ws_a = make_workstream_op("op_ws_a", 1_700_000_003_000, "rep_a", "ws_a", "shared-slug", "active", json!({}));
    let chk_b = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_chk_b", hlc_ms: 1_700_000_004_000, replica: "rep_b",
        chunk_id: "tchk_b", session_id: "ses_p0_01", ws_id: Some("ws_b"),
        range: (0, 1), counts: (2, 1, 0), bitmaps: ("01", ""),
    });
    let chk_c = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_chk_c", hlc_ms: 1_700_000_005_000, replica: "rep_c",
        chunk_id: "tchk_c", session_id: "ses_p0_01", ws_id: Some("ws_c"),
        range: (2, 3), counts: (2, 1, 1), bitmaps: ("01", "02"),
    });

    // 6 permutations of the 3 conflicting events (ws_a alias convergence, chk_b, chk_c)
    // after base workstreams ws_c and ws_b exist, plus snapshot cuts between steps.
    let perms: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let ops3 = [ws_a.clone(), chk_b.clone(), chk_c.clone()];
    let mut baseline_digests = None;

    for (p_idx, perm) in perms.iter().enumerate() {
        for cut_after in 0..=3usize {
            let dir = tempdir().unwrap();
            let store = Store::open(dir.path()).unwrap();
            ingest_remote_ops(&store, "rep_base", &[ws_c.clone(), ws_b.clone()]);
            for (step, &op_idx) in perm.iter().enumerate() {
                ingest_remote_ops(&store, &format!("rep_s{}", step), &[ops3[op_idx].clone()]);
                if step + 1 == cut_after {
                    let _ = store.compact_local(0, false).unwrap();
                }
            }
            let sess = store
                .get_transcript_session("ses_p0_01")
                .unwrap()
                .expect("session must exist");
            assert_eq!(
                sess.workstream_id.as_deref(),
                Some("ws_a"),
                "perm {:?} cut_after {} diverged on transcript_sessions.workstream_id",
                perm,
                cut_after
            );
            let doc = store.doctor_verify().unwrap();
            assert!(doc.ok, "doctor_verify failed for perm {:?} cut {}: {:?}", perm, cut_after, doc);

            let conn = Connection::open(dir.path().join("cache").join("index.db")).unwrap();
            let digests = compute_control_plane_digests(&conn, false).unwrap();
            if let Some(ref base) = baseline_digests {
                assert_eq!(
                    &digests, base,
                    "Control Plane digest mismatch for perm #{} {:?} cut_after {}",
                    p_idx, perm, cut_after
                );
            } else {
                baseline_digests = Some(digests);
            }
        }
    }

    // Also prove snapshot-merge between two divergent replicas (Replica 1 has B+C; Replica 2 has alias C->A)
    let dir1 = tempdir().unwrap();
    let dir2 = tempdir().unwrap();
    let s1 = Store::open(dir1.path()).unwrap();
    let s2 = Store::open(dir2.path()).unwrap();
    ingest_remote_ops(&s1, "rep_r1", &[ws_c.clone(), ws_b.clone(), chk_b.clone(), chk_c.clone()]);
    assert_eq!(s1.get_transcript_session("ses_p0_01").unwrap().unwrap().workstream_id.as_deref(), Some("ws_b"));
    let (snap1, _) = s1.compact_local(0, false).unwrap();

    ingest_remote_ops(&s2, "rep_r2", &[ws_c, ws_b, ws_a]);
    let (snap2, _) = s2.compact_local(0, false).unwrap();
    let chunks2 = read_snapshot_chunks(s2.store_dir(), &snap2);
    s1.merge_remote_snapshot(&snap2, &chunks2, &snap1, false).unwrap();

    assert_eq!(
        s1.get_transcript_session("ses_p0_01").unwrap().unwrap().workstream_id.as_deref(),
        Some("ws_a"),
        "snapshot merge MUST reconcile transcript_sessions.workstream_id from raw chunk bindings"
    );
    let conn1 = Connection::open(dir1.path().join("cache").join("index.db")).unwrap();
    let merged_digests = compute_control_plane_digests(&conn1, false).unwrap();
    assert_eq!(&merged_digests, baseline_digests.as_ref().unwrap());
}

#[test]
fn p1_04_overlapping_transcript_chunks_exact_bitmap_counts_prevent_double_counting() {
    use kernel_core::models::encode_turn_offset_bitmap;

    // Exact Codex counterexample:
    // Turn 0: User, no signal
    // Turn 1: Assistant, no signal
    // Turn 2: User + Signal
    // Turn 3: Assistant, no signal
    // Replica A records [0,2]; Replica B records [0,0] and [1,3].
    let u_0_2 = encode_turn_offset_bitmap(0, &[0, 2]);
    let s_0_2 = encode_turn_offset_bitmap(0, &[2]);
    let u_0_0 = encode_turn_offset_bitmap(0, &[0]);
    let u_1_3 = encode_turn_offset_bitmap(1, &[2]);
    let s_1_3 = encode_turn_offset_bitmap(1, &[2]);
    let c_0_2 = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_ov_a", hlc_ms: 1_700_000_010_000, replica: "rep_a",
        chunk_id: "tchk_0_2", session_id: "ses_p1_04", ws_id: None,
        range: (0, 2), counts: (3, 2, 1), bitmaps: (&u_0_2, &s_0_2),
    });
    let c_0_0 = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_ov_b1", hlc_ms: 1_700_000_011_000, replica: "rep_b",
        chunk_id: "tchk_0_0", session_id: "ses_p1_04", ws_id: None,
        range: (0, 0), counts: (1, 1, 0), bitmaps: (&u_0_0, ""),
    });
    let c_1_3 = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_ov_b2", hlc_ms: 1_700_000_012_000, replica: "rep_b",
        chunk_id: "tchk_1_3", session_id: "ses_p1_04", ws_id: None,
        range: (1, 3), counts: (3, 1, 1), bitmaps: (&u_1_3, &s_1_3),
    });

    for (idx, order) in [
        [&c_0_2, &c_0_0, &c_1_3],
        [&c_0_0, &c_1_3, &c_0_2],
        [&c_1_3, &c_0_2, &c_0_0],
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        for (s_idx, op) in order.into_iter().enumerate() {
            ingest_remote_ops(&store, &format!("rep_ov_{}_{}", idx, s_idx), &[op.clone()]);
        }
        let sess = store.get_transcript_session("ses_p1_04").unwrap().unwrap();
        assert_eq!(sess.turn_count, 4, "logical turns must be 4");
        assert_eq!(sess.user_turn_count, 2, "turn 2 user must NOT be double-counted");
        assert_eq!(sess.signal_count, 1, "turn 2 signal must NOT be double-counted");

        // Survives snapshot compact + cold rebuild
        let _ = store.compact_local(0, false).unwrap();
        assert!(store.doctor_verify().unwrap().ok);
    }
}

#[test]
fn p1_02_workstream_alias_convergence_preserves_dag_parentage_and_readiness() {
    use kernel_core::scope::ScopeFilter;
    use serde_json::json;

    let ws_a_done = make_workstream_op("op_dag_a", 1_700_000_020_000, "rep_a", "ws_a", "master-slug", "done", json!({}));
    let ws_c = make_workstream_op("op_dag_c", 1_700_000_019_000, "rep_b", "ws_c", "master-slug", "active", json!({}));
    let ws_child = make_workstream_op(
        "op_dag_child", 1_700_000_021_000, "rep_b", "ws_child", "child-slug", "active",
        json!({ "parent_workstream_id": "ws_c" }),
    );
    let ws_planned = make_workstream_op(
        "op_dag_planned", 1_700_000_022_000, "rep_b", "ws_planned", "planned-slug", "planned",
        json!({ "parent_workstream_id": "ws_c", "depends_on": ["ws_c"] }),
    );

    // 1. Incremental convergence: B creates ws_c + child + planned, then converges with ws_a (done).
    let dir_inc = tempdir().unwrap();
    let s_inc = Store::open(dir_inc.path()).unwrap();
    ingest_remote_ops(&s_inc, "rep_inc", &[ws_c.clone(), ws_child.clone(), ws_planned.clone(), ws_a_done.clone()]);

    // 2. Snapshot merge: Replica B snapshots ws_c + children; Replica A snapshots ws_a (done); merge!
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let s_a = Store::open(dir_a.path()).unwrap();
    let s_b = Store::open(dir_b.path()).unwrap();
    ingest_remote_ops(&s_a, "rep_da", &[ws_a_done]);
    let (snap_a, _) = s_a.compact_local(0, false).unwrap();
    ingest_remote_ops(&s_b, "rep_db", &[ws_c, ws_child, ws_planned]);
    let (snap_b, _) = s_b.compact_local(0, false).unwrap();
    let chunks_a = read_snapshot_chunks(s_a.store_dir(), &snap_a);
    s_b.merge_remote_snapshot(&snap_a, &chunks_a, &snap_b, false).unwrap();

    for (label, store) in [("incremental", &s_inc), ("snapshot_merge", &s_b)] {
        let child = store.get_workstream_by_id_or_slug("ws_child").unwrap().unwrap();
        assert_eq!(child.parent_workstream_id.as_deref(), Some("ws_a"), "{label}: child parent must resolve alias");
        let planned = store.get_workstream_by_id_or_slug("ws_planned").unwrap().unwrap();
        assert_eq!(planned.parent_workstream_id.as_deref(), Some("ws_a"), "{label}: planned parent must resolve alias");
        assert_eq!(planned.depends_on, vec!["ws_a".to_string()], "{label}: depends_on must resolve alias");

        let summaries = store.list_workstream_summaries(None, &ScopeFilter::All).unwrap();
        let master_sum = summaries.iter().find(|s| s.id == "ws_a").expect("master summary");
        assert_eq!(master_sum.child_workstreams_count, 2, "{label}: master must retain both children");
        assert_eq!(master_sum.active_children_count, 1, "{label}: active child count");
        assert_eq!(
            master_sum.ready_children_count, 1,
            "{label}: planned child depending on ws_c -> ws_a (done) must be READY, not waiting"
        );
        assert_eq!(master_sum.waiting_children_count, 0, "{label}: waiting count must be 0");
        assert!(store.doctor_verify().unwrap().ok, "{label}: doctor_verify must pass");
    }
}

#[test]
fn p2_03_replay_guard_detects_equal_cardinality_fts_content_drift() {
    use kernel_store::replay_guard::diff_control_plane_state;
    use rusqlite::Connection;
    use serde_json::json;

    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let s_a = Store::open(dir_a.path()).unwrap();
    let s_b = Store::open(dir_b.path()).unwrap();
    let ws = make_workstream_op("op_fts_1", 1_700_000_030_000, "rep_a", "ws_fts", "fts-slug", "active", json!({}));
    ingest_remote_ops(&s_a, "rep_fa", &[ws.clone()]);
    ingest_remote_ops(&s_b, "rep_fb", &[ws]);

    // Tamper with workstreams_fts in store B while keeping row_count == 1 identical!
    let conn_b = Connection::open(dir_b.path().join("cache").join("index.db")).unwrap();
    conn_b.execute("DELETE FROM workstreams_fts WHERE workstream_id = 'ws_fts'", []).unwrap();
    conn_b.execute(
        "INSERT INTO workstreams_fts(workstream_id, slug_tok, title_tok, goal_tok, structured_tok, state_tok)
         VALUES ('ws_fts', 'fts-slug', 'drifted-token', 'Goal', '', 'State')",
        [],
    ).unwrap();
    let conn_a = Connection::open(dir_a.path().join("cache").join("index.db")).unwrap();
    let diffs = diff_control_plane_state(&conn_a, &conn_b, false).unwrap();
    assert!(
        diffs.iter().any(|d| d.starts_with("workstreams_fts:")),
        "expected workstreams_fts equal-cardinality content drift to be detected, got {:?}",
        diffs
    );

    // Unregistered FTS column must also fail closed during schema classification verification
    conn_b.execute_batch(
        "DROP TABLE workstreams_fts;
         CREATE VIRTUAL TABLE workstreams_fts USING fts5(workstream_id UNINDEXED, slug_tok, extra_unregistered_col);",
    ).unwrap();
    let err = kernel_store::replay_guard::verify_sqlite_schema_classification(&conn_b).unwrap_err();
    assert!(
        err.to_string().contains("unregistered column(s) on FTS table 'workstreams_fts'"),
        "unexpected error: {err}"
    );

    // P2-03: Identical visible columns and rows, but `title_tok UNINDEXED` alters retrieval semantics ->
    // replay_guard must detect the FTS DDL drift in the digest!
    conn_b.execute_batch(
        "DROP TABLE workstreams_fts;
         CREATE VIRTUAL TABLE workstreams_fts USING fts5(
             workstream_id UNINDEXED,
             slug_tok,
             title_tok UNINDEXED,
             goal_tok,
             structured_tok,
             state_tok
         );",
    ).unwrap();
    let live_row: (String, String, String, String, String, String) = conn_a
        .query_row(
            "SELECT workstream_id, slug_tok, title_tok, goal_tok, structured_tok, state_tok FROM workstreams_fts",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .unwrap();
    conn_b.execute(
        "INSERT INTO workstreams_fts(workstream_id, slug_tok, title_tok, goal_tok, structured_tok, state_tok)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![live_row.0, live_row.1, live_row.2, live_row.3, live_row.4, live_row.5],
    ).unwrap();
    let ddl_diffs = diff_control_plane_state(&conn_a, &conn_b, false).unwrap();
    assert!(
        ddl_diffs.iter().any(|d| d.starts_with("workstreams_fts:")),
        "P2-03: UNINDEXED DDL drift with identical visible rows must be detected, got {:?}",
        ddl_diffs
    );
}

#[test]
fn new_p1_01_sqlite_v26_cache_auto_rebuilds_preserving_machine_local_state() {
    use rusqlite::Connection;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let op = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_v26_chunk",
        hlc_ms: 1_700_000_040_000,
        replica: "rep_v26",
        chunk_id: "chk_v26_1",
        session_id: "ses_v26",
        ws_id: Some("ws_v26"),
        range: (0, 1),
        counts: (2, 1, 0),
        bitmaps: ("01", ""),
    });
    ingest_remote_ops(&store, "rep_v26", &[op]);
    // Insert a machine-local ingest cursor row that MUST survive schema-26 -> schema-27 rebuild!
    {
        let conn = Connection::open(dir.path().join("cache").join("index.db")).unwrap();
        conn.execute(
            "INSERT INTO transcript_ingest_cursors(source_path, session_id, host, byte_offset, line_count, next_turn_index, chunk_seq, file_size, prefix_hash, updated_at)
             VALUES ('/demo/session.jsonl', 'ses_v26', 'codex', 4096, 12, 2, 1, 4096, 'deadbeef', '2026-02-12T10:00:00Z')",
            [],
        ).unwrap();
    }
    drop(store);

    // Downgrade `cache/index.db` to an actual 11-column v26 `transcript_chunks` table while
    // keeping `last_sealed_fingerprint` untouched (reproducing Codex NEW-P1-01).
    {
        let conn = Connection::open(dir.path().join("cache").join("index.db")).unwrap();
        conn.execute_batch(
            "DROP TABLE transcript_chunks;
             CREATE TABLE transcript_chunks (
                 chunk_id TEXT PRIMARY KEY,
                 session_id TEXT NOT NULL,
                 blob_rel_path TEXT NOT NULL,
                 blake3_hash TEXT NOT NULL,
                 start_turn_index INTEGER NOT NULL,
                 end_turn_index INTEGER NOT NULL,
                 turn_count INTEGER NOT NULL,
                 user_turn_count INTEGER NOT NULL DEFAULT 0,
                 signal_count INTEGER NOT NULL DEFAULT 0,
                 indexed_local INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL
             );
             UPDATE meta_state SET value = '26' WHERE key = 'schema_version';",
        )
        .unwrap();
    }

    let reopened = Store::open(dir.path()).unwrap();
    assert!(reopened.doctor_verify().unwrap().ok, "v26->v27 auto-rebuild must converge");
    let conn = Connection::open(dir.path().join("cache").join("index.db")).unwrap();
    let ver: String = conn
        .query_row("SELECT value FROM meta_state WHERE key = 'schema_version'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, kernel_core::branding::SQLITE_SCHEMA_VERSION.to_string());
    let raw_ws: Option<String> = conn
        .query_row("SELECT raw_workstream_id FROM transcript_chunks WHERE chunk_id = 'chk_v26_1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(raw_ws.as_deref(), Some("ws_v26"));
    let cursor_offset: i64 = conn
        .query_row("SELECT byte_offset FROM transcript_ingest_cursors WHERE source_path = '/demo/session.jsonl'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cursor_offset, 4096, "machine-local ingest cursor must survive v26->v27 rebuild");
}

#[test]
fn p0_01_historical_snapshot_missing_chunk_facts_fails_closed_and_hydrated_turns_converge() {
    use kernel_core::models::TranscriptTurn;
    use kernel_store::replay_guard::diff_control_plane_state;
    use kernel_store::snapshot::SnapshotRecord;
    use rusqlite::Connection;
    use serde_json::json;

    // 1. P0-01A: Pre-remediation format-3 TranscriptChunk JSON missing raw_workstream_id / bitmaps
    //    MUST fail closed at deserialization instead of silently defaulting to None/empty!
    let legacy_missing_all = json!({
        "t": "transcript_chunk",
        "d": {
            "chunk_id": "chk_old",
            "session_id": "ses_old",
            "blob_rel_path": "blobs/transcripts/ses_old/chk_old.jsonl.zst",
            "blake3_hash": "abc",
            "start_turn_index": 0,
            "end_turn_index": 1,
            "turn_count": 2,
            "user_turn_count": 1,
            "signal_count": 0,
            "created_at": "2026-02-12T10:00:00Z"
        }
    });
    assert!(
        serde_json::from_value::<SnapshotRecord>(legacy_missing_all).is_err(),
        "pre-remediation TranscriptChunk missing chunk facts must be rejected"
    );
    let legacy_missing_raw_ws = json!({
        "t": "transcript_chunk",
        "d": {
            "chunk_id": "chk_old",
            "session_id": "ses_old",
            "blob_rel_path": "blobs/transcripts/ses_old/chk_old.jsonl.zst",
            "blake3_hash": "abc",
            "start_turn_index": 0,
            "end_turn_index": 1,
            "turn_count": 2,
            "user_turn_count": 1,
            "signal_count": 0,
            "user_turn_bitmap": "01",
            "signal_turn_bitmap": "",
            "created_at": "2026-02-12T10:00:00Z"
        }
    });
    assert!(
        serde_json::from_value::<SnapshotRecord>(legacy_missing_raw_ws).is_err(),
        "TranscriptChunk missing raw_workstream_id key must be rejected"
    );
    let valid_explicit_null = json!({
        "t": "transcript_chunk",
        "d": {
            "chunk_id": "chk_ok",
            "session_id": "ses_ok",
            "blob_rel_path": "blobs/transcripts/ses_ok/chk_ok.jsonl.zst",
            "blake3_hash": "abc",
            "start_turn_index": 0,
            "end_turn_index": 1,
            "turn_count": 2,
            "user_turn_count": 1,
            "signal_count": 0,
            "raw_workstream_id": null,
            "user_turn_bitmap": "01",
            "signal_turn_bitmap": "",
            "created_at": "2026-02-12T10:00:00Z"
        }
    });
    assert!(serde_json::from_value::<SnapshotRecord>(valid_explicit_null).is_ok());

    // 2. P0-01B: Real overlapping compressed `.jsonl.zst` blobs containing the SAME logical turn_id
    //    with DIFFERENT workstream bindings (`ws_b` vs `ws_c`) + alias `ws_c -> ws_a` MUST converge
    //    on BOTH `transcript_sessions.workstream_id` AND `transcript_turns.workstream_id` across
    //    opposite hydration orders, cold rebuilds, and bidirectional snapshot merges!
    let mk_blob = |ws_id: &str| -> (Vec<u8>, String) {
        let turn = TranscriptTurn {
            turn_id: "trn_overlap_0".into(),
            session_id: "ses_overlap".into(),
            workstream_id: Some(ws_id.into()),
            host: "codex".into(),
            turn_index: 0,
            source_seq: 0,
            role: "user".into(),
            phase: "final".into(),
            timestamp: "2026-02-12T10:00:00Z".into(),
            content: "Diagnose p99 latency spike".into(),
            tool_calls: Vec::new(),
            signal_tags: vec!["correction".into()],
            redacted: false,
            char_len: 26,
        };
        let line = format!("{}\n", serde_json::to_string(&turn).unwrap());
        let compressed = zstd::bulk::compress(line.as_bytes(), 3).unwrap();
        let hash = blake3::hash(&compressed).to_hex().to_string();
        (compressed, hash)
    };
    let (blob_b, hash_b) = mk_blob("ws_b");
    let (blob_c, hash_c) = mk_blob("ws_c");
    let rel_b = "blobs/transcripts/ses_overlap/chk_b.jsonl.zst";
    let rel_c = "blobs/transcripts/ses_overlap/chk_c.jsonl.zst";

    let ws_a = make_workstream_op("op_ov_wsa", 1_700_000_050_000, "rep_a", "ws_a", "ov-slug", "active", json!({}));
    let ws_c = make_workstream_op("op_ov_wsc", 1_700_000_050_000, "rep_c", "ws_c", "ov-slug", "active", json!({}));
    let make_ov_chunk = |op_id: &str, ts: i64, rep: &str, cid: &str, rel: &str, hash: &str, ws: &str| {
        let mut op = make_tx_chunk_op(TxChunkSpec {
            op_id,
            hlc_ms: ts,
            replica: rep,
            chunk_id: cid,
            session_id: "ses_overlap",
            ws_id: Some(ws),
            range: (0, 0),
            counts: (1, 1, 1),
            bitmaps: ("01", "01"),
        });
        if let kernel_core::ops::OpPayload::TranscriptChunkRecorded {
            blob_rel_path, blake3_hash, ..
        } = &mut op.payload
        {
            *blob_rel_path = rel.to_string();
            *blake3_hash = hash.to_string();
        }
        op
    };
    let op_b = make_ov_chunk("op_ov_b", 1_700_000_051_000, "rep_b", "chk_b", rel_b, &hash_b, "ws_b");
    let op_c = make_ov_chunk("op_ov_c", 1_700_000_052_000, "rep_c", "chk_c", rel_c, &hash_c, "ws_c");

    let stage_blobs = |root: &std::path::Path| {
        let p_b = root.join(rel_b);
        let p_c = root.join(rel_c);
        std::fs::create_dir_all(p_b.parent().unwrap()).unwrap();
        std::fs::write(p_b, &blob_b).unwrap();
        std::fs::write(p_c, &blob_c).unwrap();
    };

    let d1 = tempdir().unwrap();
    let d2 = tempdir().unwrap();
    let s1 = Store::open(d1.path()).unwrap();
    let s2 = Store::open(d2.path()).unwrap();
    stage_blobs(s1.data_store_dir());
    stage_blobs(s2.data_store_dir());
    // Opposite incremental hydration order in SEPARATE batches (so read_segments cannot re-sort
    // them together): s1 sees B then C then alias C->A; s2 sees C then B then alias C->A.
    ingest_remote_ops(&s1, "rep_s1_1", std::slice::from_ref(&op_b));
    ingest_remote_ops(&s1, "rep_s1_2", std::slice::from_ref(&op_c));
    ingest_remote_ops(&s1, "rep_s1_3", &[ws_c.clone(), ws_a.clone()]);
    ingest_remote_ops(&s2, "rep_s2_1", std::slice::from_ref(&op_c));
    ingest_remote_ops(&s2, "rep_s2_2", std::slice::from_ref(&op_b));
    ingest_remote_ops(&s2, "rep_s2_3", &[ws_a.clone(), ws_c.clone()]);

    let c1 = Connection::open(d1.path().join("cache").join("index.db")).unwrap();
    let c2 = Connection::open(d2.path().join("cache").join("index.db")).unwrap();
    let t1_ws: Option<String> = c1
        .query_row("SELECT workstream_id FROM transcript_turns WHERE turn_id = 'trn_overlap_0'", [], |r| r.get(0))
        .unwrap();
    let t2_ws: Option<String> = c2
        .query_row("SELECT workstream_id FROM transcript_turns WHERE turn_id = 'trn_overlap_0'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(t1_ws.as_deref(), Some("ws_a"), "hydrated turn workstream must converge to ws_a");
    assert_eq!(t2_ws.as_deref(), Some("ws_a"), "opposite hydration order must also converge to ws_a");
    assert!(
        diff_control_plane_state(&c1, &c2, true).unwrap().is_empty(),
        "hydrated state across opposite arrival orders must match 100%"
    );
    assert!(s1.doctor_verify().unwrap().ok);
    assert!(s2.doctor_verify().unwrap().ok);

    // Bidirectional snapshot merge with hydrated overlapping blobs
    let dm1 = tempdir().unwrap();
    let dm2 = tempdir().unwrap();
    let sm1 = Store::open(dm1.path()).unwrap();
    let sm2 = Store::open(dm2.path()).unwrap();
    stage_blobs(sm1.data_store_dir());
    stage_blobs(sm2.data_store_dir());
    ingest_remote_ops(&sm1, "rep_m1", &[op_b, ws_a]);
    ingest_remote_ops(&sm2, "rep_m2", &[op_c, ws_c]);
    let (snap1, _) = sm1.compact_local(0, false).unwrap();
    let (snap2, _) = sm2.compact_local(0, false).unwrap();
    let ch1 = read_snapshot_chunks(sm1.store_dir(), &snap1);
    let ch2 = read_snapshot_chunks(sm2.store_dir(), &snap2);
    sm1.merge_remote_snapshot(&snap2, &ch2, &snap1, false).unwrap();
    sm2.merge_remote_snapshot(&snap1, &ch1, &snap2, false).unwrap();
    let cm1 = Connection::open(dm1.path().join("cache").join("index.db")).unwrap();
    let cm2 = Connection::open(dm2.path().join("cache").join("index.db")).unwrap();
    assert!(
        diff_control_plane_state(&cm1, &cm2, true).unwrap().is_empty(),
        "bidirectional snapshot merge of overlapping hydrated blobs must match 100%"
    );

    // 3. R2-NEW-P1-03: Colliding turn_id across chunks with different (content, signal_tags, redacted)
    //    MUST pick ONE coherent whole-record winner (redacted dominates) and NEVER fabricate a
    //    composite row mixing unredacted content with redacted flag / other source's signal tags!
    let mk_conflict_blob = |content: &str, tags: Vec<&str>, redacted: bool| -> (Vec<u8>, String) {
        let turn = TranscriptTurn {
            turn_id: "trn_coherent_0".into(),
            session_id: "ses_coherent".into(),
            workstream_id: None,
            host: "codex".into(),
            turn_index: 0,
            source_seq: 0,
            role: "user".into(),
            phase: "final".into(),
            timestamp: "2026-02-12T10:00:00Z".into(),
            content: content.into(),
            tool_calls: Vec::new(),
            signal_tags: tags.into_iter().map(str::to_string).collect(),
            redacted,
            char_len: content.chars().count() as i64,
        };
        let line = format!("{}\n", serde_json::to_string(&turn).unwrap());
        let compressed = zstd::bulk::compress(line.as_bytes(), 3).unwrap();
        let hash = blake3::hash(&compressed).to_hex().to_string();
        (compressed, hash)
    };
    let (cb1, ch_1) = mk_conflict_blob("alpha", vec![], false);
    let (cb2, ch_2) = mk_conflict_blob("beta", vec!["correction"], true);
    let crel1 = "blobs/transcripts/ses_coherent/chk_1.jsonl.zst";
    let crel2 = "blobs/transcripts/ses_coherent/chk_2.jsonl.zst";
    let mk_coh_op = |op_id: &str, ts: i64, rep: &str, cid: &str, rel: &str, hash: &str| {
        let mut op = make_tx_chunk_op(TxChunkSpec {
            op_id,
            hlc_ms: ts,
            replica: rep,
            chunk_id: cid,
            session_id: "ses_coherent",
            ws_id: None,
            range: (0, 0),
            counts: (1, 1, 1),
            bitmaps: ("01", "01"),
        });
        if let kernel_core::ops::OpPayload::TranscriptChunkRecorded {
            blob_rel_path, blake3_hash, ..
        } = &mut op.payload
        {
            *blob_rel_path = rel.to_string();
            *blake3_hash = hash.to_string();
        }
        op
    };
    let coh_op1 = mk_coh_op("op_coh_1", 1_700_000_055_000, "rep_1", "chk_coh_1", crel1, &ch_1);
    let coh_op2 = mk_coh_op("op_coh_2", 1_700_000_056_000, "rep_2", "chk_coh_2", crel2, &ch_2);
    for (order_label, first, second) in [
        ("1_then_2", &coh_op1, &coh_op2),
        ("2_then_1", &coh_op2, &coh_op1),
    ] {
        let dc = tempdir().unwrap();
        let sc = Store::open(dc.path()).unwrap();
        let p1 = sc.data_store_dir().join(crel1);
        let p2 = sc.data_store_dir().join(crel2);
        std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
        std::fs::write(p1, &cb1).unwrap();
        std::fs::write(p2, &cb2).unwrap();
        ingest_remote_ops(&sc, "rep_c1", std::slice::from_ref(first));
        ingest_remote_ops(&sc, "rep_c2", std::slice::from_ref(second));
        let cc = Connection::open(dc.path().join("cache").join("index.db")).unwrap();
        let row: (String, String, i64, i64) = cc
            .query_row(
                "SELECT content, signal_tags_json, redacted, char_len FROM transcript_turns WHERE turn_id = 'trn_coherent_0'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            ("beta".to_string(), "[\"correction\"]".to_string(), 1, 4),
            "R2-NEW-P1-03 ({order_label}): must select coherent redacted record without fabricating composite row"
        );
    }
}

#[test]
fn p1_04_mixed_legacy_and_bitmap_overlap_does_not_double_count() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // Chunk 1: legacy non-bitmap [0, 2] with 2 users, 1 signal.
    // Chunk 2: bitmap [1, 3] with user at turn 2 ("02") and signal at turn 2 ("02").
    let c1 = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_mix_1",
        hlc_ms: 1_700_000_060_000,
        replica: "rep_a",
        chunk_id: "chk_mix_1",
        session_id: "ses_mix",
        ws_id: None,
        range: (0, 2),
        counts: (3, 2, 1),
        bitmaps: ("", ""),
    });
    let c2 = make_tx_chunk_op(TxChunkSpec {
        op_id: "op_mix_2",
        hlc_ms: 1_700_000_061_000,
        replica: "rep_b",
        chunk_id: "chk_mix_2",
        session_id: "ses_mix",
        ws_id: None,
        range: (1, 3),
        counts: (3, 1, 1),
        bitmaps: ("02", "02"),
    });
    ingest_remote_ops(&store, "rep_mix", &[c1, c2]);
    let sess = store.get_transcript_session("ses_mix").unwrap().unwrap();
    assert_eq!(sess.turn_count, 4);
    assert_eq!(sess.user_turn_count, 2, "turn 2 user must NOT be double-counted across mixed bitmap generations");
    assert_eq!(sess.signal_count, 1, "turn 2 signal must NOT be double-counted across mixed bitmap generations");
    let _ = store.compact_local(0, false).unwrap();
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn new_p2_01_dag_summary_and_roadmap_choose_same_cycle_winner_under_timeline_activity() {
    use kernel_core::ops::OpPayload;
    use kernel_core::scope::ScopeFilter;
    use serde_json::json;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut ws_a = make_workstream_op(
        "op_cyc_a", 1_700_000_071_000, "rep_a", "ws_cyc_a", "cyc-a", "active",
        json!({ "depends_on": ["ws_cyc_b"] }),
    );
    let mut ws_b = make_workstream_op(
        "op_cyc_b", 1_700_000_072_000, "rep_b", "ws_cyc_b", "cyc-b", "active",
        json!({ "depends_on": ["ws_cyc_a"] }),
    );
    if let OpPayload::WorkstreamUpsert { timestamp, .. } = &mut ws_a.payload {
        *timestamp = "2026-02-12T10:00:01Z".into();
    }
    if let OpPayload::WorkstreamUpsert { timestamp, .. } = &mut ws_b.payload {
        *timestamp = "2026-02-12T10:00:02Z".into();
    }
    ingest_remote_ops(&store, "rep_cyc", &[ws_a, ws_b]);
    // Add an unrelated later timeline note to ws_cyc_a at t3 > t2.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_cyc_note".into(),
                timestamp: "2026-02-12T23:59:59Z".into(),
                workstream_id: Some("ws_cyc_a".into()),
                todo_id: None,
                kind: "note".into(),
                summary: "Later activity on A".into(),
                details: String::new(),
                files: Vec::new(),
                commit_sha: String::new(),
                metadata: json!({}),
            }],
        )
        .unwrap();

    // Roadmap (`normalize_workstreams_dag_projection`, using each workstream's own `updated_at`)
    // keeps B -> A (since t2 > t1) and drops A -> B.
    let mut roadmap_list = store.list_workstreams(None, &ScopeFilter::All).unwrap();
    kernel_store::workstream_dag::normalize_workstreams_dag_projection(&mut roadmap_list);
    let ws_a_rec = roadmap_list.iter().find(|w| w.id == "ws_cyc_a").unwrap();
    let ws_b_rec = roadmap_list.iter().find(|w| w.id == "ws_cyc_b").unwrap();
    assert!(ws_a_rec.depends_on.is_empty(), "roadmap must drop older cycle edge A -> B");
    assert_eq!(ws_b_rec.depends_on, vec!["ws_cyc_a".to_string()], "roadmap must retain newer B -> A");

    // Summary projection MUST choose the exact same cycle winner despite later timeline note on A!
    let summaries = store.list_workstream_summaries(None, &ScopeFilter::All).unwrap();
    let sum_a = summaries.iter().find(|s| s.id == "ws_cyc_a").unwrap();
    let sum_b = summaries.iter().find(|s| s.id == "ws_cyc_b").unwrap();
    assert!(
        sum_a.depends_on.is_empty(),
        "NEW-P2-01: summary must drop older A -> B (got {:?})",
        sum_a.depends_on
    );
    assert_eq!(
        sum_b.depends_on,
        vec!["ws_cyc_a".to_string()],
        "NEW-P2-01: summary must retain newer B -> A"
    );
}
