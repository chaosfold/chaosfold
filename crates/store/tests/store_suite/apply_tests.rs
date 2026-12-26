use kernel_core::hlc::Hlc;
use kernel_core::models::{EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::{
    apply_ops_batch_in_tx, reindex_learning_fts, reindex_memory_fts, reindex_workstream_fts,
    reindex_workstream_ref_fts,
};
use kernel_store::schema::configure_and_init;
use rusqlite::Connection;
use serde_json::json;


pub(super) fn env(op_id: &str, ms: i64, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.to_string(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        hlc: Hlc::new(ms, 0, "rep_test"),
        replica_id: "rep_test".to_string(),
        scope_id: "personal".to_string(),
        actor: ActorRef::default(),
        payload,
    }
}


#[test]
fn apply_covers_every_op_payload_variant_idempotency_and_reindexing() {
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    let ts1 = "2026-06-01T10:00:00Z".to_string();
    let ts2 = "2026-06-01T11:00:00Z".to_string();

    // Long multi-byte UTF-8 state to exercise cap_chars truncation (>24_000 chars)
    let long_utf8 = "€".repeat(25_000);
    // Multi-byte UTF-8 with byte len > 24_000 (30_000 bytes) but char count <= 24_000 (10_000 chars)
    let mid_utf8 = "€".repeat(10_000);

    let batch1 = vec![
        // 1. WorkstreamUpsert (create) + duplicate op_id test later
        env(
            "op_01",
            1001,
            OpPayload::WorkstreamUpsert {
                id: "ws_1".into(),
                slug: "ws-alpha".into(),
                title: "Alpha Workstream".into(),
                status: "active".into(),
                goal: "Ship alpha".into(),
                current_state: long_utf8,
                cautions: vec!["Never bypass coverage gate".into()],
                decisions: vec!["d1".into()],
                blockers: vec!["b1".into()],
                open_questions: vec!["q1".into()],
                next_steps: vec!["n1".into()],
                touched_files: vec!["src/lib.rs".into()],
                provenance: json!({"origin": "test"}),
                repo_refs: vec!["/repo/a".into()],
                canvas_layout: json!({"nodes": []}),
                timestamp: ts1.clone(),
            },
        ),
        // Identical duplicate op_01 must be ignored idempotently (inserted == 0)
        env(
            "op_01",
            1001,
            OpPayload::WorkstreamUpsert {
                id: "ws_1".into(),
                slug: "ws-alpha".into(),
                title: "Alpha Workstream".into(),
                status: "active".into(),
                goal: "Ship alpha".into(),
                current_state: "€".repeat(25_000),
                cautions: vec!["Never bypass coverage gate".into()],
                decisions: vec!["d1".into()],
                blockers: vec!["b1".into()],
                open_questions: vec!["q1".into()],
                next_steps: vec!["n1".into()],
                touched_files: vec!["src/lib.rs".into()],
                provenance: json!({"origin": "test"}),
                repo_refs: vec!["/repo/a".into()],
                canvas_layout: json!({"nodes": []}),
                timestamp: ts1.clone(),
            },
        ),
        // WorkstreamUpsert second workstream with mid_utf8 + update ws_1
        env(
            "op_02",
            1002,
            OpPayload::WorkstreamUpsert {
                id: "ws_2".into(),
                slug: "ws-beta".into(),
                title: "Beta".into(),
                status: "active".into(),
                goal: "Beta goal".into(),
                current_state: mid_utf8,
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
        ),
        // 2. WorkstreamAddRef (create & update)
        env(
            "op_03",
            1003,
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_1".into(),
                workstream_id: "ws_1".into(),
                name: "design.md".into(),
                description: "Design notes".into(),
                kind: "reference".into(),
                content_md: "# Design\nDetails".into(),
                metadata: json!({"v": 1}),
                timestamp: ts1.clone(),
            },
        ),
        env(
            "op_04",
            1004,
            OpPayload::WorkstreamAddRef {
                ref_id: "ref_1b".into(),
                workstream_id: "ws_1".into(),
                name: "design.md".into(),
                description: "Design notes v2".into(),
                kind: "reference".into(),
                content_md: "# Design v2".into(),
                metadata: json!({"v": 2}),
                timestamp: ts2.clone(),
            },
        ),
        // 3. WorkstreamDelete (marks ws_2 deleted -> triggers reindex_workstream_fts deleted branch)
        env(
            "op_05",
            1005,
            OpPayload::WorkstreamDelete {
                id: "ws_2".into(),
                timestamp: ts2.clone(),
            },
        ),
        // 4. TodoUpsert (create & update)
        env(
            "op_06",
            1006,
            OpPayload::TodoUpsert {
                id: "todo_1".into(),
                workstream_id: Some("ws_1".into()),
                title: "Write tests".into(),
                description: "Full coverage".into(),
                status: "inbox".into(),
                priority: 1,
                due_at: Some(ts2.clone()),
                source: "agent".into(),
                blocker_reason: "".into(),
                tags: vec!["rust".into()],
                attachments: vec![],
                timestamp: ts1.clone(),
            },
        ),
        // 5. TodoDelete
        env(
            "op_07",
            1007,
            OpPayload::TodoDelete {
                id: "todo_1".into(),
                timestamp: ts2.clone(),
            },
        ),
        // 6. MemoryUpsert (is_init = true & is_init = false)
        env(
            "op_08",
            1008,
            OpPayload::MemoryUpsert {
                id: "mem_1".into(),
                key: "mem.one".into(),
                name: "mem-one".into(),
                title: "Memory One".into(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: true,
                freshness_profile: "workflow".into(),
                description: "Desc 1".into(),
                body: "Body 1".into(),
                base_op_id: "".into(),
                causality: None,
                pattern_key: "pat.one".into(),
                component: "store".into(),
                kind: "rule".into(),
                stage: "impl".into(),
                actionability: "high".into(),
                recurrence_count: 2,
                last_updated_at: ts1.clone(),
                last_confirmed_at: Some(ts1.clone()),
                verification_status: "verified".into(),
                provenance: json!({"src": "test"}),
            },
        ),
        env(
            "op_09",
            1009,
            OpPayload::MemoryUpsert {
                id: "mem_2".into(),
                key: "mem.two".into(),
                name: "mem-two".into(),
                title: "Memory Two".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "code-env".into(),
                description: "Desc 2".into(),
                body: "Body 2".into(),
                base_op_id: "".into(),
                causality: None,
                pattern_key: "".into(),
                component: "store".into(),
                kind: "note".into(),
                stage: "test".into(),
                actionability: "medium".into(),
                recurrence_count: 1,
                last_updated_at: ts1.clone(),
                last_confirmed_at: None,
                verification_status: "draft".into(),
                provenance: json!({}),
            },
        ),
        // 7 & 8. MemorySetAdd (all fields including aliases/tags/symbols/files/source_learning_ids) & MemorySetRemove
        env(
            "op_10",
            1010,
            OpPayload::MemorySetAdd {
                memory_id: "mem_1".into(),
                field: MemorySetField::Aliases,
                value: "alias_one".into(),
            },
        ),
        env(
            "op_11",
            1011,
            OpPayload::MemorySetAdd {
                memory_id: "mem_1".into(),
                field: MemorySetField::Tags,
                value: "tag_one".into(),
            },
        ),
        env(
            "op_12",
            1012,
            OpPayload::MemorySetAdd {
                memory_id: "mem_1".into(),
                field: MemorySetField::RelatedFiles,
                value: "src/apply.rs".into(),
            },
        ),
        env(
            "op_13",
            1013,
            OpPayload::MemorySetAdd {
                memory_id: "mem_1".into(),
                field: MemorySetField::RelatedSymbols,
                value: "apply_ops_batch_in_tx".into(),
            },
        ),
        env(
            "op_14",
            1014,
            OpPayload::MemorySetAdd {
                memory_id: "mem_1".into(),
                field: MemorySetField::SourceLearningIds,
                value: "lrn_1".into(),
            },
        ),
        env(
            "op_15",
            1015,
            OpPayload::MemorySetRemove {
                memory_id: "mem_1".into(),
                field: MemorySetField::Tags,
                value: "tag_one".into(),
            },
        ),
        // 9 & 10. EdgeAdd & EdgeRemove
        env(
            "op_16",
            1016,
            OpPayload::EdgeAdd {
                src_id: "mem_1".into(),
                kind: EdgeKind::LoadNext,
                dst_id: "mem_2".into(),
            },
        ),
        env(
            "op_17",
            1017,
            OpPayload::EdgeRemove {
                src_id: "mem_1".into(),
                kind: EdgeKind::LoadNext,
                dst_id: "mem_2".into(),
            },
        ),
        // 11 & 12. LearningCapture & LearningUpdateStatus
        env(
            "op_18",
            1018,
            OpPayload::LearningCapture {
                id: "lrn_1".into(),
                external_dl_id: Some("DL-20260601-001".into()),
                timestamp: ts1.clone(),
                source_workstream_id: Some("ws_1".into()),
                source_slug: "ws-alpha".into(),
                source_sections: "sec1".into(),
                learning_type: "correction".into(),
                pattern_key: "pat.one".into(),
                summary: "Important learning".into(),
                details: "Detailed explanation".into(),
                why_reusable: "Applies everywhere".into(),
                suggested_targets: vec!["mem.one".into()],
                related_files: vec!["src/apply.rs".into()],
                see_also: "".into(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
        ),
        env(
            "op_19",
            1019,
            OpPayload::LearningUpdateStatus {
                id: "lrn_1".into(),
                status: "promoted".into(),
                promoted_memory_ids: vec!["mem_1".into()],
            },
        ),
        // 13. TimelineAppend
        env(
            "op_20",
            1020,
            OpPayload::TimelineAppend {
                id: "tl_1".into(),
                timestamp: ts1.clone(),
                workstream_id: Some("ws_1".into()),
                todo_id: Some("todo_1".into()),
                kind: "milestone".into(),
                summary: "Reached milestone".into(),
                details: "All green".into(),
                files: vec!["src/apply.rs".into()],
                commit_sha: "abc1234".into(),
                metadata: json!({"ci": true}),
            },
        ),
        // 14 & 15. AssetUpsert & AssetDelete (including out-of-order monotonic updated_at guard)
        env(
            "op_21",
            1021,
            OpPayload::AssetUpsert {
                id: "asset_1".into(),
                uri: "asset://ops/timeseries".into(),
                title: "Timeseries Parquet".into(),
                description: "1m timeseries".into(),
                kind: "dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/parquet".into(),
                byte_size: 1024,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({"cols": ["ts", "p99_ms"]}),
                descriptor: Default::default(),
                current_version: "v1".into(),
                tags: vec!["ops".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "deprecated".into(),
                timestamp: ts2.clone(),
            },
        ),
        // Stale AssetUpsert & stale AssetDelete with older timestamp must NOT overwrite ts2
        env(
            "op_21_stale_upsert",
            1021,
            OpPayload::AssetUpsert {
                id: "asset_1".into(),
                uri: "asset://ops/timeseries".into(),
                title: "Stale Timeseries".into(),
                description: "stale".into(),
                kind: "dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "deadbeef".into(),
                mime_type: "application/parquet".into(),
                byte_size: 1024,
                object_count: 1,
                etag: "e0".into(),
                schema: json!({}),
                descriptor: Default::default(),
                current_version: "v0".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts1.clone(),
            },
        ),
        env(
            "op_21_stale_delete",
            1021,
            OpPayload::AssetDelete {
                id: "asset_1".into(),
                timestamp: ts1.clone(),
            },
        ),
        env(
            "op_22",
            1022,
            OpPayload::AssetDelete {
                id: "asset_1".into(),
                timestamp: ts2.clone(),
            },
        ),
        // 16. RecipeUpsert
        env(
            "op_23",
            1023,
            OpPayload::RecipeUpsert {
                id: "rec_1".into(),
                uri: "recipe://ops/agg".into(),
                title: "Aggregate".into(),
                description: "Daily agg".into(),
                tier: "sql".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec!["asset://ops/timeseries".into()],
                output_asset: "asset://ops/daily".into(),
                assertions: json!(["row_count > 0"]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts1.clone(),
            },
        ),
        // 17. EvalCaseUpsert
        env(
            "op_24",
            1024,
            OpPayload::EvalCaseUpsert {
                id: "ev_1".into(),
                case_id: "case.apply.1".into(),
                suite: "memory-behavior".into(),
                case_type: "behavior".into(),
                status: "active".into(),
                description: "Verify apply".into(),
                question: "How does apply work?".into(),
                active_answer_id: "ans_1".into(),
                current_answer: json!({"text": "Idempotently"}),
                answer_history: json!([]),
                evidence: json!({"sources": ["mem.one"]}),
                diagnostics: json!({}),
                tags: vec!["store".into()],
                timestamp: ts1.clone(),
            },
        ),
        // 18. RecallTraceUpsert: initial create with all Optional fields None
        env(
            "op_25",
            1025,
            OpPayload::RecallTraceUpsert {
                trace_id: "tr_1".into(),
                session_id: Some("sess_1".into()),
                question: "Where is apply?".into(),
                step: None,
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: ts1.clone(),
            },
        ),
        // RecallTraceUpsert: update existing with all Optional fields Some
        env(
            "op_26",
            1026,
            OpPayload::RecallTraceUpsert {
                trace_id: "tr_1".into(),
                session_id: Some("sess_1".into()),
                question: "Where is apply?".into(),
                step: Some(json!({"tool": "memory_navigate"})),
                outcome: Some("hit".into()),
                notes: Some("Found directly".into()),
                missing_target: Some("".into()),
                timestamp: ts2.clone(),
            },
        ),
        // 19 & 20. ReflectionProposalUpsert & ReflectionProposalResolve
        env(
            "op_27",
            1027,
            OpPayload::ReflectionProposalUpsert {
                id: "prop_1".into(),
                kind: "add_alias".into(),
                status: "pending".into(),
                title: "Add alias".into(),
                rationale: "Improve recall".into(),
                target_memory_key: "mem.one".into(),
                payload: json!({"alias": "apply_alias"}),
                source_trace_ids: vec!["tr_1".into()],
                source_learning_ids: vec!["lrn_1".into()],
                source_turn_refs: vec!["ses_1#0".into()],
                dream_run_id: Some("drm_1".into()),
                timestamp: ts1.clone(),
            },
        ),
        env(
            "op_28",
            1028,
            OpPayload::ReflectionProposalResolve {
                id: "prop_1".into(),
                status: "applied".into(),
                timestamp: ts2.clone(),
            },
        ),
        env(
            "op_28b",
            10281,
            OpPayload::ScopeMerged {
                from_scope: "".into(),
                to_scope: "personal".into(),
                timestamp: ts2.clone(),
            },
        ),
    ];

    {
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &batch1).unwrap();
        tx.commit().unwrap();
    }

    // Verify duplicate op_01 with a conflicting payload fails closed (immutable op_id contract)
    let conflicting_dup = env(
        "op_01",
        1001,
        OpPayload::WorkstreamUpsert {
            id: "ws_1".into(),
            slug: "ws-should-not-overwrite".into(),
            title: "Tampered".into(),
            status: "archived".into(),
            goal: "".into(),
            current_state: "".into(),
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
    );
    {
        let tx = conn.transaction().unwrap();
        let err = apply_ops_batch_in_tx(&tx, &[conflicting_dup]).unwrap_err();
        assert!(err.to_string().contains("conflicting OpEnvelope payload"));
    }

    // Verify duplicate op_01 did NOT overwrite ws_1 slug
    let slug: String = conn
        .query_row("SELECT slug FROM workstreams WHERE id = 'ws_1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(slug, "ws-alpha");

    // Corrupt steps_json on recall_traces and update again to hit corrupt JSON fallback
    conn.execute(
        "UPDATE recall_traces SET steps_json = '{corrupt' WHERE trace_id = 'tr_1'",
        [],
    )
    .unwrap();
    {
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx(
            &tx,
            &[env(
                "op_29",
                1029,
                OpPayload::RecallTraceUpsert {
                    trace_id: "tr_1".into(),
                    session_id: None,
                    question: "Where is apply?".into(),
                    step: Some(json!({"step": 2})),
                    outcome: Some("miss".into()),
                    notes: Some("Recovered from corrupt steps".into()),
                    missing_target: Some("mem.missing".into()),
                    timestamp: ts2.clone(),
                },
            )],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let steps_json: String = conn
        .query_row(
            "SELECT steps_json FROM recall_traces WHERE trace_id = 'tr_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(steps_json.contains("\"step\":2"));

    // Mark mem_2 deleted and test all reindex_* functions on missing and deleted entities
    conn.execute("UPDATE memories SET deleted = 1 WHERE id = 'mem_2'", [])
        .unwrap();
    {
        let tx = conn.transaction().unwrap();
        reindex_workstream_fts(&tx, "missing_ws").unwrap();
        reindex_workstream_fts(&tx, "ws_2").unwrap(); // deleted
        reindex_workstream_ref_fts(&tx, "ws_1", "missing_ref.md").unwrap();
        reindex_learning_fts(&tx, "missing_lrn").unwrap();
        reindex_memory_fts(&tx, "missing_mem").unwrap();
        reindex_memory_fts(&tx, "mem_2").unwrap(); // deleted
        tx.commit().unwrap();
    }
}

#[test]
fn recipe_canonical_id_converges_identically_across_arrival_orders() {
    let mk_op = |op_id: &str, ms: i64, id: &str, title: &str, ts: &str| {
        env(
            op_id,
            ms,
            OpPayload::RecipeUpsert {
                id: id.into(),
                uri: "recipe://demo/shared-metric".into(),
                title: title.into(),
                description: "desc".into(),
                tier: "sql_view".into(),
                version: 1,
                body: format!("SELECT '{}'", title),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "draft".into(),
                timestamp: ts.into(),
            },
        )
    };
    let op_a = mk_op("op_rcp_a", 2001, "rcp_01aaa", "Older A", "2026-01-01T00:00:01Z");
    let op_b = mk_op("op_rcp_b", 2002, "rcp_01zzz", "Newer B", "2026-01-01T00:00:02Z");

    let run_order = |ops: Vec<OpEnvelope>| -> (String, String, String) {
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        kernel_store::schema::configure_and_init(&mut conn).unwrap();
        let tx = conn.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &ops).unwrap();
        tx.commit().unwrap();
        conn.query_row(
            "SELECT id, title, body FROM recipes WHERE uri = 'recipe://demo/shared-metric'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    };

    let order_ab = run_order(vec![op_a.clone(), op_b.clone()]);
    let order_ba = run_order(vec![op_b, op_a]);
    assert_eq!(order_ab, order_ba, "Recipe canonical ID & winning content must be order-independent");
    assert_eq!(order_ab.0, "rcp_01aaa");
    assert_eq!(order_ab.1, "Newer B");
    assert_eq!(order_ab.2, "SELECT 'Newer B'");
}

#[test]
fn learning_state_revision_target_catches_tombstone_transitions_and_resolves_aliases() {
    use kernel_store::{
        compute_learning_state_token, learning_state_check, merge_promoted_memory_ids,
        RevisionCheck, RevisionConflictError, RevisionTarget, Store,
    };

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // Seed two competing captures with the same external_dl_id so a learning_id_alias is recorded
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::LearningCapture {
                    id: "lrn_001_canon".into(),
                    external_dl_id: Some("DL-2026-001".into()),
                    timestamp: "2026-02-10T10:00:00Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "First".into(),
                    details: String::new(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_999_alias".into(),
                    external_dl_id: Some("DL-2026-001".into()),
                    timestamp: "2026-02-10T10:00:01Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "correction".into(),
                    pattern_key: String::new(),
                    summary: "Second".into(),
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

    // Both canonical ID, alias ID, and external_dl_id resolve to canonical record
    let via_alias = store.get_learning("lrn_999_alias").unwrap().unwrap();
    assert_eq!(via_alias.id, "lrn_001_canon");
    assert_eq!(
        store.get_learning("DL-2026-001").unwrap().unwrap().id,
        "lrn_001_canon"
    );
    let stale_inbox_check = learning_state_check(&via_alias);

    // Promote learning (tombstone updates status + promoted_memory_ids without altering learnings.hlc_sort)
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: "lrn_001_canon".into(),
                status: "promoted".into(),
                promoted_memory_ids: vec!["personal.rule".into()],
            }],
            Some(&stale_inbox_check),
        )
        .unwrap();

    // Stale inbox check MUST fail via canonical ID, alias ID, AND external_dl_id!
    for target_id in ["lrn_001_canon", "lrn_999_alias", "DL-2026-001"] {
        let stale_chk = RevisionCheck {
            target: RevisionTarget::LearningState(target_id.into()),
            expected_revision: stale_inbox_check.expected_revision.clone(),
        };
        let err = store
            .commit_ops_checked(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::LearningUpdateStatus {
                    id: target_id.into(),
                    status: "archived".into(),
                    promoted_memory_ids: vec![],
                }],
                Some(&stale_chk),
            )
            .unwrap_err();
        let conflict = err
            .downcast_ref::<RevisionConflictError>()
            .expect("must fail with RevisionConflictError");
        assert_eq!(
            conflict.actual,
            compute_learning_state_token("promoted", &["personal.rule".to_string()])
        );
    }

    // Fresh state check succeeds and merge_promoted_memory_ids unions cleanly without erasing prior links
    let fresh = store.get_learning("lrn_001_canon").unwrap().unwrap();
    let fresh_chk = learning_state_check(&fresh);
    let merged = merge_promoted_memory_ids(
        &fresh.promoted_memory_ids,
        &["personal.rule".into(), "personal.second".into()],
    );
    assert_eq!(merged, vec!["personal.rule", "personal.second"]);
    store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::LearningUpdateStatus {
                id: fresh.id,
                status: "promoted".into(),
                promoted_memory_ids: merged,
            }],
            Some(&fresh_chk),
        )
        .unwrap();
    assert_eq!(
        store.get_learning("lrn_001_canon").unwrap().unwrap().promoted_memory_ids,
        vec!["personal.rule", "personal.second"]
    );

    // Missing learning ID resolves to empty state token and conflicts against non-empty expectation
    let missing_chk = RevisionCheck {
        target: RevisionTarget::LearningState("lrn_does_not_exist".into()),
        expected_revision: "nonempty".into(),
    };
    let noop_op = OpPayload::LearningUpdateStatus {
        id: "lrn_001_canon".into(),
        status: "promoted".into(),
        promoted_memory_ids: vec!["personal.rule".into()],
    };
    let missing_err = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![noop_op.clone()],
            Some(&missing_chk),
        )
        .unwrap_err();
    let missing_conflict = missing_err.downcast_ref::<RevisionConflictError>().unwrap();
    assert_eq!(missing_conflict.target, "lrn_does_not_exist");
    assert_eq!(missing_conflict.actual, "");

    // ActiveDreamLeaseSet conflict reports canonical label
    let lease_chk = RevisionCheck {
        target: RevisionTarget::ActiveDreamLeaseSet,
        expected_revision: "stale_lease_rev".into(),
    };
    let lease_err = store
        .commit_ops_checked(
            ActorRef::default(),
            Some("personal"),
            vec![noop_op],
            Some(&lease_chk),
        )
        .unwrap_err();
    assert_eq!(
        lease_err.downcast_ref::<RevisionConflictError>().unwrap().target,
        "active_dream_lease_set"
    );
}

