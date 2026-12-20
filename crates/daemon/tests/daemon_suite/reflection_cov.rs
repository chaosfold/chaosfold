use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::reflection::{
    apply_reflection_proposal, create_custom_proposal, enqueue_stale_feedback_proposals,
    run_reflection_scan,
};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;

fn test_actor() -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: "reflection-test".into(),
        session_id: Some("ses_ref".into()),
    }
}

fn upsert_memory_op(
    id: &str,
    key: &str,
    title: &str,
    description: &str,
    body: &str,
    is_init: bool,
    last_updated_at: &str,
    pattern_key: &str,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.replace('.', "-"),
        title: title.into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init,
        freshness_profile: "code-env".into(),
        description: description.into(),
        body: body.into(),
        base_op_id: String::new(),
        pattern_key: pattern_key.into(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: last_updated_at.into(),
        last_confirmed_at: Some(last_updated_at.into()),
        verification_status: "verified".into(),
        provenance: json!({}),
    }
}

#[test]
fn reflection_scan_all_branches_and_dedup() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let now = now_utc_rfc3339();

    let mut ops = Vec::new();

    // 1. Existing memories:
    // - 1 fresh init root (not stale) + contains "existingterm" so trace 0-doc that now hits memory is skipped
    ops.push(upsert_memory_op(
        "mem_fresh",
        "workspace.fresh-root",
        "Fresh Root",
        "Mentions existingterm cleanly",
        "Body for fresh root",
        true,
        &now,
        "pat.fresh",
    ));
    // - 6 stale init roots (old timestamp -> stale; cap 5 per scan exercises stale_added >= 5 break)
    for i in 0..6 {
        ops.push(upsert_memory_op(
            &format!("mem_stale_{}", i),
            &format!("workspace.stale-{:02}", i),
            &format!("Stale Root {}", i),
            "Old memory needing confirmation",
            "Old body",
            true,
            "2020-01-01T00:00:00Z",
            "",
        ));
    }

    // 2. Workstreams for cross-entity evidence:
    // - ASCII term "pipelinealpha" -> workspace.promoted.pipelinealpha
    // - Non-ASCII term "キャッシュ" with workstream_slug -> workspace.promoted.ops-ws
    ops.push(OpPayload::WorkstreamUpsert {
        id: "ws_ops".into(),
        slug: "ops-ws".into(),
        title: "Ops Reliability Workstream".into(),
        status: "active".into(),
        goal: "Investigate pipelinealpha and キャッシュ latency".into(),
        current_state: "Testing pipelinealpha and キャッシュ in simulation".into(),
        cautions: vec![],
        decisions: vec![],
        blockers: vec![],
        open_questions: vec![],
        next_steps: vec![],
        touched_files: vec![],
        provenance: json!({}),
        repo_refs: vec![],
        canvas_layout: json!({}),
        timestamp: now.clone(),
    });

    // 3. Learnings:
    // - Learning WITH external_dl_id + suggested_targets matching missed term "seriesgap" -> add_alias
    ops.push(OpPayload::LearningCapture {
        id: "lrn_alias".into(),
        external_dl_id: Some("DL-20260115-alias".into()),
        timestamp: now.clone(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "correction".into(),
        pattern_key: "pat.series".into(),
        summary: "Always handle gap fill using TelemetryClient schema_v2".into(),
        details: "seriesgap details here".into(),
        why_reusable: "Prevents silent NaN buckets".into(),
        suggested_targets: vec!["workspace.fresh-root".into()],
        related_files: vec!["src/series.rs".into()],
        see_also: String::new(),
        status: "promoted".into(), // already promoted so step 2 won't double-count, step 1 still finds it in FTS!
        promoted_memory_ids: vec![],
    });

    // - Learning WITH external_dl_id but EMPTY suggested_targets matching "notargetterm" -> exercises l.suggested_targets.first() == None
    ops.push(OpPayload::LearningCapture {
        id: "lrn_no_target".into(),
        external_dl_id: Some("DL-20260115-notarget".into()),
        timestamp: now.clone(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "observation".into(),
        pattern_key: String::new(),
        summary: "Note mentioning notargetterm without target".into(),
        details: "notargetterm detail".into(),
        why_reusable: String::new(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "promoted".into(),
        promoted_memory_ids: vec![],
    });

    // - Unattached learning (empty source_slug, no suggested_targets) matching non-ASCII term "スロットル" -> hash fallback
    ops.push(OpPayload::LearningCapture {
        id: "lrn_nonascii_hash".into(),
        external_dl_id: None,
        timestamp: now.clone(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "pitfall".into(),
        pattern_key: String::new(),
        summary: "スロットル threshold note".into(),
        details: "Trigger スロットル when load exceeds limit".into(),
        why_reusable: String::new(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
    });

    // - Inbox learning with empty summary (skipped in section 2)
    ops.push(OpPayload::LearningCapture {
        id: "lrn_empty_sum".into(),
        external_dl_id: None,
        timestamp: now.clone(),
        source_workstream_id: None,
        source_slug: String::new(),
        source_sections: String::new(),
        learning_type: "observation".into(),
        pattern_key: String::new(),
        summary: "   ".into(),
        details: String::new(),
        why_reusable: String::new(),
        suggested_targets: vec!["workspace.fresh-root".into()],
        related_files: vec![],
        see_also: String::new(),
        status: "inbox".into(),
        promoted_memory_ids: vec![],
    });

    // - 11 inbox learnings with suggested_targets -> cap 10 exercises lrn_added >= 10 break
    for i in 0..11 {
        ops.push(OpPayload::LearningCapture {
            id: format!("lrn_inbox_{:02}", i),
            external_dl_id: if i % 2 == 0 {
                Some(format!("DL-INBOX-{:02}", i))
            } else {
                None
            },
            timestamp: now.clone(),
            source_workstream_id: None,
            source_slug: String::new(),
            source_sections: String::new(),
            learning_type: "best-practice".into(),
            pattern_key: if i % 2 == 0 {
                format!("pat.inbox.{}", i)
            } else {
                String::new()
            },
            summary: format!("Inbox insight number {}", i),
            details: if i % 2 == 0 {
                format!("Detailed explanation {}", i)
            } else {
                String::new()
            },
            why_reusable: if i % 2 == 0 {
                format!("Reusable across repos {}", i)
            } else {
                String::new()
            },
            suggested_targets: vec![format!("workspace.target-{:02}", i)],
            related_files: vec![],
            see_also: String::new(),
            status: "inbox".into(),
            promoted_memory_ids: vec![],
        });
    }

    // 4. Existing proposals (one pending, one applied, one rejected) to cover filter branches
    ops.push(OpPayload::ReflectionProposalUpsert {
        id: "prp_existing_rejected".into(),
        kind: "add_alias".into(),
        status: "rejected".into(),
        title: "Old rejected".into(),
        rationale: "Ignored".into(),
        target_memory_key: "workspace.fresh-root".into(),
        payload: json!({}),
        source_trace_ids: vec![],
        source_learning_ids: vec![],
        source_turn_refs: vec![],
        dream_run_id: None,
        timestamp: now.clone(),
    });
    ops.push(OpPayload::ReflectionProposalUpsert {
        id: "prp_existing_applied".into(),
        kind: "add_alias".into(),
        status: "applied".into(),
        title: "Already applied".into(),
        rationale: "Done".into(),
        target_memory_key: "workspace.fresh-root".into(),
        payload: json!({}),
        source_trace_ids: vec![],
        source_learning_ids: vec![],
        source_turn_refs: vec![],
        dream_run_id: None,
        timestamp: now.clone(),
    });

    // 5. Recall traces covering every trace/step/term branch:
    // - navigate step (skipped)
    // - locate step without term_doc_freq (skipped)
    // - locate step with cnt=1 (skipped), term len<2 "x" (skipped),
    //   "existingterm":0 (hits memory -> skipped), "totallymissing":0 (no cross evidence -> skipped),
    //   "seriesgap":0 (hits learning with suggested_targets -> add_alias),
    //   "pipelinealpha":0 (hits workstream -> promote_learning ASCII slug),
    //   "キャッシュ":0 (hits workstream -> promote_learning workstream_slug fallback),
    //   "スロットル":0 (hits unattached learning -> promote_learning hash fallback)
    ops.push(OpPayload::RecallTraceUpsert {
        trace_id: "trc_nav".into(),
        session_id: None,
        question: "nav".into(),
        step: Some(json!({ "kind": "navigate", "nodes": 1 })),
        outcome: None,
        notes: None,
        missing_target: None,
        timestamp: now.clone(),
    });
    ops.push(OpPayload::RecallTraceUpsert {
        trace_id: "trc_no_tdf".into(),
        session_id: None,
        question: "no tdf".into(),
        step: Some(json!({ "kind": "locate" })),
        outcome: None,
        notes: None,
        missing_target: None,
        timestamp: now.clone(),
    });
    ops.push(OpPayload::RecallTraceUpsert {
        trace_id: "trc_missed_1".into(),
        session_id: None,
        question: "missed".into(),
        step: Some(json!({
            "kind": "locate",
            "term_doc_freq": {
                "a": 0,
                "hitok": 2,
                "existingterm": 0,
                "totallymissing": 0,
                "seriesgap": 0,
                "notargetterm": 0,
                "pipelinealpha": 0,
                "キャッシュ": 0,
                "スロットル": 0
            }
        })),
        outcome: Some("missed".into()),
        notes: None,
        missing_target: None,
        timestamp: now.clone(),
    });
    // Duplicate trace with same missed terms exercises seen_missed_terms dedup
    ops.push(OpPayload::RecallTraceUpsert {
        trace_id: "trc_missed_2".into(),
        session_id: None,
        question: "missed dup".into(),
        step: Some(json!({
            "kind": "locate",
            "term_doc_freq": {
                "seriesgap": 0,
                "pipelinealpha": 0
            }
        })),
        outcome: None,
        notes: None,
        missing_target: None,
        timestamp: now,
    });

    store.commit_ops(test_actor(), None, ops).unwrap();

    // First scan creates proposals across all 3 sections
    let created = run_reflection_scan(&state, test_actor()).unwrap();
    assert!(created.iter().any(|p| p.kind == "add_alias" && p.target_memory_key == "workspace.fresh-root"));
    assert!(created.iter().any(|p| p.kind == "promote_learning" && p.target_memory_key == "workspace.promoted.pipelinealpha"));
    assert!(created.iter().any(|p| p.kind == "promote_learning" && p.target_memory_key == "workspace.promoted.ops-ws"));
    assert!(created.iter().any(|p| p.kind == "promote_learning" && p.target_memory_key.starts_with("workspace.promoted.term-")));
    assert_eq!(created.iter().filter(|p| p.kind == "fix_stale").count(), 5);

    // Second scan exercises existing_sigs dedup across sections 1, 2, 3 and picks up remaining 1 stale + 1 inbox
    let created2 = run_reflection_scan(&state, test_actor()).unwrap();
    assert_eq!(created2.iter().filter(|p| p.kind == "fix_stale").count(), 1);
    assert!(created2.iter().any(|p| p.kind == "promote_learning"));

    // Subsequent scan converges to empty (exercises ops.is_empty() branch)
    let mut converged_empty = false;
    for _ in 0..3 {
        if run_reflection_scan(&state, test_actor()).unwrap().is_empty() {
            converged_empty = true;
            break;
        }
    }
    assert!(converged_empty);

    // 6. Explicit outcome="stale" recall_traces in run_reflection_scan & enqueue_stale_feedback_proposals
    assert_eq!(
        enqueue_stale_feedback_proposals(&state, test_actor(), "nonexistent_trc"),
        0
    );
    let stale_mem_ts = "2026-05-01T00:00:00Z";
    let stale_fb_ts = "2026-05-02T00:00:00Z";
    let newer_mem_ts = "2026-05-03T00:00:00Z";
    store
        .commit_ops(
            test_actor(),
            None,
            vec![
                upsert_memory_op(
                    "mem_st_ok",
                    "workspace.stale-fb-ok",
                    "Stale Feedback Target",
                    "Needs patch",
                    "Old v1 endpoint",
                    false,
                    stale_mem_ts,
                    "",
                ),
                upsert_memory_op(
                    "mem_st_scan",
                    "workspace.stale-fb-scan",
                    "Stale Scan Target",
                    "Needs scan patch",
                    "Old config",
                    false,
                    stale_mem_ts,
                    "",
                ),
                upsert_memory_op(
                    "mem_st_fixed",
                    "workspace.stale-fb-fixed",
                    "Already Patched Target",
                    "Updated after feedback",
                    "New v2 endpoint",
                    false,
                    newer_mem_ts,
                    "",
                ),
                upsert_memory_op(
                    "mem_st_sup",
                    "workspace.stale-fb-sup",
                    "Superseded Target",
                    "Superseded",
                    "Old",
                    false,
                    stale_mem_ts,
                    "",
                ),
                OpPayload::EdgeAdd {
                    src_id: "workspace.fresh-root".into(),
                    kind: kernel_core::models::EdgeKind::Supersedes,
                    dst_id: "workspace.stale-fb-sup".into(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_stale_explicit".into(),
                    session_id: None,
                    question: "stale check".into(),
                    step: Some(json!({
                        "kind": "feedback_target",
                        "target_keys": [
                            "workspace.stale-fb-ok",
                            "mem_st_ok",
                            "workspace.stale-fb-fixed",
                            "workspace.stale-fb-sup",
                            "missing.ghost-key"
                        ]
                    })),
                    outcome: Some("stale".into()),
                    notes: Some("Endpoint changed to v2".into()),
                    missing_target: None,
                    timestamp: stale_fb_ts.into(),
                },
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_stale_scan_no_notes".into(),
                    session_id: None,
                    question: "stale scan".into(),
                    step: Some(json!({
                        "kind": "get",
                        "key": "workspace.stale-fb-scan"
                    })),
                    outcome: Some("stale".into()),
                    notes: Some("   ".into()),
                    missing_target: None,
                    timestamp: stale_fb_ts.into(),
                },
            ],
        )
        .unwrap();

    assert_eq!(
        enqueue_stale_feedback_proposals(&state, test_actor(), "trc_stale_explicit"),
        1
    );
    // Repeat enqueue is deduplicated against the pending proposal
    assert_eq!(
        enqueue_stale_feedback_proposals(&state, test_actor(), "trc_stale_explicit"),
        0
    );
    // Reflection scan picks up the unqueued `trc_stale_scan_no_notes` trace and deduplicates on repeat
    let scan_stale = run_reflection_scan(&state, test_actor()).unwrap();
    assert_eq!(scan_stale.len(), 1);
    assert_eq!(scan_stale[0].target_memory_key, "workspace.stale-fb-scan");
    assert!(run_reflection_scan(&state, test_actor()).unwrap().is_empty());
}

#[test]
fn apply_reflection_proposal_every_kind_and_error_branch() {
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
    assert!(apply_reflection_proposal(&state, test_actor(), "prp_missing").is_err());

    // 2. add_alias on missing target -> Err
    let p_alias_missing = create_custom_proposal(
        &state,
        test_actor(),
        "add_alias".into(),
        "Alias missing".into(),
        "test".into(),
        "workspace.does-not-exist".into(),
        json!({ "aliases": ["a1"] }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_alias_missing.id).is_err());

    // 3. add_alias on valid target (with blank + valid aliases) -> Ok; applying twice hits already-applied return
    let p_alias = create_custom_proposal(
        &state,
        test_actor(),
        "add_alias".into(),
        "Add aliases".into(),
        "test".into(),
        "workspace.base".into(),
        json!({ "aliases": ["  ", "alias-one", "alias-two"] }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    let applied = apply_reflection_proposal(&state, test_actor(), &p_alias.id).unwrap();
    assert_eq!(applied.status, "applied");
    let idempotent = apply_reflection_proposal(&state, test_actor(), &p_alias.id).unwrap();
    assert_eq!(idempotent.status, "applied");

    // 4. add_alias with no aliases field
    let p_alias_empty = create_custom_proposal(
        &state,
        test_actor(),
        "add_alias".into(),
        "No aliases".into(),
        "test".into(),
        "workspace.base".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert_eq!(
        apply_reflection_proposal(&state, test_actor(), &p_alias_empty.id)
            .unwrap()
            .status,
        "applied"
    );

    // 5. add_edge (valid + invalid/empty dst skipped)
    let p_edge = create_custom_proposal(
        &state,
        test_actor(),
        "add_edge".into(),
        "Add related edge".into(),
        "link nodes".into(),
        "workspace.base".into(),
        json!({ "kind": "related", "dst": "workspace.dst" }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert_eq!(
        apply_reflection_proposal(&state, test_actor(), &p_edge.id)
            .unwrap()
            .status,
        "applied"
    );

    let p_edge_noop = create_custom_proposal(
        &state,
        test_actor(),
        "add_edge".into(),
        "Empty dst edge".into(),
        "noop".into(),
        "workspace.base".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert_eq!(
        apply_reflection_proposal(&state, test_actor(), &p_edge_noop.id)
            .unwrap()
            .status,
        "applied"
    );

    // 6. update_description missing target -> Err
    let p_desc_missing = create_custom_proposal(
        &state,
        test_actor(),
        "update_description".into(),
        "Update missing".into(),
        "test".into(),
        "workspace.nope".into(),
        json!({ "description": "new" }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_desc_missing.id).is_err());

    // 7. update_description with new description + fix_stale without description
    let p_desc = create_custom_proposal(
        &state,
        test_actor(),
        "update_description".into(),
        "Update desc".into(),
        "sharper".into(),
        "workspace.base".into(),
        json!({ "description": "Updated sharper description" }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_desc.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().description,
        "Updated sharper description"
    );

    let p_stale = create_custom_proposal(
        &state,
        test_actor(),
        "fix_stale".into(),
        "Confirm fresh".into(),
        "reviewed".into(),
        "workspace.base".into(),
        json!({ "confirm_fresh": true }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_stale.id).unwrap();

    // 8. promote_learning creating NEW memory with aliases, source_learning_ids, learning_id, pattern_key
    let p_promote_new = create_custom_proposal(
        &state,
        test_actor(),
        "promote_learning".into(),
        "Promote new".into(),
        "new mem".into(),
        "workspace.new-promoted".into(),
        json!({
            "learning_id": "lrn_to_promote",
            "title": "Promoted New Memory",
            "description": "Promoted desc",
            "body": "Promoted body",
            "pattern_key": "pat.promoted",
            "aliases": ["promo-alias"]
        }),
        vec!["trc_1".into()],
        vec!["DL-PROMOTE-1".into()],
        vec!["ses_1#0".into()],
        Some("drm_1".into()),
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_new.id).unwrap();
    let new_mem = store.get_memory("workspace.new-promoted").unwrap().unwrap();
    assert_eq!(new_mem.title, "Promoted New Memory");
    assert!(new_mem.aliases.contains(&"promo-alias".to_string()));

    // 9. merge_memory into EXISTING memory with non-empty patch_body (appends section) & empty existing pattern_key
    let p_merge_append = create_custom_proposal(
        &state,
        test_actor(),
        "merge_memory".into(),
        "Merge append".into(),
        "append".into(),
        "workspace.base".into(),
        json!({
            "body": "Appended insight block",
            "pattern_key": "pat.merged"
        }),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_merge_append.id).unwrap();
    let merged = store.get_memory("workspace.base").unwrap().unwrap();
    assert!(merged.body.contains("Promoted Update"));
    assert!(merged.body.contains("Appended insight block"));

    // 10. merge_memory into EXISTING memory with EMPTY patch_body & non-empty existing pattern_key
    let p_merge_empty = create_custom_proposal(
        &state,
        test_actor(),
        "merge_memory".into(),
        "Merge empty body".into(),
        "keep body".into(),
        "workspace.dst".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_merge_empty.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().body,
        "Dest body"
    );

    // 10b. supersede_memory (missing target, missing superseded_by, valid supersede)
    let p_sup_missing = create_custom_proposal(
        &state,
        test_actor(),
        "supersede_memory".into(),
        "Sup missing".into(),
        "test".into(),
        "workspace.nope".into(),
        json!({"superseded_by": "workspace.new-promoted"}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_sup_missing.id).is_err());

    let p_sup_no_by = create_custom_proposal(
        &state,
        test_actor(),
        "supersede_memory".into(),
        "Sup missing by".into(),
        "test".into(),
        "workspace.dst".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_sup_no_by.id).is_err());

    let p_sup_ok = create_custom_proposal(
        &state,
        test_actor(),
        "supersede_memory".into(),
        "Supersede dst".into(),
        "replaced".into(),
        "workspace.dst".into(),
        json!({"superseded_by": "workspace.new-promoted"}),
        vec![],
        vec![],
        vec!["ses_1#2".into()],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_sup_ok.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().status,
        "superseded"
    );

    // 10c. prune_memory (missing target, default archived, explicit superseded)
    let p_prune_missing = create_custom_proposal(
        &state,
        test_actor(),
        "prune_memory".into(),
        "Prune missing".into(),
        "test".into(),
        "workspace.nope".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_prune_missing.id).is_err());

    let p_prune_arch = create_custom_proposal(
        &state,
        test_actor(),
        "prune_memory".into(),
        "Prune base archived".into(),
        "stale".into(),
        "workspace.base".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_prune_arch.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().status,
        "archived"
    );

    let p_prune_sup = create_custom_proposal(
        &state,
        test_actor(),
        "prune_memory".into(),
        "Prune promoted superseded".into(),
        "replaced".into(),
        "workspace.new-promoted".into(),
        json!({"status": "superseded"}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_prune_sup.id).unwrap();
    assert_eq!(
        store
            .get_memory("workspace.new-promoted")
            .unwrap()
            .unwrap()
            .status,
        "superseded"
    );

    // 10b. promote_scope: missing target -> Err, explicit target_scope -> personal, omitted target_scope -> default
    let p_promote_missing = create_custom_proposal(
        &state,
        test_actor(),
        "promote_scope".into(),
        "Promote missing".into(),
        "err".into(),
        "workspace.does-not-exist".into(),
        json!({"target_scope": "personal"}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_promote_missing.id).is_err());

    let p_promote_explicit = create_custom_proposal(
        &state,
        test_actor(),
        "promote_scope".into(),
        "Promote base to personal".into(),
        "cross-project rule".into(),
        "workspace.base".into(),
        json!({"target_scope": "personal"}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_explicit.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.base").unwrap().unwrap().scope_id,
        "personal"
    );

    let p_promote_default = create_custom_proposal(
        &state,
        test_actor(),
        "promote_scope".into(),
        "Promote dst default scope".into(),
        "cross-project rule".into(),
        "workspace.dst".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    apply_reflection_proposal(&state, test_actor(), &p_promote_default.id).unwrap();
    assert_eq!(
        store.get_memory("workspace.dst").unwrap().unwrap().scope_id,
        "personal"
    );

    // 11. Unsupported kind -> Err
    let p_unknown = create_custom_proposal(
        &state,
        test_actor(),
        "unknown_op_kind".into(),
        "Bad kind".into(),
        "err".into(),
        "workspace.base".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
    .unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_unknown.id).is_err());

    // 12. Fault-injection error paths in apply_reflection_proposal & run_reflection_scan
    let p_commit_err = create_custom_proposal(
        &state,
        test_actor(),
        "fix_stale".into(),
        "Commit fail".into(),
        "err".into(),
        "workspace.base".into(),
        json!({}),
        vec![],
        vec![],
        vec![],
        None,
    )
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
    assert!(apply_reflection_proposal(&state, test_actor(), &p_commit_err.id).is_err());

    let index_db = dir.path().join("cache").join("index.db");
    std::fs::remove_file(&index_db).unwrap();
    std::fs::create_dir(&index_db).unwrap();
    assert!(apply_reflection_proposal(&state, test_actor(), &p_commit_err.id).is_err());
    assert!(run_reflection_scan(&state, test_actor()).is_err());
}
