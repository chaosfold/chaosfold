use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::schema::configure_and_init;
use rusqlite::Connection;
use serde_json::json;


#[test]
fn cross_replica_memory_conflicts_natural_keys_and_remote_ingest() {
    let ts1 = "2026-01-17T10:00:00Z".to_string();
    let ts2 = "2026-01-17T10:01:00Z".to_string();
    let ts3 = "2026-01-17T10:02:00Z".to_string();

    let mk_mem = |op_id: &str, ms: i64, rep: &str, id: &str, desc: &str, body: &str, base: &str, actor_kind: &str| {
        OpEnvelope {
            op_id: op_id.into(),
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
            hlc: Hlc::new(ms, 0, rep),
            replica_id: rep.into(),
            scope_id: "personal".into(),
            actor: ActorRef {
                kind: actor_kind.into(),
                client: "test".into(),
                session_id: None,
            },
            payload: OpPayload::MemoryUpsert {
                id: id.into(),
                key: "shared.doc".into(),
                name: "shared.doc".into(),
                title: "Shared".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "workflow".into(),
                description: desc.into(),
                body: body.into(),
                base_op_id: base.into(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: "knowledge".into(),
                stage: String::new(),
                actionability: "reference".into(),
                recurrence_count: 1,
                last_updated_at: ts2.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            },
        }
    };

    let base_op = mk_mem("op_base", 1000, "rep_a", "mem_a", "Base desc", "# Top\nBase", "", "user");

    // Apply base_op first on c1; edits A & B both observe `dot:op_base` explicitly!
    let mut c1 = Connection::open_in_memory().unwrap();
    configure_and_init(&c1).unwrap();
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[base_op.clone()]).unwrap();
        tx.commit().unwrap();
    }

    let edit_a = mk_mem("op_a", 2000, "rep_a", "mem_a", "Desc A", "# Top\nRewrite A", "dot:op_base", "user");
    let edit_b = mk_mem("op_b", 2005, "rep_b", "mem_b_different_id", "Desc B", "# Top\nRewrite B", "dot:op_base", "user");

    // Order 1: base -> A -> B
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[edit_a.clone(), edit_b.clone()]).unwrap();
        tx.commit().unwrap();
    }

    // Order 2: base -> B -> A (reverse arrival order must converge bit-for-bit identically!)
    let mut c2 = Connection::open_in_memory().unwrap();
    configure_and_init(&c2).unwrap();
    {
        let tx = c2.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[base_op, edit_b, edit_a]).unwrap();
        tx.commit().unwrap();
    }

    let read_state = |c: &Connection| -> (String, String, String) {
        c.query_row(
            "SELECT description, body, conflict_branches_json FROM memories WHERE key = 'shared.doc'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };
    let s1 = read_state(&c1);
    let s2 = read_state(&c2);
    assert_eq!(s1, s2);
    assert_eq!(s1.1, "# Top\nRewrite B");
    assert!(s1.2.contains("Rewrite A"));

    // Importer overwrite explicitly declaring observed heads resolves both conflicts cleanly
    let import_op = mk_mem(
        "op_imp",
        3000,
        "rep_c",
        "mem_c",
        "Imported",
        "# Top\nImported",
        "dot:op_a,dot:op_b",
        "importer",
    );
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[import_op]).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(read_state(&c1).2, "[]");

    // Natural-key collision for Workstream (same slug, different ID), Asset (same uri), Recipe (same uri)
    let ws_a = OpEnvelope {
        op_id: "op_ws_a".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(1000, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::WorkstreamUpsert {
            id: "ws_mac_a".into(),
            slug: "shared-slug".into(),
            title: "From A".into(),
            status: "active".into(),
            goal: "Goal A".into(),
            current_state: "State A".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: ts1.clone(),
        },
    };
    let ws_b = OpEnvelope {
        op_id: "op_ws_b".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2000, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::WorkstreamUpsert {
            id: "ws_mac_b".into(),
            slug: "shared-slug".into(),
            title: "From B".into(),
            status: "active".into(),
            goal: "Goal B".into(),
            current_state: "State B".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: ts3,
        },
    };
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[ws_a, ws_b]).unwrap();
        tx.commit().unwrap();
    }
    let ws_title: String = c1
        .query_row("SELECT title FROM workstreams WHERE slug = 'shared-slug'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ws_title, "From B");

    // Natural-key collision for LearningCapture (same external_dl_id with two distinct lrn_* IDs)
    // must deduplicate onto canonical_lrn_id without violating UNIQUE(external_dl_id) or poisoning WAL!
    let lrn_a = OpEnvelope {
        op_id: "op_lrn_a".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2100, 0, "rep_a"),
        replica_id: "rep_a".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::LearningCapture {
            id: "lrn_first_id".into(),
            external_dl_id: Some("DL-20000101-000000.000Z-deadbeef".into()),
            timestamp: ts1.clone(),
            source_workstream_id: None,
            source_slug: "ws-a".into(),
            source_sections: String::new(),
            learning_type: "observation".into(),
            pattern_key: String::new(),
            summary: "Truncated first entry".into(),
            details: "Short".into(),
            why_reusable: String::new(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        },
    };
    let lrn_b = OpEnvelope {
        op_id: "op_lrn_b".into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(2200, 0, "rep_b"),
        replica_id: "rep_b".into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::LearningCapture {
            id: "lrn_second_distinct_id".into(),
            external_dl_id: Some("DL-20000101-000000.000Z-deadbeef".into()),
            timestamp: ts1.clone(),
            source_workstream_id: None,
            source_slug: "ws-a".into(),
            source_sections: String::new(),
            learning_type: "correction".into(),
            pattern_key: String::new(),
            summary: "Complete second entry".into(),
            details: "Full resolution details".into(),
            why_reusable: "Reusable".into(),
            suggested_targets: vec![],
            related_files: vec![],
            see_also: String::new(),
            status: "curated".into(),
            promoted_memory_ids: vec!["shared.doc".into()],
        },
    };
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[lrn_a, lrn_b]).unwrap();
        tx.commit().unwrap();
    }
    let (lrn_canon_id, lrn_sum, lrn_status): (String, String, String) = c1
        .query_row(
            "SELECT id, summary, status FROM learnings WHERE external_dl_id = 'DL-20000101-000000.000Z-deadbeef'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(lrn_canon_id, "lrn_first_id");
    assert_eq!(lrn_sum, "Complete second entry");
    assert_eq!(lrn_status, "curated");

    // Store-level wal_op_count, rotate_replica_id, ingest_remote_segments (empty & non-graph op)
    let tmp = tempfile::tempdir().unwrap();
    let store = kernel_store::Store::open(tmp.path()).unwrap();
    assert_eq!(store.wal_op_count(), 0);
    let empty_ingest = store.ingest_remote_segments(&[]).unwrap();
    assert_eq!(empty_ingest.segments_ingested, 0);

    let tmp_peer = tempfile::tempdir().unwrap();
    let peer = kernel_store::Store::open(tmp_peer.path()).unwrap();
    peer.commit_ops(
        ActorRef::default(),
        None,
        vec![OpPayload::TimelineAppend {
            id: "tl_non_graph".into(),
            timestamp: ts1,
            workstream_id: None,
            todo_id: None,
            kind: "note".into(),
            summary: "Non-graph op".into(),
            details: String::new(),
            files: vec![],
            commit_sha: String::new(),
            metadata: json!({}),
        }],
    )
    .unwrap();
    let peer_seg = peer.seal_wal().unwrap().unwrap();
    let non_graph = store.ingest_remote_segments(&[peer_seg]).unwrap();
    assert_eq!(non_graph.segments_ingested, 1);
    assert!(!non_graph.graph_changed);

    let orig_rep = store.replica().replica_id;
    let rotated = store.rotate_replica_id().unwrap();
    assert_ne!(rotated.replica_id, orig_rep);

    // Corrupt segment hash check in OpLogManager::read_segments
    let bad_seg = tmp.path().join("000001-0123456789abcdef.seg.zst");
    std::fs::write(&bad_seg, b"not matching hash").unwrap();
    assert!(kernel_store::oplog::OpLogManager::read_segments(&[bad_seg]).is_err());
}

#[test]
fn memory_conflict_pruning_x_y_m_is_order_independent_across_all_permutations() {
    use kernel_store::encode_metadata_base_op_id;
    use kernel_store::replay_guard::diff_control_plane_state;

    // X (rep_a) and Y (rep_b) concurrently write identical content (same content_rev);
    // M (rep_b) is a metadata-only edit on Y changing layer & timestamp.
    // Every permutation (especially X->Y->M vs Y->M->X) MUST converge to bit-identical state.
    let mk_op = |op_id: &str, ms: i64, rep: &str, layer: &str, ts: &str, base: &str| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload: OpPayload::MemoryUpsert {
            id: format!("mem_{rep}"),
            key: "shared.xym".into(),
            name: "shared.xym".into(),
            title: "Same Title".into(),
            layer: layer.into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "Same desc".into(),
            body: "Same body".into(),
            base_op_id: base.into(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: "knowledge".into(),
            stage: String::new(),
            actionability: "reference".into(),
            recurrence_count: 1,
            last_updated_at: ts.into(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        },
    };

    let op_x = mk_op("op_x", 1000, "rep_a", "detailed", "2026-02-14T10:00:00Z", "");
    let op_y = mk_op("op_y", 2000, "rep_b", "detailed", "2026-02-14T10:00:00Z", "");
    let meta_base = encode_metadata_base_op_id(&op_y.hlc.sort_key(), "");
    let op_m = mk_op("op_m", 3000, "rep_b", "abstract", "2026-02-14T10:05:00Z", &meta_base);

    let all_ops = [op_x.clone(), op_y.clone(), op_m.clone()];
    let baseline = crate::convergence_harness::replay_ops_one_per_tx(&all_ops, None);
    let base_row: (String, String, String, String) = baseline
        .query_row(
            "SELECT layer, revision, body_base_op_id, conflict_branches_json FROM memories WHERE key = 'shared.xym'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(base_row.0, "abstract");
    assert!(
        base_row.3.contains("rep_a"),
        "distinct-replica branch X must be retained in raw conflict_branches_json: {}",
        base_row.3
    );

    for perm in crate::convergence_harness::permutations(&all_ops) {
        let conn = crate::convergence_harness::replay_ops_one_per_tx(&perm, None);
        let diffs = diff_control_plane_state(&baseline, &conn, false).unwrap();
        assert!(diffs.is_empty(), "X/Y/M permutation diverged: {diffs:#?}");
    }

    // Also verify snapshot-merge commutativity/associativity over ({X}, {Y}, {M})
    let snap_dir = tempfile::tempdir().unwrap();
    let c_x = crate::convergence_harness::replay_ops_one_per_tx(&[op_x], None);
    let c_y = crate::convergence_harness::replay_ops_one_per_tx(&[op_y], None);
    let c_m = crate::convergence_harness::replay_ops_one_per_tx(&[op_m], None);
    let s_x = kernel_store::SnapshotManager::write_staged_local_snapshot(
        &c_x,
        snap_dir.path(),
        std::collections::BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let s_y = kernel_store::SnapshotManager::write_staged_local_snapshot(
        &c_y,
        snap_dir.path(),
        std::collections::BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let s_m = kernel_store::SnapshotManager::write_staged_local_snapshot(
        &c_m,
        snap_dir.path(),
        std::collections::BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let merge_pair = |left: &kernel_store::SnapshotManifest,
                      right: &kernel_store::SnapshotManifest| {
        let mut c = Connection::open_in_memory().unwrap();
        configure_and_init(&c).unwrap();
        let tx = c.transaction().unwrap();
        kernel_store::SnapshotManager::restore_snapshot_in_tx(&tx, snap_dir.path(), None, left)
            .unwrap();
        kernel_store::SnapshotManager::merge_snapshot_in_tx(&tx, snap_dir.path(), None, right)
            .unwrap();
        tx.commit().unwrap();
        c
    };
    let xy = merge_pair(&s_x, &s_y);
    let yx = merge_pair(&s_y, &s_x);
    assert!(diff_control_plane_state(&xy, &yx, false).unwrap().is_empty());
    let s_xy = kernel_store::SnapshotManager::write_staged_local_snapshot(
        &xy,
        snap_dir.path(),
        std::collections::BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let ym = merge_pair(&s_y, &s_m);
    let s_ym = kernel_store::SnapshotManager::write_staged_local_snapshot(
        &ym,
        snap_dir.path(),
        std::collections::BTreeMap::new(),
        std::collections::BTreeSet::new(),
        None,
        64 * 1024,
    )
    .unwrap();
    let xy_m = merge_pair(&s_xy, &s_m);
    let x_ym = merge_pair(&s_x, &s_ym);
    assert!(diff_control_plane_state(&xy_m, &x_ym, false).unwrap().is_empty());
    let snap_row: (String, String, String, String) = xy_m
        .query_row(
            "SELECT layer, revision, body_base_op_id, conflict_branches_json FROM memories WHERE key = 'shared.xym'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(snap_row, base_row);
}

