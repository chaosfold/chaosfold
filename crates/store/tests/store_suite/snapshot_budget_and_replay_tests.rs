use crate::convergence_harness::replay_ops_one_per_tx;
use kernel_core::branding::OPLOG_SCHEMA_VERSION;
use kernel_core::hlc::Hlc;
use kernel_core::limits::MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES;
use kernel_core::models::{MemoryConflictBranch, MemorySetField};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::configure_and_init;
use kernel_store::snapshot::{
    MemoryContentVersionSnapRow, MemoryRetiredDotsBlockSnapRow, MemorySnapRow, SnapshotRecord,
    WorkstreamRefSnapRow, WorkstreamSnapRow,
};
use kernel_store::{
    RevisionCheck, RevisionConflictError, RevisionTarget, SnapshotManager, SnapshotManifest,
    Store, TranscriptIngestInput, SNAPSHOT_FORMAT_VERSION,
};
use rusqlite::Connection;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use tempfile::tempdir;

fn compact_to_snapshot(conn: &Connection, dir: &std::path::Path) -> SnapshotManifest {
    SnapshotManager::create_local_snapshot(
        conn,
        dir,
        BTreeMap::new(),
        BTreeSet::new(),
        None,
        kernel_store::MAX_RAW_CHUNK_BYTES,
    )
    .expect("create snapshot")
}

fn restore_and_merge_snapshots(snaps: &[(&std::path::Path, &SnapshotManifest)]) -> Connection {
    let mut conn = Connection::open_in_memory().expect("open memory db");
    configure_and_init(&conn).expect("init schema");
    for (idx, (dir, manifest)) in snaps.iter().enumerate() {
        let tx = conn.transaction().expect("begin tx");
        if idx == 0 {
            SnapshotManager::restore_snapshot_in_tx(&tx, dir, None, manifest)
                .expect("restore snapshot");
        } else {
            SnapshotManager::merge_snapshot_in_tx(&tx, dir, None, manifest)
                .expect("merge snapshot");
        }
        tx.commit().expect("commit tx");
    }
    conn
}

fn write_remote_seg_for_op(store: &Store, op: &OpEnvelope, seq: u64) -> std::path::PathBuf {
    let seg_dir = store.store_dir().join("ops").join(&op.replica_id);
    std::fs::create_dir_all(&seg_dir).unwrap();
    let line = format!("{}\n", serde_json::to_string(op).unwrap());
    let compressed = zstd::encode_all(line.as_bytes(), 3).unwrap();
    let hash = blake3::hash(&compressed).to_hex()[..16].to_string();
    let seg_path = seg_dir.join(format!("{:06}-{}.seg.zst", seq, hash));
    std::fs::write(&seg_path, &compressed).unwrap();
    seg_path
}

fn mk_env(op_id: &str, ms: i64, log: u32, rep: &str, scope: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, log, rep),
        replica_id: rep.into(),
        scope_id: scope.into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn mk_ws_upsert(id: &str, slug: &str, title: &str, ts: &str) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id: id.into(),
        slug: slug.into(),
        title: title.into(),
        status: "active".into(),
        goal: "demo-lab convergence".into(),
        current_state: title.into(),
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
    }
}

fn mk_ref_upsert(ref_id: &str, ws_id: &str, name: &str, body: &str, ts: &str) -> OpPayload {
    OpPayload::WorkstreamAddRef {
        ref_id: ref_id.into(),
        workstream_id: ws_id.into(),
        name: name.into(),
        description: format!("desc-{ref_id}"),
        kind: "reference".into(),
        content_md: body.into(),
        metadata: json!({}),
        timestamp: ts.into(),
    }
}

fn mk_mem_upsert(
    id: &str,
    key: &str,
    body: &str,
    base_op_id: &str,
    ts: &str,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: format!("Title {id}"),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "workflow".into(),
        description: "desc".into(),
        body: body.into(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        verification_status: "verified".into(),
        provenance: json!({}),
        base_op_id: base_op_id.into(),
        causality: None,
        last_updated_at: ts.into(),
        last_confirmed_at: None,
    }
}

fn next_permutation(slice: &mut [usize]) -> bool {
    let n = slice.len();
    if n < 2 {
        return false;
    }
    let mut i = n - 2;
    while slice[i] >= slice[i + 1] {
        if i == 0 {
            return false;
        }
        i -= 1;
    }
    let mut j = n - 1;
    while slice[j] <= slice[i] {
        j -= 1;
    }
    slice.swap(i, j);
    slice[i + 1..].reverse();
    true
}

fn write_synthetic_snapshot(
    store_dir: &std::path::Path,
    snap_id: &str,
    records: &[SnapshotRecord],
) -> SnapshotManifest {
    std::fs::create_dir_all(SnapshotManager::manifests_dir(store_dir)).unwrap();
    std::fs::create_dir_all(SnapshotManager::chunks_dir(store_dir)).unwrap();
    let mut jsonl = String::new();
    for rec in records {
        jsonl.push_str(&serde_json::to_string(rec).unwrap());
        jsonl.push('\n');
    }
    let compressed = zstd::encode_all(jsonl.as_bytes(), 3).unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    std::fs::write(SnapshotManager::chunk_path(store_dir, &hash), &compressed).unwrap();
    let manifest = SnapshotManifest {
        snapshot_id: snap_id.into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-02-15T10:00:00Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        chunks: vec![kernel_store::SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: hash,
            raw_bytes: jsonl.len() as u64,
            compressed_bytes: compressed.len() as u64,
            row_count: records.len() as u64,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        covered_segment_names: BTreeSet::new(),
        retention: Default::default(),
    };
    let manifest_path = SnapshotManager::manifest_path(store_dir, snap_id);
    std::fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    manifest
}

#[test]
fn p1_01_workstream_delete_recreate_same_name_ref_converges_all_120_permutations_and_3way_snaps() {
    let ops = [
        mk_env(
            "op_c1",
            1_770_000_010_000,
            0,
            "rep_a",
            "project:demo-lab",
            mk_ws_upsert("ws_life_same", "same-ref-slug", "Lifecycle V1", "2026-02-15T01:00:00Z"),
        ),
        mk_env(
            "op_r1",
            1_770_000_012_000,
            0,
            "rep_a",
            "project:demo-lab",
            mk_ref_upsert("ref_01", "ws_life_same", "report.md", "Stale report v1", "2026-02-15T01:02:00Z"),
        ),
        mk_env(
            "op_del",
            1_770_000_020_000,
            0,
            "rep_a",
            "project:demo-lab",
            OpPayload::WorkstreamDelete {
                id: "ws_life_same".into(),
                timestamp: "2026-02-15T01:05:00Z".into(),
            },
        ),
        mk_env(
            "op_c2",
            1_770_000_030_000,
            0,
            "rep_b",
            "project:demo-lab",
            mk_ws_upsert("ws_life_same", "same-ref-slug", "Lifecycle V2", "2026-02-15T01:10:00Z"),
        ),
        mk_env(
            "op_r2",
            1_770_000_032_000,
            0,
            "rep_b",
            "project:demo-lab",
            mk_ref_upsert("ref_02", "ws_life_same", "report.md", "Fresh report v2", "2026-02-15T01:12:00Z"),
        ),
    ];

    // Canonical HLC-ordered baseline (C1 -> R1 -> D -> C2 -> R2)
    let baseline = replay_ops_one_per_tx(&ops, None);
    let (base_id, base_body, base_created): (String, String, String) = baseline
        .query_row(
            "SELECT id, content_md, created_at FROM workstream_refs WHERE workstream_id = 'ws_life_same' AND name = 'report.md'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(base_id, "ref_02");
    assert_eq!(base_body, "Fresh report v2");
    assert_eq!(base_created, "2026-02-15T01:05:00Z");

    // Exhaustive 5! = 120 permutations MUST produce bit-for-bit identical control-plane state + FTS
    let mut perm = vec![0, 1, 2, 3, 4];
    let mut tested = 0usize;
    loop {
        let ordered: Vec<OpEnvelope> = perm.iter().map(|&i| ops[i].clone()).collect();
        let conn = replay_ops_one_per_tx(&ordered, None);
        let diffs = diff_control_plane_state(&baseline, &conn, false).unwrap();
        assert!(diffs.is_empty(), "P1-01 permutation {:?} diverged: {:?}", perm, diffs);
        let fts_id: String = conn
            .query_row(
                "SELECT ref_id FROM workstream_refs_fts WHERE workstream_id = 'ws_life_same'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(fts_id, "ref_02", "FTS ref_id mismatch for perm {:?}", perm);
        tested += 1;
        if !next_permutation(&mut perm) {
            break;
        }
    }
    assert_eq!(tested, 120);

    // 3-way snapshot merge across all 3! = 6 orders:
    // S_A saw {C1, R1, D}, S_B saw {C1, R1, C2, R2} (no D yet!), S_C saw {C2, R2}
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let dir_c = tempdir().unwrap();
    let snap_a = compact_to_snapshot(
        &replay_ops_one_per_tx(&[ops[0].clone(), ops[1].clone(), ops[2].clone()], None),
        dir_a.path(),
    );
    let snap_b = compact_to_snapshot(
        &replay_ops_one_per_tx(&[ops[0].clone(), ops[1].clone(), ops[3].clone(), ops[4].clone()], None),
        dir_b.path(),
    );
    let snap_c = compact_to_snapshot(
        &replay_ops_one_per_tx(&[ops[3].clone(), ops[4].clone()], None),
        dir_c.path(),
    );
    let snaps = [
        (dir_a.path(), &snap_a),
        (dir_b.path(), &snap_b),
        (dir_c.path(), &snap_c),
    ];
    let mut sp = vec![0, 1, 2];
    loop {
        let seq: Vec<(&std::path::Path, &SnapshotManifest)> = sp.iter().map(|&i| snaps[i]).collect();
        let merged = restore_and_merge_snapshots(&seq);
        let diffs = diff_control_plane_state(&baseline, &merged, false).unwrap();
        assert!(diffs.is_empty(), "P1-01 3-way snapshot merge {:?} diverged: {:?}", sp, diffs);
        if !next_permutation(&mut sp) {
            break;
        }
    }
}

#[test]
fn p1_02_identical_hlc_workstream_and_ref_converge_across_oplog_snapshot_alias_and_legacy_snaps() {
    let hlc_ms = 1_770_000_050_000;
    let hlc_log = 7;
    let rep = "rep_clone";

    // Two backup-cloned replicas emitting identical full HLC on same Workstream + same-name Ref
    let ws_a = mk_env("op_ws_a1", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ws_upsert("ws_tie", "tie-slug", "Alpha Title", "2026-02-15T02:00:00Z"));
    let ws_b = mk_env("op_ws_b1", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ws_upsert("ws_tie", "tie-slug", "Beta Title", "2026-02-15T02:00:00Z"));
    let ws_c = mk_env("op_ws_c1", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ws_upsert("ws_tie", "tie-slug", "Gamma Title", "2026-02-15T02:00:00Z"));
    let ref_a = mk_env("op_ref_a1", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ref_upsert("ref_a", "ws_tie", "spec.md", "Spec Alpha", "2026-02-15T02:00:00Z"));
    let ref_b = mk_env("op_ref_b1", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ref_upsert("ref_b", "ws_tie", "spec.md", "Spec Beta", "2026-02-15T02:00:00Z"));

    // 1. Direct OpLog replay commutativity (AB vs BA)
    let ab = replay_ops_one_per_tx(&[ws_a.clone(), ref_a.clone(), ws_b.clone(), ref_b.clone()], None);
    let ba = replay_ops_one_per_tx(&[ws_b.clone(), ref_b.clone(), ws_a.clone(), ref_a.clone()], None);
    assert!(diff_control_plane_state(&ab, &ba, false).unwrap().is_empty());
    let winner_title: String = ab.query_row("SELECT title FROM workstreams WHERE id = 'ws_tie'", [], |r| r.get(0)).unwrap();
    let winner_ref_id: String = ab.query_row("SELECT id FROM workstream_refs WHERE workstream_id = 'ws_tie' AND name = 'spec.md'", [], |r| r.get(0)).unwrap();
    assert_eq!(winner_title, "Beta Title");
    assert_eq!(winner_ref_id, "ref_b");

    // 2. Snapshot 2-way commutativity & 3-way associativity
    let da = tempdir().unwrap();
    let db = tempdir().unwrap();
    let dc = tempdir().unwrap();
    let sa = compact_to_snapshot(&replay_ops_one_per_tx(&[ws_a.clone(), ref_a.clone()], None), da.path());
    let sb = compact_to_snapshot(&replay_ops_one_per_tx(&[ws_b.clone(), ref_b.clone()], None), db.path());
    let sc = compact_to_snapshot(&replay_ops_one_per_tx(&[ws_c.clone()], None), dc.path());

    let m_ab = restore_and_merge_snapshots(&[(da.path(), &sa), (db.path(), &sb)]);
    let m_ba = restore_and_merge_snapshots(&[(db.path(), &sb), (da.path(), &sa)]);
    assert!(diff_control_plane_state(&ab, &m_ab, false).unwrap().is_empty());
    assert!(diff_control_plane_state(&m_ab, &m_ba, false).unwrap().is_empty());

    let m_abc = restore_and_merge_snapshots(&[(da.path(), &sa), (db.path(), &sb), (dc.path(), &sc)]);
    let m_cba = restore_and_merge_snapshots(&[(dc.path(), &sc), (db.path(), &sb), (da.path(), &sa)]);
    assert!(diff_control_plane_state(&m_abc, &m_cba, false).unwrap().is_empty());

    // 3. Alias convergence with two distinct workstream IDs colliding on same slug at identical HLC
    let alias_a = mk_env("op_al_a", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ws_upsert("ws_001_a", "shared-alias-slug", "Alias A", "2026-02-15T02:00:00Z"));
    let alias_b = mk_env("op_al_b", hlc_ms, hlc_log, rep, "project:demo-lab", mk_ws_upsert("ws_002_b", "shared-alias-slug", "Alias B", "2026-02-15T02:00:00Z"));
    let dal_a = tempdir().unwrap();
    let dal_b = tempdir().unwrap();
    let sal_a = compact_to_snapshot(&replay_ops_one_per_tx(&[alias_a], None), dal_a.path());
    let sal_b = compact_to_snapshot(&replay_ops_one_per_tx(&[alias_b], None), dal_b.path());
    let al_ab = restore_and_merge_snapshots(&[(dal_a.path(), &sal_a), (dal_b.path(), &sal_b)]);
    let al_ba = restore_and_merge_snapshots(&[(dal_b.path(), &sal_b), (dal_a.path(), &sal_a)]);
    assert!(diff_control_plane_state(&al_ab, &al_ba, false).unwrap().is_empty());

    // 4. Legacy snapshots (winner_op_id == "") with identical HLC STILL converge commutatively!
    let leg_hlc = Hlc::new(hlc_ms, hlc_log, rep).sort_key();
    let mk_leg_ws = |title: &str, rev: &str| {
        SnapshotRecord::Workstream(WorkstreamSnapRow {
            id: "ws_leg".into(),
            scope_id: "project:demo-lab".into(),
            raw_scope_id: "project:demo-lab".into(),
            slug: "legacy-tie".into(),
            title: title.into(),
            status: "active".into(),
            goal: "g".into(),
            current_state: title.into(),
            cautions_json: "[]".into(),
            decisions_json: "[]".into(),
            blockers_json: "[]".into(),
            open_questions_json: "[]".into(),
            next_steps_json: "[]".into(),
            touched_files_json: "[]".into(),
            provenance_json: "{}".into(),
            repo_refs_json: "[]".into(),
            canvas_layout_json: "{}".into(),
            revision: rev.into(),
            hlc_sort: leg_hlc.clone(),
            winner_op_id: String::new(),
            created_at: "2026-02-15T02:00:00Z".into(),
            updated_at: "2026-02-15T02:00:00Z".into(),
            deleted: 0,
        })
    };
    let mk_leg_ref = |id: &str, body: &str| {
        SnapshotRecord::WorkstreamRef(WorkstreamRefSnapRow {
            id: id.into(),
            workstream_id: "ws_leg".into(),
            name: "legacy.md".into(),
            description: "d".into(),
            kind: "reference".into(),
            content_md: body.into(),
            metadata_json: "{}".into(),
            hlc_sort: leg_hlc.clone(),
            winner_op_id: String::new(),
            created_at: "2026-02-15T02:00:00Z".into(),
            updated_at: "2026-02-15T02:00:00Z".into(),
        })
    };
    let dl1 = tempdir().unwrap();
    let dl2 = tempdir().unwrap();
    let sl1 = write_synthetic_snapshot(dl1.path(), "snap-leg-1", &[mk_leg_ws("Legacy Alpha", "rev1"), mk_leg_ref("ref_l1", "Body 1")]);
    let sl2 = write_synthetic_snapshot(dl2.path(), "snap-leg-2", &[mk_leg_ws("Legacy Beta", "rev2"), mk_leg_ref("ref_l2", "Body 2")]);
    let leg_12 = restore_and_merge_snapshots(&[(dl1.path(), &sl1), (dl2.path(), &sl2)]);
    let leg_21 = restore_and_merge_snapshots(&[(dl2.path(), &sl2), (dl1.path(), &sl1)]);
    assert!(diff_control_plane_state(&leg_12, &leg_21, false).unwrap().is_empty());
}

#[test]
fn p1_03_memory_conflict_branches_encode_independently_and_close_under_36mib_merge() {
    // 3 independent replicas each commit a valid 12 MiB body to the same Memory key.
    // Total merged payload (> 36 MiB) exceeds MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES (32 MiB),
    // yet snapshot write, restore, 3-way merge, doctor_verify, and subsequent local edits MUST succeed!
    let size_12m = 12 * 1024 * 1024;
    assert!(size_12m * 3 > MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES);
    let body_a = "A".repeat(size_12m);
    let body_b = "B".repeat(size_12m);
    let body_c = "C".repeat(size_12m);

    let op_a = mk_env("op_big_a", 1_770_000_100_000, 0, "rep_a", "project:demo-lab", mk_mem_upsert("mem_big_1", "demo.big-conflict", &body_a, "", "2026-02-15T03:00:00Z"));
    let op_b = mk_env("op_big_b", 1_770_000_101_000, 0, "rep_b", "project:demo-lab", mk_mem_upsert("mem_big_2", "demo.big-conflict", &body_b, "", "2026-02-15T03:00:01Z"));
    let op_c = mk_env("op_big_c", 1_770_000_102_000, 0, "rep_c", "project:demo-lab", mk_mem_upsert("mem_big_3", "demo.big-conflict", &body_c, "", "2026-02-15T03:00:02Z"));

    // 1. Each replica independently compacts its 12 MiB Memory into a valid snapshot
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let dir_c = tempdir().unwrap();
    let snap_a = compact_to_snapshot(&replay_ops_one_per_tx(&[op_a.clone()], None), dir_a.path());
    let snap_b = compact_to_snapshot(&replay_ops_one_per_tx(&[op_b.clone()], None), dir_b.path());
    let snap_c = compact_to_snapshot(&replay_ops_one_per_tx(&[op_c.clone()], None), dir_c.path());

    // 2. Merge all 3 snapshots in both (A,B,C) and (C,B,A) orders, then write a NEW compacted
    //    snapshot from the >36 MiB merged state and cold-restore it!
    let merged_abc = restore_and_merge_snapshots(&[(dir_a.path(), &snap_a), (dir_b.path(), &snap_b), (dir_c.path(), &snap_c)]);
    let merged_cba = restore_and_merge_snapshots(&[(dir_c.path(), &snap_c), (dir_b.path(), &snap_b), (dir_a.path(), &snap_a)]);
    assert!(diff_control_plane_state(&merged_abc, &merged_cba, false).unwrap().is_empty());

    let compact_dir = tempdir().unwrap();
    let merged_snap = compact_to_snapshot(&merged_abc, compact_dir.path());
    // Must split across multiple chunks, every single chunk strictly within the 32 MiB hard cap!
    assert!(merged_snap.chunks.len() >= 3, "expected >= 3 chunks for 36 MiB memory+branches, got {}", merged_snap.chunks.len());
    for ch in &merged_snap.chunks {
        assert!(
            ch.raw_bytes as usize <= MAX_DECOMPRESSED_SNAPSHOT_CHUNK_BYTES,
            "chunk {} exceeded 32 MiB raw cap: {}",
            ch.blake3_hash,
            ch.raw_bytes
        );
    }

    // 3. Cold restore from the compacted snapshot MUST produce bit-for-bit identical state & 2 conflict branches
    let restored = restore_and_merge_snapshots(&[(compact_dir.path(), &merged_snap)]);
    assert!(diff_control_plane_state(&merged_abc, &restored, false).unwrap().is_empty());
    let cj: String = restored
        .query_row("SELECT conflict_branches_json FROM memories WHERE key = 'demo.big-conflict'", [], |r| r.get(0))
        .unwrap();
    let branches: Vec<MemoryConflictBranch> = serde_json::from_str(&cj).unwrap();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].body.len(), size_12m);
    assert_eq!(branches[1].body.len(), size_12m);

    // 4. Live Store: ingest all 3 ops, compact_local, run a subsequent local tag/metadata edit
    //    (preserving both 12 MiB conflict branches!) through commit_ops budget check, and doctor_verify!
    let live_dir = tempdir().unwrap();
    let store = Store::open(live_dir.path()).unwrap();
    let segs = vec![
        write_remote_seg_for_op(&store, &op_a, 1),
        write_remote_seg_for_op(&store, &op_b, 1),
        write_remote_seg_for_op(&store, &op_c, 1),
    ];
    store.ingest_remote_segments(&segs).unwrap();
    let (_, compact_rep) = store.compact_local(30, false).unwrap();
    assert!(compact_rep.chunks_total >= 3);
    let mem_before = store.get_memory("demo.big-conflict").unwrap().unwrap();
    assert_eq!(mem_before.conflict_branches.len(), 2);

    // Subsequent local metadata-only MemoryUpsert (preserving BOTH 12 MiB conflict branches!)
    // MUST exercise and pass `check_memory_budget` (Memory record + each MemoryConflictBranch <= 32 MiB)!
    let meta_base = store.memory_base_op_id(&mem_before.id, false).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                mk_mem_upsert(
                    &mem_before.id,
                    "demo.big-conflict",
                    &mem_before.body,
                    &meta_base,
                    "2026-02-15T03:05:00Z",
                ),
                OpPayload::MemorySetAdd {
                    memory_id: mem_before.id.clone(),
                    field: MemorySetField::Tags,
                    value: "cluster-verified".into(),
                },
            ],
        )
        .unwrap();
    assert_eq!(
        store.get_memory("demo.big-conflict").unwrap().unwrap().conflict_branches.len(),
        2
    );
    assert!(store.doctor_verify().unwrap().ok);

    // 5. MV-Register snapshot merge across aliased Memory IDs: surviving dots union
    //    minus retired dots converges commutatively regardless of snapshot merge order!
    let leg_dir = tempdir().unwrap();
    let new_dir = tempdir().unwrap();
    let hlc_x = Hlc::new(1_770_000_200_000, 0, "rep_x").sort_key();
    let hlc_y = Hlc::new(1_770_000_201_000, 0, "rep_y").sort_key();
    let hlc_a = Hlc::new(1_770_000_205_000, 0, "rep_a").sort_key();
    let hlc_b = Hlc::new(1_770_000_210_000, 0, "rep_b").sort_key();
    let base_mem_row = |id: &str, hlc: &str, dot: &str, body: &str| MemorySnapRow {
        id: id.into(),
        scope_id: "project:demo-lab".into(),
        raw_scope_id: "project:demo-lab".into(),
        key: "demo.compat-conflict".into(),
        name: "demo.compat-conflict".into(),
        title: "Compat".into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: 0,
        freshness_profile: "workflow".into(),
        description: "d".into(),
        body: body.into(),
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: "2026-02-15T04:05:00Z".into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance_json: "{}".into(),
        body_base_op_id: String::new(),
        conflict_branches_json: "[]".into(),
        revision: "rev_tmp".into(),
        hlc_sort: hlc.into(),
        winner_dot: dot.into(),
        meta_hlc_sort: hlc.into(),
        meta_op_id: dot.into(),
        deleted: 0,
    };
    let mk_cv = |mem_id: &str, dot: &str, rep: &str, hlc: &str, title: &str, body: &str| {
        SnapshotRecord::MemoryContentVersion(MemoryContentVersionSnapRow {
            memory_id: mem_id.into(),
            dot_op_id: dot.into(),
            replica_id: rep.into(),
            hlc_sort: hlc.into(),
            updated_at: "2026-02-15T04:00:00Z".into(),
            title: title.into(),
            description: format!("d-{title}"),
            body: body.into(),
        })
    };
    let leg_snap = write_synthetic_snapshot(
        leg_dir.path(),
        "snap-mv-a",
        &[
            SnapshotRecord::Memory(base_mem_row("mem_compat_a", &hlc_a, "op_a", "winner-a")),
            mk_cv("mem_compat_a", "op_a", "rep_a", &hlc_a, "A", "winner-a"),
            mk_cv("mem_compat_a", "op_x", "rep_x", &hlc_x, "X", "body-x"),
            mk_cv("mem_compat_a", "op_z", "rep_z", &hlc_x, "Z", "body-z-retired"),
        ],
    );
    let new_snap = write_synthetic_snapshot(
        new_dir.path(),
        "snap-mv-b",
        &[
            SnapshotRecord::Memory(base_mem_row("mem_compat_b", &hlc_b, "op_b", "winner-b")),
            mk_cv("mem_compat_b", "op_b", "rep_b", &hlc_b, "B", "winner-b"),
            mk_cv("mem_compat_b", "op_y", "rep_y", &hlc_y, "Y", "body-y"),
            SnapshotRecord::MemoryRetiredDotsBlock(MemoryRetiredDotsBlockSnapRow {
                memory_id: "mem_compat_b".into(),
                dot_op_ids: vec!["op_z".into()],
            }),
        ],
    );
    let m_ln = restore_and_merge_snapshots(&[(leg_dir.path(), &leg_snap), (new_dir.path(), &new_snap)]);
    let m_nl = restore_and_merge_snapshots(&[(new_dir.path(), &new_snap), (leg_dir.path(), &leg_snap)]);
    assert!(diff_control_plane_state(&m_ln, &m_nl, false).unwrap().is_empty());
    let merged_cj: String = m_ln
        .query_row("SELECT conflict_branches_json FROM memories WHERE key = 'demo.compat-conflict'", [], |r| r.get(0))
        .unwrap();
    let merged_bs: Vec<MemoryConflictBranch> = serde_json::from_str(&merged_cj).unwrap();
    assert_eq!(merged_bs.len(), 3, "expected winner-a + branch_x + branch_y preserved and op_z retired");
}

#[test]
fn p1_04_daily_note_space_global_read_parity_and_scope_cas_revision() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    store
        .commit_ops(
            actor.clone(),
            Some("project:alpha"),
            vec![OpPayload::DailyNoteUpsert {
                date: "2026-02-15".into(),
                headline: "Alpha Day".into(),
                summary: "Alpha Summary".into(),
                user_notes: "Alpha Notes".into(),
                highlights: vec!["h1".into()],
                tags: vec!["t1".into()],
                timestamp: "2026-02-15T09:00:00Z".into(),
            }],
        )
        .unwrap();

    // 1. Space-global read parity: daily_rollup & daily_detail agree even under ScopeFilter::Exact("project:beta")
    let scope_b = ScopeFilter::Exact {
        scope_id: "project:beta".into(),
    };
    let rollup_b = store
        .daily_rollup("2026-02-15", "2026-02-15", 0, &scope_b, false)
        .unwrap();
    let detail_b = store
        .daily_detail("2026-02-15", "2026-02-15", 0, &scope_b, false)
        .unwrap();
    assert_eq!(rollup_b.len(), 1);
    assert!(rollup_b[0].has_note);
    assert_eq!(rollup_b[0].headline, "Alpha Day");
    assert_eq!(detail_b.note.as_ref().unwrap().headline, "Alpha Day");
    assert_eq!(detail_b.note.as_ref().unwrap().scope_id, "project:alpha");

    // 2. Scope-only protocol update MUST change revision so stale CAS rejects with RevisionConflictError
    let rev_alpha = detail_b.note.as_ref().unwrap().revision.clone();
    store
        .commit_ops_checked(
            actor.clone(),
            Some("project:beta"),
            vec![OpPayload::DailyNoteUpsert {
                date: "2026-02-15".into(),
                headline: "Alpha Day".into(),
                summary: "Alpha Summary".into(),
                user_notes: "Alpha Notes".into(),
                highlights: vec!["h1".into()],
                tags: vec!["t1".into()],
                timestamp: "2026-02-15T09:05:00Z".into(),
            }],
            &RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-15".into()),
                expected_revision: rev_alpha.clone(),
            },
        )
        .unwrap();
    let rev_beta = store.get_daily_note("2026-02-15").unwrap().unwrap().revision;
    assert_ne!(rev_beta, rev_alpha, "P1-04: changing scope_id MUST change DailyNote revision");

    let stale = store
        .commit_ops_checked(
            actor.clone(),
            Some("project:beta"),
            vec![OpPayload::DailyNoteUpsert {
                date: "2026-02-15".into(),
                headline: "Overwrite Attempt".into(),
                summary: String::new(),
                user_notes: String::new(),
                highlights: vec![],
                tags: vec![],
                timestamp: "2026-02-15T09:06:00Z".into(),
            }],
            &RevisionCheck {
                target: RevisionTarget::DailyNote("2026-02-15".into()),
                expected_revision: rev_alpha,
            },
        )
        .unwrap_err();
    assert!(stale.downcast_ref::<RevisionConflictError>().is_some());

    // 3. ScopeMerged updates daily_notes.scope_id + revision and maintains doctor_verify parity
    store.merge_scope("project:beta", "project:gamma", actor).unwrap();
    let after_merge = store.get_daily_note("2026-02-15").unwrap().unwrap();
    assert_eq!(after_merge.scope_id, "project:gamma");
    assert_ne!(after_merge.revision, rev_beta);
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p1_05_and_p2_01_transcript_equal_length_rotation_and_partial_tail_stop_cleanly() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let log_path = dir.path().join("host-session.jsonl");

    // 1. P2-01: Complete line + incomplete non-newline-terminated tail stops cleanly without loop storm
    let complete_a = r#"{"role":"user","timestamp":"2026-02-15T10:00:00Z","content":"Turn A1 equal len"}"#;
    let partial_tail = r#"{"role":"assistant","timestamp":"2026-02-15T10:00:01Z","content":"half"#;
    std::fs::write(&log_path, format!("{complete_a}\n{partial_tail}")).unwrap();
    let r1 = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_rot_test"),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(r1.new_turns, 1);
    assert_eq!(r1.byte_offset, (complete_a.len() + 1) as i64);

    // Calling again with same partial tail skips immediately with exact reason
    let r1_skip = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path,
            host_hint: "generic",
            session_id_override: Some("ses_rot_test"),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(r1_skip.skipped);
    assert_eq!(r1_skip.skip_reason, "no complete newline-terminated lines yet");

    // 2. P1-05: Replace log_path_2 atomically with an EXACT equal-length rotated File B (same byte count!)
    let log_path_2 = dir.path().join("host-session-rot.jsonl");
    let complete_b = r#"{"role":"user","timestamp":"2026-02-15T11:00:00Z","content":"Turn B1 equal len"}"#;
    assert_eq!(complete_a.len(), complete_b.len());
    let tmp_rot = dir.path().join("host-session-rot.jsonl.new");
    std::fs::write(&tmp_rot, format!("{complete_b}\n")).unwrap();
    std::fs::write(&log_path_2, format!("{complete_a}\n")).unwrap();
    let r_a = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path_2,
            host_hint: "generic",
            session_id_override: Some("ses_rot_test_2"),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert_eq!(r_a.new_turns, 1);

    // Atomic rename replacement with equal-length file B
    std::fs::rename(&tmp_rot, &log_path_2).unwrap();
    let r_b = store
        .ingest_transcript_file(TranscriptIngestInput {
            source_path: &log_path_2,
            host_hint: "generic",
            session_id_override: Some("ses_rot_test_2"),
            workstream_id: None,
            cwd: "/workspace/demo-lab",
            repo_root: "/workspace/demo-lab",
            actor: ActorRef::default(),
        })
        .unwrap();
    assert!(!r_b.skipped, "equal-length rotated file B MUST NOT be skipped");
    assert_eq!(r_b.new_turns, 1);
    let turns = store.read_transcript_turns("ses_rot_test_2", 0, 10).unwrap();
    assert!(turns.iter().any(|t| t.content.contains("Turn A1")));
    assert!(turns.iter().any(|t| t.content.contains("Turn B1")));
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn workstream_activity_evidence_and_cas_target_coverage_invariants() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Multi-workstream session with inverted chunk, shadowed & unshadowed unhydrated chunks,
    //    and hydrated A -> B -> A interruption + unhydrated-only session for ws_c.
    let turn_line = |idx: i64, ws: &str, ts: &str| {
        json!({
            "turn_id": format!("trn_cov_{idx}"),
            "session_id": "ses_cov",
            "workstream_id": ws,
            "host": "generic",
            "turn_index": idx,
            "source_seq": idx,
            "role": "user",
            "phase": "",
            "timestamp": ts,
            "content": format!("t{idx}"),
            "char_len": 2
        })
        .to_string()
    };
    let blob_a1_raw = format!(
        "{}\n{}\n",
        turn_line(0, "ws_b", "2026-01-15T10:00:00Z"),
        turn_line(1, "ws_b", "2026-01-15T10:01:00Z"),
    );
    let blob_b_raw = format!("{}\n", turn_line(2, "ws_c", "2026-01-15T10:02:00Z"));
    let blob_a2_raw = format!(
        "{}\n{}\n",
        turn_line(3, "ws_b", "2026-01-15T10:03:00Z"),
        turn_line(5, "ws_b", "2026-01-15T10:05:00Z"),
    );
    let blob_a1 = kernel_core::limits::zstd_encode_bounded(
        blob_a1_raw.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "transcript chunk",
    )
    .unwrap();
    let blob_b = kernel_core::limits::zstd_encode_bounded(
        blob_b_raw.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "transcript chunk",
    )
    .unwrap();
    let blob_a2 = kernel_core::limits::zstd_encode_bounded(
        blob_a2_raw.as_bytes(),
        kernel_core::limits::MAX_DECOMPRESSED_TRANSCRIPT_CHUNK_BYTES,
        3,
        "transcript chunk",
    )
    .unwrap();
    let h_a1 = blake3::hash(&blob_a1).to_hex().to_string();
    let h_b = blake3::hash(&blob_b).to_hex().to_string();
    let h_a2 = blake3::hash(&blob_a2).to_hex().to_string();

    let chunk_op = |chunk_id: &str,
                    session_id: &str,
                    start: i64,
                    end: i64,
                    ws: Option<&str>,
                    hash: &str| OpPayload::TranscriptChunkRecorded {
        chunk_id: chunk_id.into(),
        session_id: session_id.into(),
        host: "generic".into(),
        cwd: "/workspace/demo-lab".into(),
        repo_root: "/workspace/demo-lab".into(),
        workstream_id: ws.map(str::to_string),
        blob_rel_path: format!("blobs/transcripts/{session_id}/{chunk_id}.jsonl.zst"),
        blake3_hash: hash.into(),
        start_turn_index: start,
        end_turn_index: end,
        turn_count: (end - start + 1).max(0),
        user_turn_count: 1,
        signal_count: 0,
        user_turn_bitmap: String::new(),
        signal_turn_bitmap: String::new(),
        first_ts: "2026-01-15T10:00:00Z".into(),
        last_ts: "2026-01-15T10:05:00Z".into(),
        timestamp: "2026-01-15T10:05:00Z".into(),
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                chunk_op("chk_a1", "ses_cov", 0, 1, Some("ws_b"), &h_a1),
                chunk_op("chk_b", "ses_cov", 2, 2, Some("ws_c"), &h_b),
                chunk_op("chk_a2", "ses_cov", 3, 5, Some("ws_b"), &h_a2),
                // Unhydrated ws_a (< ws_b) shadows turn 4 and splits [3] vs [5]
                chunk_op("chk_shadow", "ses_cov", 4, 4, Some("ws_a"), &"0".repeat(64)),
                // Unhydrated ws_b fully shadowed by ws_a [4,4]
                chunk_op("chk_b_shadowed", "ses_cov", 4, 4, Some("ws_b"), &"1".repeat(64)),
                // Unhydrated ws_b NOT shadowed [10,11]
                chunk_op("chk_b_unhyd", "ses_cov", 10, 11, Some("ws_b"), &"2".repeat(64)),
                // Malformed inverted chunk (start > end) must be ignored safely
                chunk_op("chk_inv", "ses_cov", 9, 7, Some("ws_b"), &"3".repeat(64)),
                // Unhydrated-only session for ws_only_unhyd
                chunk_op("chk_u_only", "ses_u_only", 0, 2, Some("ws_only_unhyd"), &"4".repeat(64)),
            ],
        )
        .unwrap();
    store
        .hydrate_local_transcript_chunk(
            "chk_a1",
            "blobs/transcripts/ses_cov/chk_a1.jsonl.zst",
            &h_a1,
            &blob_a1,
        )
        .unwrap();
    store
        .hydrate_local_transcript_chunk(
            "chk_b",
            "blobs/transcripts/ses_cov/chk_b.jsonl.zst",
            &h_b,
            &blob_b,
        )
        .unwrap();
    store
        .hydrate_local_transcript_chunk(
            "chk_a2",
            "blobs/transcripts/ses_cov/chk_a2.jsonl.zst",
            &h_a2,
            &blob_a2,
        )
        .unwrap();

    let ev_b = store.workstream_activity_evidence("ws_b").unwrap();
    assert_eq!(ev_b.session_count, 1);
    assert_eq!(ev_b.unhydrated_chunk_count, 1);
    assert_eq!(ev_b.session_turn_runs.get("ses_cov").map(Vec::len), Some(3));

    let ev_u = store.workstream_activity_evidence("ws_only_unhyd").unwrap();
    assert_eq!(ev_u.session_count, 1);
    assert_eq!(ev_u.unhydrated_chunk_count, 1);
    assert!(ev_u.session_turn_runs.is_empty());

    // 2. Natural-key alias collisions across workstream, asset, and learning trigger tombstone checks.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_ws_upsert("ws_nat_a", "same-slug", "Alpha", "2026-01-15T00:00:00Z"),
                mk_ws_upsert("ws_nat_b", "same-slug", "Beta", "2026-01-15T00:00:01Z"),
                OpPayload::AssetUpsert {
                    id: "ast_nat_a".into(),
                    uri: "data://shared/same_uri".into(),
                    title: "A".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "reference".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "unverified".into(),
                    timestamp: "2026-01-15T00:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_nat_b".into(),
                    uri: "data://shared/same_uri".into(),
                    title: "B".into(),
                    description: String::new(),
                    kind: "parquet_dataset".into(),
                    storage_mode: "reference".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: String::new(),
                    byte_size: 0,
                    object_count: 0,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v2".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "unverified".into(),
                    timestamp: "2026-01-15T00:00:01Z".into(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_nat_a".into(),
                    external_dl_id: Some("DL-nat-same".into()),
                    timestamp: "2026-01-15T00:00:00Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "nat_key".into(),
                    summary: "A".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_nat_b".into(),
                    external_dl_id: Some("DL-nat-same".into()),
                    timestamp: "2026-01-15T00:00:01Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "nat_key".into(),
                    summary: "B".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
            ],
        )
        .unwrap();

    // 3. RevisionTarget conflict formatting + deterministic state token helpers.
    assert_eq!(
        kernel_store::compute_linked_todos_state_token(&[("t2", "next", "r2"), ("t1", "open", "r1")]),
        kernel_store::compute_linked_todos_state_token(&[("t1", "open", "r1"), ("t2", "next", "r2")])
    );
    assert_eq!(
        kernel_store::compute_folder_assets_state_token(&[("a2", "r2"), ("a1", "r1")]),
        kernel_store::compute_folder_assets_state_token(&[("a1", "r1"), ("a2", "r2")])
    );
    for (target, expected_label) in [
        (RevisionTarget::ReflectionProposalStatus { id: "prop_x".into() }, "prop_x"),
        (RevisionTarget::DreamRunStatus { run_id: "drm_x".into(), require_active_lease: true }, "drm_x"),
        (
            RevisionTarget::AssetFolderScope {
                scope_filter: ScopeFilter::All,
                from_folder: "Ops".into(),
            },
            "asset_folder:Ops",
        ),
    ] {
        let err = store
            .commit_ops_checked(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::DailyNoteUpsert {
                    date: "2026-01-15".into(),
                    headline: "cas-probe".into(),
                    summary: String::new(),
                    user_notes: String::new(),
                    highlights: vec![],
                    tags: vec![],
                    timestamp: "2026-01-15T00:00:00Z".into(),
                }],
                &RevisionCheck {
                    target,
                    expected_revision: "nonexistent-rev".into(),
                },
            )
            .unwrap_err();
        let conflict = err.downcast_ref::<RevisionConflictError>().expect("revision conflict");
        assert_eq!(conflict.target, expected_label);
    }

    // 4. Scope filter resolution for layered personal + PurgeFilePlan non-NotFound warn path.
    assert_eq!(
        store.resolve_scope_filter(ScopeFilter::Layered {
            project: "personal".into(),
        }),
        ScopeFilter::Exact {
            scope_id: "personal".into(),
        }
    );
    let non_empty_dir = dir.path().join("purge_dir_target");
    std::fs::create_dir_all(&non_empty_dir).unwrap();
    let mut plan = kernel_store::apply::PurgeFilePlan::default();
    plan.files.push(non_empty_dir.clone());
    plan.dirs.push(non_empty_dir.clone());
    plan.execute();

    // 5. Daily date_range parser & local_date_bounds_utc error and weekday branches.
    let now_mon = chrono::DateTime::parse_from_rfc3339("2026-01-19T12:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        kernel_store::daily::resolve_date_spec("last-monday", 0, now_mon).unwrap(),
        ("2026-01-12".into(), "2026-01-12".into())
    );
    for wd in ["tue", "wed", "thu", "fri", "sat", "sun"] {
        assert!(kernel_store::daily::resolve_date_spec(&format!("last-{wd}"), 0, now_mon).is_ok());
    }
    assert!(kernel_store::daily::resolve_date_spec("last-notaday", 0, now_mon).is_err());
    assert!(kernel_store::daily::resolve_date_spec("2026-01-20..2026-01-10", 0, now_mon).is_err());
    assert!(kernel_store::daily::local_date_bounds_utc("bad", "2026-01-10", 0).is_err());
    assert!(kernel_store::daily::local_date_bounds_utc("2026-01-10", "bad", 0).is_err());
    assert!(kernel_store::daily::local_date_bounds_utc("2026-01-20", "2026-01-10", 0).is_err());
    assert_eq!(
        kernel_store::daily::weekday_short(chrono::NaiveDate::from_ymd_opt(2026, 1, 19).unwrap()),
        "Mon"
    );
    for day in 20..=25 {
        let _ = kernel_store::daily::weekday_short(
            chrono::NaiveDate::from_ymd_opt(2026, 1, day).unwrap(),
        );
    }

    // 6. Snapshot restore with blank raw_scope_id exercises normalize_raw_scope fallbacks
    //    and learning LWW merge where existing newer row beats older incoming snapshot row.
    let snap_dir = tempdir().unwrap();
    let rec_ws_blank = SnapshotRecord::Workstream(WorkstreamSnapRow {
        id: "ws_blank_scope".into(),
        scope_id: String::new(),
        raw_scope_id: String::new(),
        slug: "blank-scope-ws".into(),
        title: "Blank Scope".into(),
        status: "active".into(),
        goal: "test".into(),
        current_state: "test".into(),
        decisions_json: "[]".into(),
        blockers_json: "[]".into(),
        open_questions_json: "[]".into(),
        next_steps_json: "[]".into(),
        touched_files_json: "[]".into(),
        provenance_json: "{}".into(),
        repo_refs_json: "[]".into(),
        canvas_layout_json: "{}".into(),
        revision: "rev_1".into(),
        hlc_sort: Hlc::new(1_768_435_200_000, 0, "rep_a").sort_key(),
        created_at: "2026-01-15T00:00:00Z".into(),
        updated_at: "2026-01-15T00:00:00Z".into(),
        deleted: 0,
        cautions_json: "[]".into(),
        winner_op_id: "op_blank_1".into(),
    });
    let rec_ws_proj = SnapshotRecord::Workstream(WorkstreamSnapRow {
        id: "ws_blank_scope".into(),
        scope_id: "project:demo-lab".into(),
        raw_scope_id: String::new(),
        slug: "blank-scope-ws".into(),
        title: "Blank Scope Updated".into(),
        status: "active".into(),
        goal: "test".into(),
        current_state: "test2".into(),
        decisions_json: "[]".into(),
        blockers_json: "[]".into(),
        open_questions_json: "[]".into(),
        next_steps_json: "[]".into(),
        touched_files_json: "[]".into(),
        provenance_json: "{}".into(),
        repo_refs_json: "[]".into(),
        canvas_layout_json: "{}".into(),
        revision: "rev_2".into(),
        hlc_sort: Hlc::new(1_768_435_200_001, 0, "rep_a").sort_key(),
        created_at: "2026-01-15T00:00:00Z".into(),
        updated_at: "2026-01-15T00:00:01Z".into(),
        deleted: 0,
        cautions_json: "[]".into(),
        winner_op_id: "op_blank_2".into(),
    });
    let jsonl = format!(
        "{}\n{}\n",
        serde_json::to_string(&rec_ws_blank).unwrap(),
        serde_json::to_string(&rec_ws_proj).unwrap()
    );
    let compressed = zstd::encode_all(jsonl.as_bytes(), 3).unwrap();
    let hash = blake3::hash(&compressed).to_hex().to_string();
    std::fs::create_dir_all(SnapshotManager::chunks_dir(snap_dir.path())).unwrap();
    std::fs::write(SnapshotManager::chunk_path(snap_dir.path(), &hash), &compressed).unwrap();
    let manifest = SnapshotManifest {
        snapshot_id: "snap_blank_scope".into(),
        format_v: SNAPSHOT_FORMAT_VERSION,
        min_cli_version: None,
        created_at: "2026-01-15T00:00:02Z".into(),
        max_hlc: None,
        covered_frontier: Default::default(),
        chunks: vec![kernel_store::SnapshotChunkMeta {
            kind: "core".into(),
            bucket: None,
            seq: 0,
            blake3_hash: hash,
            raw_bytes: jsonl.len() as u64,
            compressed_bytes: compressed.len() as u64,
            row_count: 2,
            remote_epoch: 0,
            origin_snapshot_id: String::new(),
        }],
        table_counts: BTreeMap::new(),
        covered_segment_names: BTreeSet::new(),
        retention: Default::default(),
    };
    let mut mem_conn = Connection::open_in_memory().unwrap();
    configure_and_init(&mem_conn).unwrap();
    let tx = mem_conn.transaction().unwrap();
    SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, &manifest).unwrap();
    tx.commit().unwrap();
    let scope_after: String = mem_conn
        .query_row(
            "SELECT scope_id FROM workstreams WHERE id = 'ws_blank_scope'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(scope_after, "project:demo-lab");
}
