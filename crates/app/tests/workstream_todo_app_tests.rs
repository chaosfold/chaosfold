use kernel_app::common::{ControlPlaneError, RequestFacts};
use kernel_app::todo::{delete_todo, upsert_todo, TodoManageBody};
use kernel_app::workstream::dag::{
    build_roadmap_context, check_parent_all_children_done, count_unfinished_children,
    format_session_start_dag_lines, list_ready_planned_children_for_masters,
};
use kernel_app::workstream::{
    add_ref_or_compact_workstream, bind_workstream_session, build_ws_cautions_update_op,
    collect_workstream_caution_lines, compute_status_drift_warnings, pending_correction_summaries,
    resolve_bound_and_cwd_hint, resolve_status_hint, resolve_workstream_action_ctx,
    upsert_workstream, WorkstreamManageBody, WorkstreamWriteLockGuard, WorkstreamWritePermit,
};
use kernel_core::models::{AssetDescriptor, TodoAttachment};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use tempfile::TempDir;

fn open_test_store() -> (TempDir, Store) {
    let tmp = TempDir::new().unwrap();
    let store = Store::open(tmp.path()).unwrap();
    (tmp, store)
}

fn demo_facts(sid: &str) -> RequestFacts {
    RequestFacts {
        actor: ActorRef {
            kind: "agent".into(),
            client: "test".into(),
            session_id: Some(sid.into()),
        },
        header_scope: Some("project:demo-lab".into()),
        header_cwd: Some("/workspace/demo-lab".into()),
        header_session_id: Some(sid.into()),
        if_match_revision: None,
    }
}

struct TestWsWriteGuard;
impl WorkstreamWriteLockGuard for TestWsWriteGuard {}

fn create_ws(
    store: &Store,
    facts: &RequestFacts,
    mut req: WorkstreamManageBody,
) -> Result<kernel_app::workstream::WorkstreamWriteResult, ControlPlaneError> {
    if req.action.is_empty() {
        req.action = "create".into();
    }
    let ctx = resolve_workstream_action_ctx(store, facts, &req)?;
    let lock = TestWsWriteGuard;
    let permit = WorkstreamWritePermit::from_guard(&lock);
    upsert_workstream(store, permit, facts, &ctx, req)
}

#[test]
fn workstream_dag_lifecycle_validation_unblocking_and_roadmap() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_dag");

    // Top-level planned rejected
    let planned_top = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("top-planned".into()),
            status: Some("planned".into()),
            ..Default::default()
        },
    );
    assert!(matches!(planned_top, Err(ControlPlaneError::BadRequest(_))));

    // Create master
    let master = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("demo-master".into()),
            title: Some("Demo Master".into()),
            goal: Some("Ship wave".into()),
            add_cautions: vec!["Always run gates".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let master_ws = master.workstream.unwrap();
    assert_eq!(master_ws.slug, "demo-master");

    // Create parent todo on master
    let lock = TestWsWriteGuard;
    let parent_todo = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Complete child A".into()),
            workstream_id: Some(master_ws.id.clone()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    )
    .unwrap()
    .todo
    .unwrap();

    // Child A (planned, linked to parent todo)
    let child_a = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("child-a".into()),
            title: Some("Child A".into()),
            status: Some("planned".into()),
            parent_workstream: Some("demo-master".into()),
            parent_todo_id: Some(parent_todo.id.clone()),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();

    // Child B depends on Child A
    let child_b = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("child-b".into()),
            title: Some("Child B".into()),
            status: Some("planned".into()),
            parent_workstream: Some("demo-master".into()),
            depends_on: Some(vec!["child-a".into()]),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();

    // Depth-2 nesting rejected
    let depth2 = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("grandchild".into()),
            parent_workstream: Some("child-a".into()),
            ..Default::default()
        },
    );
    assert!(matches!(depth2, Err(ControlPlaneError::BadRequest(_))));

    // Circular dependency rejected: child-a -> child-b -> child-a
    let cycle = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("child-a".into()),
            add_depends_on: vec!["child-b".into()],
            ..Default::default()
        },
    );
    assert!(matches!(cycle, Err(ControlPlaneError::BadRequest(_))));

    // Self-parent and parent-with-children rejected
    let self_parent = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-master".into()),
            parent_workstream: Some("demo-master".into()),
            ..Default::default()
        },
    );
    assert!(matches!(self_parent, Err(ControlPlaneError::BadRequest(_))));

    // Roadmap & session start lines
    let ready = list_ready_planned_children_for_masters(&store, &[master_ws.id.as_str()]);
    assert_eq!(ready.get(&master_ws.id).unwrap(), &vec!["child-a".to_string()]);
    let master_lines = format_session_start_dag_lines(&store, &master_ws);
    assert!(master_lines.iter().any(|l| l.contains("ready to launch: `child-a`")));
    let child_b_lines = format_session_start_dag_lines(&store, &child_b);
    assert!(child_b_lines.iter().any(|l| l.contains("parent=`demo-master`")));
    let roadmap = build_roadmap_context(&store, &master_ws);
    assert!(roadmap.sub_workstreams_dag.is_some());
    assert_eq!(count_unfinished_children(&store, &master_ws.id), (0, 2));

    // Close Child A -> unblocks Child B & auto-completes parent_todo
    let close_a = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("child-a".into()),
            status: Some("done".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(close_a.unblocked_workstreams, vec!["child-b".to_string()]);
    assert_eq!(close_a.synced_parent_todo.as_deref(), Some(parent_todo.id.as_str()));
    assert!(!close_a.parent_all_children_done);
    assert_eq!(store.get_todo(&parent_todo.id).unwrap().unwrap().status, "done");

    // Close Child B -> all children under master done
    let close_b = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("child-b".into()),
            status: Some("done".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(close_b.parent_all_children_done);
    assert!(close_b.next_hint.as_deref().unwrap().contains("All child workstreams"));
    assert!(check_parent_all_children_done(&store, &master_ws.id));
    assert_eq!(child_a.parent_workstream_id.as_deref(), Some(master_ws.id.as_str()));
}

#[test]
fn workstream_pinning_linked_assets_cautions_refs_compact_and_cas() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_ops");

    // Seed a linkable data asset and an unlinkable skill asset
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_data_1".into(),
                    uri: "local://demo-lab/metrics.csv".into(),
                    title: "Metrics".into(),
                    description: "demo".into(),
                    kind: "dataset".into(),
                    storage_mode: "reference".into(),
                    source_url: "/tmp/metrics.csv".into(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/csv".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "h1".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
                OpPayload::AssetUpsert {
                    id: "ast_skill_1".into(),
                    uri: "skill://demo-skill".into(),
                    title: "Demo Skill".into(),
                    description: "demo".into(),
                    kind: "skill".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "text/markdown".into(),
                    byte_size: 10,
                    object_count: 1,
                    etag: "h2".into(),
                    schema: json!({}),
                    descriptor: AssetDescriptor::default(),
                    current_version: "v1".into(),
                    tags: vec![],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    // Create + link asset + reject skill link
    let ws = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("alpha-stream".into()),
            title: Some("Alpha".into()),
            current_state: Some("Initial long state".into()),
            add_assets: vec!["ast_data_1".into()],
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();
    assert_eq!(ws.linked_asset_uris, vec!["local://demo-lab/metrics.csv".to_string()]);

    let skill_err = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("alpha-stream".into()),
            add_assets: vec!["ast_skill_1".into()],
            ..Default::default()
        },
    );
    assert!(matches!(skill_err, Err(ControlPlaneError::BadRequest(_))));

    // Pin -> closing pinned workstream fails with ConflictMessage (409)
    let pinned = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "pin".into(),
            slug: Some("alpha-stream".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();
    assert!(pinned.pinned);

    let close_pinned = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some(ws.slug.clone()),
            status: Some("done".into()),
            ..Default::default()
        },
    );
    assert!(matches!(close_pinned, Err(ControlPlaneError::ConflictMessage(_))));

    // Explicit stale revision returns RevisionConflict
    let stale = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("alpha-stream".into()),
            goal: Some("Stale".into()),
            expected_revision: Some("rev_wrong".into()),
            ..Default::default()
        },
    );
    assert!(matches!(stale, Err(ControlPlaneError::RevisionConflict { .. })));

    // Bind & status helpers
    let ctx = resolve_workstream_action_ctx(&store, &facts, &WorkstreamManageBody::default()).unwrap();
    let bound_res = bind_workstream_session(&store, &ctx, Some("alpha-stream")).unwrap();
    assert_eq!(bound_res.workstream.id, ws.id);
    let ctx2 = resolve_workstream_action_ctx(&store, &facts, &WorkstreamManageBody::default()).unwrap();
    let (bound_opt, hint_opt) = resolve_bound_and_cwd_hint(&store, &ctx2);
    assert!(bound_opt.is_some());
    assert!(resolve_status_hint(bound_opt.as_ref(), hint_opt.as_ref()).contains("Session is bound"));
    assert!(compute_status_drift_warnings(&store, bound_opt.as_ref(), "project:demo-lab").is_empty());

    // Caution lines + helper op builder
    let lines = collect_workstream_caution_lines(&store, &pinned);
    assert!(lines.is_empty());
    assert!(pending_correction_summaries(&store, &pinned).is_empty());
    let caution_op = build_ws_cautions_update_op(
        pinned.clone(),
        vec!["Check invariants".into()],
        "2026-01-01T00:01:00Z".into(),
    );
    assert!(matches!(caution_op, OpPayload::WorkstreamUpsert { .. }));

    // Add ref with 8+ numeric rows emits structured-artifact hint when none exist
    let mut table = String::from("| svc | latency |\n| --- | --- |\n");
    for i in 1..=9 {
        table.push_str(&format!("| s{i} | {} |\n", i * 10));
    }
    let lock = TestWsWriteGuard;
    let ref_res = add_ref_or_compact_workstream(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        &ctx2,
        WorkstreamManageBody {
            action: "add_ref".into(),
            slug: Some("alpha-stream".into()),
            ref_name: Some("bench.md".into()),
            ref_content: Some(table),
            ..Default::default()
        },
        |_| false,
    )
    .unwrap();
    assert_eq!(ref_res.refs_total, 1);
    assert_eq!(ref_res.warnings.len(), 1);

    // Compact archives current_state and replaces summary
    let compact_res = add_ref_or_compact_workstream(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        &ctx2,
        WorkstreamManageBody {
            action: "compact".into(),
            slug: Some("alpha-stream".into()),
            current_state: Some("Compacted summary".into()),
            ..Default::default()
        },
        |_| true,
    )
    .unwrap();
    assert_eq!(compact_res.refs_total, 2);
    assert_eq!(
        compact_res.workstream.unwrap().current_state,
        "Compacted summary"
    );
}

#[test]
fn todo_cascade_workstream_reopen_attachments_delete_and_secret_guard() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_todo");
    let lock = TestWsWriteGuard;

    let ws = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("todo-stream".into()),
            title: Some("Todo Stream".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();

    // Create todo with attachment
    let att = TodoAttachment {
        blob_file: format!("{}.png", "a".repeat(64)),
        filename: "diagram.png".into(),
        mime_type: "image/png".into(),
        byte_size: 128,
        local_path: "/tmp/diagram.png".into(),
    };
    let created = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Verify attachments".into()),
            workstream_id: Some("todo-stream".into()),
            attachments: Some(vec![att.clone()]),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    )
    .unwrap();
    let todo = created.todo.unwrap();
    assert_eq!(created.committed_attachments.len(), 1);
    assert_eq!(created.reopened_workstream_id, None);

    // SecretGuard rejects secret in todo title
    let secret = format!("ghp_{}", "A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8");
    let sec_err = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some(format!("leak {secret}")),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    );
    assert!(matches!(sec_err, Err(ControlPlaneError::SecretDetected(_))));

    // Close workstream with complete_open_todos cascades open todo
    let closed = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("todo-stream".into()),
            status: Some("done".into()),
            complete_open_todos: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(closed.completed_todos_count, 1);
    assert_eq!(store.get_todo(&todo.id).unwrap().unwrap().status, "done");

    // Creating a live todo on closed workstream atomically reopens the workstream
    let reopened = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Follow-up task".into()),
            workstream_id: Some(ws.id.clone()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    )
    .unwrap();
    assert_eq!(reopened.reopened_workstream_id.as_deref(), Some(ws.id.as_str()));
    assert_eq!(
        store.get_workstream_by_id_or_slug(&ws.id).unwrap().unwrap().status,
        "active"
    );

    // Explicit stale revision on todo delete -> 409 RevisionConflict
    let follow_up = reopened.todo.unwrap();
    let del_conflict = delete_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "delete".into(),
            id: Some(follow_up.id.clone()),
            expected_revision: Some("rev_wrong".into()),
            ..Default::default()
        },
    );
    assert!(matches!(
        del_conflict,
        Err(ControlPlaneError::RevisionConflict { .. })
    ));

    // Delete with implicit CAS succeeds
    let deleted = delete_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "delete".into(),
            id: Some(follow_up.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(deleted.id, follow_up.id);
    assert!(store.get_todo(&follow_up.id).unwrap().is_none());

    // P2-05: Strict `action: "update"` on a deleted/missing todo MUST return 404 NotFound
    // (never silently create a brand-new duplicate todo!), and missing `id` returns 400 BadRequest.
    let count_before = store.list_all_todos_for_workstream(&ws.id).unwrap().len();
    let missing_upd = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(follow_up.id.clone()),
            title: Some("Should not resurrect or duplicate".into()),
            workstream_id: Some(ws.id.clone()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    );
    assert!(matches!(missing_upd, Err(ControlPlaneError::NotFound(_))));
    assert_eq!(
        store.list_all_todos_for_workstream(&ws.id).unwrap().len(),
        count_before
    );

    let missing_id_upd = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            title: Some("Missing id".into()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    );
    assert!(matches!(missing_id_upd, Err(ControlPlaneError::BadRequest(_))));

    // P1-03: Updating a detached todo from a session bound to a closed workstream W MUST NOT
    // reattach the todo to W, shift its scope, or reopen W!
    let detached = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Personal detached item".into()),
            scope: Some("personal".into()),
            clear_workstream: true,
            ..Default::default()
        },
        Some(ws.id.clone()),
        "project:demo-lab",
    )
    .unwrap();
    assert_eq!(detached.workstream_id, None);
    assert_eq!(detached.todo.as_ref().unwrap().scope_id, "personal");

    // Close ws so any accidental reattachment would also reopen it.
    let closed_ctx = resolve_workstream_action_ctx(&store, &facts, &WorkstreamManageBody::default()).unwrap();
    let _ = upsert_workstream(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        &closed_ctx,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some(ws.slug.clone()),
            status: Some("done".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(
        store.get_workstream_by_id_or_slug(&ws.id).unwrap().unwrap().status,
        "done"
    );

    // Partial title-only edit from session bound to closed ws (with project active_scope).
    let edited = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(detached.id.clone()),
            title: Some("Renamed personal detached item".into()),
            ..Default::default()
        },
        Some(ws.id.clone()),
        "project:demo-lab",
    )
    .unwrap();
    assert_eq!(
        edited.workstream_id, None,
        "P1-03: partial update of detached todo MUST NOT reattach to session workstream"
    );
    assert_eq!(
        edited.reopened_workstream_id, None,
        "P1-03: partial update of detached todo MUST NOT reopen closed session workstream"
    );
    assert_eq!(
        edited.todo.as_ref().unwrap().scope_id,
        "personal",
        "P1-03: partial update MUST preserve existing scope"
    );
    assert_eq!(
        store.get_workstream_by_id_or_slug(&ws.id).unwrap().unwrap().status,
        "done",
        "P1-03: closed session workstream MUST remain done"
    );
}

#[test]
fn p1_03_p1_04_workstream_stage_cas_and_missing_explicit_rev_conflict() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_stage_cas");

    // 1. P1-04: explicit expected_revision on missing workstream MUST fail with RevisionConflict,
    //    NEVER silently create a default-filled workstream!
    let missing_err = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("nonexistent-ws".into()),
            title: Some("Should Not Exist".into()),
            expected_revision: Some("wsrev_stale_123".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            missing_err,
            ControlPlaneError::RevisionConflict {
                ref expected,
                ref actual,
                ..
            } if expected == "wsrev_stale_123" && actual.is_empty()
        ),
        "expected RevisionConflict on missing workstream with explicit_rev, got: {missing_err:?}"
    );
    assert!(
        store.get_workstream_by_id_or_slug("nonexistent-ws").unwrap().is_none(),
        "failed explicit_rev upsert must not create a workstream"
    );

    // 2. P1-03: stage-only update MUST advance revision and reject stale CAS!
    let created = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("stage-cas-ws".into()),
            title: Some("Stage CAS".into()),
            stage: Some("design".into()),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();
    let rev1 = created.revision.clone();

    let updated = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("stage-cas-ws".into()),
            stage: Some("implement".into()),
            expected_revision: Some(rev1.clone()),
            ..Default::default()
        },
    )
    .unwrap()
    .workstream
    .unwrap();
    assert_ne!(updated.revision, rev1, "stage-only transition must advance workstream revision");

    let stale = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("stage-cas-ws".into()),
            stage: Some("verify".into()),
            expected_revision: Some(rev1),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(stale, ControlPlaneError::RevisionConflict { .. }),
        "stale expected_revision after stage transition must fail with RevisionConflict, got: {stale:?}"
    );
}

#[test]
fn wave_c_todo_unblock_clears_blocker_reason_direct_cascade_and_parent() {
    let (_tmp, store) = open_test_store();
    let lock = TestWsWriteGuard;
    let facts = demo_facts("sess_wave_c_unblock");

    // 1. Direct todo unblock clears blocker_reason when blocker_reason is omitted, while
    //    preserving it when staying blocked and honoring explicit overrides.
    let created = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            title: Some("Deploy service_metrics pipeline".into()),
            status: Some("blocked".into()),
            blocker_reason: Some("waiting on schema freeze".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    assert_eq!(
        created.todo.as_ref().unwrap().blocker_reason,
        "waiting on schema freeze"
    );

    // Stay blocked (whitespace-padded status `" blocked "` + title edit) -> preserve blocker_reason
    let still_blocked = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(created.id.clone()),
            title: Some("Deploy service_metrics v2".into()),
            status: Some(" blocked ".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    assert_eq!(still_blocked.todo.as_ref().unwrap().status, "blocked");
    assert_eq!(
        still_blocked.todo.as_ref().unwrap().blocker_reason,
        "waiting on schema freeze"
    );

    // Transition blocked -> in_progress with blocker_reason: None -> cleared to ""
    let unblocked = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(created.id.clone()),
            status: Some("in_progress".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    assert_eq!(unblocked.todo.as_ref().unwrap().status, "in_progress");
    assert_eq!(unblocked.todo.as_ref().unwrap().blocker_reason, "");

    // Re-block then unblock with explicit blocker_reason -> explicit value wins
    let _ = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(created.id.clone()),
            status: Some("blocked".into()),
            blocker_reason: Some("old block".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    let explicit_note = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "update".into(),
            id: Some(created.id.clone()),
            status: Some("done".into()),
            blocker_reason: Some("resolved externally".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    assert_eq!(
        explicit_note.todo.as_ref().unwrap().blocker_reason,
        "resolved externally"
    );

    // 2. Workstream cascade close (`complete_open_todos: true`) AND parent_todo auto-completion
    //    MUST clear blocker_reason on blocked todos transitioning to done, while scope migration
    //    without close preserves blocker_reason.
    let parent_ws = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("demo-parent-ws".into()),
            title: Some("Parent WS".into()),
            goal: Some("Coordinate demo-lab rollout".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let parent_todo = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            workstream_id: Some(parent_ws.ws_id.clone()),
            title: Some("Parent blocked milestone".into()),
            status: Some("blocked".into()),
            blocker_reason: Some("waiting on child wave".into()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    )
    .unwrap();
    let child_ws = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("demo-child-ws".into()),
            title: Some("Child WS".into()),
            goal: Some("Execute child milestone".into()),
            parent_workstream: Some(parent_ws.ws_id.clone()),
            parent_todo_id: Some(parent_todo.id.clone()),
            ..Default::default()
        },
    )
    .unwrap();
    let child_todo = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            workstream_id: Some(child_ws.ws_id.clone()),
            title: Some("Child blocked task".into()),
            status: Some("blocked".into()),
            blocker_reason: Some("waiting on vendor".into()),
            ..Default::default()
        },
        None,
        "project:demo-lab",
    )
    .unwrap();

    // Cross-project scope migration MUST fail closed (403) when caller is pinned to `project:demo-lab`,
    // and succeed cleanly for an unscoped admin caller while preserving blocked child_todo's blocker_reason.
    let cross_scope_denied = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-child-ws".into()),
            scope: Some("project:team-alpha".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(cross_scope_denied, ControlPlaneError::Forbidden(_)));

    let admin_facts = RequestFacts::default();
    let _ = create_ws(
        &store,
        &admin_facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-child-ws".into()),
            scope: Some("project:team-alpha".into()),
            ..Default::default()
        },
    )
    .unwrap();
    let after_migrate = store.get_todo(&child_todo.id).unwrap().unwrap();
    assert_eq!(after_migrate.status, "blocked");
    assert_eq!(after_migrate.blocker_reason, "waiting on vendor");

    // Closing child_ws with complete_open_todos=true marks BOTH child_todo and parent_todo done
    // AND clears both blocker_reasons to "".
    let _ = create_ws(
        &store,
        &admin_facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-child-ws".into()),
            status: Some("done".into()),
            complete_open_todos: true,
            ..Default::default()
        },
    )
    .unwrap();

    let child_after = store.get_todo(&child_todo.id).unwrap().unwrap();
    assert_eq!(child_after.status, "done");
    assert_eq!(child_after.blocker_reason, "");

    let parent_after = store.get_todo(&parent_todo.id).unwrap().unwrap();
    assert_eq!(parent_after.status, "done");
    assert_eq!(parent_after.blocker_reason, "");
}

#[test]
fn status_only_close_preserves_linked_personal_todo_scope_and_alias_canonical_noop() {
    let (_tmp, store) = open_test_store();
    let facts = demo_facts("sess_ws_close_scope");

    // 1. Project workstream with an explicitly `personal`-scoped linked todo.
    let ws = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "create".into(),
            slug: Some("demo-cascade-ws".into()),
            title: Some("Demo Cascade WS".into()),
            goal: Some("Preserve linked personal todo scope on close".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(ws.workstream.as_ref().unwrap().scope_id, "project:demo-lab");

    let lock = TestWsWriteGuard;
    let personal_todo = upsert_todo(
        &store,
        WorkstreamWritePermit::from_guard(&lock),
        &facts,
        TodoManageBody {
            action: "create".into(),
            workstream_id: Some(ws.ws_id.clone()),
            title: Some("Personal follow-up".into()),
            scope: Some("personal".into()),
            ..Default::default()
        },
        None,
        "personal",
    )
    .unwrap();
    assert_eq!(personal_todo.todo.as_ref().unwrap().scope_id, "personal");

    // 2. Status-only close (`complete_open_todos = true`, NO scope change) must complete the todo
    //    WITHOUT rewriting its scope to `project:demo-lab` and with `migrated_todos_count == 0`.
    let closed = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-cascade-ws".into()),
            status: Some("done".into()),
            complete_open_todos: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(closed.completed_todos_count, 1);
    assert_eq!(closed.migrated_todos_count, 0);
    let after_close = store.get_todo(&personal_todo.id).unwrap().unwrap();
    assert_eq!(after_close.status, "done");
    assert_eq!(after_close.scope_id, "personal");

    // 3. Updating scope to a redirected alias pointing at the SAME canonical scope (`project:demo-lab`)
    //    must NOT trigger spurious todo migration.
    store
        .commit_ops(
            facts.actor.clone(),
            Some("personal"),
            vec![OpPayload::ScopeMerged {
                from_scope: "project:legacy-demo-lab".into(),
                to_scope: "project:demo-lab".into(),
                timestamp: "2026-02-20T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let alias_noop = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-cascade-ws".into()),
            scope: Some("project:legacy-demo-lab".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(alias_noop.migrated_todos_count, 0);
    assert_eq!(store.get_todo(&personal_todo.id).unwrap().unwrap().scope_id, "personal");

    // 4. Genuine cross-project scope move (`project:demo-lab` -> `project:team-alpha`) is forbidden
    //    when pinned to `project:demo-lab`, and migrates linked todos when executed by an unscoped caller.
    let denied_move = create_ws(
        &store,
        &facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-cascade-ws".into()),
            scope: Some("project:team-alpha".into()),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(matches!(denied_move, ControlPlaneError::Forbidden(_)));

    let admin_facts = RequestFacts::default();
    let moved = create_ws(
        &store,
        &admin_facts,
        WorkstreamManageBody {
            action: "update".into(),
            slug: Some("demo-cascade-ws".into()),
            scope: Some("project:team-alpha".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(moved.migrated_todos_count, 1);
    assert_eq!(
        store.get_todo(&personal_todo.id).unwrap().unwrap().scope_id,
        "project:team-alpha"
    );
    assert!(store.doctor_verify().unwrap().ok);
}
