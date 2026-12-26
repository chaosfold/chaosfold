use axum::http::{Method, StatusCode};
use kernel_daemon::router::build_router;
use kernel_daemon::state::AppState;
use kernel_store::Store;
use serde_json::json;
use std::sync::Arc;
use tempfile::tempdir;
use crate::support::call_json;

#[tokio::test]
async fn contract_learning_inbox_closure_batch_archive_dream_priority_and_oplog_replay() {
    use kernel_core::ops::OpPayload;
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state.clone(), false);

    let now_ts = chrono::Utc::now().to_rfc3339();
    let aged_ts = (chrono::Utc::now() - chrono::Duration::days(45)).to_rfc3339();
    let recent_ts = (chrono::Utc::now() - chrono::Duration::days(2)).to_rfc3339();

    // Seed mixed inbox learnings: 2 aged legacy DL-* observations, 1 recent observation,
    // 3 high-signal correction/pitfall learnings, and 1 already-archived learning.
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_legacy_obs_1".into(),
                    external_dl_id: Some("DL-20251127-001".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: "legacy-ws".into(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Old imported observation 1".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_legacy_obs_2".into(),
                    external_dl_id: Some("DL-20251128-002".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: "legacy-ws".into(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Old imported observation 2".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_recent_obs".into(),
                    external_dl_id: None,
                    timestamp: recent_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Recent transient observation".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_corr_1".into(),
                    external_dl_id: Some("DL-20260205-001".into()),
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Always validate schema before write".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_pitfall_2".into(),
                    external_dl_id: None,
                    timestamp: recent_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "pitfall".into(),
                    pattern_key: String::new(),
                    summary: "Avoid blocking fs probe on tokio worker".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_corr_3".into(),
                    external_dl_id: None,
                    timestamp: now_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Never skip doctor_verify before push".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_already_arch".into(),
                    external_dl_id: None,
                    timestamp: aged_ts.clone(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Already archived".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "archived".into(),
                    promoted_memory_ids: vec!["personal.kept".into()],
                },
            ],
        )
        .unwrap();

    // 1. SessionStart banner separates actionable high-signal + recent observation vs aged >30d note
    let (st, hook_both) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-1",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_both = hook_both["inject_context"].as_str().unwrap();
    assert!(
        ctx_both.contains("4 actionable (3 correction/pitfall, 1 recent observation; plus 2 aged >30d observation(s)"),
        "unexpected SessionStart banner: {}",
        ctx_both
    );

    // 2. parse_archive_before_cutoff covers relative days, YYYY-MM-DD, RFC3339, and invalid values
    let fixed_now = chrono::DateTime::parse_from_rfc3339("2026-02-08T10:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("30d", fixed_now).unwrap(),
        "2026-01-09T10:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("30D", fixed_now).unwrap(),
        "2026-01-09T10:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("2026-01-03", fixed_now).unwrap(),
        "2026-01-03T00:00:00.000Z"
    );
    assert_eq!(
        kernel_daemon::handlers::parse_archive_before_cutoff("2026-01-03T02:30:00+02:00", fixed_now)
            .unwrap(),
        "2026-01-03T00:30:00.000Z"
    );
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("0d", fixed_now).is_err());
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("bad-d", fixed_now).is_err());
    assert!(kernel_daemon::handlers::parse_archive_before_cutoff("not-a-date", fixed_now).is_err());

    // 3. /api/v1/learnings/archive-batch validation (400 when empty or invalid before)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({})),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "before": "bad-date" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Dry-run preview by dl_prefix + before + type without mutating state
    let (st, dry) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({
            "learning_type": "observation",
            "before": "30d",
            "dl_prefix": "DL-",
            "status": "inbox",
            "scope": "all",
            "dry_run": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["matched_count"], 2);
    assert_eq!(dry["archived_count"], 0);
    assert_eq!(dry["sample"].as_array().unwrap().len(), 2);

    // 5. prepare_dream prioritizes correction/pitfall ahead of observation & surfaces stale_observations_to_archive
    let prep = kernel_daemon::dream::prepare_dream(
        &state,
        kernel_core::ops::ActorRef::default(),
        "claude",
        false,
        Some(36_000),
    )
    .unwrap();
    let run_id = prep["run_id"].as_str().unwrap().to_string();
    let gather = &prep["packet"]["gather"];
    assert_eq!(gather["inbox_summary"]["high_signal"], 3);
    assert_eq!(gather["inbox_summary"]["stale_observations"], 2);
    let dream_inbox = gather["inbox_learnings"].as_array().unwrap();
    assert_eq!(dream_inbox.len(), 4);
    assert!(dream_inbox[..3].iter().all(|x| matches!(
        x["learning_type"].as_str().unwrap(),
        "correction" | "pitfall"
    )));
    assert_eq!(dream_inbox[3]["id"], "lrn_recent_obs");
    let stale_list = gather["stale_observations_to_archive"].as_array().unwrap();
    assert_eq!(stale_list.len(), 2);

    // 6. complete_dream accepts batched archive_learning (empty target_memory_key defaults to inbox:archive)
    // and multi-source promote_learning referencing both DL-* and lrn_* IDs
    let complete = kernel_daemon::dream::complete_dream(
        &state,
        kernel_core::ops::ActorRef::default(),
        &run_id,
        vec![
            kernel_daemon::dream::DreamProposalInput {
                kind: "promote_learning".into(),
                title: "Promote multi-source guardrails".into(),
                rationale: "Consolidate 2 related learnings".into(),
                target_memory_key: "personal.consolidated-guardrails".into(),
                payload: json!({
                    "title": "Consolidated Guardrails",
                    "description": "Schema and blocking fs guardrails",
                    "body": "## Rules\n- Validate schema\n- Avoid blocking fs",
                    "learning_id": "lrn_corr_1",
                    "learning_ids": ["", "lrn_pitfall_2"]
                }),
                source_trace_ids: vec![],
                source_learning_ids: vec!["DL-20260205-001".into(), "lrn_pitfall_2".into()],
                source_turn_refs: vec![],
            },
            kernel_daemon::dream::DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Archive aged legacy observations".into(),
                rationale: "One-off >30d observations".into(),
                target_memory_key: String::new(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec!["DL-20251127-001".into()],
                source_turn_refs: vec![],
            },
            kernel_daemon::dream::DreamProposalInput {
                kind: "archive_learning".into(),
                title: "Empty archive proposal".into(),
                rationale: "Should error on apply".into(),
                target_memory_key: "inbox:archive".into(),
                payload: json!({}),
                source_trace_ids: vec![],
                source_learning_ids: vec![],
                source_turn_refs: vec![],
            },
        ],
        None,
        "test dream",
    )
    .unwrap();
    let prop_ids: Vec<String> = complete["proposal_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(prop_ids.len(), 3);

    // Apply multi-source promote_learning -> BOTH lrn_corr_1 (resolved from DL-20260205-001) AND lrn_pitfall_2 become promoted!
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[0]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(store.get_learning("lrn_corr_1").unwrap().unwrap().status, "promoted");
    assert_eq!(store.get_learning("lrn_pitfall_2").unwrap().unwrap().status, "promoted");

    // Apply archive_learning -> DL-20251127-001 (lrn_legacy_obs_1) archived cleanly
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[1]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        store.get_learning("lrn_legacy_obs_1").unwrap().unwrap().status,
        "archived"
    );

    // Empty archive_learning proposal fails with 400
    let (st, _) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/reflections/{}/apply", prop_ids[2]),
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 7. Reject proposal with archive_sources=true via /reflections/{id}/reject and reflection_manage
    let p_rej = kernel_daemon::reflection::create_custom_proposal(&state, kernel_core::ops::ActorRef::default(), kernel_daemon::reflection::CustomProposalInput { kind: "promote_learning".into(), title: "Noisy learning proposal".into(), rationale: "reject & archive".into(), target_memory_key: "personal.unused".into(), payload: json!({}), source_trace_ids: vec![], source_learning_ids: vec![
            "lrn_recent_obs".into(),
            "lrn_already_arch".into(),
            "lrn_missing_ref".into(),
        ], source_turn_refs: vec![], dream_run_id: None })
    .unwrap();
    let (st, rej_body) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/manage",
        Some(json!({
            "action": "reject",
            "id": p_rej.id,
            "archive_sources": true
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rej_body["archived_learning_ids"], json!(["lrn_recent_obs"]));
    assert_eq!(
        store.get_learning("lrn_recent_obs").unwrap().unwrap().status,
        "archived"
    );
    // Reject nonexistent proposal with archive_sources=true fails closed with 404 (P1-06)
    let (st, _) = call_json(
        &app,
        Method::POST,
        "/api/v1/reflections/prp_nonexistent/reject?archive_sources=true",
        None,
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Archive lrn_corr_3 via explicit IDs batch (mixing empty/missing/already-archived/valid)
    let (st, exp_arch) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": ["", "lrn_does_not_exist", "lrn_already_arch", "lrn_corr_3", "lrn_corr_3"] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exp_arch["archived_count"], 1);
    assert_eq!(exp_arch["archived_ids"], json!(["lrn_corr_3"]));

    // 8. SessionStart banner with ONLY aged >30d observation left (actionable=0, stale=1)
    let (st, hook_stale_only) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-2",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(hook_stale_only["inject_context"]
        .as_str()
        .unwrap()
        .contains("Aged Inbox observations (>30d): 1"));

    // 9. Single update_learning_status resolves DL-* external ID to canonical id
    let (st, dl_upd) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/DL-20251128-002/status",
        Some(json!({ "status": "archived" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(dl_upd["id"], "lrn_legacy_obs_2");
    assert_eq!(
        store.get_learning("lrn_legacy_obs_2").unwrap().unwrap().status,
        "archived"
    );

    // Non-dry-run batch archive matching 0 rows returns ok with archived_count=0 cleanly
    let (st, empty_arch) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "status": "all", "dl_prefix": "DL-9999" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(empty_arch["archived_count"], 0);

    // 10. SessionStart banner with 0 inbox learnings omits inbox line; also test actionable-only (stale=0)
    store
        .commit_ops(
            kernel_core::ops::ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningCapture {
                id: "lrn_fresh_only".into(),
                external_dl_id: None,
                timestamp: now_ts,
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "correction".into(),
                pattern_key: String::new(),
                summary: "Fresh correction only".into(),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    let (st, hook_fresh) = call_json(
        &app,
        Method::POST,
        "/api/v1/hooks",
        Some(json!({
            "host": "claude",
            "event": "session_start",
            "session_id": "ses-banner-3",
            "cwd": "",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let ctx_fresh = hook_fresh["inject_context"].as_str().unwrap();
    assert!(ctx_fresh.contains("1 actionable (1 correction/pitfall, 0 recent observation)"));
    assert!(!ctx_fresh.contains("aged >30d"));

    // Verify full Snapshot + OpLog cache-wipe replayability parity
    assert!(store.doctor_verify().unwrap().ok);
}

#[tokio::test]
async fn learning_status_cas_preserves_promotions_across_memory_promote_and_archive_batch() {
    let dir = tempdir().unwrap();
    let store = Arc::new(Store::open(dir.path()).unwrap());
    let state = AppState::new(store.clone(), 0).unwrap();
    let app = build_router(state, false);

    // 1. Capture a learning in inbox
    let (st, created) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings",
        Some(json!({
            "summary": "Never overwrite promoted learning during batch archive",
            "learning_type": "correction",
            "scope_id": "personal"
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let lrn_id = created["id"].as_str().unwrap().to_string();
    let initial = store.get_learning(&lrn_id).unwrap().unwrap();
    let stale_token =
        kernel_store::compute_learning_state_token(&initial.status, &initial.promoted_memory_ids);

    // 2. Promote into two distinct memories via memory_upsert -> promoted_memory_ids MUST union both
    for key in ["personal.rule-a", "personal.rule-b"] {
        let (st, _) = call_json(
            &app,
            Method::PUT,
            &format!("/api/v1/memories/{key}"),
            Some(json!({
                "title": key,
                "body": "Promoted rule",
                "scope_id": "personal",
                "promote_learning_ids": [&lrn_id]
            })),
            &[],
        )
        .await;
        assert_eq!(st, StatusCode::OK);
    }
    let after_promote = store.get_learning(&lrn_id).unwrap().unwrap();
    assert_eq!(after_promote.status, "promoted");
    assert_eq!(
        after_promote.promoted_memory_ids,
        vec!["personal.rule-a".to_string(), "personal.rule-b".to_string()]
    );

    // 3. Explicit stale expected_revision on /status MUST return 409 Conflict and preserve promotion
    let (st, conflict_body) = call_json(
        &app,
        Method::POST,
        &format!("/api/v1/learnings/{lrn_id}/status"),
        Some(json!({
            "status": "archived",
            "promoted_memory_ids": [],
            "expected_revision": stale_token
        })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "body: {conflict_body}");
    assert_eq!(store.get_learning(&lrn_id).unwrap().unwrap().status, "promoted");

    // 4. Default filter batch archive (status=inbox) MUST skip promoted learning
    let (st, batch_inbox) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "learning_type": "correction" })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(batch_inbox["archived_count"], 0);
    assert_eq!(store.get_learning(&lrn_id).unwrap().unwrap().status, "promoted");

    // 5. Explicit-ID batch archive archives the learning while preserving promoted_memory_ids!
    let (st, batch_explicit) = call_json(
        &app,
        Method::POST,
        "/api/v1/learnings/archive-batch",
        Some(json!({ "ids": [&lrn_id] })),
        &[],
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(batch_explicit["archived_count"], 1);
    let after_archive = store.get_learning(&lrn_id).unwrap().unwrap();
    assert_eq!(after_archive.status, "archived");
    assert_eq!(
        after_archive.promoted_memory_ids,
        vec!["personal.rule-a".to_string(), "personal.rule-b".to_string()]
    );
    assert!(store.doctor_verify().unwrap().ok);
}
