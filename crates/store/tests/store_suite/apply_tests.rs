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

fn env(op_id: &str, ms: i64, payload: OpPayload) -> OpEnvelope {
    OpEnvelope {
        op_id: op_id.to_string(),
        schema_v: 1,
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
        // Duplicate op_01 must be ignored idempotently (inserted == 0)
        env(
            "op_01",
            1001,
            OpPayload::WorkstreamUpsert {
                id: "ws_1".into(),
                slug: "ws-should-not-overwrite".into(),
                title: "Ignored".into(),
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
fn cross_replica_memory_conflicts_natural_keys_and_remote_ingest() {
    let ts1 = "2026-01-17T10:00:00Z".to_string();
    let ts2 = "2026-01-17T10:01:00Z".to_string();
    let ts3 = "2026-01-17T10:02:00Z".to_string();

    let mk_mem = |op_id: &str, ms: i64, rep: &str, id: &str, desc: &str, body: &str, base: &str, actor_kind: &str| {
        OpEnvelope {
            op_id: op_id.into(),
            schema_v: 1,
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

    // Apply base_op first on both connections to obtain its exact content revision
    let mut c1 = Connection::open_in_memory().unwrap();
    configure_and_init(&c1).unwrap();
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[base_op.clone()]).unwrap();
        tx.commit().unwrap();
    }
    let base_rev: String = c1
        .query_row("SELECT revision FROM memories WHERE key = 'shared.doc'", [], |r| r.get(0))
        .unwrap();

    let edit_a = mk_mem("op_a", 2000, "rep_a", "mem_a", "Desc A", "# Top\nRewrite A", &base_rev, "user");
    let edit_b = mk_mem("op_b", 2005, "rep_b", "mem_b_different_id", "Desc B", "# Top\nRewrite B", &base_rev, "user");
    let older_same_rep = mk_mem("op_old", 1500, "rep_b", "mem_b_different_id", "Old", "Old body", "", "user");

    // Order 1: base -> A -> B -> older same-rep (must ignore older same-rep)
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[edit_a.clone(), edit_b.clone(), older_same_rep]).unwrap();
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

    // Importer overwrite bypasses conflict flag and clears conflict branches
    let import_op = mk_mem("op_imp", 3000, "rep_c", "mem_c", "Imported", "# Top\nImported", "", "importer");
    {
        let tx = c1.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[import_op]).unwrap();
        tx.commit().unwrap();
    }
    assert_eq!(read_state(&c1).2, "[]");

    // Natural-key collision for Workstream (same slug, different ID), Asset (same uri), Recipe (same uri)
    let ws_a = OpEnvelope {
        op_id: "op_ws_a".into(),
        schema_v: 1,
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
        schema_v: 1,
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
        schema_v: 1,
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
        schema_v: 1,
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
fn apply_hlc_commutativity_memory_id_convergence_markdown_merge_asset_rename_todo_occ_and_remote_asset_graph() {
    use kernel_core::models::AssetDescriptor;
    use kernel_store::replay_guard::diff_control_plane_state;

    let ts1 = "2026-02-12T08:00:00Z".to_string();
    let ts2 = "2026-02-12T09:00:00Z".to_string();
    let ts3 = "2026-02-12T10:00:00Z".to_string();

    let mk = |op_id: &str, ms: i64, rep: &str, payload: OpPayload| OpEnvelope {
        op_id: op_id.into(),
        schema_v: 1,
        hlc: Hlc::new(ms, 0, rep),
        replica_id: rep.into(),
        scope_id: "personal".into(),
        actor: ActorRef::default(),
        payload,
    };

    // 1. Out-of-order HLC commutativity for WorkstreamDelete, WorkstreamAddRef, TodoDelete, EvalCaseUpsert (#12)
    let ws_create = mk(
        "op_ws1",
        1000,
        "rep_a",
        OpPayload::WorkstreamUpsert {
            id: "ws_hlc".into(),
            slug: "ws-hlc".into(),
            title: "V1".into(),
            status: "active".into(),
            goal: "G1".into(),
            current_state: "S1".into(),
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
    let ws_del_old = mk(
        "op_ws_del",
        1500,
        "rep_a",
        OpPayload::WorkstreamDelete {
            id: "ws_hlc".into(),
            timestamp: ts2.clone(),
        },
    );
    let ws_revive_new = mk(
        "op_ws_revive",
        2000,
        "rep_b",
        OpPayload::WorkstreamUpsert {
            id: "ws_hlc".into(),
            slug: "ws-hlc".into(),
            title: "V2 Alive".into(),
            status: "active".into(),
            goal: "G2".into(),
            current_state: "S2".into(),
            cautions: vec![],
            decisions: vec![],
            blockers: vec![],
            open_questions: vec![],
            next_steps: vec![],
            touched_files: vec![],
            provenance: json!({}),
            repo_refs: vec![],
            canvas_layout: json!({}),
            timestamp: ts3.clone(),
        },
    );
    let ref_base = mk(
        "op_ref_base",
        1050,
        "rep_a",
        OpPayload::WorkstreamAddRef {
            ref_id: "ref_hlc_1".into(),
            workstream_id: "ws_hlc".into(),
            name: "spec.md".into(),
            description: "Base".into(),
            kind: "reference".into(),
            content_md: "Base content".into(),
            metadata: json!({}),
            timestamp: ts1.clone(),
        },
    );
    let ref_old = mk(
        "op_ref_old",
        1200,
        "rep_a",
        OpPayload::WorkstreamAddRef {
            ref_id: "ref_hlc_1".into(),
            workstream_id: "ws_hlc".into(),
            name: "spec.md".into(),
            description: "Old".into(),
            kind: "reference".into(),
            content_md: "Old content".into(),
            metadata: json!({}),
            timestamp: ts2.clone(),
        },
    );
    let ref_new = mk(
        "op_ref_new",
        2200,
        "rep_b",
        OpPayload::WorkstreamAddRef {
            ref_id: "ref_hlc_1".into(),
            workstream_id: "ws_hlc".into(),
            name: "spec.md".into(),
            description: "New".into(),
            kind: "reference".into(),
            content_md: "New content".into(),
            metadata: json!({}),
            timestamp: ts3.clone(),
        },
    );
    let todo_del_old = mk(
        "op_tod_del",
        1500,
        "rep_a",
        OpPayload::TodoDelete {
            id: "tod_hlc".into(),
            timestamp: ts2.clone(),
        },
    );
    let todo_up_new = mk(
        "op_tod_new",
        2000,
        "rep_b",
        OpPayload::TodoUpsert {
            id: "tod_hlc".into(),
            workstream_id: Some("ws_hlc".into()),
            title: "Alive Todo".into(),
            description: String::new(),
            status: "inbox".into(),
            priority: 1,
            due_at: Some("2026-02-26".into()),
            source: "agent".into(),
            blocker_reason: String::new(),
            tags: vec![],
            attachments: vec![],
            timestamp: ts3.clone(),
        },
    );
    let eval_old = mk(
        "op_ev_old",
        1300,
        "rep_a",
        OpPayload::EvalCaseUpsert {
            id: "ev_1".into(),
            case_id: "CASE-HLC".into(),
            suite: "memory-behavior".into(),
            case_type: "behavior".into(),
            status: "draft".into(),
            description: "Old eval".into(),
            question: "Q?".into(),
            active_answer_id: "a1".into(),
            current_answer: json!({"v": 1}),
            answer_history: json!([]),
            evidence: json!({}),
            diagnostics: json!({}),
            tags: vec![],
            timestamp: ts1.clone(),
        },
    );
    let eval_new = mk(
        "op_ev_new",
        2300,
        "rep_b",
        OpPayload::EvalCaseUpsert {
            id: "ev_1".into(),
            case_id: "CASE-HLC".into(),
            suite: "memory-behavior".into(),
            case_type: "behavior".into(),
            status: "verified".into(),
            description: "New eval".into(),
            question: "Q?".into(),
            active_answer_id: "a2".into(),
            current_answer: json!({"v": 2}),
            answer_history: json!([]),
            evidence: json!({}),
            diagnostics: json!({}),
            tags: vec![],
            timestamp: ts3.clone(),
        },
    );

    let run_seq = |ops: &[OpEnvelope]| -> Connection {
        let mut c = Connection::open_in_memory().unwrap();
        configure_and_init(&c).unwrap();
        let tx = c.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, ops).unwrap();
        tx.commit().unwrap();
        c
    };

    let c_fwd = run_seq(&[
        ws_create.clone(),
        ref_base.clone(),
        ws_del_old.clone(),
        ws_revive_new.clone(),
        ref_old.clone(),
        ref_new.clone(),
        todo_del_old.clone(),
        todo_up_new.clone(),
        eval_old.clone(),
        eval_new.clone(),
    ]);
    let c_rev = run_seq(&[
        ws_create,
        ref_base,
        ws_revive_new,
        ws_del_old,
        ref_new,
        ref_old,
        todo_up_new,
        todo_del_old,
        eval_new,
        eval_old,
    ]);
    // Both orders must keep ws_hlc & tod_hlc alive (deleted=0) and keep newer ref/eval content!
    assert_eq!(
        c_rev
            .query_row("SELECT deleted, title FROM workstreams WHERE id = 'ws_hlc'", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap(),
        (0, "V2 Alive".to_string())
    );
    assert_eq!(
        c_rev
            .query_row("SELECT deleted, title FROM todos WHERE id = 'tod_hlc'", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap(),
        (0, "Alive Todo".to_string())
    );
    assert_eq!(
        c_rev
            .query_row("SELECT content_md FROM workstream_refs WHERE name = 'spec.md'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "New content"
    );
    assert_eq!(
        c_rev
            .query_row("SELECT status, description FROM eval_cases WHERE case_id = 'CASE-HLC'", [], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap(),
        ("verified".to_string(), "New eval".to_string())
    );
    assert!(diff_control_plane_state(&c_fwd, &c_rev, false).unwrap().is_empty());

    // 2. Todo revision covers scope_id, workstream_id, due_at, source
    let todo_rev = |scope: &str, ws: Option<&str>, due: Option<&str>, src: &str| -> String {
        let mut c = Connection::open_in_memory().unwrap();
        configure_and_init(&c).unwrap();
        let op = OpEnvelope {
            op_id: "op_t".into(),
            schema_v: 1,
            hlc: Hlc::new(1000, 0, "rep_a"),
            replica_id: "rep_a".into(),
            scope_id: scope.into(),
            actor: ActorRef::default(),
            payload: OpPayload::TodoUpsert {
                id: "tod_occ".into(),
                workstream_id: ws.map(str::to_string),
                title: "Same".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: due.map(str::to_string),
                source: src.into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts1.clone(),
            },
        };
        let tx = c.transaction().unwrap();
        apply_ops_batch_in_tx(&tx, &[op]).unwrap();
        tx.commit().unwrap();
        c.query_row("SELECT revision FROM todos WHERE id = 'tod_occ'", [], |r| r.get(0))
            .unwrap()
    };
    let r_base = todo_rev("personal", None, None, "user");
    assert_ne!(r_base, todo_rev("project:p1", None, None, "user"));
    assert_ne!(r_base, todo_rev("personal", Some("ws_1"), None, "user"));
    assert_ne!(r_base, todo_rev("personal", None, Some("2026-02-15"), "user"));
    assert_ne!(r_base, todo_rev("personal", None, None, "agent"));

    // 3. AssetUpsert updates storage_mode AND stale rename targeting a newer destination uri preserves source (#12)
    let mk_asset = |op_id: &str, ms: i64, id: &str, uri: &str, mode: &str, ts: &str| {
        mk(
            op_id,
            ms,
            "rep_a",
            OpPayload::AssetUpsert {
                id: id.into(),
                uri: uri.into(),
                title: uri.into(),
                description: String::new(),
                kind: "file".into(),
                storage_mode: mode.into(),
                source_url: String::new(),
                mount_name: String::new(),
                remote_prefix: String::new(),
                local_blob_sha256: String::new(),
                mime_type: "text/plain".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: ts.into(),
            },
        )
    };
    let c_ast = run_seq(&[
        mk_asset("a1", 1000, "ast_1", "data://shared/a/one", "referenced", &ts1),
        mk_asset("a2", 1100, "ast_1", "data://shared/a/one", "managed", &ts2),
        mk_asset("a3", 1200, "ast_2", "data://shared/a/dest", "managed", &ts3),
        // Stale rename of ast_1 -> data://shared/a/dest with ts2 < ts3 must NOT delete ast_1!
        mk_asset("a4", 1300, "ast_1", "data://shared/a/dest", "managed", &ts2),
    ]);
    let ast1_row: (String, String) = c_ast
        .query_row("SELECT uri, storage_mode FROM assets WHERE id = 'ast_1'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(ast1_row, ("data://shared/a/one".to_string(), "managed".to_string()));
    assert_eq!(
        c_ast
            .query_row("SELECT id FROM assets WHERE uri = 'data://shared/a/dest'", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
        "ast_2"
    );

    // 4. Cross-machine same-key Memory ID convergence + offline follow-up conflict preservation + Markdown merge (#12 & #16)
    let mk_mem_op = |op_id: &str, ms: i64, rep: &str, id: &str, key: &str, title: &str, body: &str, base: &str, ts: &str| {
        mk(
            op_id,
            ms,
            rep,
            OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.into(),
                title: title.into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Shared desc".into(),
                body: body.into(),
                base_op_id: base.into(),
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
        )
    };

    // 4a. Independent same-key creation with distinct IDs ("mem_aaa" vs "mem_bbb") + set items + edges in BOTH orders
    let m_a = mk_mem_op("ma", 1000, "rep_a", "mem_aaa", "conv.key", "Title A", "## Sec A\nAlpha", "", &ts1);
    let s_a = mk("sa", 1001, "rep_a", OpPayload::MemorySetAdd {
        memory_id: "mem_aaa".into(),
        field: MemorySetField::Aliases,
        value: "alias_a".into(),
    });
    let e_a = mk("ea", 1002, "rep_a", OpPayload::EdgeAdd {
        src_id: "mem_aaa".into(),
        kind: EdgeKind::Related,
        dst_id: "target.a".into(),
    });
    let m_b = mk_mem_op("mb", 2000, "rep_b", "mem_bbb", "conv.key", "Title B", "## Sec B\nBeta", "", &ts2);
    let s_b = mk("sb", 2001, "rep_b", OpPayload::MemorySetAdd {
        memory_id: "mem_bbb".into(),
        field: MemorySetField::Aliases,
        value: "alias_b".into(),
    });
    let e_b = mk("eb", 2002, "rep_b", OpPayload::EdgeAdd {
        src_id: "mem_bbb".into(),
        kind: EdgeKind::Related,
        dst_id: "target.b".into(),
    });
    let sr_b = mk("srb", 2003, "rep_b", OpPayload::MemorySetRemove {
        memory_id: "mem_bbb".into(),
        field: MemorySetField::Tags,
        value: "removed_tag".into(),
    });
    let er_b = mk("erb", 2004, "rep_b", OpPayload::EdgeRemove {
        src_id: "mem_bbb".into(),
        kind: EdgeKind::Related,
        dst_id: "removed.dst".into(),
    });

    let c_ab = run_seq(&[
        m_a.clone(), s_a.clone(), e_a.clone(),
        m_b.clone(), s_b.clone(), e_b.clone(), sr_b.clone(), er_b.clone(),
    ]);
    let c_ba = run_seq(&[
        m_b, s_b, e_b, sr_b, er_b,
        m_a, s_a, e_a,
    ]);
    // Both orders must produce 100% identical SQLite state across memories, memory_id_aliases, memory_set_items, memory_edges!
    let diffs_conv = diff_control_plane_state(&c_ab, &c_ba, false).unwrap();
    assert!(diffs_conv.is_empty(), "same-key convergence diverged: {diffs_conv:?}");
    let (cid, ctitle, cbody, _crev): (String, String, String, String) = c_ab
        .query_row("SELECT id, title, body, revision FROM memories WHERE key = 'conv.key'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(cid, "mem_aaa");
    assert_eq!(ctitle, "Title B"); // higher HLC metadata wins identically in both orders!
    assert!(cbody.contains("## Sec A") && cbody.contains("## Sec B"));
    let alias_cnt: i64 = c_ab
        .query_row(
            "SELECT COUNT(*) FROM memory_set_items WHERE memory_id = 'mem_aaa' AND field = 'aliases' AND deleted = 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(alias_cnt, 2);

    // 4b. Offline same-replica follow-up B2 preserves A1 conflict branch in BOTH (A1->B1->B2) and (B1->B2->A1) orders!
    let base_op = mk_mem_op("cb0", 1000, "rep_a", "mem_cb", "cb.key", "T", "Base", "", &ts1);
    let c_seed = run_seq(&[base_op.clone()]);
    let r0: String = c_seed
        .query_row("SELECT revision FROM memories WHERE key = 'cb.key'", [], |r| r.get(0))
        .unwrap();
    let a1 = mk_mem_op("cba1", 2000, "rep_a", "mem_cb", "cb.key", "T", "Rewrite A1", &r0, &ts2);
    let b1 = mk_mem_op("cbb1", 2005, "rep_b", "mem_cb", "cb.key", "T", "Rewrite B1", &r0, &ts2);
    let c_b1 = run_seq(&[base_op.clone(), b1.clone()]);
    let rev_b1: String = c_b1
        .query_row("SELECT revision FROM memories WHERE key = 'cb.key'", [], |r| r.get(0))
        .unwrap();
    let b2 = mk_mem_op("cbb2", 2010, "rep_b", "mem_cb", "cb.key", "T", "Offline follow-up B2", &rev_b1, &ts3);

    let c_ord1 = run_seq(&[base_op.clone(), b1.clone(), b2.clone(), a1.clone()]);
    let c_ord2 = run_seq(&[base_op, a1, b1, b2]);
    let diffs_cb = diff_control_plane_state(&c_ord1, &c_ord2, false).unwrap();
    assert!(diffs_cb.is_empty(), "offline follow-up conflict diverged: {diffs_cb:?}");
    let (cb_body, cb_json): (String, String) = c_ord2
        .query_row("SELECT body, conflict_branches_json FROM memories WHERE key = 'cb.key'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!(cb_body, "Offline follow-up B2");
    assert!(cb_json.contains("Rewrite A1"));

    // 4c. Duplicate ## heading in Markdown refuses silent auto-merge and preserves conflict branch (#16)
    let dup_a = mk_mem_op("da", 1000, "rep_a", "mem_dup", "dup.h2", "T", "## Same\nFirst\n\n## Same\nSecond", "", &ts1);
    let dup_b = mk_mem_op("db", 2000, "rep_b", "mem_dup", "dup.h2", "T", "## Other\nBody", "", &ts2);
    let c_dup = run_seq(&[dup_a, dup_b]);
    let dup_conflicts: String = c_dup
        .query_row("SELECT conflict_branches_json FROM memories WHERE key = 'dup.h2'", [], |r| r.get(0))
        .unwrap();
    assert!(dup_conflicts.contains("First"));
    assert!(dup_conflicts.contains("Second"));

    // 5. Remote segment ingestion of AssetUpsert / AssetDelete rebuilds MemoryGraph (#29)
    let home_a = tempfile::tempdir().unwrap();
    let home_b = tempfile::tempdir().unwrap();
    let store_a = kernel_store::Store::open(home_a.path()).unwrap();
    let store_b = kernel_store::Store::open(home_b.path()).unwrap();
    let mk_skill_op = |status: &str, ts: &str| OpPayload::AssetUpsert {
        id: "ast_rem_sk".into(),
        uri: "skill://workspace/rem-sk".into(),
        title: "Rem Skill".into(),
        description: "desc".into(),
        kind: "skill".into(),
        storage_mode: "inline".into(),
        source_url: String::new(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: String::new(),
        mime_type: "application/json".into(),
        byte_size: 16,
        object_count: 1,
        etag: "e".into(),
        schema: json!({"format": "skill_bundle", "files": {"SKILL.md": "# Hi"}}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: status.into(),
        timestamp: ts.into(),
    };
    store_b
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: "mem_rsk".into(),
                    key: "personal.rem-router".into(),
                    name: "rem-router".into(),
                    title: "Rem Router".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "router".into(),
                    body: "body".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: ts1.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                mk_skill_op("verified", &ts1),
                OpPayload::EdgeAdd {
                    src_id: "personal.rem-router".into(),
                    kind: EdgeKind::RoutesSkill,
                    dst_id: "skill://workspace/rem-sk".into(),
                },
            ],
        )
        .unwrap();
    let seg1 = store_b.seal_wal().unwrap().unwrap();
    let rep1 = store_a.ingest_remote_segments(&[seg1]).unwrap();
    assert!(rep1.graph_changed);
    assert_eq!(
        store_a.graph().nodes_by_key["personal.rem-router"].linked_skills,
        vec!["skill://workspace/rem-sk".to_string()]
    );

    // Remote AssetUpsert disabling the skill MUST set graph_changed=true and hide it from linked_skills!
    store_b
        .commit_ops(ActorRef::default(), None, vec![mk_skill_op("disabled", &ts2)])
        .unwrap();
    let seg2 = store_b.seal_wal().unwrap().unwrap();
    let rep2 = store_a.ingest_remote_segments(&[seg2]).unwrap();
    assert!(rep2.graph_changed);
    assert!(store_a.graph().nodes_by_key["personal.rem-router"].linked_skills.is_empty());

    // Remote AssetUpsert re-enabling + AssetDelete MUST also rebuild MemoryGraph!
    store_b
        .commit_ops(ActorRef::default(), None, vec![mk_skill_op("verified", &ts3)])
        .unwrap();
    let seg3 = store_b.seal_wal().unwrap().unwrap();
    assert!(store_a.ingest_remote_segments(&[seg3]).unwrap().graph_changed);
    assert_eq!(store_a.graph().nodes_by_key["personal.rem-router"].linked_skills.len(), 1);

    store_b
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::AssetDelete {
                id: "ast_rem_sk".into(),
                timestamp: "2026-02-12T11:00:00Z".into(),
            }],
        )
        .unwrap();
    let seg4 = store_b.seal_wal().unwrap().unwrap();
    let rep4 = store_a.ingest_remote_segments(&[seg4]).unwrap();
    assert!(rep4.graph_changed);
    assert!(store_a.graph().nodes_by_key["personal.rem-router"].linked_skills.is_empty());
}
