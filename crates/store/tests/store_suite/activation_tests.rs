use kernel_store::activation::{
    apply_activation_pulse, apply_recall_trace_activation, compute_activation_score,
    hlc_ms_to_rfc3339, load_activation_map, merge_activation_rows, parse_ts_ms,
    resolve_feedback_target_keys, upsert_activation_pulses, ActivationRow,
    RecallTraceActivationInput,
};
use kernel_store::schema::configure_and_init;
use rusqlite::Connection;
use serde_json::json;

#[test]
fn commutative_two_component_decay_and_64d_bitmask_cover_all_branches() {
    let mut conn_ab = Connection::open_in_memory().unwrap();
    let mut conn_ba = Connection::open_in_memory().unwrap();
    configure_and_init(&conn_ab).unwrap();
    configure_and_init(&conn_ba).unwrap();

    // Empty target or bad timestamp is a clean no-op; missing ref_ts scores 0.0
    assert_eq!(compute_activation_score(1.0, 1.0, "not-a-ts", 0), 0.0);
    assert!(hlc_ms_to_rfc3339(1_768_788_800_000).starts_with("2026-"));
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "   ", "2026-01-20T00:00:00Z", None, 1.0, 1.0).unwrap();
        apply_activation_pulse(&tx, "k.noop", "bad-ts", None, 1.0, 1.0).unwrap();
        tx.commit().unwrap();
    }
    assert!(load_activation_map(&conn_ab).unwrap().is_empty());

    // Order A -> B -> C (write on Day 1, cite on Day 5, stale feedback on Day 3 out-of-order vs in-order)
    let events = [
        ("2025-12-28T10:00:00Z", None, 1.60, 0.25),
        ("2025-12-30T10:00:00Z", None, -0.80, -0.40),
        ("2026-01-01T10:00:00Z", Some("2026-01-01"), 1.00, 0.60),
    ];
    {
        let tx = conn_ab.transaction().unwrap();
        for (ts, day, df, ds) in events {
            apply_activation_pulse(&tx, "mem.alpha", ts, day, df, ds).unwrap();
        }
        tx.commit().unwrap();
    }
    {
        let tx = conn_ba.transaction().unwrap();
        // Reverse arrival order: Day 5 -> Day 1 -> Day 3!
        for (ts, day, df, ds) in [events[2], events[0], events[1]] {
            apply_activation_pulse(&tx, "mem.alpha", ts, day, df, ds).unwrap();
        }
        tx.commit().unwrap();
    }

    let map_ab = load_activation_map(&conn_ab).unwrap();
    let map_ba = load_activation_map(&conn_ba).unwrap();
    let row_ab = &map_ab["mem.alpha"];
    let row_ba = &map_ba["mem.alpha"];
    assert_eq!(row_ab.citation_days, 1);
    assert_eq!(row_ba.citation_days, 1);
    assert_eq!(row_ab.ref_ts, "2026-01-01T00:00:00Z");
    assert_eq!(row_ba.ref_ts, "2026-01-01T00:00:00Z");
    assert!((row_ab.fast_energy - row_ba.fast_energy).abs() < 1e-12);
    assert!((row_ab.slow_energy - row_ba.slow_energy).abs() < 1e-12);

    let now_ms = parse_ts_ms("2026-01-02T10:00:00Z").unwrap();
    assert_eq!(
        compute_activation_score(row_ab.fast_energy, row_ab.slow_energy, &row_ab.ref_ts, now_ms),
        compute_activation_score(row_ba.fast_energy, row_ba.slow_energy, &row_ba.ref_ts, now_ms)
    );

    // Negative net energy clamps cleanly to 0.0 at readout and does NOT bump last_touched_at
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.neg", "2026-01-06T00:00:00Z", None, -2.0, -2.0).unwrap();
        tx.commit().unwrap();
    }
    let neg_row = &load_activation_map(&conn_ab).unwrap()["mem.neg"];
    assert_eq!(neg_row.last_touched_at, "");
    assert_eq!(
        compute_activation_score(neg_row.fast_energy, neg_row.slow_energy, &neg_row.ref_ts, now_ms),
        0.0
    );

    // 64-day sliding bitmask: same-day duplicate, +2d advance, -1d out-of-order, -1d duplicate,
    // +70d (>=64 reset), and -80d (>64d late offline replay)
    {
        let tx = conn_ab.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-01T18:00:00Z", Some("2026-01-01"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-03T10:00:00Z", Some("2026-01-03"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-02T12:00:00Z", Some("2026-01-02"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2026-01-02T15:00:00Z", Some("2026-01-02"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2027-02-01T10:00:00Z", Some("2026-03-30"), 1.0, 0.6).unwrap();
        apply_activation_pulse(&tx, "mem.alpha", "2025-11-27T10:00:00Z", Some("2025-11-27"), 1.0, 0.6).unwrap();
        tx.commit().unwrap();
    }
    let after = &load_activation_map(&conn_ab).unwrap()["mem.alpha"];
    assert_eq!(after.citation_days, 5);

    // ULID -> canonical key resolution + apply_recall_trace_activation (get_batch, get, expand, locate, None, helpful, stale)
    conn_ab
        .execute(
            "INSERT INTO memories(id, scope_id, key, name, title, last_updated_at, revision, hlc_sort)
             VALUES ('mem_ulid_1', 'personal', 'canon.key', 'canon', 'Canon', '2026-01-16T00:00:00Z', 'r1', 'h1')",
            [],
        )
        .unwrap();
    let mut seq = 0usize;
    let mut call_trace_act = |tx: &rusqlite::Transaction<'_>,
                              trace_id: &str,
                              new_step: Option<&serde_json::Value>,
                              new_outcome: Option<&str>,
                              ts: &str| {
        seq += 1;
        let op_id = format!("op_act_test_{seq}");
        apply_recall_trace_activation(
            tx,
            &RecallTraceActivationInput {
                op_id: &op_id,
                trace_id,
                new_step,
                new_outcome,
                timestamp: ts,
            },
        )
    };
    {
        let tx = conn_ab.transaction().unwrap();
        let s_batch = json!({"kind": "get_batch", "day": "2026-01-17", "keys": ["mem_ulid_1", "  "]});
        let s_get = json!({"kind": "get", "key": "canon.key"});
        call_trace_act(&tx, "trc_canon", Some(&s_batch), None, "2026-01-17T01:00:00Z").unwrap();
        call_trace_act(&tx, "trc_canon", Some(&s_get), None, "2026-01-18T01:00:00Z").unwrap();
        tx.commit().unwrap();
    }
    let before_helpful = load_activation_map(&conn_ab).unwrap().remove("canon.key").unwrap();
    assert_eq!(before_helpful.citation_days, 2);

    // Same-UTC-day `helpful` right after `get` MUST NOT be swallowed by `cited_days_mask`
    {
        let tx = conn_ab.transaction().unwrap();
        let s_exp = json!({"kind": "navigate", "mode": "expand", "start_ids": ["canon.key"], "returned": ["canon.key"]});
        let s_loc = json!({"kind": "locate", "hits": ["canon.key", ""]});
        call_trace_act(&tx, "trc_canon", Some(&s_exp), Some("helpful"), "2026-01-18T02:00:00Z").unwrap();
        tx.commit().unwrap();

        let after_helpful = load_activation_map(&conn_ab).unwrap().remove("canon.key").unwrap();
        assert_eq!(after_helpful.citation_days, 2);
        assert!(after_helpful.fast_energy > before_helpful.fast_energy + 1.40);
        assert!(after_helpful.slow_energy > before_helpful.slow_energy + 0.90);

        let tx = conn_ab.transaction().unwrap();
        call_trace_act(&tx, "trc_canon", Some(&s_loc), None, "2026-01-20T00:00:00Z").unwrap();
        call_trace_act(&tx, "trc_canon", None, Some("stale"), "2026-01-20T01:00:00Z").unwrap();
        tx.commit().unwrap();
    }
    let canon = &load_activation_map(&conn_ab).unwrap()["canon.key"];
    assert_eq!(canon.citation_days, 2);

    // Verify CRDT commutativity when same-UTC-day `get` and `helpful` replay in opposite orders
    let mut c1 = Connection::open_in_memory().unwrap();
    let mut c2 = Connection::open_in_memory().unwrap();
    configure_and_init(&c1).unwrap();
    configure_and_init(&c2).unwrap();
    let s_get_same = json!({"kind": "get", "key": "mem.same-day"});
    {
        let tx1 = c1.transaction().unwrap();
        call_trace_act(&tx1, "trc_same", Some(&s_get_same), None, "2026-01-21T05:00:00Z").unwrap();
        call_trace_act(&tx1, "trc_same", None, Some("helpful"), "2026-01-21T05:10:00Z").unwrap();
        tx1.commit().unwrap();

        let tx2 = c2.transaction().unwrap();
        call_trace_act(&tx2, "trc_same", None, Some("helpful"), "2026-01-21T05:10:00Z").unwrap();
        call_trace_act(&tx2, "trc_same", Some(&s_get_same), None, "2026-01-21T05:00:00Z").unwrap();
        tx2.commit().unwrap();
    }
    let r1 = &load_activation_map(&c1).unwrap()["mem.same-day"];
    let r2 = &load_activation_map(&c2).unwrap()["mem.same-day"];
    assert_eq!(r1.citation_days, 1);
    assert_eq!(r2.citation_days, 1);
    assert!((r1.fast_energy - r2.fast_energy).abs() < 1e-12);
    assert!((r1.slow_energy - r2.slow_energy).abs() < 1e-12);

    // Explicit `--key` (`target_keys`) feedback targets ONLY the named memory, leaving siblings untouched
    let mut c3 = Connection::open_in_memory().unwrap();
    configure_and_init(&c3).unwrap();
    let multi_loc = json!({"kind": "locate", "hits": ["mem.good", "mem.bad", "mem.bystander"]});
    {
        let tx = c3.transaction().unwrap();
        apply_activation_pulse(&tx, "mem.good", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();
        apply_activation_pulse(&tx, "mem.bad", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();
        apply_activation_pulse(&tx, "mem.bystander", "2026-01-21T01:00:00Z", None, 1.0, 0.5).unwrap();
        call_trace_act(&tx, "trc_multi", Some(&multi_loc), None, "2026-01-21T01:00:00Z").unwrap();

        let target_helpful = json!({"kind": "feedback_target", "target_keys": ["mem.good"]});
        call_trace_act(
            &tx,
            "trc_multi",
            Some(&target_helpful),
            Some("helpful"),
            "2026-01-21T01:00:00Z",
        )
        .unwrap();

        let target_stale = json!({"kind": "feedback_target", "target_keys": ["mem.bad"]});
        call_trace_act(
            &tx,
            "trc_multi",
            Some(&target_stale),
            Some("stale"),
            "2026-01-21T01:00:00Z",
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let m3 = load_activation_map(&c3).unwrap();
    assert!((m3["mem.good"].fast_energy - 2.20).abs() < 1e-9);
    assert!((m3["mem.bad"].fast_energy - 0.20).abs() < 1e-9);
    assert!((m3["mem.bystander"].fast_energy - 1.00).abs() < 1e-9);

    // Verify source-weighted upsert activation pulses (importer vs dream/reflect vs interactive)
    assert_eq!(upsert_activation_pulses("importer", "cli", &json!({})), (0.0, 0.15));
    assert_eq!(upsert_activation_pulses("system", "importer", &json!({})), (0.0, 0.15));
    assert_eq!(upsert_activation_pulses("dream", "api", &json!({})), (0.25, 0.25));
    assert_eq!(upsert_activation_pulses("reflect", "api", &json!({})), (0.25, 0.25));
    assert_eq!(upsert_activation_pulses("agent", "dream", &json!({})), (0.25, 0.25));
    assert_eq!(
        upsert_activation_pulses("agent", "api", &json!({"reflection_proposal_id": "prp_1"})),
        (0.25, 0.25)
    );
    assert_eq!(upsert_activation_pulses("agent", "api", &json!({})), (1.60, 0.25));
}

#[test]
fn locate_trace_skips_graph_rebuild_and_incremental_activation_patch_matches_full_rebuild() {
    use kernel_core::models::EdgeKind;
    use kernel_core::ops::{ActorRef, OpPayload};
    use kernel_store::Store;
    use std::sync::Arc;
    use tempfile::tempdir;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };

    // Build 2 init routers (root.a, root.b) and 2 child leaves under root.a (leaf.a, leaf.b)
    let ts_old = "2026-01-01T00:00:00Z".to_string();
    let ts_now = chrono::Utc::now().to_rfc3339();
    let mk_mem = |id: &str, key: &str, layer: &str, is_init: bool| OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: key.into(),
        layer: layer.into(),
        status: "active".into(),
        is_init,
        freshness_profile: "conceptual".into(),
        description: key.into(),
        body: format!("{} body", key),
        base_op_id: "".into(),
        causality: None,
        pattern_key: "".into(),
        component: "".into(),
        kind: "".into(),
        stage: "".into(),
        actionability: "".into(),
        recurrence_count: 1,
        last_updated_at: ts_old.clone(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![
                mk_mem("mem_root_a", "root.a", "abstract", true),
                mk_mem("mem_root_b", "root.b", "abstract", true),
                mk_mem("mem_leaf_a", "leaf.a", "detailed", false),
                mk_mem("mem_leaf_b", "leaf.b", "detailed", false),
                OpPayload::EdgeAdd {
                    src_id: "mem_root_a".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem_leaf_a".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem_root_a".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem_leaf_b".into(),
                },
            ],
        )
        .unwrap();

    // 1. A `locate` RecallTraceUpsert MUST NOT rebuild or clone MemoryGraph (exact same Arc pointer!)
    let graph_before_locate = store.graph();
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_loc_noop".into(),
                session_id: None,
                question: "find leaf".into(),
                step: Some(json!({ "kind": "locate", "query": "leaf", "hits": ["leaf.a"] })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: ts_now.clone(),
            }],
        )
        .unwrap();
    let graph_after_locate = store.graph();
    assert!(
        Arc::ptr_eq(&graph_before_locate, &graph_after_locate),
        "locate trace with no activation mutation must not rebuild MemoryGraph"
    );

    // 2. Activation pulse targeting a nonexistent key leaves MemoryGraph untouched
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![OpPayload::RecallTraceUpsert {
                trace_id: "trc_missing_key".into(),
                session_id: None,
                question: "".into(),
                step: Some(json!({ "kind": "get", "key": "ghost.missing" })),
                outcome: None,
                notes: None,
                missing_target: None,
                timestamp: ts_now.clone(),
            }],
        )
        .unwrap();
    assert!(Arc::ptr_eq(&graph_after_locate, &store.graph()));

    // 3. Boost `root.b` (init router) and `leaf.b` (child of root.a) via get + EvalCaseUpsert ->
    //    incremental patch updates activation scores & re-sorts both `init_keys` and `root.a.load_next`!
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![
                OpPayload::RecallTraceUpsert {
                    trace_id: "trc_boost".into(),
                    session_id: None,
                    question: "".into(),
                    step: Some(json!({ "kind": "get_batch", "keys": ["root.b", "leaf.b"] })),
                    outcome: Some("helpful".into()),
                    notes: None,
                    missing_target: None,
                    timestamp: ts_now.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "evc_1".into(),
                    case_id: "EVAL-1".into(),
                    suite: "default".into(),
                    case_type: "guardrail".into(),
                    status: "active".into(),
                    description: "".into(),
                    question: "q".into(),
                    active_answer_id: "ans_1".into(),
                    current_answer: json!({"answer": "a"}),
                    answer_history: json!([]),
                    evidence: json!({"source_memory_ids": ["leaf.b"]}),
                    diagnostics: json!({}),
                    tags: vec![],
                    timestamp: ts_now.clone(),
                },
            ],
        )
        .unwrap();

    let patched_graph = store.graph();
    assert!(!Arc::ptr_eq(&graph_after_locate, &patched_graph));
    assert_eq!(patched_graph.init_keys[0], "root.b");
    assert_eq!(patched_graph.nodes_by_key["root.a"].load_next[0], "leaf.b");
    assert!(patched_graph.nodes_by_key["leaf.b"].activation_score > 0.0);
    assert_eq!(patched_graph.nodes_by_key["leaf.b"].citation_days, 1);

    // Reopen Store to force full `MemoryGraph::build_from_db` and verify exact parity!
    drop(store);
    let reopened = Store::open(dir.path()).unwrap();
    let rebuilt_graph = reopened.graph();
    assert_eq!(patched_graph.init_keys, rebuilt_graph.init_keys);
    assert_eq!(
        patched_graph.nodes_by_key["root.a"].load_next,
        rebuilt_graph.nodes_by_key["root.a"].load_next
    );
    assert_eq!(
        patched_graph.nodes_by_key["leaf.b"].citation_days,
        rebuilt_graph.nodes_by_key["leaf.b"].citation_days
    );
    assert!(
        (patched_graph.nodes_by_key["leaf.b"].activation_score
            - rebuilt_graph.nodes_by_key["leaf.b"].activation_score)
            .abs()
            < 0.01
    );
}

#[test]
fn legacy_activation_row_merge_and_feedback_target_resolution_cover_empty_and_forward_paths() {
    let mut conn = Connection::open_in_memory().unwrap();
    configure_and_init(&conn).unwrap();

    // Citation pulse with invalid event timestamp is a clean no-op.
    {
        let tx = conn.transaction().unwrap();
        assert_eq!(
            apply_activation_pulse(&tx, "mem.bad_ts", "not-a-ts", Some("2026-01-01"), 1.0, 0.6)
                .unwrap(),
            None
        );
        tx.commit().unwrap();
    }

    // Explicit feedback targets take precedence; empty/absent targets fall back to trace steps.
    let steps = vec![
        json!({"kind": "get", "key": "mem.from_get"}),
        json!({"kind": "locate", "hits": ["mem.from_locate", " "]}),
        json!({"kind": "navigate", "mode": "expand", "returned": ["mem.from_expand"]}),
        json!({"kind": "feedback_target", "target_keys": ["mem.ignored_prev"]}),
    ];
    let explicit_step = json!({"kind": "feedback_target", "target_keys": [" mem.explicit ", ""]});
    let explicit_keys: Vec<String> = resolve_feedback_target_keys(&steps, Some(&explicit_step))
        .into_iter()
        .collect();
    assert_eq!(explicit_keys, vec!["mem.explicit".to_string()]);
    let fallback_keys: Vec<String> = resolve_feedback_target_keys(&steps, None)
        .into_iter()
        .collect();
    assert_eq!(
        fallback_keys,
        vec![
            "mem.from_expand".to_string(),
            "mem.from_get".to_string(),
            "mem.from_locate".to_string(),
        ]
    );

    // Empty row defaults and merging into an empty base exercises initial citation + pulse paths.
    let empty = ActivationRow::empty();
    assert_eq!(empty.citation_days, 0);
    assert!(empty.last_cited_day.is_empty());
    assert!(empty.ref_ts.is_empty());
    let cited = ActivationRow {
        citation_days: 2,
        last_cited_day: "2026-01-06".into(),
        cited_days_mask: 0b11,
        fast_energy: 1.0,
        slow_energy: 0.6,
        ref_ts: "2026-01-04T00:00:00Z".into(),
        last_touched_at: "2026-01-04T00:00:00Z".into(),
    };
    let merged_from_empty = merge_activation_rows(
        ActivationRow {
            ref_ts: String::new(),
            last_touched_at: "2026-01-08T00:00:00Z".into(),
            ..ActivationRow::empty()
        },
        ActivationRow {
            citation_days: 1,
            last_cited_day: "2026-01-05".into(),
            cited_days_mask: 1,
            fast_energy: 0.5,
            slow_energy: 0.3,
            ref_ts: String::new(),
            last_touched_at: String::new(),
        },
    );
    assert_eq!(merged_from_empty.citation_days, 1);
    assert_eq!(merged_from_empty.last_cited_day, "2026-01-05");
    assert_eq!(merged_from_empty.ref_ts, "2026-01-05T00:00:00Z");

    // Merging when `other` carries a newer citation day than `base.ref_ts` advances `base`
    // forward with exponential decay (`ev_ms >= ref_ms`) and updates `last_touched_at`.
    let base_earlier_day = ActivationRow {
        citation_days: 1,
        last_cited_day: "2026-01-05".into(),
        cited_days_mask: 1,
        fast_energy: 1.0,
        slow_energy: 0.6,
        ref_ts: "2026-01-05T00:00:00Z".into(),
        last_touched_at: "2026-01-05T00:00:00Z".into(),
    };
    let merged_forward = merge_activation_rows(base_earlier_day, cited);
    assert_eq!(merged_forward.last_cited_day, "2026-01-06");
    assert_eq!(merged_forward.ref_ts, "2026-01-06T00:00:00Z");
    assert_eq!(merged_forward.last_touched_at, "2026-01-06T00:00:00Z");
    assert_eq!(merged_forward.citation_days, 2);
    assert!(merged_forward.fast_energy > 1.0);
}
