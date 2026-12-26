use crate::*;
use kernel_core::models::{new_ulid, now_utc_rfc3339, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::Value;
use tempfile::tempdir;

#[test]
fn graph_first_navigate_and_multilingual_locate_with_diagnostics() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let root_id = new_ulid();
    let child_id = new_ulid();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: root_id.clone(),
                    key: "telemetry.root".into(),
                    name: "telemetry-root".into(),
                    title: "Telemetry Service Entry".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Top-level entry for analytics and time-series workflows".into(),
                    body: "Navigate children for specific data and strategy rules.".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: "telemetry.entry".into(),
                    component: "telemetry".into(),
                    kind: "workflow".into(),
                    stage: "design".into(),
                    actionability: "advisory".into(),
                    recurrence_count: 1,
                    last_updated_at: now_utc_rfc3339(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: Value::Object(Default::default()),
                },
                OpPayload::MemoryUpsert {
                    id: child_id.clone(),
                    key: "analytics.demo-series".into(),
                    name: "analytics-demo-series".into(),
                    title: "1m Time-Series Source".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Use MetricsApi window_v2 for SVC.1001 and 1m spans".into(),
                    body: "Distributed query using 分散キャッシュ and 索引 lookup with concurrent locking.".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: "analytics.demo.series".into(),
                    component: "analytics".into(),
                    kind: "workflow".into(),
                    stage: "implementation".into(),
                    actionability: "required".into(),
                    recurrence_count: 1,
                    last_updated_at: now_utc_rfc3339(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: Value::Object(Default::default()),
                },
                OpPayload::MemorySetAdd {
                    memory_id: child_id.clone(),
                    field: MemorySetField::RelatedSymbols,
                    value: "SVC.1001".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: child_id.clone(),
                    field: MemorySetField::Aliases,
                    value: "分散キャッシュ索引".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "telemetry.root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "analytics.demo-series".into(),
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);

    // 1. Graph-first init_set navigate (depth=0)
    let nav0 = retriever.navigate(NavigateRequest::default()).unwrap();
    assert_eq!(nav0.nodes.len(), 1);
    assert_eq!(nav0.nodes[0].key, "telemetry.root");
    assert_eq!(nav0.nodes[0].load_next, vec!["analytics.demo-series"]);

    // 2. Selective expand (depth=1)
    let nav1 = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["telemetry.root".into()],
            depth: Some(1),
            trace_id: Some(nav0.trace_id.clone()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav1.nodes.len(), 2);

    // 3. Unicode CJK bigram search ("索引" + "分散")
    let loc_cjk = retriever
        .locate(LocateRequest {
            query: Some("索引 分散".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(!loc_cjk.hits.is_empty());
    assert_eq!(loc_cjk.hits[0].key, "analytics.demo-series");
    assert_eq!(loc_cjk.hits[0].parents, vec!["telemetry.root"]);

    // 4. White-box diagnostics when one term has 0 docs -> relaxed fallback + exact term_doc_freq
    let loc_diag = retriever
        .locate(LocateRequest {
            query: Some("nonexistentterm lock".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_diag.diagnostics.term_doc_freq.get("nonexistentterm"), Some(&0));
    assert_eq!(loc_diag.diagnostics.term_doc_freq.get("lock"), Some(&1));
    assert!(loc_diag.diagnostics.fallback_used);
    assert_eq!(loc_diag.hits[0].key, "analytics.demo-series");

    // 5. Exact symbol lookup
    let loc_sym = retriever
        .locate(LocateRequest {
            symbol: Some("SVC.1001".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_sym.hits[0].key, "analytics.demo-series");
}
