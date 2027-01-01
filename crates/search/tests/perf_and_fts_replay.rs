use kernel_core::models::{EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::{build_scope_filter, ScopeFilter, ScopeMode};
use kernel_search::{LocateRequest, NavigateRequest, Retriever, WhiteBoxRetriever};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;

fn seed_mem(
    id: &str,
    key: &str,
    title: &str,
    desc: &str,
    body: &str,
    status: &str,
    is_init: bool,
) -> OpPayload {
    OpPayload::MemoryUpsert {
        id: id.into(),
        key: key.into(),
        name: key.into(),
        title: title.into(),
        layer: if is_init { "abstract" } else { "detailed" }.into(),
        status: status.into(),
        is_init,
        freshness_profile: "conceptual".into(),
        description: desc.into(),
        body: body.into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: "telemetry".into(),
        kind: "rule".into(),
        stage: String::new(),
        actionability: "high".into(),
        recurrence_count: 1,
        last_updated_at: "2026-01-15T00:00:00Z".into(),
        last_confirmed_at: Some("2026-01-15T00:00:00Z".into()),
        verification_status: "verified".into(),
        provenance: json!({}),
    }
}

#[test]
fn l1_semantic_fts_replay_parity_survives_compaction_tail_wal_and_cache_wipe() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    // Seed multilingual (English + CJK + slash path + alias), multi-scope, and inactive memories
    store
        .commit_ops(
            actor.clone(),
            Some("project:demo-lab"),
            vec![
                seed_mem(
                    "mem_root",
                    "demo-lab.root",
                    "Demo Lab Root",
                    "Reliability handbook index",
                    "Root entry for demo-lab.",
                    "active",
                    true,
                ),
                seed_mem(
                    "mem_slo",
                    "demo-lab.slo-policy",
                    "Service Metrics Latency SLO",
                    "Keep service_metrics p99_ms below 250ms",
                    "Deploy guard: service_metrics/api-v2 must keep p99_ms under 250ms.",
                    "active",
                    false,
                ),
                seed_mem(
                    "mem_cjk",
                    "demo-lab.cjk-runbook",
                    "分散キャッシュ 検索索引",
                    "データベース 回帰検証",
                    "分散キャッシュの検索索引をキャッシュ再構築後に検証する。",
                    "active",
                    false,
                ),
                seed_mem(
                    "mem_retired",
                    "demo-lab.retired-rule",
                    "Legacy Latency Rule",
                    "Old retired p99_ms note",
                    "Deprecated service_metrics legacy threshold 999ms.",
                    "archived",
                    false,
                ),
                OpPayload::EdgeAdd {
                    src_id: "mem_root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem_slo".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_slo".into(),
                    field: MemorySetField::Aliases,
                    value: "canary-slo-token-88".into(),
                },
            ],
        )
        .unwrap();

    // Separate scope memory to verify scope isolation survives rebuild
    store
        .commit_ops(
            actor.clone(),
            Some("project:other-lab"),
            vec![seed_mem(
                "mem_other",
                "other-lab.slo-policy",
                "Other Lab SLO",
                "Isolated other project service_metrics rule",
                "service_metrics p99_ms budget for other-lab only.",
                "active",
                true,
            )],
        )
        .unwrap();

    // Compact into snapshot, then add an unsealed WAL tail memory
    store.compact_local(30, false).unwrap();
    store
        .commit_ops(
            actor,
            Some("project:demo-lab"),
            vec![seed_mem(
                "mem_tail",
                "demo-lab.tail-canary",
                "Tail WAL Canary",
                "Unsealed tail token wal_tail_canary_91",
                "Verify wal_tail_canary_91 is indexed identically after cache wipe.",
                "active",
                false,
            )],
        )
        .unwrap();

    let run_queries = |s: &Store| -> Vec<Vec<String>> {
        let ret = WhiteBoxRetriever::new(s);
        let demo_scope = build_scope_filter("project:demo-lab", ScopeMode::Layered, None);
        let cases: Vec<(&str, ScopeFilter)> = vec![
            ("service_metrics p99_ms", demo_scope.clone()),
            ("canary-slo-token-88", demo_scope.clone()),
            ("検索索引", demo_scope.clone()),
            ("service_metrics/api-v2", demo_scope.clone()),
            ("wal_tail_canary_91", demo_scope.clone()),
            ("service_metrics", ScopeFilter::All),
        ];
        cases
            .into_iter()
            .map(|(q, sc)| {
                let r = ret
                    .locate(LocateRequest {
                        query: Some(q.into()),
                        limit: Some(10),
                        scope: Some(sc),
                        ..Default::default()
                    })
                    .unwrap();
                r.hits.into_iter().map(|h| h.key).collect()
            })
            .collect()
    };

    let before = run_queries(&store);
    assert_eq!(before[0], vec!["demo-lab.slo-policy"]); // inactive retired excluded + other-lab isolated
    assert_eq!(before[1], vec!["demo-lab.slo-policy"]); // alias match
    assert_eq!(before[2], vec!["demo-lab.cjk-runbook"]); // CJK match
    assert_eq!(before[3], vec!["demo-lab.slo-policy"]); // slash path token
    assert_eq!(before[4], vec!["demo-lab.tail-canary"]); // unsealed WAL tail
    assert_eq!(before[5].len(), 2); // ScopeFilter::All sees both demo-lab & other-lab, still hides archived

    // Wipe cache/index.db completely and reopen from snapshot + tail WAL
    drop(store);
    fs::remove_file(dir.path().join("cache/index.db")).unwrap();

    let rebuilt = Store::open(dir.path()).unwrap();
    let doc = rebuilt.doctor_verify().unwrap();
    assert!(doc.ok, "doctor parity failed: {:?}", doc);
    let after = run_queries(&rebuilt);
    assert_eq!(before, after, "semantic FTS retrieval drifted after cache-wipe rebuild");

    // Verify navigate parity too
    let nav = WhiteBoxRetriever::new(&rebuilt)
        .navigate(NavigateRequest {
            scope: Some(build_scope_filter("project:demo-lab", ScopeMode::Layered, None)),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav.nodes.len(), 1);
    assert_eq!(nav.nodes[0].key, "demo-lab.root");
}

#[test]
fn l1_scale_locate_preserves_zero_graph_rebuild_at_1500_notes() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    let mut ops = Vec::with_capacity(1501);
    ops.push(seed_mem(
        "mem_scale_root",
        "demo-scale.root",
        "Scale Root",
        "Root router",
        "Scale test root",
        "active",
        true,
    ));
    for i in 0..1500 {
        let extra = if i == 777 {
            "Unique token needle_l1_scale_777 p99_ms budget."
        } else {
            "Routine service_metrics telemetry runbook entry."
        };
        ops.push(seed_mem(
            &format!("mem_s_{:04}", i),
            &format!("demo-scale.note_{:04}", i),
            &format!("Note {:04}", i),
            "Synthetic telemetry note",
            extra,
            "active",
            false,
        ));
    }
    store.commit_ops(actor, Some("project:demo-lab"), ops).unwrap();

    let before_metrics = store.metrics_snapshot();
    let graph_before = store.graph();
    let ret = WhiteBoxRetriever::new(&store);
    for _ in 0..5 {
        let resp = ret
            .locate(LocateRequest {
                query: Some("needle_l1_scale_777".into()),
                limit: Some(1),
                scope: Some(ScopeFilter::All),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(resp.hits.len(), 1);
        assert_eq!(resp.hits[0].key, "demo-scale.note_0777");
    }
    assert_eq!(store.metrics_snapshot(), before_metrics);
    assert!(Arc::ptr_eq(&graph_before, &store.graph()));
}

#[test]
fn p1_07_locate_redacts_private_tags_and_secrets_before_persisting_trace_terms() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef::default();

    store
        .commit_ops(
            actor,
            Some("project:demo-lab"),
            vec![seed_mem(
                "mem_trace_sec",
                "demo-lab.deploy-guide",
                "Deploy Guide",
                "Service deploy checklist",
                "Deploy service_metrics after verifying p99_ms budget.",
                "active",
                false,
            )],
        )
        .unwrap();

    let secret_tok = format!("{}1234567890abcdef1234567890abcdef1234", "ghp_");
    let query = format!(
        "deploy <private>ultra_private_canary</private> {} service_metrics",
        secret_tok
    );
    let resp = WhiteBoxRetriever::new(&store)
        .locate(LocateRequest {
            query: Some(query),
            limit: Some(5),
            scope: Some(ScopeFilter::All),
            ..Default::default()
        })
        .unwrap();

    // Routine read-only locate must not pollute Control Plane recall_traces or WAL.
    assert!(store.list_recall_traces(10).unwrap().is_empty());

    let traces = store
        .list_diagnostic_recall_traces(10, &ScopeFilter::All)
        .unwrap();
    let trace = traces
        .into_iter()
        .find(|t| t.trace_id == resp.trace_id)
        .expect("locate diagnostic trace recorded locally");
    let serialized = serde_json::to_string(&trace).unwrap();
    assert!(
        !serialized.contains("ultra_private_canary"),
        "private tag token leaked into persisted recall trace: {}",
        serialized
    );
    assert!(
        !serialized.contains(&secret_tok),
        "secret leaked into persisted recall trace: {}",
        serialized
    );
    let step = trace.steps.first().expect("locate step recorded");
    let terms: Vec<&str> = step["parsed_terms"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(terms.contains(&"deploy"));
    assert!(terms.contains(&"service_metrics"));
    assert!(!terms.contains(&"ultra_private_canary"));
    assert!(!terms.contains(&"private"));
    let tdf = step["term_doc_freq"].as_object().unwrap();
    assert!(tdf.contains_key("deploy"));
    assert!(!tdf.contains_key("ultra_private_canary"));
    assert!(!tdf.keys().any(|k| k.contains("ghp_")));
}
