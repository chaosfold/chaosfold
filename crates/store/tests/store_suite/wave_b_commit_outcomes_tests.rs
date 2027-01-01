use kernel_core::branding::OPLOG_SCHEMA_VERSION;
use kernel_core::hlc::Hlc;
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx_with_store;
use kernel_store::schema::configure_and_init;
use kernel_store::Store;
use rusqlite::Connection;
use serde_json::json;
use tempfile::tempdir;

fn mk_op(op_id: &str, ms: i64, rep: &str, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.into(),
        schema_v: OPLOG_SCHEMA_VERSION,
        hlc: Hlc {
            physical_ms: ms,
            logical: 0,
            replica_id: rep.into(),
        },
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    }
}

#[test]
fn wave_b_todo_delete_receipts_cover_live_tombstone_only_and_suppressed_paths() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Live todo creation and deletion reports deleted=true, tombstone_recorded=true, changed=true
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_demo_live".into(),
                workstream_id: None,
                title: "Verify service_metrics alert".into(),
                description: "demo-lab check".into(),
                status: "open".into(),
                priority: 1,
                due_at: None,
                source: "api".into(),
                blocker_reason: String::new(),
                tags: vec!["ops".into()],
                attachments: vec![],
                timestamp: "2026-01-15T10:00:00Z".into(),
            }],
        )
        .unwrap();

    let live_del = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoDelete {
                id: "tod_demo_live".into(),
                timestamp: "2026-01-15T10:01:00Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(live_del.todo_deletes.len(), 1);
    assert!(live_del.todo_deletes[0].deleted);
    assert!(live_del.todo_deletes[0].tombstone_recorded);
    assert!(live_del.todo_deletes[0].changed);

    // 2. Tombstone-only delete of an unmaterialized todo reports deleted=false, tombstone_recorded=true, changed=true
    let tomb_only = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoDelete {
                id: "tod_demo_ghost".into(),
                timestamp: "2026-01-15T10:02:00Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(tomb_only.todo_deletes.len(), 1);
    assert!(!tomb_only.todo_deletes[0].deleted);
    assert!(tomb_only.todo_deletes[0].tombstone_recorded);
    assert!(tomb_only.todo_deletes[0].changed);

    // 3. Stale remote TodoDelete with HLC older than existing tombstone reports deleted=false, tombstone_recorded=false, changed=false
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let plan1 = apply_ops_batch_in_tx_with_store(
        &tx,
        &[mk_op(
            "op_del_new",
            2_000,
            "rep_b",
            OpPayload::TodoDelete {
                id: "tod_demo_stale".into(),
                timestamp: "2026-01-15T10:05:00Z".into(),
            },
        )],
        None,
    )
    .unwrap();
    assert!(plan1.todo_delete_outcomes[0].tombstone_recorded);
    assert!(plan1.todo_delete_outcomes[0].changed);

    let plan2 = apply_ops_batch_in_tx_with_store(
        &tx,
        &[mk_op(
            "op_del_old",
            1_000,
            "rep_a",
            OpPayload::TodoDelete {
                id: "tod_demo_stale".into(),
                timestamp: "2026-01-15T10:00:00Z".into(),
            },
        )],
        None,
    )
    .unwrap();
    assert_eq!(plan2.todo_delete_outcomes.len(), 1);
    assert!(!plan2.todo_delete_outcomes[0].deleted);
    assert!(!plan2.todo_delete_outcomes[0].tombstone_recorded);
    assert!(!plan2.todo_delete_outcomes[0].changed);
}

#[test]
fn wave_b_learning_update_receipts_cover_live_idempotent_and_tombstone_only_paths() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Live learning status transition updates both row and tombstone, and populates in-tx `learnings` receipt
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningCapture {
                id: "lrn_demo_01".into(),
                external_dl_id: None,
                timestamp: "2026-01-15T10:00:00Z".into(),
                source_workstream_id: None,
                source_slug: "team-alpha".into(),
                source_sections: "ops".into(),
                learning_type: "correction".into(),
                pattern_key: "p99_ms".into(),
                summary: "Keep service_metrics p99_ms under budget".into(),
                details: "demo-lab details".into(),
                why_reusable: "reusable".into(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();

    let first = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_demo_01".into(),
                status: "archived".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert_eq!(first.learning_outcomes.len(), 1);
    assert_eq!(first.learning_outcomes[0].canonical_id, "lrn_demo_01");
    assert_eq!(first.learning_outcomes[0].status, "archived");
    assert!(first.learning_outcomes[0].row_updated);
    assert!(first.learning_outcomes[0].tombstone_updated);
    assert!(first.learning_outcomes[0].changed);
    assert_eq!(
        first.learnings.get("lrn_demo_01").map(|l| l.status.as_str()),
        Some("archived")
    );

    // 2. Identical repeated archive is an idempotent no-op (changed=false)
    let second = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_demo_01".into(),
                status: "archived".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert_eq!(second.learning_outcomes.len(), 1);
    assert!(!second.learning_outcomes[0].row_updated);
    assert!(!second.learning_outcomes[0].tombstone_updated);
    assert!(!second.learning_outcomes[0].changed);

    // 3. Tombstone-only pre-archive for an uncaptured learning reports tombstone_updated=true, changed=true,
    //    and a second identical pre-archive reports changed=false
    let tomb_first = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_demo_remote_only".into(),
                status: "archived".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert!(!tomb_first.learning_outcomes[0].row_updated);
    assert!(tomb_first.learning_outcomes[0].tombstone_updated);
    assert!(tomb_first.learning_outcomes[0].changed);

    let tomb_second = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_demo_remote_only".into(),
                status: "archived".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert!(!tomb_second.learning_outcomes[0].row_updated);
    assert!(!tomb_second.learning_outcomes[0].tombstone_updated);
    assert!(!tomb_second.learning_outcomes[0].changed);
}

#[test]
fn wave_b_workstream_add_ref_receipts_cover_live_update_and_tombstone_suppression() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamUpsert {
                id: "ws_demo_ref".into(),
                slug: "demo-ref-ws".into(),
                title: "Demo Ref Workstream".into(),
                status: "active".into(),
                goal: "Verify WorkstreamAddRef receipts".into(),
                current_state: "running".into(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec![],
                canvas_layout: json!({}),
                timestamp: "2026-01-15T10:00:00Z".into(),
            }],
        )
        .unwrap();

    let add_out = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamAddRef {
                ref_id: "ref_demo_01".into(),
                workstream_id: "ws_demo_ref".into(),
                name: "spec".into(),
                description: "Demo spec".into(),
                kind: "reference".into(),
                content_md: "# Demo Spec\n".into(),
                metadata: json!({}),
                timestamp: "2026-01-15T10:01:00Z".into(),
            }],
        )
        .unwrap();
    assert_eq!(add_out.workstream_refs.len(), 1);
    assert_eq!(add_out.workstream_refs[0].ref_id, "ref_demo_01");
    assert_eq!(add_out.workstream_refs[0].canonical_workstream_id, "ws_demo_ref");
    assert!(!add_out.workstream_refs[0].suppressed_by_tombstone);
    assert!(add_out.workstream_refs[0].changed);
    assert!(add_out.workstreams.contains_key("ws_demo_ref"));

    // Tombstone-suppressed ref add (hlc <= WorkstreamDelete tombstone) reports suppressed_by_tombstone=true, changed=false
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let _ = apply_ops_batch_in_tx_with_store(
        &tx,
        &[mk_op(
            "op_ws_del",
            5_000,
            "rep_b",
            OpPayload::WorkstreamDelete {
                id: "ws_demo_tomb".into(),
                timestamp: "2026-01-15T10:05:00Z".into(),
            },
        )],
        None,
    )
    .unwrap();
    let suppressed = apply_ops_batch_in_tx_with_store(
        &tx,
        &[mk_op(
            "op_ref_old",
            4_000,
            "rep_a",
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_stale".into(),
                workstream_id: "ws_demo_tomb".into(),
                name: "old-doc".into(),
                description: "stale".into(),
                kind: "reference".into(),
                content_md: "stale".into(),
                metadata: json!({}),
                timestamp: "2026-01-15T10:04:00Z".into(),
            },
        )],
        None,
    )
    .unwrap();
    assert_eq!(suppressed.workstream_ref_outcomes.len(), 1);
    assert!(suppressed.workstream_ref_outcomes[0].suppressed_by_tombstone);
    assert!(!suppressed.workstream_ref_outcomes[0].changed);
    assert_eq!(suppressed.workstream_ref_outcomes[0].ref_id, "");
}

#[test]
fn wave_b_r1_receipt_edge_cases_and_explicit_archive_scope_isolation() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. LearningCapture populates CommitOutcome.learnings; first live no-op `inbox -> inbox`
    //    status update reports changed=false (no spurious SSE)
    let cap_out = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("project:github.com/demo-lab/team-alpha"),
            vec![OpPayload::LearningCapture {
                id: "lrn_demo_noop".into(),
                external_dl_id: None,
                timestamp: "2026-01-15T10:00:00Z".into(),
                source_workstream_id: None,
                source_slug: "team-alpha".into(),
                source_sections: "ops".into(),
                learning_type: "observation".into(),
                pattern_key: "p99_ms".into(),
                summary: "Alpha-scoped learning".into(),
                details: "demo-lab".into(),
                why_reusable: "yes".into(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert!(cap_out.learnings.contains_key("lrn_demo_noop"));

    let noop_status = store
        .commit_ops_with_outcome(
            ActorRef::default(),
            Some("project:github.com/demo-lab/team-alpha"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_demo_noop".into(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    assert!(!noop_status.learning_outcomes[0].row_updated);
    assert!(!noop_status.learning_outcomes[0].changed);

    // 2. Explicit IDs in select_learnings_for_archive enforce ScopeFilter isolation
    let beta_filter = kernel_core::scope::ScopeFilter::Exact {
        scope_id: "project:github.com/demo-lab/team-beta".into(),
    };
    let cross_scope = store
        .select_learnings_for_archive(
            &["lrn_demo_noop".into()],
            None,
            None,
            None,
            None,
            &beta_filter,
        )
        .unwrap();
    assert!(
        cross_scope.is_empty(),
        "explicit archive ids must not bypass ScopeFilter isolation"
    );

    // 3. Losing WorkstreamAddRef that moves created_at earlier reports changed=true;
    //    equal-HLC TodoDelete with later updated_at reports changed=true
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let _ = apply_ops_batch_in_tx_with_store(
        &tx,
        &[
            mk_op(
                "op_ref_new",
                2_000,
                "rep_b",
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_new".into(),
                    workstream_id: "ws_edge".into(),
                    name: "notes".into(),
                    description: "new".into(),
                    kind: "reference".into(),
                    content_md: "new".into(),
                    metadata: json!({}),
                    timestamp: "2026-06-01T00:00:00Z".into(),
                },
            ),
            mk_op(
                "op_td_1",
                3_000,
                "rep_a",
                OpPayload::TodoDelete {
                    id: "tod_eq_hlc".into(),
                    timestamp: "2026-01-15T10:00:00Z".into(),
                },
            ),
        ],
        None,
    )
    .unwrap();
    let edge_plan = apply_ops_batch_in_tx_with_store(
        &tx,
        &[
            mk_op(
                "op_ref_old_earlier",
                1_000,
                "rep_a",
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_old".into(),
                    workstream_id: "ws_edge".into(),
                    name: "notes".into(),
                    description: "old".into(),
                    kind: "reference".into(),
                    content_md: "old".into(),
                    metadata: json!({}),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
            ),
            mk_op(
                "op_td_2",
                3_000,
                "rep_a",
                OpPayload::TodoDelete {
                    id: "tod_eq_hlc".into(),
                    timestamp: "2026-01-15T11:00:00Z".into(),
                },
            ),
        ],
        None,
    )
    .unwrap();
    assert!(edge_plan.workstream_ref_outcomes[0].changed);
    assert_eq!(edge_plan.workstream_ref_outcomes[0].ref_id, "ref_new");
    assert!(edge_plan.todo_delete_outcomes[0].changed);

    // 4. Checked multi-op batch (AssetUpsert + EdgeAdd) whose primary AssetUpsert is suppressed
    //    by a retention-pruned tombstone aborts atomically BEFORE WAL append, leaving ZERO dangling edges!
    let dir2 = tempdir().unwrap();
    let store2 = Store::open(dir2.path()).unwrap();
    {
        let rw = rusqlite::Connection::open(store2.cache_dir().join("index.db")).unwrap();
        rw.execute(
            "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
             VALUES ('asset', 'ast_sup', 'file:///demo/sup.csv', '99999999999999999999:9999999999:zzzz', 'op_pruned', 'deleted', '99999999999999999999:9999999999:zzzz', '', '2026-01-15T10:00:00Z')",
            [],
        )
        .unwrap();
    }
    let chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Asset("file:///demo/sup.csv".into()),
        expected_revision: String::new(),
    };
    let suppressed_err = store2
        .commit_ops_checked_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_sup".into(),
                    uri: "file:///demo/sup.csv".into(),
                    title: "Suppressed Asset".into(),
                    description: String::new(),
                    kind: "raw_blob".into(),
                    storage_mode: "external".into(),
                    source_url: "file:///demo/sup.csv".into(),
                    mount_name: "local_fs".into(),
                    remote_prefix: "/demo/sup.csv".into(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "e0".into(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-15T10:01:00Z".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "demo.router".into(),
                    kind: kernel_core::models::EdgeKind::GovernsAsset,
                    dst_id: "file:///demo/sup.csv".into(),
                },
            ],
            &chk,
        )
        .unwrap_err();
    assert!(
        matches!(
            suppressed_err.downcast_ref::<kernel_core::error::CoreError>(),
            Some(kernel_core::error::CoreError::Conflict(_))
        ),
        "suppressed checked AssetUpsert batch must fail closed with Conflict before WAL append, got: {suppressed_err}"
    );
    let ro = crate::open_ro_index(&store2);
    let leaked_edges: i64 = ro
        .query_row(
            "SELECT COUNT(*) FROM memory_edges WHERE dst_id = 'file:///demo/sup.csv'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        leaked_edges, 0,
        "aborted batch must NOT leak EdgeAdd into SQLite or WAL"
    );
    drop(ro);

    // 5. Checked TodoDelete whose live row outranks the delete HLC and checked WorkstreamAddRef
    //    suppressed by a workstream tombstone BOTH abort BEFORE WAL append with CoreError::Conflict
    store2
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_sup_del".into(),
                workstream_id: None,
                title: "Future todo".into(),
                description: String::new(),
                status: "open".into(),
                priority: 1,
                due_at: None,
                source: "api".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-15T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let tod_rev = store2.get_todo("tod_sup_del").unwrap().unwrap().revision;
    {
        let rw = rusqlite::Connection::open(store2.cache_dir().join("index.db")).unwrap();
        rw.execute(
            "UPDATE todos SET hlc_sort = '99999999999999999999:9999999999:zzzz' WHERE id = 'tod_sup_del'",
            [],
        )
        .unwrap();
        rw.execute(
            "INSERT INTO entity_tombstones(entity_kind, entity_id, natural_key, hlc_sort, source_op_id, terminal_status, pruned_through_hlc, payload_json, updated_at)
             VALUES ('workstream', 'ws_sup_ref', 'sup-ref-ws', '99999999999999999999:9999999999:zzzz', 'op_ws_pruned', 'deleted', '99999999999999999999:9999999999:zzzz', '', '2026-01-15T10:00:00Z')",
            [],
        )
        .unwrap();
    }
    let td_chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Todo("tod_sup_del".into()),
        expected_revision: tod_rev,
    };
    let td_err = store2
        .commit_ops_checked_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoDelete {
                id: "tod_sup_del".into(),
                timestamp: "2026-01-15T10:01:00Z".into(),
            }],
            &td_chk,
        )
        .unwrap_err();
    assert!(matches!(
        td_err.downcast_ref::<kernel_core::error::CoreError>(),
        Some(kernel_core::error::CoreError::Conflict(_))
    ));

    let ws_chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::Workstream("ws_sup_ref".into()),
        expected_revision: String::new(),
    };
    let ref_err = store2
        .commit_ops_checked_with_outcome(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamAddRef {
                ref_id: "ref_sup".into(),
                workstream_id: "ws_sup_ref".into(),
                name: "spec".into(),
                description: "suppressed".into(),
                kind: "reference".into(),
                content_md: "# Suppressed\n".into(),
                metadata: json!({}),
                timestamp: "2026-01-15T10:02:00Z".into(),
            }],
            &ws_chk,
        )
        .unwrap_err();
    assert!(matches!(
        ref_err.downcast_ref::<kernel_core::error::CoreError>(),
        Some(kernel_core::error::CoreError::Conflict(_))
    ));
}
