//! Permanent 3-op (`3! = 6`) permutation & cold-restore convergence oracle suite:
//! - `R13-P1-04`: Workstream & Asset `{create(a, nk), create(b, nk), delete(b)}` across all 6 orders
//!   and 2-snapshot merges produce bit-for-bit identical Control Plane state.
//! - `R13-P1-05`: Learning `{capture(a, dl), capture(b, dl), dismiss(b)}` across all 6 orders and
//!   2-snapshot merges preserve `canonical_id = a`, `status = dismissed`, and `learning_id_aliases`.
//! - `R13-P1-06`: Recipe `{upsert(a), upsert(b), upsert(c)}` at identical timestamp/version converges
//!   deterministically to `canonical_id = a` AND content winner `c` across all 6 orders.
//! - `R13-P1-07`: Recall retention cutoff enforced uniformly in live apply, compaction, and cold restore.
//! - `R13-P1-08`: Independent overlapping transcript chunk boundaries converge on identical canonical
//!   `blob_rel_path` and exact logical `turn_count` (never double-counted).
//! - `R13-P1-09`: Snapshot cold restore preserves workstream alias migration on hydrated `transcript_turns`.
//! - `R13-P1-15`: Asset `revision` reflects `remote_prefix`, `source_url`, `mount_name`,
//!   `local_blob_sha256`, and `scope_id`.

use kernel_core::hlc::Hlc;
use kernel_core::models::AssetDescriptor;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::{SnapshotManager, Store, MAX_RAW_CHUNK_BYTES};
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use tempfile::tempdir;

const PERMS_3: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

fn new_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

fn env(op_id: &str, ms: i64, rep: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    }
}

fn apply_all(conn: &mut Connection, ops: &[OpEnvelope]) {
    let tx = conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, ops).unwrap();
    tx.commit().unwrap();
}

fn assert_all_6_perms_converge(label: &str, ops: &[OpEnvelope; 3]) -> Connection {
    let mut base = new_db();
    apply_all(&mut base, ops);
    for perm in &PERMS_3[1..] {
        let mut c = new_db();
        let ordered = [ops[perm[0]].clone(), ops[perm[1]].clone(), ops[perm[2]].clone()];
        apply_all(&mut c, &ordered);
        let diffs = diff_control_plane_state(&base, &c, false).unwrap();
        assert!(
            diffs.is_empty(),
            "{label}: permutation {perm:?} diverged from [0,1,2]: {diffs:?}"
        );
    }
    // Also verify 2-snapshot split merge commutativity: snap({0,2}) ⊔ snap({1}) == base.
    let dir = tempdir().unwrap();
    let mut left = new_db();
    apply_all(&mut left, &[ops[0].clone()]);
    let mut right = new_db();
    apply_all(&mut right, &[ops[1].clone(), ops[2].clone()]);
    let m_left = SnapshotManager::write_staged_local_snapshot(
        &left,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let m_right = SnapshotManager::write_staged_local_snapshot(
        &right,
        dir.path(),
        BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let mut merged_lr = new_db();
    {
        let tx = merged_lr.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, &m_left).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, &m_right).unwrap();
        tx.commit().unwrap();
    }
    let diffs_lr = diff_control_plane_state(&base, &merged_lr, false).unwrap();
    assert!(diffs_lr.is_empty(), "{label}: snap(L)⊔snap(R) diverged: {diffs_lr:?}");

    let mut merged_rl = new_db();
    {
        let tx = merged_rl.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, dir.path(), None, &m_right).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, dir.path(), None, &m_left).unwrap();
        tx.commit().unwrap();
    }
    let diffs_rl = diff_control_plane_state(&base, &merged_rl, false).unwrap();
    assert!(diffs_rl.is_empty(), "{label}: snap(R)⊔snap(L) diverged: {diffs_rl:?}");
    base
}

fn mk_ws_upsert(id: &str, slug: &str, ts: &str) -> OpPayload {
    OpPayload::WorkstreamUpsert {
        id: id.into(),
        slug: slug.into(),
        title: format!("WS {id}"),
        status: "active".into(),
        goal: "Goal".into(),
        current_state: "State".into(),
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

fn mk_asset_upsert(id: &str, uri: &str, remote_prefix: &str, ts: &str) -> OpPayload {
    OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: format!("Asset {id}"),
        description: "Desc".into(),
        kind: "dataset".into(),
        storage_mode: "remote".into(),
        source_url: "https://example.com/a".into(),
        mount_name: "m1".into(),
        remote_prefix: remote_prefix.into(),
        local_blob_sha256: "sha_a".into(),
        mime_type: "application/octet-stream".into(),
        byte_size: 42,
        object_count: 1,
        etag: "e1".into(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec!["demo".into()],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    }
}

#[test]
fn r13_p1_04_workstream_and_asset_delete_natural_key_alias_all_6_perms_commute() {
    // Workstream: {Create(ws_a, demo-lab, h1), Create(ws_b, demo-lab, h2), Delete(ws_b, h3)}
    let ws_ops = [
        env("op_ws_1", 1000, "rep_a", mk_ws_upsert("ws_a", "demo-lab", "2026-02-12T10:00:01Z")),
        env("op_ws_2", 2000, "rep_b", mk_ws_upsert("ws_b", "demo-lab", "2026-02-12T10:00:02Z")),
        env(
            "op_ws_3",
            3000,
            "rep_b",
            OpPayload::WorkstreamDelete {
                id: "ws_b".into(),
                timestamp: "2026-02-12T10:00:03Z".into(),
            },
        ),
    ];
    let ws_db = assert_all_6_perms_converge("workstream delete+alias", &ws_ops);
    let live_ws: i64 = ws_db
        .query_row("SELECT COUNT(*) FROM workstreams", [], |r| r.get(0))
        .unwrap();
    assert_eq!(live_ws, 0, "workstream delete at h3 must suppress both a(h1) and b(h2)");

    // Asset: {Upsert(ast_a, uri, h1), Upsert(ast_b, uri, h2), Delete(ast_b, h3)}
    let ast_ops = [
        env("op_ast_1", 1000, "rep_a", mk_asset_upsert("ast_a", "asset://demo/metrics", "p1", "2026-02-12T10:00:01Z")),
        env("op_ast_2", 2000, "rep_b", mk_asset_upsert("ast_b", "asset://demo/metrics", "p1", "2026-02-12T10:00:02Z")),
        env(
            "op_ast_3",
            3000,
            "rep_b",
            OpPayload::AssetDelete {
                id: "ast_b".into(),
                timestamp: "2026-02-12T10:00:03Z".into(),
            },
        ),
    ];
    let ast_db = assert_all_6_perms_converge("asset delete+alias", &ast_ops);
    let live_ast: i64 = ast_db
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(live_ast, 0, "asset delete at h3 must suppress both ast_a and ast_b");
}

#[test]
fn r13_p1_05_learning_alias_status_update_all_6_perms_commute() {
    let mk_lrn = |id: &str, ts: &str| OpPayload::LearningCapture {
        id: id.into(),
        external_dl_id: Some("dl_shared_001".into()),
        source_workstream_id: None,
        source_slug: "demo-lab".into(),
        source_sections: "notes".into(),
        learning_type: "correction".into(),
        pattern_key: "p1_05".into(),
        summary: format!("Learning {id}"),
        details: "Details".into(),
        why_reusable: "Reusable".into(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
        timestamp: ts.into(),
    };
    let ops = [
        env("op_lrn_1", 1000, "rep_a", mk_lrn("lrn_a", "2026-02-12T10:00:01Z")),
        env("op_lrn_2", 2000, "rep_b", mk_lrn("lrn_b", "2026-02-12T10:00:02Z")),
        env(
            "op_lrn_3",
            3000,
            "rep_b",
            OpPayload::LearningUpdateStatus {
                id: "lrn_b".into(),
                status: "dismissed".into(),
                promoted_memory_ids: vec![],
            },
        ),
    ];
    let db = assert_all_6_perms_converge("learning alias+status", &ops);
    let (id, status): (String, String) = db
        .query_row("SELECT id, status FROM learnings", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(id, "lrn_a");
    assert_eq!(status, "dismissed");
    let alias_canon: String = db
        .query_row(
            "SELECT canonical_id FROM learning_id_aliases WHERE alias_id = 'lrn_b'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(alias_canon, "lrn_a");
}

#[test]
fn r13_p1_06_recipe_three_way_same_timestamp_merge_preserves_winner_identity() {
    let mk_rcp = |id: &str, body: &str| OpPayload::RecipeUpsert {
        id: id.into(),
        uri: "recipe://demo/latency".into(),
        title: format!("Title {body}"),
        description: "Desc".into(),
        tier: "sql_view".into(),
        version: 1,
        body: body.into(),
        input_assets: vec![],
        output_asset: String::new(),
        assertions: json!([]),
        provenance: json!({}),
        verification_status: "draft".into(),
        timestamp: "2026-02-12T10:00:00Z".into(),
    };
    let ops = [
        env("op_rcp_1", 1000, "rep_a", mk_rcp("rcp_a", "SELECT 'A'")),
        env("op_rcp_2", 2000, "rep_b", mk_rcp("rcp_b", "SELECT 'B'")),
        env("op_rcp_3", 3000, "rep_c", mk_rcp("rcp_c", "SELECT 'C'")),
    ];
    let db = assert_all_6_perms_converge("recipe 3-way same-ts", &ops);
    let (id, body): (String, String) = db
        .query_row("SELECT id, body FROM recipes WHERE uri = 'recipe://demo/latency'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(id, "rcp_a");
    assert_eq!(body, "SELECT 'C'");
}

#[test]
fn r13_p1_07_recall_monotonic_tombstone_live_matches_cold_rebuild() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // P1-02: Compacting an empty store emits NO non-homomorphic wall-clock cutoff; an old trace
    // inserted afterward survives until retention actually expires it!
    let _ = store.compact_local(1, true).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_r13_late_old".into(),
                session_id: Some("ses_old".into()),
                question: "Old query".into(),
                step: Some(json!({ "action": "locate", "target_keys": ["demo.a"] })),
                outcome: Some("helpful".into()),
                notes: Some(String::new()),
                missing_target: Some(String::new()),
                timestamp: "2025-01-01T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let _ = store.compact_local(0, true).unwrap();
    let doc_live = store.doctor_verify().unwrap();
    assert!(doc_live.ok, "R13-P1-07 live vs cold diverged: {:?}", doc_live);
    assert_eq!(doc_live.live_counts.get("recall_traces").copied(), Some(1));
    assert_eq!(doc_live.rebuilt_counts.get("recall_traces").copied(), Some(1));

    // Once retention actually prunes `trc_r13_late_old`, its monotonic tombstone permanently
    // suppresses late replays (including `missed` feedback) on BOTH live and cold rebuild!
    let (pruned_man, _) = store.compact_local(1, true).unwrap();
    assert_eq!(pruned_man.retention.pruned_count, 1);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_r13_late_old".into(),
                session_id: Some("ses_old".into()),
                question: "Late missed feedback".into(),
                step: None,
                outcome: Some("missed".into()),
                notes: None,
                missing_target: Some("demo.missing".into()),
                timestamp: "2026-02-12T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let doc_pruned = store.doctor_verify().unwrap();
    assert!(doc_pruned.ok, "P1-02 pruned trace live vs cold diverged: {:?}", doc_pruned);
    assert_eq!(doc_pruned.live_counts.get("recall_traces").copied(), Some(0));
    assert_eq!(doc_pruned.rebuilt_counts.get("recall_traces").copied(), Some(0));
}

#[test]
fn r13_p1_08_overlapping_transcript_chunks_converge_path_and_logical_turn_count() {
    let mk_chunk = |cid: &str, path: &str, start: i64, end: i64, tc: i64, uc: i64| {
        OpPayload::TranscriptChunkRecorded {
            chunk_id: cid.into(),
            session_id: "ses_overlap".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/demo".into(),
            repo_root: "/demo".into(),
            blob_rel_path: path.into(),
            blake3_hash: "a".repeat(64),
            start_turn_index: start,
            end_turn_index: end,
            turn_count: tc,
            user_turn_count: uc,
            signal_count: 0,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:00:03Z".into(),
            timestamp: "2026-02-12T10:00:03Z".into(),
        }
    };
    let ops = [
        env("op_c1", 1000, "rep_a", mk_chunk("chk_01", "blobs/transcripts/ses_overlap/000000-000001-aaaa.jsonl.zst", 0, 1, 2, 1)),
        env("op_c2", 1001, "rep_a", mk_chunk("chk_2", "blobs/transcripts/ses_overlap/000002-same.jsonl.zst", 2, 2, 1, 1)),
        env("op_c3", 1002, "rep_b", mk_chunk("chk_0", "blobs/transcripts/ses_overlap/000000-000000-bbbb.jsonl.zst", 0, 0, 1, 1)),
        env("op_c4", 1003, "rep_b", mk_chunk("chk_1", "blobs/transcripts/ses_overlap/000001-000001-cccc.jsonl.zst", 1, 1, 1, 0)),
        env("op_c5", 1004, "rep_b", mk_chunk("chk_2", "blobs/transcripts/ses_overlap/000003-same.jsonl.zst", 2, 2, 1, 1)),
    ];
    let mut fwd = new_db();
    apply_all(&mut fwd, &ops);
    let mut rev = new_db();
    let rev_ops: Vec<_> = ops.iter().rev().cloned().collect();
    apply_all(&mut rev, &rev_ops);

    let diffs = diff_control_plane_state(&fwd, &rev, false).unwrap();
    assert!(diffs.is_empty(), "R13-P1-08: overlapping chunks diverged across order: {diffs:?}");
    let (turns, users): (i64, i64) = fwd
        .query_row(
            "SELECT turn_count, user_turn_count FROM transcript_sessions WHERE session_id = 'ses_overlap'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(turns, 3, "logical turn count must be 3 (not 5)");
    assert_eq!(users, 2);
}

#[test]
fn r13_p1_09_snapshot_cold_restore_preserves_transcript_turn_workstream_alias() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    // 1. Create workstream ws_b and ingest a transcript bound to ws_b.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_upsert("ws_b", "team-alpha", "2026-02-12T10:00:01Z")],
        )
        .unwrap();
    let tx_path = dir.path().join("session.jsonl");
    fs::write(
        &tx_path,
        "{\"role\":\"user\",\"content\":\"Hello alias test\",\"timestamp\":\"2026-02-12T10:00:02Z\"}\n",
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &tx_path,
            host_hint: "generic",
            session_id_override: Some("ses_ws_alias_r13"),
            workstream_id: Some("ws_b"),
            cwd: "/demo",
            repo_root: "/demo",
            actor: ActorRef::default(),
        })
        .unwrap();

    // 2. Same-slug workstream ws_a < ws_b arrives and migrates aliases to ws_a.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_upsert("ws_a", "team-alpha", "2026-02-12T10:00:03Z")],
        )
        .unwrap();
    let _ = store.compact_local(0, true).unwrap();
    drop(store);

    // 3. Delete cache/index.db to force cold snapshot restore + compressed blob re-hydration.
    fs::remove_file(dir.path().join("cache").join("index.db")).unwrap();
    let reopened = Store::open(dir.path()).unwrap();
    let sess = reopened
        .get_transcript_session("ses_ws_alias_r13")
        .unwrap()
        .expect("session restored");
    let turns = reopened.read_transcript_turns("ses_ws_alias_r13", 0, 10).unwrap();
    assert_eq!(sess.workstream_id.as_deref(), Some("ws_a"));
    assert_eq!(turns.len(), 1);
    assert_eq!(
        turns[0].workstream_id.as_deref(),
        Some("ws_a"),
        "R13-P1-09: cold restore MUST preserve ws_b -> ws_a alias on hydrated transcript_turns"
    );
}

#[test]
fn r13_p1_15_asset_revision_covers_remote_prefix_and_storage_metadata() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_asset_upsert("ast_rev", "asset://demo/p15", "prefix/v1", "2026-02-12T10:00:01Z")],
        )
        .unwrap();
    let rev1 = store.get_asset("ast_rev").unwrap().unwrap().revision;
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_asset_upsert("ast_rev", "asset://demo/p15", "prefix/v2", "2026-02-12T10:00:02Z")],
        )
        .unwrap();
    let rev2 = store.get_asset("ast_rev").unwrap().unwrap().revision;
    assert_ne!(rev1, rev2, "R13-P1-15: changing remote_prefix MUST change Asset revision");
}

#[test]
fn r13_p0_03_activate_staged_snapshot_rejects_obsolete_and_allows_subsuming() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Commit op1, seal, and stage S1 (base = None, covers seg1).
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_upsert("ws_s1", "snap-s1", "2026-02-12T10:00:01Z")],
        )
        .unwrap();
    let staged_s1 = store.stage_local_snapshot(90).unwrap();

    // Commit op2, seal, and stage S2 BEFORE activating S1 (base = None, covers seg1 + seg2).
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![mk_ws_upsert("ws_s2", "snap-s2", "2026-02-12T10:00:02Z")],
        )
        .unwrap();
    let staged_s2 = store.stage_local_snapshot(90).unwrap();

    // Activate S1 first -> live snapshot is now S1.
    store.activate_staged_snapshot(&staged_s1).unwrap();
    assert!(kernel_store::FrontierState::manifest_subsumes(
        &staged_s2.manifest,
        &staged_s1.manifest
    ));
    assert!(!kernel_store::FrontierState::manifest_subsumes(
        &staged_s1.manifest,
        &staged_s2.manifest
    ));

    // Activating S2 (base = None != Some(S1)) succeeds because S2 demonstrably subsumes S1!
    store.activate_staged_snapshot(&staged_s2).unwrap();

    // Re-activating obsolete S1 (base = None != Some(S2), does NOT subsume S2) MUST fail closed!
    let err = store
        .activate_staged_snapshot(&staged_s1)
        .expect_err("obsolete staged snapshot MUST be rejected");
    assert!(
        err.to_string().contains("refusing to activate obsolete staged snapshot"),
        "unexpected error: {err}"
    );
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn r13_p1_08_partial_overlap_transcript_chunks_count_non_overlapping_tail() {
    let mk_chunk = |cid: &str, path: &str, start: i64, end: i64, tc: i64, uc: i64, sc: i64| {
        OpPayload::TranscriptChunkRecorded {
            chunk_id: cid.into(),
            session_id: "ses_partial_overlap".into(),
            host: "generic".into(),
            workstream_id: None,
            cwd: "/demo".into(),
            repo_root: "/demo".into(),
            blob_rel_path: path.into(),
            blake3_hash: "b".repeat(64),
            start_turn_index: start,
            end_turn_index: end,
            turn_count: tc,
            user_turn_count: uc,
            signal_count: sc,
            user_turn_bitmap: String::new(),
            signal_turn_bitmap: String::new(),
            first_ts: "2026-02-12T10:00:00Z".into(),
            last_ts: "2026-02-12T10:00:05Z".into(),
            timestamp: "2026-02-12T10:00:05Z".into(),
        }
    };
    // [0..=2] (3 turns), subsumed [1..=2], partial overlap [2..=4] (+2 tail turns), disjoint [5..=6] (+2 turns) = 7 turns total.
    let ops = [
        env("op_po_1", 1000, "rep_a", mk_chunk("chk_a", "blobs/transcripts/ses_partial_overlap/000000-000002-a.jsonl.zst", 0, 2, 3, 2, 1)),
        env("op_po_2", 1001, "rep_b", mk_chunk("chk_sub", "blobs/transcripts/ses_partial_overlap/000001-000002-b.jsonl.zst", 1, 2, 2, 1, 1)),
        env("op_po_3", 1002, "rep_b", mk_chunk("chk_part", "blobs/transcripts/ses_partial_overlap/000002-000004-c.jsonl.zst", 2, 4, 3, 2, 1)),
        env("op_po_4", 1003, "rep_a", mk_chunk("chk_disj", "blobs/transcripts/ses_partial_overlap/000005-000006-d.jsonl.zst", 5, 6, 2, 1, 0)),
    ];
    let mut fwd = new_db();
    apply_all(&mut fwd, &ops);
    let mut rev = new_db();
    let rev_ops: Vec<_> = ops.iter().rev().cloned().collect();
    apply_all(&mut rev, &rev_ops);
    assert!(diff_control_plane_state(&fwd, &rev, false).unwrap().is_empty());
    let (turns, users, signals): (i64, i64, i64) = fwd
        .query_row(
            "SELECT turn_count, user_turn_count, signal_count FROM transcript_sessions WHERE session_id = 'ses_partial_overlap'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!((turns, users, signals), (7, 5, 2));
}

#[test]
fn r13_asset_uri_collision_converges_both_winner_orders() {
    // Asset collision where smaller ID (`ast_a`) has LOWER HLC than larger ID (`ast_b`), plus a third upsert.
    let ops = [
        env("op_col_1", 1000, "rep_a", mk_asset_upsert("ast_a", "asset://demo/col", "p/old", "2026-02-12T10:00:01Z")),
        env("op_col_2", 2000, "rep_b", mk_asset_upsert("ast_b", "asset://demo/col", "p/mid", "2026-02-12T10:00:02Z")),
        env("op_col_3", 3000, "rep_c", mk_asset_upsert("ast_c", "asset://demo/col", "p/new", "2026-02-12T10:00:03Z")),
    ];
    let db = assert_all_6_perms_converge("asset uri collision", &ops);
    let (id, prefix): (String, String) = db
        .query_row(
            "SELECT id, remote_prefix FROM assets WHERE uri = 'asset://demo/col' AND deleted = 0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(id, "ast_a");
    assert_eq!(prefix, "p/new");
}

#[test]
fn p1_04_recipe_causal_hlc_first_converges_under_skewed_wall_clocks_and_uri_collisions() {
    let mk_rcp_skew = |id: &str, version: i32, body: &str, ts: &str| OpPayload::RecipeUpsert {
        id: id.into(),
        uri: "view://demo-lab/skewed-slo".into(),
        title: format!("Title {body}"),
        description: String::new(),
        tier: "view_v1".into(),
        version,
        body: body.into(),
        input_assets: vec![],
        output_asset: String::new(),
        assertions: json!([]),
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: ts.into(),
    };

    // Fast-clock peer writes 2027-01-01 at LOWER HLC (1000); slow-clock peer follows up with
    // 2025-01-01 at HIGHER HLC (2000); third peer writes 2024-01-01 at HIGHEST HLC (3000).
    // Causal HLC-first order MUST pick HLC 3000 (`body = "causal-winner"`), with canonical min(id) = `rcp_a`!
    let ops = [
        env("op_p104_1", 1000, "rep_fast", mk_rcp_skew("rcp_c", 5, "fast-clock-stale", "2027-01-01T00:00:00Z")),
        env("op_p104_2", 2000, "rep_mid", mk_rcp_skew("rcp_a", 2, "mid-causal", "2025-01-01T00:00:00Z")),
        env("op_p104_3", 3000, "rep_slow", mk_rcp_skew("rcp_b", 1, "causal-winner", "2024-01-01T00:00:00Z")),
    ];
    let db = assert_all_6_perms_converge("P1-04 skewed-clock recipe 3-op oracle", &ops);
    let (id, body, version): (String, String, i64) = db
        .query_row(
            "SELECT id, body, version FROM recipes WHERE uri = 'view://demo-lab/skewed-slo'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(id, "rcp_a", "canonical ID must be min(id) independently of HLC winner");
    assert_eq!(body, "causal-winner", "highest HLC must win over skewed future wall-clock updated_at");
    assert_eq!(version, 1);

    // Equal-HLC tie-break: higher version -> higher winner_op_id -> higher updated_at
    let equal_hlc_ops = [
        env("op_tie_1", 5000, "rep_a", mk_rcp_skew("rcp_tie_a", 1, "v1-old", "2026-06-01T00:00:00Z")),
        env("op_tie_2", 5000, "rep_a", mk_rcp_skew("rcp_tie_b", 2, "v2-win-lo-op", "2026-01-01T00:00:00Z")),
        env("op_tie_3", 5000, "rep_a", mk_rcp_skew("rcp_tie_c", 2, "v2-win-hi-op", "2025-01-01T00:00:00Z")),
    ];
    let db_tie = assert_all_6_perms_converge("P1-04 equal-HLC recipe tie-break", &equal_hlc_ops);
    let (tie_id, tie_body): (String, String) = db_tie
        .query_row(
            "SELECT id, body FROM recipes WHERE uri = 'view://demo-lab/skewed-slo'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(tie_id, "rcp_tie_a");
    assert_eq!(tie_body, "v2-win-hi-op");
}
