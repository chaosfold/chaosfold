use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_daemon::reflection::{
    enqueue_stale_feedback_proposals,
    run_reflection_scan,
};
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;

pub(crate) fn test_actor() -> ActorRef {
    ActorRef {
        kind: "agent".into(),
        client: "reflection-test".into(),
        session_id: Some("ses_ref".into()),
    }
}

pub(crate) fn upsert_memory_op(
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
        causality: None,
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
