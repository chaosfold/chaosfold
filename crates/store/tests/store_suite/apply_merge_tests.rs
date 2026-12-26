use kernel_core::hlc::Hlc;
use kernel_core::models::{EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpEnvelope, OpPayload};
use kernel_store::apply::apply_ops_batch_in_tx;
use kernel_store::schema::configure_and_init;
use rusqlite::Connection;
use serde_json::json;


#[test]
fn apply_hlc_commutativity_memory_id_convergence_markdown_merge_asset_rename_todo_occ_and_remote_asset_graph() {
    use kernel_core::models::AssetDescriptor;
    use kernel_store::replay_guard::diff_control_plane_state;

    let ts1 = "2026-02-12T08:00:00Z".to_string();
    let ts2 = "2026-02-12T09:00:00Z".to_string();
    let ts3 = "2026-02-12T10:00:00Z".to_string();

    let mk = |op_id: &str, ms: i64, rep: &str, payload: OpPayload| OpEnvelope {
        op_id: op_id.into(),
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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
            schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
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
        // Stale rename of ast_1 -> data://shared/a/dest with causal HLC 1050 < 1100 must NOT delete ast_1!
        mk_asset("a4", 1050, "ast_1", "data://shared/a/dest", "managed", &ts2),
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
    let (cid, ctitle, cbody, cconflicts): (String, String, String, String) = c_ab
        .query_row(
            "SELECT id, title, body, conflict_branches_json FROM memories WHERE key = 'conv.key'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(cid, "mem_aaa");
    assert_eq!(ctitle, "Title B"); // higher HLC metadata wins identically in both orders!
    assert!(cbody.contains("## Sec B"));
    assert!(cconflicts.contains("## Sec A"));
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
                    causality: None,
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
