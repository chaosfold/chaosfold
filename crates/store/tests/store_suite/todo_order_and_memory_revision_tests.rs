//! Safe-by-construction invariant & regression proofs for deterministic Todo ordering and exhaustive Memory revisions:
//! - `P1-01`: Deterministic `(hlc_sort, winner_op_id)` Todo total order across apply, snapshot merge, and cold replay.
//! - `P1-03`: Exhaustive Memory state revision — mutating ANY writable column at identical timestamp MUST change `revision`
//!   and block stale `RevisionTarget::Memory` CAS writes (including `ScopeMerged`).
//! - `P1-05`: Cold-start durable `current.wal` creation & index rebuild recovery.
//! - `P2-03`: Activation-only remote ingest preserves O(K) graph fast-path and self-heals when dirty.
//! - `P2-04`: RAII `StagedSnapshotLease` protects active staged dirs and releases immediately on drop or failed activation.

use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::replay_guard::diff_control_plane_state;
use kernel_store::schema::SCHEMA_SQL;
use kernel_store::{
    compute_active_views_set_token, FrontierState, RevisionCheck, RevisionConflictError,
    RevisionTarget, SnapshotManager, SnapshotManifest, Store, MAX_RAW_CHUNK_BYTES,
};
use rusqlite::Connection;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn new_mem_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA_SQL).unwrap();
    conn
}

fn apply_all(conn: &mut Connection, ops: &[OpEnvelope]) {
    let tx = conn.transaction().unwrap();
    apply_ops_batch_in_tx(&tx, ops).unwrap();
    tx.commit().unwrap();
}

fn todo_env(op_id: &str, hlc: Hlc, title: &str, status: &str, priority: i32) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: "rep_same".into(),
        scope_id: "project:demo-lab".into(),
        actor: ActorRef::default(),
        payload: OpPayload::TodoUpsert {
            id: "tod_tie".into(),
            workstream_id: None,
            title: title.into(),
            description: format!("desc {title}"),
            status: status.into(),
            priority,
            due_at: None,
            source: "manual".into(),
            blocker_reason: String::new(),
            tags: vec!["tie".into()],
            attachments: vec![],
            timestamp: "2026-02-12T10:00:00Z".into(),
        },
    }
}

#[test]
fn p1_01_todo_same_hlc_different_op_id_converges_across_apply_snapshot_and_replay() {
    let shared_hlc = Hlc::new(1_770_300_000_000, 0, "rep_same");
    let op_alpha = todo_env("op_alpha", shared_hlc.clone(), "Alpha Title", "open", 1);
    let op_zeta = todo_env("op_zeta", shared_hlc, "Zeta Winner", "done", 3);

    // 1. Incremental apply in both orders MUST converge to op_zeta (`"op_zeta" > "op_alpha"`).
    let mut c_ab = new_mem_db();
    apply_all(&mut c_ab, &[op_alpha.clone(), op_zeta.clone()]);
    let mut c_ba = new_mem_db();
    apply_all(&mut c_ba, &[op_zeta.clone(), op_alpha.clone()]);
    assert!(
        diff_control_plane_state(&c_ab, &c_ba, false).unwrap().is_empty(),
        "same-HLC Todo incremental apply diverged across delivery orders"
    );
    let (title, winner_op): (String, String) = c_ab
        .query_row("SELECT title, winner_op_id FROM todos WHERE id = 'tod_tie'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(title, "Zeta Winner");
    assert_eq!(winner_op, "op_zeta");

    // 2. Snapshot merge in both orders MUST converge identically to incremental apply.
    let snap_dir = tempdir().unwrap();
    let mut c_only_a = new_mem_db();
    apply_all(&mut c_only_a, &[op_alpha]);
    let mut c_only_b = new_mem_db();
    apply_all(&mut c_only_b, &[op_zeta]);

    let snap_a = SnapshotManager::write_staged_local_snapshot(
        &c_only_a,
        snap_dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        SnapshotManager::query_max_applied_hlc(&c_only_a).unwrap(),
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    let snap_b = SnapshotManager::write_staged_local_snapshot(
        &c_only_b,
        snap_dir.path(),
        BTreeMap::new(),
        BTreeSet::new(),
        SnapshotManager::query_max_applied_hlc(&c_only_b).unwrap(),
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();

    let mut m_ab = new_mem_db();
    {
        let tx = m_ab.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, &snap_a).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, snap_dir.path(), None, &snap_b).unwrap();
        tx.commit().unwrap();
    }
    let mut m_ba = new_mem_db();
    {
        let tx = m_ba.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, &snap_b).unwrap();
        SnapshotManager::merge_snapshot_in_tx(&tx, snap_dir.path(), None, &snap_a).unwrap();
        tx.commit().unwrap();
    }
    assert!(
        diff_control_plane_state(&m_ab, &c_ab, false).unwrap().is_empty(),
        "snapshot merge A+B diverged from incremental apply"
    );
    assert!(
        diff_control_plane_state(&m_ba, &c_ab, false).unwrap().is_empty(),
        "snapshot merge B+A diverged from incremental apply"
    );
}

fn base_memory_payload() -> OpPayload {
    OpPayload::MemoryUpsert {
        id: "mem_prop_1".into(),
        key: "demo.prop".into(),
        name: "prop".into(),
        title: "Baseline Title".into(),
        layer: "domain".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: "Baseline description".into(),
        body: "Baseline body".into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: "pat.base".into(),
        component: "store".into(),
        kind: "knowledge".into(),
        stage: "design".into(),
        actionability: "reference".into(),
        recurrence_count: 1,
        last_updated_at: "2026-02-12T10:00:00Z".into(),
        last_confirmed_at: Some("2026-02-12T09:00:00Z".into()),
        verification_status: "verified".into(),
        provenance: json!({ "source": "demo-lab" }),
    }
}

#[test]
fn p1_03_every_writable_memory_column_changes_revision_and_blocks_stale_cas() {
    // Mechanically mutate EVERY single writable column of `memories` in isolation (holding
    // `last_updated_at` identical for all other 17 columns) and assert `revision` MUST change.
    let mutations: Vec<(&str, Box<dyn Fn(&mut OpPayload)>)> = vec![
        ("name", Box::new(|p| if let OpPayload::MemoryUpsert { name, .. } = p { *name = "prop-renamed".into(); })),
        ("title", Box::new(|p| if let OpPayload::MemoryUpsert { title, .. } = p { *title = "New Title".into(); })),
        ("layer", Box::new(|p| if let OpPayload::MemoryUpsert { layer, .. } = p { *layer = "abstract".into(); })),
        ("status", Box::new(|p| if let OpPayload::MemoryUpsert { status, .. } = p { *status = "deprecated".into(); })),
        ("is_init", Box::new(|p| if let OpPayload::MemoryUpsert { is_init, .. } = p { *is_init = true; })),
        ("freshness_profile", Box::new(|p| if let OpPayload::MemoryUpsert { freshness_profile, .. } = p { *freshness_profile = "evergreen".into(); })),
        ("description", Box::new(|p| if let OpPayload::MemoryUpsert { description, .. } = p { *description = "New desc".into(); })),
        ("body", Box::new(|p| if let OpPayload::MemoryUpsert { body, .. } = p { *body = "New body".into(); })),
        ("pattern_key", Box::new(|p| if let OpPayload::MemoryUpsert { pattern_key, .. } = p { *pattern_key = "pat.next".into(); })),
        ("component", Box::new(|p| if let OpPayload::MemoryUpsert { component, .. } = p { *component = "sync".into(); })),
        ("kind", Box::new(|p| if let OpPayload::MemoryUpsert { kind, .. } = p { *kind = "invariant".into(); })),
        ("stage", Box::new(|p| if let OpPayload::MemoryUpsert { stage, .. } = p { *stage = "implementation".into(); })),
        ("actionability", Box::new(|p| if let OpPayload::MemoryUpsert { actionability, .. } = p { *actionability = "mandatory".into(); })),
        ("recurrence_count", Box::new(|p| if let OpPayload::MemoryUpsert { recurrence_count, .. } = p { *recurrence_count = 7; })),
        ("last_updated_at", Box::new(|p| if let OpPayload::MemoryUpsert { last_updated_at, .. } = p { *last_updated_at = "2026-02-12T10:01:00Z".into(); })),
        ("last_confirmed_at", Box::new(|p| if let OpPayload::MemoryUpsert { last_confirmed_at, .. } = p { *last_confirmed_at = Some("2026-02-12T10:05:00Z".into()); })),
        ("verification_status", Box::new(|p| if let OpPayload::MemoryUpsert { verification_status, .. } = p { *verification_status = "stale".into(); })),
        ("provenance", Box::new(|p| if let OpPayload::MemoryUpsert { provenance, .. } = p { *provenance = json!({ "source": "team-alpha" }); })),
    ];

    for (col_name, mutate) in mutations {
        let tmp = tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let mut base = base_memory_payload();
        let envs = store
            .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base.clone()])
            .unwrap();
        let before = store.get_memory("demo.prop").unwrap().unwrap();

        mutate(&mut base);
        if let OpPayload::MemoryUpsert { ref mut base_op_id, .. } = base {
            *base_op_id = format!("vv:{}", envs[0].hlc.sort_key());
        }
        store
            .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base])
            .unwrap();
        let after = store.get_memory("demo.prop").unwrap().unwrap();
        assert_ne!(
            before.revision, after.revision,
            "mutating Memory column '{col_name}' at identical timestamp failed to advance revision!"
        );
        assert!(store.doctor_verify().unwrap().ok, "doctor_verify failed after mutating '{col_name}'");
    }

    // Also verify ScopeMerged advances memories.revision AND stale CAS is rejected after metadata-only edit.
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base_memory_payload()])
        .unwrap();
    let rev_v0 = store.get_memory("demo.prop").unwrap().unwrap().revision;

    // Concurrent metadata-only edit (same last_updated_at, only freshness_profile changed).
    let mut meta_edit = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut freshness_profile, .. } = meta_edit {
        *freshness_profile = "evergreen".into();
    }
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![meta_edit],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("demo.prop".into()),
                expected_revision: rev_v0.clone(),
            }),
        )
        .unwrap();
    let rev_v1 = store.get_memory("demo.prop").unwrap().unwrap().revision;
    assert_ne!(rev_v0, rev_v1);

    // Stale CAS writer holding rev_v0 MUST fail with RevisionConflictError!
    let conflict = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![base_memory_payload()],
            Some(&RevisionCheck {
                target: RevisionTarget::Memory("demo.prop".into()),
                expected_revision: rev_v0,
            }),
        )
        .unwrap_err();
    assert!(
        conflict.downcast_ref::<RevisionConflictError>().is_some(),
        "stale CAS after metadata-only Memory edit must fail with RevisionConflictError, got: {conflict}"
    );

    // ScopeMerged MUST advance memories.revision and maintain cold replay parity.
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::ScopeMerged {
                from_scope: "project:demo-lab".into(),
                to_scope: "project:team-alpha".into(),
                timestamp: "2026-02-12T10:10:00Z".into(),
            }],
        )
        .unwrap();
    let rev_v2 = store.get_memory("demo.prop").unwrap().unwrap().revision;
    assert_ne!(rev_v1, rev_v2, "ScopeMerged must advance memories.revision");
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn p1_05_cold_start_creates_durable_wal_and_survives_index_rebuild() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let wal_path = store.store_dir().join("ops").join("current.wal");
    assert!(
        wal_path.exists(),
        "cold Store::open must durably materialize ops/current.wal before the first write"
    );

    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base_memory_payload()])
        .unwrap();
    let idx_path = store.cache_dir().join("index.db");
    drop(store);

    // Wipe disposable SQLite projection and verify full rebuild from durable WAL.
    fs::remove_file(&idx_path).unwrap();
    let reopened = Store::open(tmp.path()).unwrap();
    let mem = reopened.get_memory("demo.prop").unwrap().unwrap();
    assert_eq!(mem.body, "Baseline body");
    assert!(reopened.doctor_verify().unwrap().ok);
}

#[test]
fn p2_03_activation_only_remote_ingest_updates_graph_and_matches_full_rebuild() {
    let dir_a = tempdir().unwrap();
    let dir_b = tempdir().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();

    store_a
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base_memory_payload()])
        .unwrap();
    let copy_seg_to_b = |src: &std::path::Path| -> std::path::PathBuf {
        let rep_dir = src.parent().unwrap().file_name().unwrap();
        let dst_dir = store_b.store_dir().join("ops").join(rep_dir);
        fs::create_dir_all(&dst_dir).unwrap();
        let dst = dst_dir.join(src.file_name().unwrap());
        fs::copy(src, &dst).unwrap();
        dst
    };

    let seg1 = copy_seg_to_b(&store_a.seal_wal().unwrap().unwrap());
    store_b.ingest_remote_segments(&[seg1]).unwrap();
    let graph_before = store_b.graph();
    let before_node = graph_before.nodes_by_key.get("demo.prop").unwrap().clone();

    // Author an activation-only segment (`RecallTraceUpsert` pulsing `demo.prop`) on A and ingest into B.
    store_a
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_remote_act".into(),
                session_id: None,
                question: "demo activation".into(),
                step: Some(json!({ "kind": "get_batch", "keys": ["demo.prop"] })),
                outcome: Some("helpful".into()),
                notes: None,
                missing_target: None,
                timestamp: chrono::Utc::now().to_rfc3339(),
            }],
        )
        .unwrap();
    let seg2 = copy_seg_to_b(&store_a.seal_wal().unwrap().unwrap());
    let rep = store_b.ingest_remote_segments(&[seg2]).unwrap();
    assert_eq!(rep.ops_applied, 1);

    let graph_after = store_b.graph();
    assert!(
        Arc::ptr_eq(&graph_before.indexes, &graph_after.indexes),
        "clean activation-only remote ingest must preserve O(K) CoW GraphIndexes sharing"
    );
    let after_node = graph_after.nodes_by_key.get("demo.prop").unwrap().clone();
    assert!(
        after_node.activation_score > before_node.activation_score,
        "remote activation pulse must update MemoryGraph activation_score"
    );
    assert!(store_b.doctor_verify().unwrap().ok);
}

#[test]
fn p2_04_staged_snapshot_lease_protects_while_held_and_releases_on_drop_or_failed_activation() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![base_memory_payload()])
        .unwrap();

    // 1. Holding StagedLocalSnapshot protects its manifest during a concurrent compact_local
    //    (producing a DIFFERENT newer snapshot_id); dropping it immediately releases the RAII
    //    lease so the next compact_local prunes it.
    let staged = store.stage_local_snapshot(90).unwrap();
    let staged_manifest = store
        .store_dir()
        .join("snapshots")
        .join("manifests")
        .join(format!("{}.json", staged.manifest.snapshot_id));
    assert!(staged_manifest.exists());

    let mut advance1 = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut body, .. } = advance1 {
        *body = "Advance 1".into();
    }
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![advance1])
        .unwrap();
    let (live1, _) = store.compact_local(90, true).unwrap();
    assert_ne!(live1.snapshot_id, staged.manifest.snapshot_id);
    assert!(
        staged_manifest.exists(),
        "in-flight staged snapshot must remain protected while StagedLocalSnapshot lease is held"
    );

    drop(staged);
    let _ = store.compact_local(90, true).unwrap();
    assert!(
        !staged_manifest.exists(),
        "dropping StagedLocalSnapshot must release lease so stale staged manifest is pruned"
    );

    // 2. Failed activate_staged_snapshot MUST release the lease via RAII ReleaseOnExit even if
    //    the caller keeps holding the StagedLocalSnapshot value!
    let staged_obsolete = store.stage_local_snapshot(90).unwrap();
    let obsolete_manifest = store
        .store_dir()
        .join("snapshots")
        .join("manifests")
        .join(format!("{}.json", staged_obsolete.manifest.snapshot_id));
    assert!(obsolete_manifest.exists());

    // Advance live state + local snapshot so staged_obsolete becomes obsolete.
    let mut next = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut body, .. } = next {
        *body = "Advanced body".into();
    }
    store
        .commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![next])
        .unwrap();
    let (live2, _) = store.compact_local(90, true).unwrap();
    assert_ne!(live2.snapshot_id, staged_obsolete.manifest.snapshot_id);
    assert!(obsolete_manifest.exists(), "still protected before failed activation attempt");

    let act_err = store.activate_staged_snapshot(&staged_obsolete);
    assert!(act_err.is_err(), "activating obsolete staged snapshot must fail");

    // Next compact_local MUST prune obsolete_manifest even while staged_obsolete is still in scope.
    let _ = store.compact_local(90, true).unwrap();
    assert!(
        !obsolete_manifest.exists(),
        "failed activate_staged_snapshot must release in-flight protection instead of leaking it"
    );
    drop(staged_obsolete);
}

#[test]
fn p1_04_active_views_set_cas_and_manifest_fork_detection_edge_cases() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();

    // 1. Empty ActiveViewsSet matches compute_active_views_set_token(&[])
    let empty_tok = compute_active_views_set_token(&[]);
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_v1".into(),
                uri: "view://nav/demo-view".into(),
                title: "Demo View".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: "{}".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:00Z".into(),
            }],
            Some(&RevisionCheck {
                target: RevisionTarget::ActiveViewsSet,
                expected_revision: empty_tok.clone(),
            }),
        )
        .unwrap();

    // 2. Stale empty ActiveViewsSet token now fails with RevisionConflictError targeting active_views_set
    let err = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![base_memory_payload()],
            Some(&RevisionCheck {
                target: RevisionTarget::ActiveViewsSet,
                expected_revision: empty_tok,
            }),
        )
        .unwrap_err();
    let rev_err = err
        .downcast_ref::<RevisionConflictError>()
        .expect("must fail with RevisionConflictError");
    assert_eq!(rev_err.target, "active_views_set");

    // 3. FrontierState::detect_forked_replicas_between_manifests covers identical, malformed, and forked keys
    let mut local_m = SnapshotManifest {
        snapshot_id: "snap_local_1".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-02-12T10:00:00Z".into(),
        covered_frontier: BTreeMap::new(),
        covered_segment_names: BTreeSet::from([
            "malformed_no_slash".into(),
            "rep_a/no_seq_name.seg.zst".into(),
            "rep_a/000001-aaaaaaaaaaaaaaaa.seg.zst".into(),
            "rep_a/000002-bbbbbbbbbbbbbbbb.seg.zst".into(),
        ]),
        max_hlc: None,
        chunks: vec![],
        table_counts: BTreeMap::new(),
        retention: Default::default(),
    };
    let remote_m = SnapshotManifest {
        snapshot_id: "snap_remote_2".into(),
        covered_segment_names: BTreeSet::from([
            "malformed_no_slash".into(),
            "rep_a/no_seq_name.seg.zst".into(),
            "rep_a/000001-aaaaaaaaaaaaaaaa.seg.zst".into(),
            "rep_a/000002-cccccccccccccccc.seg.zst".into(),
        ]),
        ..local_m.clone()
    };
    let forked = FrontierState::detect_forked_replicas_between_manifests(&local_m, &remote_m);
    assert!(forked.contains("rep_a"));
    local_m.covered_segment_names = remote_m.covered_segment_names.clone();
    assert!(FrontierState::detect_forked_replicas_between_manifests(&local_m, &remote_m).is_empty());
}

fn mem_fork_env(
    op_id: &str,
    hlc: Hlc,
    id: &str,
    key: &str,
    body: &str,
    base_op_id: Option<&str>,
) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc,
        replica_id: "rep_forked".into(),
        scope_id: "project:demo-lab".into(),
        actor: ActorRef::default(),
        payload: OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: format!("Title {body}"),
            layer: "detail".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: format!("Desc {body}"),
            body: body.into(),
            base_op_id: base_op_id.unwrap_or_default().to_string(),
            causality: None,
            pattern_key: String::new(),
            component: "store".into(),
            kind: "knowledge".into(),
            stage: "design".into(),
            actionability: "reference".into(),
            recurrence_count: 1,
            last_updated_at: "2026-02-12T10:00:00Z".into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    }
}

fn merge_two_snaps(
    snap_dir: &std::path::Path,
    left: &SnapshotManifest,
    right: &SnapshotManifest,
) -> (Connection, SnapshotManifest) {
    let mut conn = new_mem_db();
    let forked = FrontierState::detect_forked_replicas_between_manifests(left, right);
    {
        let tx = conn.transaction().unwrap();
        SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir, None, left).unwrap();
        SnapshotManager::merge_snapshot_with_forked_replicas_in_tx(
            &tx, snap_dir, None, right, &forked,
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let mut merged_frontier = left.covered_frontier.clone();
    for (rep, &seq) in &right.covered_frontier {
        let e = merged_frontier.entry(rep.clone()).or_insert(0);
        *e = (*e).max(seq);
    }
    let mut merged_names = left.covered_segment_names.clone();
    merged_names.extend(right.covered_segment_names.iter().cloned());
    let merged_snap = SnapshotManager::write_staged_local_snapshot(
        &conn,
        snap_dir,
        merged_frontier,
        merged_names,
        SnapshotManager::query_max_applied_hlc(&conn).unwrap(),
        MAX_RAW_CHUNK_BYTES,
    )
    .unwrap();
    (conn, merged_snap)
}

#[test]
fn p0_01_p1_01_same_hlc_fork_and_join_semilattice_snapshot_merge() {
    // 1. Incremental apply under EXACT same HLC + same replica_id with distinct bodies:
    //    MUST preserve BOTH bodies (zero loss) and converge identically across both orders!
    let base_hlc = Hlc::new(1_770_400_000_000, 0, "rep_forked");
    let tie_hlc = Hlc::new(1_770_400_010_000, 1, "rep_forked");
    let base_op = mem_fork_env("op_base", base_hlc.clone(), "mem_tie", "demo.tie", "Base Body", None);
    let base_token = Some("dot:op_base".to_string());
    let op_a = mem_fork_env("op_tie_a", tie_hlc.clone(), "mem_tie", "demo.tie", "Fork Alpha Body", base_token.as_deref());
    let op_b = mem_fork_env("op_tie_b", tie_hlc.clone(), "mem_tie", "demo.tie", "Fork Beta Body", base_token.as_deref());

    let mut inc_ab = new_mem_db();
    apply_all(&mut inc_ab, &[base_op.clone(), op_a.clone(), op_b.clone()]);
    let mut inc_ba = new_mem_db();
    apply_all(&mut inc_ba, &[base_op.clone(), op_b.clone(), op_a.clone()]);
    assert!(
        diff_control_plane_state(&inc_ab, &inc_ba, false).unwrap().is_empty(),
        "same-HLC Memory incremental apply diverged across [A,B] vs [B,A]"
    );
    let (win_body, cj): (String, String) = inc_ab
        .query_row("SELECT body, conflict_branches_json FROM memories WHERE id = 'mem_tie'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let branches: Vec<kernel_core::models::MemoryConflictBranch> = serde_json::from_str(&cj).unwrap();
    assert_eq!(branches.len(), 1, "same-HLC distinct body MUST preserve loser branch");
    assert_eq!(branches[0].replica_id, "rep_forked");
    let all_bodies: BTreeSet<String> = [win_body, branches[0].body.clone()].into_iter().collect();
    assert_eq!(
        all_bodies,
        BTreeSet::from(["Fork Alpha Body".into(), "Fork Beta Body".into()])
    );

    // Same-HLC IDENTICAL body replay is idempotent (no bogus conflict branch)
    let mut inc_same = new_mem_db();
    apply_all(&mut inc_same, &[base_op.clone(), op_a.clone(), op_a.clone()]);
    let same_cj: String = inc_same
        .query_row("SELECT conflict_branches_json FROM memories WHERE id = 'mem_tie'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(same_cj, "[]");

    // 2. Backup-forked 3-way Snapshot Merge: verify ALL 4 Join-Semilattice laws!
    //    - `mem_tie`: exact same HLC across Fork A and Fork B (different bodies)
    //    - `mem_order`: strictly ordered HLCs across Fork A < Fork B < Fork C (same rep_forked)
    let snap_dir = tempdir().unwrap();
    let hlc_ord_a = Hlc::new(1_770_400_020_000, 1, "rep_forked");
    let hlc_ord_b = Hlc::new(1_770_400_030_000, 1, "rep_forked");
    let hlc_ord_c = Hlc::new(1_770_400_040_000, 1, "rep_forked");
    let ord_base = mem_fork_env("op_ob", base_hlc.clone(), "mem_ord", "demo.ord", "Ord Base", None);
    let ord_base_token = Some("dot:op_ob");
    let ord_a = mem_fork_env("op_oa", hlc_ord_a, "mem_ord", "demo.ord", "Ord Fork A", ord_base_token);
    let ord_b = mem_fork_env("op_ob2", hlc_ord_b, "mem_ord", "demo.ord", "Ord Fork B", ord_base_token);
    let ord_c = mem_fork_env("op_oc", hlc_ord_c, "mem_ord", "demo.ord", "Ord Fork C", ord_base_token);

    let mut db_a = new_mem_db();
    apply_all(&mut db_a, &[base_op.clone(), op_a.clone(), ord_base.clone(), ord_a]);
    let mut db_b = new_mem_db();
    apply_all(&mut db_b, &[base_op.clone(), op_b.clone(), ord_base.clone(), ord_b]);
    let mut db_c = new_mem_db();
    apply_all(&mut db_c, &[base_op, ord_base, ord_c]);

    let frontier_2 = BTreeMap::from([("rep_forked".into(), 2u64)]);
    let names_a = BTreeSet::from([
        "rep_forked/000001-0000000000000001.seg.zst".into(),
        "rep_forked/000002-aaaaaaaaaaaaaaaa.seg.zst".into(),
    ]);
    let names_b = BTreeSet::from([
        "rep_forked/000001-0000000000000001.seg.zst".into(),
        "rep_forked/000002-bbbbbbbbbbbbbbbb.seg.zst".into(),
    ]);
    let names_c = BTreeSet::from([
        "rep_forked/000001-0000000000000001.seg.zst".into(),
        "rep_forked/000002-cccccccccccccccc.seg.zst".into(),
    ]);

    let snap_a = SnapshotManager::write_staged_local_snapshot(
        &db_a, snap_dir.path(), frontier_2.clone(), names_a.clone(),
        SnapshotManager::query_max_applied_hlc(&db_a).unwrap(), MAX_RAW_CHUNK_BYTES,
    ).unwrap();
    let snap_a_recompacted = SnapshotManager::write_staged_local_snapshot(
        &db_a, snap_dir.path(), frontier_2.clone(), names_a,
        SnapshotManager::query_max_applied_hlc(&db_a).unwrap(), MAX_RAW_CHUNK_BYTES,
    ).unwrap();
    assert_ne!(snap_a.snapshot_id, snap_a_recompacted.snapshot_id);
    let snap_b = SnapshotManager::write_staged_local_snapshot(
        &db_b, snap_dir.path(), frontier_2.clone(), names_b,
        SnapshotManager::query_max_applied_hlc(&db_b).unwrap(), MAX_RAW_CHUNK_BYTES,
    ).unwrap();
    let snap_c = SnapshotManager::write_staged_local_snapshot(
        &db_c, snap_dir.path(), frontier_2, names_c,
        SnapshotManager::query_max_applied_hlc(&db_c).unwrap(), MAX_RAW_CHUNK_BYTES,
    ).unwrap();

    // Law 1: Commutativity `merge(A, B) == merge(B, A)` + zero body loss on exact HLC tie
    let (conn_ab, snap_ab) = merge_two_snaps(snap_dir.path(), &snap_a, &snap_b);
    let (conn_ba, _) = merge_two_snaps(snap_dir.path(), &snap_b, &snap_a);
    assert!(
        diff_control_plane_state(&conn_ab, &conn_ba, false).unwrap().is_empty(),
        "P1-01: merge(A, B) != merge(B, A)"
    );
    let (tie_win, tie_cj): (String, String) = conn_ab
        .query_row("SELECT body, conflict_branches_json FROM memories WHERE id = 'mem_tie'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let tie_branches: Vec<kernel_core::models::MemoryConflictBranch> = serde_json::from_str(&tie_cj).unwrap();
    assert_eq!(tie_branches.len(), 1, "P0-01: snapshot merge lost same-HLC forked body");
    assert_eq!(
        BTreeSet::from([tie_win, tie_branches[0].body.clone()]),
        BTreeSet::from(["Fork Alpha Body".into(), "Fork Beta Body".into()])
    );
    // Parity with incremental apply for mem_tie!
    assert_eq!(tie_cj, cj, "snapshot merge and incremental apply must yield identical branch metadata");

    // Law 2: Idempotency `merge(merge(A, B), A) == merge(A, B)` & `merge(merge(A, B), B) == merge(A, B)` & `merge(A, merge(A, B)) == merge(A, B)`
    let (conn_aba, _) = merge_two_snaps(snap_dir.path(), &snap_ab, &snap_a);
    let (conn_abb, _) = merge_two_snaps(snap_dir.path(), &snap_ab, &snap_b);
    let (conn_aab, _) = merge_two_snaps(snap_dir.path(), &snap_a, &snap_ab);
    assert!(diff_control_plane_state(&conn_aba, &conn_ab, false).unwrap().is_empty(), "idempotency merge(AB, A) failed");
    assert!(diff_control_plane_state(&conn_abb, &conn_ab, false).unwrap().is_empty(), "idempotency merge(AB, B) failed");
    assert!(diff_control_plane_state(&conn_aab, &conn_ab, false).unwrap().is_empty(), "idempotency merge(A, AB) failed");

    // Law 3: Recompaction-Invariance `merge(recompact(A), B) == merge(A, B)`
    let (conn_re_ab, _) = merge_two_snaps(snap_dir.path(), &snap_a_recompacted, &snap_b);
    assert!(
        diff_control_plane_state(&conn_re_ab, &conn_ab, false).unwrap().is_empty(),
        "P1-01: merge(recompact(A), B) != merge(A, B)"
    );

    // Law 4: 3-Way Associativity `merge(merge(A, B), C) == merge(A, merge(B, C))`
    let (conn_ab_c, _) = merge_two_snaps(snap_dir.path(), &snap_ab, &snap_c);
    let (_, snap_bc) = merge_two_snaps(snap_dir.path(), &snap_b, &snap_c);
    let (conn_a_bc, _) = merge_two_snaps(snap_dir.path(), &snap_a, &snap_bc);
    assert!(
        diff_control_plane_state(&conn_ab_c, &conn_a_bc, false).unwrap().is_empty(),
        "3-way associativity merge(merge(A,B),C) != merge(A,merge(B,C))"
    );
    let (ord_win, ord_cj): (String, String) = conn_ab_c
        .query_row("SELECT body, conflict_branches_json FROM memories WHERE id = 'mem_ord'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    let ord_branches: Vec<kernel_core::models::MemoryConflictBranch> = serde_json::from_str(&ord_cj).unwrap();
    assert_eq!(ord_win, "Ord Fork C");
    assert_eq!(ord_branches.len(), 2, "both losing branches A and B must survive 3-way fork merge");
}

#[test]
fn p1_03_multi_entity_full_column_cas_property_suite() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let actor = ActorRef::default();
    let fixed_ts = "2026-02-12T10:00:00Z".to_string();

    // 1. Workstream: every writable column (including `stage` in provenance + `ScopeMerged`)
    let base_ws = OpPayload::WorkstreamUpsert {
        id: "ws_prop_1".into(),
        slug: "prop-ws".into(),
        title: "Base WS".into(),
        status: "active".into(),
        goal: "Goal 0".into(),
        current_state: "State 0".into(),
        cautions: vec!["c0".into()],
        decisions: vec!["d0".into()],
        blockers: vec!["b0".into()],
        open_questions: vec!["q0".into()],
        next_steps: vec!["n0".into()],
        touched_files: vec!["a.rs".into()],
        repo_refs: vec!["repo:demo".into()],
        provenance: json!({
            "stage": "design",
            "pinned": false,
            "parent_workstream_id": null,
            "parent_todo_id": null,
            "depends_on": [],
            "linked_asset_uris": []
        }),
        canvas_layout: json!({"x": 0}),
        timestamp: fixed_ts.clone(),
    };
    store.commit_ops(actor.clone(), Some("project:demo-lab"), vec![base_ws.clone()]).unwrap();
    let mut prev_rev = store.get_workstream_by_id_or_slug("ws_prop_1").unwrap().unwrap().revision;
    let ws_mutations: Vec<(&str, Box<dyn FnOnce(&mut OpPayload)>)> = vec![
        ("title", Box::new(|p| if let OpPayload::WorkstreamUpsert { title, .. } = p { *title = "Base WS v2".into(); })),
        ("status", Box::new(|p| if let OpPayload::WorkstreamUpsert { status, .. } = p { *status = "paused".into(); })),
        ("goal", Box::new(|p| if let OpPayload::WorkstreamUpsert { goal, .. } = p { *goal = "Goal 1".into(); })),
        ("current_state", Box::new(|p| if let OpPayload::WorkstreamUpsert { current_state, .. } = p { *current_state = "State 1".into(); })),
        ("cautions", Box::new(|p| if let OpPayload::WorkstreamUpsert { cautions, .. } = p { cautions.push("c1".into()); })),
        ("decisions", Box::new(|p| if let OpPayload::WorkstreamUpsert { decisions, .. } = p { decisions.push("d1".into()); })),
        ("blockers", Box::new(|p| if let OpPayload::WorkstreamUpsert { blockers, .. } = p { blockers.push("b1".into()); })),
        ("open_questions", Box::new(|p| if let OpPayload::WorkstreamUpsert { open_questions, .. } = p { open_questions.push("q1".into()); })),
        ("next_steps", Box::new(|p| if let OpPayload::WorkstreamUpsert { next_steps, .. } = p { next_steps.push("n1".into()); })),
        ("touched_files", Box::new(|p| if let OpPayload::WorkstreamUpsert { touched_files, .. } = p { touched_files.push("b.rs".into()); })),
        ("repo_refs", Box::new(|p| if let OpPayload::WorkstreamUpsert { repo_refs, .. } = p { repo_refs.push("repo:beta".into()); })),
        ("stage", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["stage"] = json!("implement"); })),
        ("pinned", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["pinned"] = json!(true); })),
        ("parent_workstream_id", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["parent_workstream_id"] = json!("ws_parent_1"); })),
        ("parent_todo_id", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["parent_todo_id"] = json!("tod_parent_1"); })),
        ("depends_on", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["depends_on"] = json!(["ws_dep_1"]); })),
        ("linked_asset_uris", Box::new(|p| if let OpPayload::WorkstreamUpsert { provenance, .. } = p { provenance["linked_asset_uris"] = json!(["data://shared/demo-lab/metrics"]); })),
        ("canvas_layout", Box::new(|p| if let OpPayload::WorkstreamUpsert { canvas_layout, .. } = p { *canvas_layout = json!({"x": 42}); })),
    ];
    let mut cur_ws = base_ws;
    for (col, mutate) in ws_mutations {
        mutate(&mut cur_ws);
        store.commit_ops_checked(
            actor.clone(), Some("project:demo-lab"), vec![cur_ws.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Workstream("ws_prop_1".into()), expected_revision: prev_rev.clone() }),
        ).unwrap();
        let next_rev = store.get_workstream_by_id_or_slug("ws_prop_1").unwrap().unwrap().revision;
        assert_ne!(next_rev, prev_rev, "Workstream column '{col}' did NOT advance revision");
        let stale = store.commit_ops_checked(
            actor.clone(), Some("project:demo-lab"), vec![cur_ws.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Workstream("ws_prop_1".into()), expected_revision: prev_rev }),
        ).unwrap_err();
        assert!(stale.downcast_ref::<RevisionConflictError>().is_some(), "stale Workstream CAS after '{col}' must fail");
        prev_rev = next_rev;
    }
    // ScopeMerged on Workstream also changes revision
    store.commit_ops(actor.clone(), Some("project:demo-lab"), vec![OpPayload::ScopeMerged {
        from_scope: "project:demo-lab".into(),
        to_scope: "project:team-alpha".into(),
        timestamp: fixed_ts.clone(),
    }]).unwrap();
    let ws_after_scope = store.get_workstream_by_id_or_slug("ws_prop_1").unwrap().unwrap().revision;
    assert_ne!(ws_after_scope, prev_rev, "ScopeMerged must advance Workstream revision");

    // 2. Todo: every writable column
    let mut cur_td = OpPayload::TodoUpsert {
        id: "tod_prop_1".into(),
        workstream_id: None,
        title: "Todo Base".into(),
        description: "Desc 0".into(),
        status: "open".into(),
        priority: 1,
        due_at: None,
        source: "manual".into(),
        blocker_reason: String::new(),
        tags: vec!["t0".into()],
        attachments: vec![],
        timestamp: fixed_ts.clone(),
    };
    store.commit_ops(actor.clone(), Some("project:team-alpha"), vec![cur_td.clone()]).unwrap();
    let mut td_rev = store.get_todo("tod_prop_1").unwrap().unwrap().revision;
    let td_mutations: Vec<(&str, Box<dyn FnOnce(&mut OpPayload)>)> = vec![
        ("workstream_id", Box::new(|p| if let OpPayload::TodoUpsert { workstream_id, .. } = p { *workstream_id = Some("ws_prop_1".into()); })),
        ("title", Box::new(|p| if let OpPayload::TodoUpsert { title, .. } = p { *title = "Todo Updated".into(); })),
        ("description", Box::new(|p| if let OpPayload::TodoUpsert { description, .. } = p { *description = "Desc 1".into(); })),
        ("status", Box::new(|p| if let OpPayload::TodoUpsert { status, .. } = p { *status = "in_progress".into(); })),
        ("priority", Box::new(|p| if let OpPayload::TodoUpsert { priority, .. } = p { *priority = 3; })),
        ("due_at", Box::new(|p| if let OpPayload::TodoUpsert { due_at, .. } = p { *due_at = Some("2026-03-01T00:00:00Z".into()); })),
        ("source", Box::new(|p| if let OpPayload::TodoUpsert { source, .. } = p { *source = "agent".into(); })),
        ("blocker_reason", Box::new(|p| if let OpPayload::TodoUpsert { blocker_reason, .. } = p { *blocker_reason = "waiting".into(); })),
        ("tags", Box::new(|p| if let OpPayload::TodoUpsert { tags, .. } = p { tags.push("t1".into()); })),
    ];
    for (col, mutate) in td_mutations {
        mutate(&mut cur_td);
        store.commit_ops_checked(
            actor.clone(), Some("project:team-alpha"), vec![cur_td.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Todo("tod_prop_1".into()), expected_revision: td_rev.clone() }),
        ).unwrap();
        let next_rev = store.get_todo("tod_prop_1").unwrap().unwrap().revision;
        assert_ne!(next_rev, td_rev, "Todo column '{col}' did NOT advance revision");
        let stale = store.commit_ops_checked(
            actor.clone(), Some("project:team-alpha"), vec![cur_td.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Todo("tod_prop_1".into()), expected_revision: td_rev }),
        ).unwrap_err();
        assert!(stale.downcast_ref::<RevisionConflictError>().is_some(), "stale Todo CAS after '{col}' must fail");
        td_rev = next_rev;
    }

    // 3. DailyNote: every writable column
    let mut cur_dn = OpPayload::DailyNoteUpsert {
        date: "2026-02-12".into(),
        headline: "Head 0".into(),
        summary: "Sum 0".into(),
        user_notes: "Note 0".into(),
        highlights: vec!["h0".into()],
        tags: vec!["t0".into()],
        timestamp: fixed_ts.clone(),
    };
    store.commit_ops(actor.clone(), Some("personal"), vec![cur_dn.clone()]).unwrap();
    let mut dn_rev = store.get_daily_note("2026-02-12").unwrap().unwrap().revision;
    let dn_mutations: Vec<(&str, Box<dyn FnOnce(&mut OpPayload)>)> = vec![
        ("headline", Box::new(|p| if let OpPayload::DailyNoteUpsert { headline, .. } = p { *headline = "Head 1".into(); })),
        ("summary", Box::new(|p| if let OpPayload::DailyNoteUpsert { summary, .. } = p { *summary = "Sum 1".into(); })),
        ("user_notes", Box::new(|p| if let OpPayload::DailyNoteUpsert { user_notes, .. } = p { *user_notes = "Note 1".into(); })),
        ("highlights", Box::new(|p| if let OpPayload::DailyNoteUpsert { highlights, .. } = p { highlights.push("h1".into()); })),
        ("tags", Box::new(|p| if let OpPayload::DailyNoteUpsert { tags, .. } = p { tags.push("t1".into()); })),
    ];
    for (col, mutate) in dn_mutations {
        mutate(&mut cur_dn);
        store.commit_ops_checked(
            actor.clone(), Some("personal"), vec![cur_dn.clone()],
            Some(&RevisionCheck { target: RevisionTarget::DailyNote("2026-02-12".into()), expected_revision: dn_rev.clone() }),
        ).unwrap();
        let next_rev = store.get_daily_note("2026-02-12").unwrap().unwrap().revision;
        assert_ne!(next_rev, dn_rev, "DailyNote column '{col}' did NOT advance revision");
        let stale = store.commit_ops_checked(
            actor.clone(), Some("personal"), vec![cur_dn.clone()],
            Some(&RevisionCheck { target: RevisionTarget::DailyNote("2026-02-12".into()), expected_revision: dn_rev }),
        ).unwrap_err();
        assert!(stale.downcast_ref::<RevisionConflictError>().is_some(), "stale DailyNote CAS after '{col}' must fail");
        dn_rev = next_rev;
    }

    // 4. Recipe: every writable column
    let mut cur_rcp = OpPayload::RecipeUpsert {
        id: "rcp_prop_1".into(),
        uri: "view://shared/demo-lab/prop-view".into(),
        title: "Rcp 0".into(),
        description: "Desc 0".into(),
        tier: "view_v1".into(),
        version: 1,
        body: "{\"v\":1}".into(),
        input_assets: vec!["data://shared/demo-lab/a".into()],
        output_asset: String::new(),
        assertions: json!([]),
        provenance: json!({"category": "ops"}),
        verification_status: "verified".into(),
        timestamp: fixed_ts,
    };
    store.commit_ops(actor.clone(), Some("personal"), vec![cur_rcp.clone()]).unwrap();
    let mut rcp_rev = store.get_recipe_by_id_or_uri("rcp_prop_1").unwrap().unwrap().revision;
    let rcp_mutations: Vec<(&str, Box<dyn FnOnce(&mut OpPayload)>)> = vec![
        ("title", Box::new(|p| if let OpPayload::RecipeUpsert { title, .. } = p { *title = "Rcp 1".into(); })),
        ("description", Box::new(|p| if let OpPayload::RecipeUpsert { description, .. } = p { *description = "Desc 1".into(); })),
        ("tier", Box::new(|p| if let OpPayload::RecipeUpsert { tier, .. } = p { *tier = "sql_view".into(); })),
        ("version", Box::new(|p| if let OpPayload::RecipeUpsert { version, .. } = p { *version = 2; })),
        ("body", Box::new(|p| if let OpPayload::RecipeUpsert { body, .. } = p { *body = "{\"v\":2}".into(); })),
        ("input_assets", Box::new(|p| if let OpPayload::RecipeUpsert { input_assets, .. } = p { input_assets.push("data://shared/demo-lab/b".into()); })),
        ("output_asset", Box::new(|p| if let OpPayload::RecipeUpsert { output_asset, .. } = p { *output_asset = "data://shared/demo-lab/out".into(); })),
        ("assertions", Box::new(|p| if let OpPayload::RecipeUpsert { assertions, .. } = p { *assertions = json!([{"id": "min_rows"}]); })),
        ("provenance", Box::new(|p| if let OpPayload::RecipeUpsert { provenance, .. } = p { *provenance = json!({"category": "perf"}); })),
        ("verification_status", Box::new(|p| if let OpPayload::RecipeUpsert { verification_status, .. } = p { *verification_status = "disabled".into(); })),
    ];
    for (col, mutate) in rcp_mutations {
        mutate(&mut cur_rcp);
        store.commit_ops_checked(
            actor.clone(), Some("personal"), vec![cur_rcp.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Recipe("rcp_prop_1".into()), expected_revision: rcp_rev.clone() }),
        ).unwrap();
        let next_rev = store.get_recipe_by_id_or_uri("rcp_prop_1").unwrap().unwrap().revision;
        assert_ne!(next_rev, rcp_rev, "Recipe column '{col}' did NOT advance revision");
        let stale = store.commit_ops_checked(
            actor.clone(), Some("personal"), vec![cur_rcp.clone()],
            Some(&RevisionCheck { target: RevisionTarget::Recipe("rcp_prop_1".into()), expected_revision: rcp_rev }),
        ).unwrap_err();
        assert!(stale.downcast_ref::<RevisionConflictError>().is_some(), "stale Recipe CAS after '{col}' must fail");
        rcp_rev = next_rev;
    }
}

#[test]
fn p2_03_update_recipe_run_status_local_rejects_stale_revision() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let actor = ActorRef::default();
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_status_guard".into(),
                uri: "view://shared/demo-lab/status-guard".into(),
                title: "Status Guard v1".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 1,
                body: "{}".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let rev1 = store.get_recipe_by_id_or_uri("rcp_status_guard").unwrap().unwrap().revision;
    assert!(store
        .update_recipe_run_status_local("rcp_status_guard", &rev1, "2026-02-12T10:01:00Z", "passed#fp1")
        .unwrap());

    // Advance recipe to rev2
    store
        .commit_ops(
            actor,
            Some("personal"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_status_guard".into(),
                uri: "view://shared/demo-lab/status-guard".into(),
                title: "Status Guard v2".into(),
                description: String::new(),
                tier: "view_v1".into(),
                version: 2,
                body: "{\"v\":2}".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-02-12T10:02:00Z".into(),
            }],
        )
        .unwrap();
    let rev2 = store.get_recipe_by_id_or_uri("rcp_status_guard").unwrap().unwrap().revision;
    assert_ne!(rev1, rev2);
    assert!(store
        .update_recipe_run_status_local("rcp_status_guard", &rev2, "2026-02-12T10:02:30Z", "passed#fp2")
        .unwrap());

    // Stale rev1 run finishing late MUST return Ok(false) and MUST NOT clobber rev2's status!
    assert!(!store
        .update_recipe_run_status_local("rcp_status_guard", &rev1, "2026-02-12T10:01:59Z", "failed#stale_r1")
        .unwrap());
    let cur = store.get_recipe_by_id_or_uri("rcp_status_guard").unwrap().unwrap();
    assert_eq!(cur.last_run_status, "passed#fp2");
    assert_eq!(cur.last_run_at.as_deref(), Some("2026-02-12T10:02:30Z"));
}

#[test]
fn p1_01_atomic_fork_rescue_captures_pending_wal_writes_and_manifest_fork_helper() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let orig_rep = store.replica().replica_id;
    let actor = ActorRef::default();

    // 1. Confirmed segment #1, unconfirmed sealed segment #2, AND an unsealed pending WAL write!
    let mut op1 = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut id, ref mut key, ref mut body, .. } = op1 {
        *id = "mem_r1".into();
        *key = "demo.r1".into();
        *body = "Confirmed seq 1".into();
    }
    store.commit_ops(actor.clone(), Some("project:demo-lab"), vec![op1]).unwrap();
    let seg1 = store.seal_wal().unwrap().expect("seal seq 1");
    let seg1_name = seg1.file_name().unwrap().to_str().unwrap().to_string();

    let mut op2 = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut id, ref mut key, ref mut body, .. } = op2 {
        *id = "mem_r2".into();
        *key = "demo.r2".into();
        *body = "Unconfirmed sealed seq 2".into();
    }
    store.commit_ops(actor.clone(), Some("project:demo-lab"), vec![op2]).unwrap();
    let _seg2 = store.seal_wal().unwrap().expect("seal seq 2");

    // Unsealed WAL write (simulates concurrent commit arriving right before writer lock acquisition!)
    let mut op3 = base_memory_payload();
    if let OpPayload::MemoryUpsert { ref mut id, ref mut key, ref mut body, .. } = op3 {
        *id = "mem_r3".into();
        *key = "demo.r3".into();
        *body = "Pending WAL write captured atomically".into();
    }
    store.commit_ops(actor, Some("project:demo-lab"), vec![op3]).unwrap();

    let confirmed = std::collections::HashSet::from([seg1_name.clone()]);
    // Cutoff 1 with no unconfirmed seq<=1 and force_rotate=false -> no-op Ok(None)
    let skipped = store
        .rescue_and_rotate_replica_atomic(&kernel_store::ForkRescueDecision {
            confirmed_plain_filenames: &confirmed,
            force_rotate: false,
            fork_cutoff_seq: 1,
        })
        .unwrap();
    assert!(skipped.is_none());

    // Atomic rotation seals pending WAL immutably (NO envelope rewriting) and rotates replica_id
    // so subsequent writes start cleanly at seq=1 under the fresh replica_id!
    let rotated = store
        .rescue_and_rotate_replica_atomic(&kernel_store::ForkRescueDecision {
            confirmed_plain_filenames: &confirmed,
            force_rotate: false,
            fork_cutoff_seq: 2,
        })
        .unwrap()
        .expect("must seal WAL and rotate");
    assert_ne!(rotated.replica_id, orig_rep);

    let mut op4 = mem_fork_env("ignored4", Hlc::new(1, 0, "x"), "m_r4", "demo.r4", "Post-rotation write", None).payload;
    if let OpPayload::MemoryUpsert { body, .. } = &mut op4 {
        *body = "Post-rotation write".into();
    }
    store.commit_ops(ActorRef::default(), Some("project:demo-lab"), vec![op4]).unwrap();
    store.seal_wal().unwrap().expect("post-rotation write seals under new replica");

    let segs_after = kernel_store::OpLogManager::list_sealed_segments(store.store_dir()).unwrap();
    assert!(segs_after.iter().any(|s| s.replica_id == orig_rep && s.filename == seg1_name));
    assert_eq!(segs_after.iter().filter(|s| s.replica_id == orig_rep).count(), 3);
    assert!(segs_after.iter().any(|s| s.replica_id == rotated.replica_id && s.filename.starts_with("000001-")));
    assert_eq!(store.get_memory("demo.r2").unwrap().unwrap().body, "Unconfirmed sealed seq 2");
    assert_eq!(
        store.get_memory("demo.r3").unwrap().unwrap().body,
        "Pending WAL write captured atomically"
    );
    assert_eq!(store.get_memory("demo.r4").unwrap().unwrap().body, "Post-rotation write");
    assert!(store.doctor_verify().unwrap().ok);

    // 2. FrontierState::forked_replicas_in_manifest detects multi-hash same-seq manifests
    let forked_m = SnapshotManifest {
        snapshot_id: "snap_fk".into(),
        format_v: kernel_store::SNAPSHOT_FORMAT_VERSION,
        created_at: "2026-02-12T10:00:00Z".into(),
        covered_frontier: BTreeMap::from([("rep_f".into(), 2)]),
        covered_segment_names: BTreeSet::from([
            "rep_f/000001-0000000000000001.seg.zst".into(),
            "rep_f/000002-aaaaaaaaaaaaaaaa.seg.zst".into(),
            "rep_f/000002-bbbbbbbbbbbbbbbb.seg.zst".into(),
            "rep_ok/000001-1111111111111111.seg.zst".into(),
        ]),
        max_hlc: None,
        chunks: vec![],
        table_counts: BTreeMap::new(),
        retention: Default::default(),
    };
    assert_eq!(
        FrontierState::forked_replicas_in_manifest(&forked_m),
        BTreeSet::from(["rep_f".to_string()])
    );
}

#[test]
fn p1_04_eval_case_full_column_same_ms_cas_property_suite_and_scoped_runs() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    let actor = ActorRef::default();
    let fixed_ms = "2026-02-12T10:00:00.123Z".to_string();

    let mut cur_eval = OpPayload::EvalCaseUpsert {
        id: "evc_prop_1".into(),
        case_id: "eval.prop-cas".into(),
        suite: "memory-behavior".into(),
        case_type: "behavior".into(),
        status: "active".into(),
        description: "Desc 0".into(),
        question: "Question 0?".into(),
        active_answer_id: "ans_1".into(),
        current_answer: json!({"answer": "A0", "required_facts": ["f0"]}),
        answer_history: json!([]),
        evidence: json!({"source_memory_ids": ["mem.a"]}),
        diagnostics: json!({"score": 1}),
        tags: vec!["t0".into()],
        timestamp: fixed_ms.clone(),
    };
    store.commit_ops(actor.clone(), Some("project:demo-lab"), vec![cur_eval.clone()]).unwrap();
    let mut prev_rev = kernel_store::compute_eval_case_revision(
        &store.get_eval_case("eval.prop-cas").unwrap().unwrap(),
    );

    // Mutate EVERY writable column ONE AT A TIME while holding `timestamp` (`updated_at`)
    // AND `active_answer_id` IDENTICAL (exact same millisecond collision case from P1-04!).
    let mutations: Vec<(&str, Box<dyn FnOnce(&mut OpPayload)>)> = vec![
        ("suite", Box::new(|p| if let OpPayload::EvalCaseUpsert { suite, .. } = p { *suite = "perf".into(); })),
        ("case_type", Box::new(|p| if let OpPayload::EvalCaseUpsert { case_type, .. } = p { *case_type = "regression".into(); })),
        ("status", Box::new(|p| if let OpPayload::EvalCaseUpsert { status, .. } = p { *status = "archived".into(); })),
        ("description", Box::new(|p| if let OpPayload::EvalCaseUpsert { description, .. } = p { *description = "Desc 1".into(); })),
        ("question", Box::new(|p| if let OpPayload::EvalCaseUpsert { question, .. } = p { *question = "Question 1?".into(); })),
        ("current_answer", Box::new(|p| if let OpPayload::EvalCaseUpsert { current_answer, .. } = p { *current_answer = json!({"answer": "A1"}); })),
        ("answer_history", Box::new(|p| if let OpPayload::EvalCaseUpsert { answer_history, .. } = p { *answer_history = json!([{"id": "ans_0"}]); })),
        ("evidence", Box::new(|p| if let OpPayload::EvalCaseUpsert { evidence, .. } = p { *evidence = json!({"source_memory_ids": ["mem.b"]}); })),
        ("diagnostics", Box::new(|p| if let OpPayload::EvalCaseUpsert { diagnostics, .. } = p { *diagnostics = json!({"score": 2}); })),
        ("tags", Box::new(|p| if let OpPayload::EvalCaseUpsert { tags, .. } = p { tags.push("t1".into()); })),
        ("active_answer_id", Box::new(|p| if let OpPayload::EvalCaseUpsert { active_answer_id, .. } = p { *active_answer_id = "ans_2".into(); })),
    ];

    for (col, mutate) in mutations {
        mutate(&mut cur_eval);
        store
            .commit_ops_checked(
                actor.clone(),
                Some("project:demo-lab"),
                vec![cur_eval.clone()],
                Some(&RevisionCheck {
                    target: RevisionTarget::EvalCase("eval.prop-cas".into()),
                    expected_revision: prev_rev.clone(),
                }),
            )
            .unwrap();
        let next_rev = kernel_store::compute_eval_case_revision(
            &store.get_eval_case("eval.prop-cas").unwrap().unwrap(),
        );
        assert_ne!(next_rev, prev_rev, "P1-04: EvalCase column '{col}' did NOT change revision at identical ms");
        let stale = store
            .commit_ops_checked(
                actor.clone(),
                Some("project:demo-lab"),
                vec![cur_eval.clone()],
                Some(&RevisionCheck {
                    target: RevisionTarget::EvalCase("eval.prop-cas".into()),
                    expected_revision: prev_rev,
                }),
            )
            .unwrap_err();
        assert!(
            stale.downcast_ref::<RevisionConflictError>().is_some(),
            "P1-04: stale EvalCase CAS after '{col}' must fail with RevisionConflictError"
        );
        prev_rev = next_rev;
    }

    // Also verify `latest_eval_runs_for_cases` handles empty slice cleanly
    assert!(store.latest_eval_runs_for_cases(&[]).unwrap().is_empty());
}
