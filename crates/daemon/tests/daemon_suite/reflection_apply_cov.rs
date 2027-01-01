use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::OpPayload;
use kernel_daemon::reflection::{
    apply_reflection_proposal, create_custom_proposal, enqueue_stale_feedback_proposals,
    run_reflection_scan,
};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use crate::reflection_cov::*;

#[tokio::test]
async fn apply_reflection_proposal_every_kind_and_error_branch() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let now = now_utc_rfc3339();

    // Seed base memory + inbox learning
    store
        .commit_ops(
            test_actor(),
            None,
            vec![
                upsert_memory_op(
                    "mem_base",
                    "workspace.base",
                    "Base Memory",
                    "Initial description",
                    "Initial body",
                    false,
                    &now,
                    "",
                ),
                upsert_memory_op(
                    "mem_dst",
                    "workspace.dst",
                    "Dest Memory",
                    "Dest desc",
                    "Dest body",
                    false,
                    &now,
                    "existing.pat",
                ),
                OpPayload::LearningCapture {
                    id: "lrn_to_promote".into(),
                    external_dl_id: Some("DL-PROMOTE-1".into()),
                    timestamp: now,
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: "pat.promoted".into(),
                    summary: "Promoted learning summary".into(),
                    details: "Details".into(),
                    why_reusable: "Reusable".into(),
                    suggested_targets: vec!["workspace.new-promoted".into()],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
            ],
        )
        .unwrap();

    // 1. Missing proposal -> Err
    assert!(apply_reflection_proposal(&state, test_actor(), "prp_missing").await.is_err());

    // 2. add_alias on missing target -> Err
    let p_alias_missing = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "add_alias".into(), title: "Alias missing".into(), rationale: "test".into(), target_memory_key: "workspace.does-not-exist".into(), payload: json!({ "aliases": ["a1"] }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_alias_missing.id).await.is_err());

    // 3. add_alias on valid target (with blank + valid aliases) -> Ok; applying twice hits already-applied return
    let p_alias = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "add_alias".into(), title: "Add aliases".into(), rationale: "test".into(), target_memory_key: "workspace.base".into(), payload: json!({ "aliases": ["  ", "alias-one", "alias-two"] }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    let applied = apply_reflection_proposal(&state, test_actor(), &p_alias.id).await.unwrap();
    assert_eq!(applied.status, "applied");
    let idempotent = apply_reflection_proposal(&state, test_actor(), &p_alias.id).await.unwrap();
    assert_eq!(idempotent.status, "applied");

    // 4. add_alias with no aliases field
    let p_alias_empty = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "add_alias".into(), title: "No aliases".into(), rationale: "test".into(), target_memory_key: "workspace.base".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert_eq!(
        apply_reflection_proposal(&state, test_actor(), &p_alias_empty.id)
            .await
            .unwrap()
            .status,
        "applied"
    );

    // 5. add_edge (valid succeeds; empty dst rejected fail-closed per S4_05)
    let p_edge = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "add_edge".into(), title: "Add related edge".into(), rationale: "link nodes".into(), target_memory_key: "workspace.base".into(), payload: json!({ "kind": "related", "dst": "workspace.dst" }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert_eq!(
        apply_reflection_proposal(&state, test_actor(), &p_edge.id)
            .await
            .unwrap()
            .status,
        "applied"
    );

    let p_edge_noop = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "add_edge".into(), title: "Empty dst edge".into(), rationale: "noop".into(), target_memory_key: "workspace.base".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_edge_noop.id)
        .await
        .is_err());
    assert_eq!(
        store.get_reflection_proposal(&p_edge_noop.id).unwrap().unwrap().status,
        "pending"
    );

    // 6. update_description missing target -> Err
    let p_desc_missing = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "update_description".into(), title: "Update missing".into(), rationale: "test".into(), target_memory_key: "workspace.nope".into(), payload: json!({ "description": "new" }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_desc_missing.id).await.is_err());

    // 7. update_description with new description + fix_stale without description
    let p_desc = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "update_description".into(), title: "Update desc".into(), rationale: "sharper".into(), target_memory_key: "workspace.base".into(), payload: json!({ "description": "Updated sharper description" }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_desc.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().description,
        "Updated sharper description"
    );

    let p_stale = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "fix_stale".into(), title: "Confirm fresh".into(), rationale: "reviewed".into(), target_memory_key: "workspace.base".into(), payload: json!({ "confirm_fresh": true }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_stale.id).await.unwrap();

    // 8. promote_learning creating NEW memory with aliases, source_learning_ids, learning_id, pattern_key
    let p_promote_new = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_learning".into(), title: "Promote new".into(), rationale: "new mem".into(), target_memory_key: "workspace.new-promoted".into(), payload: json!({
            "learning_id": "lrn_to_promote",
            "title": "Promoted New Memory",
            "description": "Promoted desc",
            "body": "Promoted body",
            "pattern_key": "pat.promoted",
            "aliases": ["promo-alias"]
        }), source_trace_ids: vec!["trc_1".into()], source_learning_ids: vec!["DL-PROMOTE-1".into()], source_turn_refs: vec!["ses_1#0".into()], dream_run_id: Some("drm_1".into()) })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_new.id).await.unwrap();
    let new_mem = store.get_memory("workspace.new-promoted").unwrap().unwrap();
    assert_eq!(new_mem.title, "Promoted New Memory");
    assert!(new_mem.aliases.contains(&"promo-alias".to_string()));

    // 9. merge_memory into EXISTING memory with non-empty patch_body (appends section) & empty existing pattern_key
    let p_merge_append = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "merge_memory".into(), title: "Merge append".into(), rationale: "append".into(), target_memory_key: "workspace.base".into(), payload: json!({
            "body": "Appended insight block",
            "pattern_key": "pat.merged"
        }), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_merge_append.id).await.unwrap();
    let merged = store.get_memory("workspace.base").unwrap().unwrap();
    assert!(merged.body.contains("Promoted Update"));
    assert!(merged.body.contains("Appended insight block"));

    // 10. merge_memory into EXISTING memory with EMPTY patch_body & non-empty existing pattern_key
    let p_merge_empty = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "merge_memory".into(), title: "Merge empty body".into(), rationale: "keep body".into(), target_memory_key: "workspace.dst".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_merge_empty.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().body,
        "Dest body"
    );

    // 10b. supersede_memory (missing target, missing superseded_by, valid supersede)
    let p_sup_missing = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "supersede_memory".into(), title: "Sup missing".into(), rationale: "test".into(), target_memory_key: "workspace.nope".into(), payload: json!({"superseded_by": "workspace.new-promoted"}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_sup_missing.id).await.is_err());

    let p_sup_no_by = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "supersede_memory".into(), title: "Sup missing by".into(), rationale: "test".into(), target_memory_key: "workspace.dst".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_sup_no_by.id).await.is_err());

    let p_sup_ok = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "supersede_memory".into(), title: "Supersede dst".into(), rationale: "replaced".into(), target_memory_key: "workspace.dst".into(), payload: json!({"superseded_by": "workspace.new-promoted"}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec!["ses_1#2".into()], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_sup_ok.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().status,
        "superseded"
    );

    // 10c. prune_memory (missing target, default archived, explicit superseded)
    let p_prune_missing = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "prune_memory".into(), title: "Prune missing".into(), rationale: "test".into(), target_memory_key: "workspace.nope".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_prune_missing.id).await.is_err());

    let p_prune_arch = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "prune_memory".into(), title: "Prune base archived".into(), rationale: "stale".into(), target_memory_key: "workspace.base".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_prune_arch.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().status,
        "archived"
    );

    let p_prune_sup = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "prune_memory".into(), title: "Prune promoted superseded".into(), rationale: "replaced".into(), target_memory_key: "workspace.new-promoted".into(), payload: json!({"status": "superseded"}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_prune_sup.id).await.unwrap();
    assert_eq!(
        store
            .get_memory("workspace.new-promoted")
            .unwrap()
            .unwrap()
            .status,
        "superseded"
    );

    // 10b. promote_scope: missing target -> Err, explicit target_scope -> personal, omitted target_scope -> default
    let p_promote_missing = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_scope".into(), title: "Promote missing".into(), rationale: "err".into(), target_memory_key: "workspace.does-not-exist".into(), payload: json!({"target_scope": "personal"}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_promote_missing.id).await.is_err());

    let p_promote_explicit = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_scope".into(), title: "Promote base to personal".into(), rationale: "cross-project rule".into(), target_memory_key: "workspace.base".into(), payload: json!({"target_scope": "personal"}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_explicit.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().scope_id,
        "personal"
    );

    let p_promote_default = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_scope".into(), title: "Promote dst default scope".into(), rationale: "cross-project rule".into(), target_memory_key: "workspace.dst".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_default.id).await.unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().scope_id,
        "personal"
    );

    // 11. Unsupported kind -> Err
    let p_unknown = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "unknown_op_kind".into(), title: "Bad kind".into(), rationale: "err".into(), target_memory_key: "workspace.base".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_unknown.id).await.is_err());

    // 12. Fault-injection error paths in apply_reflection_proposal & run_reflection_scan
    let p_commit_err = create_custom_proposal(&state, test_actor(), kernel_daemon::reflection::CustomProposalInput { kind: "fix_stale".into(), title: "Commit fail".into(), rationale: "err".into(), target_memory_key: "workspace.base".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    let wal = dir.path().join("store").join("ops").join("current.wal");
    if wal.exists() {
        std::fs::remove_file(&wal).unwrap();
    }
    // Seed an unqueued stale trace right before corrupting WAL so enqueue_stale_feedback_proposals exercises commit_ops Err branch
    let wal_parent = wal.parent().unwrap();
    let _ = wal_parent;
    store
        .commit_ops(
            test_actor(),
            None,
            vec![
                upsert_memory_op(
                    "mem_wal_st",
                    "workspace.wal-stale",
                    "WAL Stale",
                    "Desc",
                    "Body",
                    false,
                    "2026-01-01T00:00:00Z",
                    "",
                ),
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_wal_fail".into(),
                    session_id: None,
                    question: String::new(),
                    step: Some(json!({ "kind": "get", "key": "workspace.wal-stale" })),
                    outcome: Some("stale".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: "2026-01-02T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    if wal.exists() {
        std::fs::remove_file(&wal).unwrap();
    }
    std::fs::create_dir(&wal).unwrap();
    assert_eq!(
        enqueue_stale_feedback_proposals(&state, test_actor(), "trc_wal_fail"),
        0
    );
    assert!(apply_reflection_proposal(&state, test_actor(), &p_commit_err.id).await.is_err());

    let index_db = dir.path().join("cache").join("index.db");
    std::fs::remove_file(&index_db).unwrap();
    std::fs::create_dir(&index_db).unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_commit_err.id).await.is_err());
    assert!(run_reflection_scan(&state, test_actor()).is_err());
}
