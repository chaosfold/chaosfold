use crate::*;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn bm25_weights_align_after_unindexed_columns_and_stale_graph_never_panics() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Memory title/key match must outrank body-only match with properly aligned bm25 weights
    //    (include >= 4 background filler rows so corpus size N > 2*df and BM25 IDF is positive)
    let mut seed_ops = vec![
                OpPayload::MemoryUpsert {
                    id: "mem_body_only".into(),
                    key: "notes.generic_alpha".into(),
                    name: "generic_alpha".into(),
                    title: "Generic Alpha Notes".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Background archive".into(),
                    body: "Contains zephyrlattice once in body text only.".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    verification_status: "verified".into(),
                    last_updated_at: "2026-02-12T00:00:00Z".into(),
                    last_confirmed_at: None,
                },
                OpPayload::MemoryUpsert {
                    id: "mem_title_hit".into(),
                    key: "notes.zephyrlattice_guide".into(),
                    name: "zephyrlattice_guide".into(),
                    title: "Zephyrlattice Guide".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "Dedicated reference".into(),
                    body: "Overview document.".into(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    provenance: json!({}),
                    base_op_id: String::new(),
                    causality: None,
                    verification_status: "verified".into(),
                    last_updated_at: "2026-02-12T00:00:00Z".into(),
                    last_confirmed_at: None,
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_bm25".into(),
                    slug: "bm25-rank".into(),
                    title: "BM25 Rank".into(),
                    status: "active".into(),
                    goal: "Verify FTS5 bm25 weights".into(),
                    current_state: "Testing".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_body".into(),
                    workstream_id: "ws_bm25".into(),
                    name: "misc-appendix.md".into(),
                    description: "General notes".into(),
                    kind: "reference".into(),
                    content_md: "Mentions metricflux inside a long body paragraph with extra filler words here.".into(),
                    metadata: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_name".into(),
                    workstream_id: "ws_bm25".into(),
                    name: "metricflux-spec.md".into(),
                    description: "Overview".into(),
                    kind: "reference".into(),
                    content_md: "Short summary.".into(),
                    metadata: json!({}),
                    timestamp: "2026-02-12T00:00:00Z".into(),
                },
    ];
    for i in 0..4 {
        seed_ops.push(OpPayload::MemoryUpsert {
            id: format!("mem_bg_{i}"),
            key: format!("notes.bg_{i}"),
            name: format!("bg_{i}"),
            title: format!("Unrelated Background {i}"),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "Filler".into(),
            body: "Ordinary operational text without target token.".into(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            provenance: json!({}),
            base_op_id: String::new(),
            causality: None,
            verification_status: "verified".into(),
            last_updated_at: "2026-02-12T00:00:00Z".into(),
            last_confirmed_at: None,
        });
        seed_ops.push(OpPayload::WorkstreamAddRef {
            ref_id: format!("ref_bg_{i}"),
            workstream_id: "ws_bm25".into(),
            name: format!("bg-{i}.md"),
            description: "Filler".into(),
            kind: "reference".into(),
            content_md: "Ordinary reference text.".into(),
            metadata: json!({}),
            timestamp: "2026-02-12T00:00:00Z".into(),
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), seed_ops)
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);
    let mem_res = retriever
        .locate(LocateRequest {
            query: Some("zephyrlattice".into()),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(mem_res.hits[0].key, "notes.zephyrlattice_guide");

    let ref_res = retriever
        .locate(LocateRequest {
            query: Some("metricflux".into()),
            scopes: vec!["refs".into()],
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(ref_res.related_evidence[0].id, "ref_name");

    // 2. Stale FTS5+memories row missing from MemoryGraph snapshot must NOT panic!
    let rw = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
    rw.execute(
        "INSERT INTO memories(id, scope_id, key, name, title, layer, status, is_init, freshness_profile, description, body, last_updated_at, revision, hlc_sort)
         VALUES ('mem_stale_missing_from_graph', 'personal', 'stale.key', 'stale', 'Stale', 'detailed', 'active', 0, 'conceptual', '', 'onlystalesentinel', '2026-02-12T00:00:00Z', 'rev_stale', '00000000000000000000-0000-rep')",
        [],
    )
    .unwrap();
    rw.execute(
        "INSERT INTO memories_fts(memory_id, key_tok, title_tok, pattern_tok, aliases_tok, symbols_tok, desc_tok, body_tok)
         VALUES ('mem_stale_missing_from_graph', 'stale', 'stale', '', '', '', '', 'onlystalesentinel')",
        [],
    )
    .unwrap();
    let stale_res = retriever
        .locate(LocateRequest {
            query: Some("onlystalesentinel".into()),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert!(stale_res.hits.is_empty());
}

#[test]
fn fts_filters_scope_status_and_time_before_limit_and_reports_other_scope_matches() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 45 high-ranked active docs in `project:noise` + 45 inactive docs in `project:target`
    // would monopolize an unfiltered LIMIT 40 FTS pool.
    let mut noise_ops = Vec::new();
    for i in 0..45 {
        noise_ops.push(OpPayload::MemoryUpsert {
            id: format!("mem_noise_{i:02}"),
            key: format!("noise.quasarflux_{i:02}"),
            name: format!("quasarflux_{i:02}"),
            title: format!("Quasarflux Quasarflux Noise {i:02}"),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "quasarflux quasarflux".into(),
            body: "quasarflux quasarflux quasarflux high rank noise".into(),
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            provenance: json!({}),
            base_op_id: String::new(),
            causality: None,
            verification_status: "verified".into(),
            last_updated_at: "2026-02-10T10:00:00Z".into(),
            last_confirmed_at: None,
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("project:noise"), noise_ops)
        .unwrap();

    let mut target_ops = Vec::new();
    for i in 0..45 {
        target_ops.push(OpPayload::MemoryUpsert {
            id: format!("mem_inact_{i:02}"),
            key: format!("target.inactive_{i:02}"),
            name: format!("inactive_{i:02}"),
            title: format!("Quasarflux Deprecated {i:02}"),
            layer: "detailed".into(),
            status: "deprecated".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "quasarflux quasarflux".into(),
            body: "quasarflux deprecated entry".into(),
            pattern_key: if i == 0 { "pat.scope.shared".into() } else { String::new() },
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            provenance: json!({}),
            base_op_id: String::new(),
            causality: None,
            verification_status: "verified".into(),
            last_updated_at: "2026-02-10T10:00:00Z".into(),
            last_confirmed_at: None,
        });
    }
    target_ops.push(OpPayload::MemoryUpsert {
        id: "mem_target_old".into(),
        key: "target.quasarflux_old".into(),
        name: "quasarflux_old".into(),
        title: "Quasarflux Quasarflux Old".into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: "quasarflux".into(),
        body: "quasarflux old".into(),
        pattern_key: "pat.scope.shared".into(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        provenance: json!({}),
        base_op_id: String::new(),
        causality: None,
        verification_status: "verified".into(),
        last_updated_at: "2026-01-01T00:00:00Z".into(),
        last_confirmed_at: None,
    });
    target_ops.push(OpPayload::MemoryUpsert {
        id: "mem_target_live".into(),
        key: "target.live_doc".into(),
        name: "live_doc".into(),
        title: "Live Target Doc".into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: "single occurrence".into(),
        body: "Mentioning quasarflux once inside target scope.".into(),
        pattern_key: "pat.scope.shared".into(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        provenance: json!({}),
        base_op_id: String::new(),
        causality: None,
        verification_status: "verified".into(),
        last_updated_at: "2026-02-11".into(),
        last_confirmed_at: None,
    });
    store
        .commit_ops(ActorRef::default(), Some("project:target"), target_ops)
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);
    let res = retriever
        .locate(LocateRequest {
            query: Some("quasarflux".into()),
            scope: Some(ScopeFilter::Exact { scope_id: "project:target".into() }),
            from_ts: Some("2026-02-05T00:00:00Z".into()),
            to_ts: Some("2026-02-15T00:00:00Z".into()),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.hits.len(), 1);
    assert_eq!(res.hits[0].key, "target.live_doc");

    // Multi-term OR fallback with 0 hits in project:empty MUST still populate other_scope_matches!
    let empty_res = retriever
        .locate(LocateRequest {
            query: Some("quasarflux nonexistenttermxyz".into()),
            scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert!(empty_res.hits.is_empty());
    assert_eq!(
        empty_res.diagnostics.other_scope_matches.get("project:noise"),
        Some(&45)
    );

    // Also cover include_inactive=true in FTS query AND post-ranking exact-field filters (inactive, out-of-window, out-of-scope)
    let inact_res = retriever
        .locate(LocateRequest {
            query: Some("quasarflux".into()),
            scope: Some(ScopeFilter::Exact { scope_id: "project:target".into() }),
            include_inactive: true,
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(inact_res.hits.len(), 5);

    let pat_res = retriever
        .locate(LocateRequest {
            pattern_key: Some("pat.scope.shared".into()),
            scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
            from_ts: Some("2026-02-05T00:00:00Z".into()),
            to_ts: Some("2026-02-15T00:00:00Z".into()),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert!(pat_res.hits.is_empty());
    assert_eq!(
        pat_res.diagnostics.other_scope_matches.get("project:target"),
        Some(&1)
    );

    // Single-term query matching 0 docs in any scope exercises fts_other.is_empty() with fts_or_expr == None
    let zero_everywhere = retriever
        .locate(LocateRequest {
            query: Some("totallymissingtermzzz".into()),
            scope: Some(ScopeFilter::Exact { scope_id: "project:empty".into() }),
            limit: Some(5),
            ..Default::default()
        })
        .unwrap();
    assert!(zero_everywhere.hits.is_empty());
    assert!(zero_everywhere.diagnostics.other_scope_matches.is_empty());
}
