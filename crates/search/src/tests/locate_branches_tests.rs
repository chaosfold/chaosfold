use crate::catalog::search_eval_cases_catalog;
use crate::fts::extract_kwic_snippet;
use crate::*;
use kernel_core::models::{new_ulid, now_utc_rfc3339, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::Value;
use tempfile::tempdir;

#[test]
fn covers_all_navigate_locate_and_cross_entity_branches() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let active_id = new_ulid();
    let inactive_id = new_ulid();
    let ws_id = new_ulid();
    let ref1_id = new_ulid();
    let ref2_id = new_ulid();
    let lrn1_id = new_ulid();
    let lrn2_id = new_ulid();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::MemoryUpsert {
                    id: active_id.clone(),
                    key: "mem.alpha".into(),
                    name: "mem-alpha".into(),
                    title: "Alpha Rule".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "workflow".into(),
                    description: "Primary workflow rule".into(),
                    body: "Detailed alpha body text".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: "alpha.pattern".into(),
                    component: "core".into(),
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
                    id: inactive_id.clone(),
                    key: "mem.archived".into(),
                    name: "mem-archived".into(),
                    title: "Archived Rule".into(),
                    layer: "detailed".into(),
                    status: "archived".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Archived alpha rule".into(),
                    body: "Archived alpha body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: "alpha.pattern".into(),
                    component: "core".into(),
                    kind: "workflow".into(),
                    stage: "design".into(),
                    actionability: "advisory".into(),
                    recurrence_count: 1,
                    last_updated_at: now_utc_rfc3339(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: Value::Object(Default::default()),
                },
                OpPayload::MemorySetAdd {
                    memory_id: active_id.clone(),
                    field: MemorySetField::RelatedFiles,
                    value: "src/engine/runner.rs".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem.alpha".into(),
                    kind: EdgeKind::GovernsAsset,
                    dst_id: "dataset://s3/series".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem.alpha".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.archived".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "mem.alpha".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.alpha".into(), // cycle for visited-guard coverage
                },
                OpPayload::EdgeAdd {
                    src_id: "mem.alpha".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.dangling".into(), // dangling child for resolve_key None coverage
                },
                OpPayload::WorkstreamUpsert {
                    id: ws_id.clone(),
                    slug: "latency-v2-audit".into(),
                    title: "Latency v2 Audit".into(),
                    status: "active".into(),
                    goal: "Audit latency_v2_unique variance checks".into(),
                    current_state: "Checking alpha and latency_v2_unique".into(),
                    cautions: vec![],
                    decisions: vec!["Keep latency_v2_unique strict".into()],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: Value::Object(Default::default()),
                    repo_refs: vec![],
                    canvas_layout: Value::Object(Default::default()),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: ref1_id,
                    workstream_id: ws_id.clone(),
                    name: "ref-with-desc.md".into(),
                    description: "latency_v2_unique ref description".into(),
                    kind: "reference".into(),
                    content_md: "body alpha".into(),
                    metadata: Value::Object(Default::default()),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: ref2_id,
                    workstream_id: ws_id.clone(),
                    name: "ref-no-desc.md".into(),
                    description: String::new(),
                    kind: "reference".into(),
                    content_md: "latency_v2_unique body only snippet".into(),
                    metadata: Value::Object(Default::default()),
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::LearningCapture {
                    id: lrn1_id,
                    external_dl_id: Some("DL-20260117-001".into()),
                    timestamp: now_utc_rfc3339(),
                    source_workstream_id: Some(ws_id.clone()),
                    source_slug: "latency-v2-audit".into(),
                    source_sections: "audit".into(),
                    learning_type: "observation".into(),
                    pattern_key: "latency_v2_unique".into(),
                    summary: String::new(),
                    details: "latency_v2_unique detailed evidence".into(),
                    why_reusable: "reusable".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: lrn2_id,
                    external_dl_id: None,
                    timestamp: now_utc_rfc3339(),
                    source_workstream_id: Some(ws_id.clone()),
                    source_slug: "latency-v2-audit".into(),
                    source_sections: "audit".into(),
                    learning_type: "observation".into(),
                    pattern_key: "latency_v2_unique".into(),
                    summary: "latency_v2_unique alpha summary only".into(),
                    details: String::new(),
                    why_reusable: "reusable".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);

    // Navigate with missing start_id -> empty nodes hint
    let nav_missing = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["does.not.exist".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(nav_missing.nodes.is_empty());
    assert_eq!(nav_missing.missing_start_ids, vec!["does.not.exist"]);
    assert!(nav_missing.next_hint.contains("No matching graph nodes"));

    // Navigate with duplicate start_ids + whitespace trace_id + inactive skip
    let nav_active_only = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["mem.alpha".into(), "mem.alpha".into()],
            depth: Some(1),
            include_inactive: false,
            trace_id: Some("   ".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav_active_only.nodes.len(), 1);

    let nav_with_inactive = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["mem.alpha".into()],
            depth: Some(1),
            include_inactive: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(nav_with_inactive.nodes.len(), 2);

    // Exact metadata lookups: misses + hits + reverse suffix + empty-token query + duplicate reason dedup
    let loc_misses = retriever
        .locate(LocateRequest {
            pattern_key: Some("no.such.pattern".into()),
            file: Some("no/such/file.rs".into()),
            symbol: Some("NO_SUCH_SYM".into()),
            asset_uri: Some("dataset://none/none".into()),
            query: Some("!!!".into()),
            trace_id: Some("trc_custom".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(loc_misses.hits.is_empty());
    assert_eq!(loc_misses.trace_id, "trc_custom");

    // lower.ends_with(indexed_file) branch
    let loc_rev_suffix = retriever
        .locate(LocateRequest {
            file: Some("/abs/repo/src/engine/runner.rs".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_rev_suffix.hits[0].key, "mem.alpha");

    // Explicit individual scopes: workstreams, workstream_refs alias, learnings, memories-only (no cross-entity)
    let loc_mem_only = retriever
        .locate(LocateRequest {
            query: Some("alpha".into()),
            scopes: vec!["memories".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(!loc_mem_only.hits.is_empty());
    assert!(loc_mem_only.related_evidence.is_empty());

    // Explicit individual scopes WITH memory hits (so auto_cross == false, covering each false branch)
    let loc_alpha_ws = retriever
        .locate(LocateRequest {
            query: Some("alpha".into()),
            scopes: vec!["workstreams".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(!loc_alpha_ws.hits.is_empty());
    assert!(loc_alpha_ws.related_evidence.iter().all(|e| e.entity_type == "workstream"));

    let loc_alpha_refs = retriever
        .locate(LocateRequest {
            query: Some("alpha".into()),
            scopes: vec!["refs".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_alpha_refs.related_evidence.iter().all(|e| e.entity_type == "workstream_ref"));

    let loc_alpha_lrns = retriever
        .locate(LocateRequest {
            query: Some("alpha".into()),
            scopes: vec!["learnings".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_alpha_lrns.related_evidence.iter().all(|e| e.entity_type == "learning"));

    let loc_refs_alias = retriever
        .locate(LocateRequest {
            query: Some("latency_v2_unique".into()),
            scopes: vec!["workstream_refs".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_refs_alias.related_evidence.iter().any(|e| e.entity_type == "workstream_ref"));

    // Exact metadata lookups: pattern_key, exact file, suffix file, asset_uri, limit truncation, inactive filter
    let loc_exact = retriever
        .locate(LocateRequest {
            pattern_key: Some("alpha.pattern".into()),
            file: Some("src/engine/runner.rs".into()),
            asset_uri: Some("dataset://s3/series".into()),
            include_inactive: true,
            limit: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_exact.hits.len(), 1);
    assert_eq!(loc_exact.hits[0].key, "mem.alpha");

    let loc_suffix = retriever
        .locate(LocateRequest {
            file: Some("runner.rs".into()),
            include_inactive: false,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_suffix.hits[0].key, "mem.alpha");

    // Zero hits with no query terms -> empty zero_terms branch
    let loc_empty = retriever.locate(LocateRequest::default()).unwrap();
    assert!(loc_empty.hits.is_empty());
    assert!(loc_empty.diagnostics.hint.contains("Zero hits. Run `chaosfold navigate`"));

    // Zero hits with 0-doc term everywhere -> zero_terms branch
    let loc_none = retriever
        .locate(LocateRequest {
            query: Some("totally_missing_xyz999".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(loc_none.hits.is_empty());
    assert!(loc_none.related_evidence.is_empty());
    assert!(loc_none.diagnostics.hint.contains("Terms with 0 matching docs"));

    // 0 memory hits + automatic cross-entity fallback with multi-term OR relaxation across ws/refs/learnings
    let loc_cross_or = retriever
        .locate(LocateRequest {
            query: Some("latency_v2_unique nonexistent_extra_token".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(loc_cross_or.hits.is_empty());
    assert!(loc_cross_or.related_evidence.len() >= 4);
    assert!(loc_cross_or.diagnostics.hint.contains("cross-entity match"));

    // Both memory hits AND explicit scopes=["all"] -> combined hint branch
    let loc_combined = retriever
        .locate(LocateRequest {
            query: Some("alpha".into()),
            scopes: vec!["all".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(!loc_combined.hits.is_empty());
    assert!(!loc_combined.related_evidence.is_empty());
    assert!(loc_combined.diagnostics.hint.contains("memory hit(s) and"));

    // Explicit individual scopes: workstreams, refs, learnings
    let loc_ws = retriever
        .locate(LocateRequest {
            query: Some("latency_v2_unique".into()),
            scopes: vec!["workstreams".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_ws.related_evidence.iter().any(|e| e.entity_type == "workstream"));

    let loc_refs = retriever
        .locate(LocateRequest {
            query: Some("latency_v2_unique".into()),
            scopes: vec!["refs".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_refs.related_evidence.iter().any(|e| e.entity_type == "workstream_ref"));

    let loc_lrns = retriever
        .locate(LocateRequest {
            query: Some("latency_v2_unique".into()),
            scopes: vec!["learnings".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_lrns.related_evidence.iter().any(|e| e.entity_type == "learning"));

    // KWIC snippet helper covers primary match (with prefix/suffix), fallback match, and default truncation
    let long_body = format!("{} target_needle_xyz {}", "intro ".repeat(30), "outro ".repeat(30));
    let kwic_mid = extract_kwic_snippet(
        &long_body,
        "fallback goal",
        &["a".into(), "target_needle_xyz".into()],
        60,
    );
    assert!(kwic_mid.starts_with('…') && kwic_mid.ends_with('…'));
    assert!(kwic_mid.contains("target_needle_xyz"));
    let kwic_fb = extract_kwic_snippet(
        "no match here",
        "goal mentions fallback_hit_key clearly",
        &["fallback_hit_key".into()],
        60,
    );
    assert!(kwic_fb.contains("fallback_hit_key"));
    assert_eq!(
        extract_kwic_snippet("primary text", "fallback text", &["missing_xyz".into()], 60),
        "fallback text"
    );
    assert_eq!(
        extract_kwic_snippet("primary only", "   ", &["missing_xyz".into()], 60),
        "primary only"
    );

    // Two matching eval cases ensure search_eval_cases_catalog comparator sorts by score descending
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                OpPayload::EvalCaseUpsert {
                    id: "evl_sort_1".into(),
                    case_id: "eval-sort-one".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "active".into(),
                    description: "First eval case".into(),
                    question: "How does worktree sorting work?".into(),
                    active_answer_id: "a1".into(),
                    current_answer: serde_json::json!({ "answer": "Use worktree" }),
                    answer_history: serde_json::json!([]),
                    evidence: serde_json::json!({}),
                    diagnostics: serde_json::json!({}),
                    tags: vec!["sort".into()],
                    timestamp: now_utc_rfc3339(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "evl_sort_2".into(),
                    case_id: "eval-sort-two".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "active".into(),
                    description: "Second eval case with standalone worktree".into(),
                    question: "How does standalone worktree sorting work?".into(),
                    active_answer_id: "a2".into(),
                    current_answer: serde_json::json!({ "answer": "Use standalone worktree" }),
                    answer_history: serde_json::json!([]),
                    evidence: serde_json::json!({}),
                    diagnostics: serde_json::json!({}),
                    tags: vec!["sort".into()],
                    timestamp: now_utc_rfc3339(),
                },
            ],
        )
        .unwrap();
    let eval_hits = search_eval_cases_catalog(
        &store,
        &["standalone".into(), "worktree".into()],
        &ScopeFilter::All,
        (None, None),
        5,
    )
    .unwrap();
    assert_eq!(eval_hits.len(), 2);
    assert_eq!(eval_hits[0].title, "eval-sort-two");
}

#[test]
fn p1_07_and_p2_04_cross_entity_date_pushdown_and_deterministic_fts_ties() {
    use kernel_core::ops::OpPayload;

    // 1. P1-07: 35 Jan 1 workstreams match "latency" in high-weight title; 1 Jan 2 workstream
    //    matches "latency" only in low-weight current_state. Date window >= 2026-01-02 MUST find it!
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let mut ops = Vec::new();
    for i in 0..35usize {
        ops.push(OpPayload::WorkstreamUpsert {
            id: format!("ws_jan1_{:02}", i),
            slug: format!("latency-jan1-{:02}", i),
            title: format!("Latency alert {:02}", i),
            status: "active".into(),
            goal: "Track latency".into(),
            current_state: "Initial state".into(),
            cautions: Vec::new(),
            decisions: Vec::new(),
            blockers: Vec::new(),
            open_questions: Vec::new(),
            next_steps: Vec::new(),
            touched_files: Vec::new(),
            provenance: serde_json::json!({}),
            repo_refs: Vec::new(),
            canvas_layout: serde_json::json!({}),
            timestamp: "2026-01-01T10:00:00Z".into(),
        });
    }
    ops.push(OpPayload::WorkstreamUpsert {
        id: "ws_jan2_target".into(),
        slug: "jan2-check".into(),
        title: "Routine check".into(),
        status: "active".into(),
        goal: "Daily".into(),
        current_state: "Observed latency spike on edge proxy".into(),
        cautions: Vec::new(),
        decisions: Vec::new(),
        blockers: Vec::new(),
        open_questions: Vec::new(),
        next_steps: Vec::new(),
        touched_files: Vec::new(),
        provenance: serde_json::json!({}),
        repo_refs: Vec::new(),
        canvas_layout: serde_json::json!({}),
        timestamp: "2026-01-02T10:00:00Z".into(),
    });
    store.commit_ops(ActorRef::default(), Some("personal"), ops).unwrap();

    let resp = WhiteBoxRetriever::new(&store)
        .locate(LocateRequest {
            query: Some("latency".into()),
            scopes: vec!["workstreams".into()],
            scope: Some(ScopeFilter::All),
            from_ts: Some("2026-01-02T00:00:00Z".into()),
            limit: Some(10),
            ..Default::default()
        })
        .unwrap();
    let ws_ids: Vec<&str> = resp
        .related_evidence
        .iter()
        .filter(|h| h.entity_type == "workstream")
        .map(|h| h.id.as_str())
        .collect();
    assert_eq!(
        ws_ids,
        vec!["ws_jan2_target"],
        "date predicate must filter before SQL LIMIT so Jan 2 workstream is never crowded out"
    );

    // 2. P2-04: 7 equal-rank FTS workstreams inserted in forward vs reversed order with limit=6
    //    MUST return identical deterministic IDs ordered by w.id ASC!
    let make_tie_ops = |ids: &[&str]| -> Vec<OpPayload> {
        ids.iter()
            .map(|&id| OpPayload::WorkstreamUpsert {
                id: id.into(),
                slug: format!("slug-{}", id),
                title: "Identical tiebreaker token".into(),
                status: "active".into(),
                goal: "Tie".into(),
                current_state: "Equal".into(),
                cautions: Vec::new(),
                decisions: Vec::new(),
                blockers: Vec::new(),
                open_questions: Vec::new(),
                next_steps: Vec::new(),
                touched_files: Vec::new(),
                provenance: serde_json::json!({}),
                repo_refs: Vec::new(),
                canvas_layout: serde_json::json!({}),
                timestamp: "2026-02-01T10:00:00Z".into(),
            })
            .collect()
    };
    let fwd = ["ws_t1", "ws_t2", "ws_t3", "ws_t4", "ws_t5", "ws_t6", "ws_t7"];
    let rev = ["ws_t7", "ws_t6", "ws_t5", "ws_t4", "ws_t3", "ws_t2", "ws_t1"];
    let d1 = tempdir().unwrap();
    let d2 = tempdir().unwrap();
    let s1 = Store::open(d1.path()).unwrap();
    let s2 = Store::open(d2.path()).unwrap();
    s1.commit_ops(ActorRef::default(), Some("personal"), make_tie_ops(&fwd)).unwrap();
    s2.commit_ops(ActorRef::default(), Some("personal"), make_tie_ops(&rev)).unwrap();

    let r1: Vec<String> = s1
        .open_search_session()
        .unwrap()
        .search_workstreams_fts("\"tiebreaker\"", "\"tiebreaker\"", &ScopeFilter::All, (None, None), 6)
        .unwrap()
        .into_iter()
        .map(|w| w.id)
        .collect();
    let r2: Vec<String> = s2
        .open_search_session()
        .unwrap()
        .search_workstreams_fts("\"tiebreaker\"", "\"tiebreaker\"", &ScopeFilter::All, (None, None), 6)
        .unwrap()
        .into_iter()
        .map(|w| w.id)
        .collect();
    assert_eq!(r1, vec!["ws_t1", "ws_t2", "ws_t3", "ws_t4", "ws_t5", "ws_t6"]);
    assert_eq!(r1, r2, "FTS ties must remain identical across rebuild/insertion orders");

    // 3. NEW-P2-02 & NEW-P2-04: 7 equal-rank workstreams and 7 equal-score assets with INCREASING
    //    timestamps & IDs capped at 6 MUST keep the newest item (#7) before truncation, and
    //    windowed asset search pushes scope + timestamp predicates into SQLite!
    let d3 = tempdir().unwrap();
    let s3 = Store::open(d3.path()).unwrap();
    let mut ts_ops = Vec::new();
    for i in 1..=7usize {
        ts_ops.push(OpPayload::WorkstreamUpsert {
            id: format!("ws_recency_{:02}", i),
            slug: format!("recency-{:02}", i),
            title: "Uniform recency benchmark".into(),
            status: "active".into(),
            goal: "Bench".into(),
            current_state: "Steady".into(),
            cautions: Vec::new(),
            decisions: Vec::new(),
            blockers: Vec::new(),
            open_questions: Vec::new(),
            next_steps: Vec::new(),
            touched_files: Vec::new(),
            provenance: serde_json::json!({}),
            repo_refs: Vec::new(),
            canvas_layout: serde_json::json!({}),
            timestamp: format!("2026-03-0{}T10:00:00Z", i),
        });
        ts_ops.push(OpPayload::AssetUpsert {
            id: format!("ast_recency_{:02}", i),
            uri: format!("s3://demo-lab/recency_{:02}.csv", i),
            title: format!("Recency Dataset {:02}", i),
            description: "Uniform recency benchmark".into(),
            kind: "csv".into(),
            storage_mode: "external_ref".into(),
            source_url: format!("s3://demo-lab/recency_{:02}.csv", i),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 128,
            object_count: 1,
            etag: String::new(),
            schema: "{}".into(),
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            provenance: serde_json::json!({}),
            verification_status: "verified".into(),
            timestamp: format!("2026-03-0{}T10:00:00Z", i),
        });
    }
    s3.commit_ops(ActorRef::default(), Some("personal"), ts_ops).unwrap();

    let ws_top6: Vec<String> = s3
        .open_search_session()
        .unwrap()
        .search_workstreams_fts("\"recency\"", "\"recency\"", &ScopeFilter::All, (None, None), 6)
        .unwrap()
        .into_iter()
        .map(|w| w.id)
        .collect();
    assert_eq!(
        ws_top6,
        vec![
            "ws_recency_07",
            "ws_recency_06",
            "ws_recency_05",
            "ws_recency_04",
            "ws_recency_03",
            "ws_recency_02"
        ],
        "NEW-P2-02: newest equal-rank workstream #7 must NOT be discarded before LIMIT 6"
    );

    let asset_resp = WhiteBoxRetriever::new(&s3)
        .locate(LocateRequest {
            query: Some("recency".into()),
            scopes: vec!["assets".into()],
            scope: Some(ScopeFilter::All),
            limit: Some(6),
            ..Default::default()
        })
        .unwrap();
    let asset_ids: Vec<&str> = asset_resp
        .related_evidence
        .iter()
        .filter(|h| h.entity_type == "asset")
        .map(|h| h.id.as_str())
        .collect();
    assert_eq!(
        asset_ids[0], "s3://demo-lab/recency_07.csv",
        "NEW-P2-02: newest equal-score asset #7 must rank first before truncation"
    );
    assert!(!asset_ids.contains(&"s3://demo-lab/recency_01.csv"));

    // Windowed SQL pushdown returns ONLY the matching day's candidate without loading all rows,
    // and honors exclusive `to_ts` upper bound + date-only noon normalization (R2-NEW-P1-04)!
    let win_cands = s3
        .list_asset_search_candidates(
            &ScopeFilter::All,
            Some("2026-03-06T00:00:00Z"),
            Some("2026-03-07T00:00:00Z"),
            None,
        )
        .unwrap();
    assert_eq!(win_cands.len(), 1);
    assert_eq!(win_cands[0].uri, "s3://demo-lab/recency_06.csv");

    // R2-NEW-P1-04: 30 equal-score assets at the exact excluded endpoint `2026-03-11T00:00:00Z`
    // MUST NOT displace an interior asset or a date-only `2026-03-10` asset in `[2026-03-10T00:00:00Z, 2026-03-11T00:00:00Z)`!
    let mut bound_ops = Vec::new();
    for i in 0..30usize {
        bound_ops.push(OpPayload::AssetUpsert {
            id: format!("ast_end_{:02}", i),
            uri: format!("s3://demo-lab/end_{:02}.csv", i),
            title: format!("Endpoint Asset {:02}", i),
            description: "Window boundary marker".into(),
            kind: "csv".into(),
            storage_mode: "external_ref".into(),
            source_url: format!("s3://demo-lab/end_{:02}.csv", i),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 16,
            object_count: 1,
            etag: String::new(),
            schema: "{}".into(),
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            provenance: serde_json::json!({}),
            verification_status: "verified".into(),
            timestamp: "2026-03-11T00:00:00Z".into(),
        });
    }
    for (id, uri, ts) in [
        ("ast_inner", "s3://demo-lab/inner.csv", "2026-03-10T08:00:00Z"),
        ("ast_date_only", "s3://demo-lab/date_only.csv", "2026-03-10"),
    ] {
        bound_ops.push(OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: id.into(),
            description: "Window boundary marker".into(),
            kind: "csv".into(),
            storage_mode: "external_ref".into(),
            source_url: uri.into(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "text/csv".into(),
            byte_size: 16,
            object_count: 1,
            etag: String::new(),
            schema: "{}".into(),
            descriptor: Default::default(),
            current_version: "v1".into(),
            tags: Vec::new(),
            derived_from: Vec::new(),
            provenance: serde_json::json!({}),
            verification_status: "verified".into(),
            timestamp: ts.into(),
        });
    }
    s3.commit_ops(ActorRef::default(), Some("personal"), bound_ops).unwrap();
    let b_resp = WhiteBoxRetriever::new(&s3)
        .locate(LocateRequest {
            query: Some("marker".into()),
            scopes: vec!["assets".into()],
            scope: Some(ScopeFilter::All),
            from_ts: Some("2026-03-10T00:00:00Z".into()),
            to_ts: Some("2026-03-11T00:00:00Z".into()),
            limit: Some(10),
            ..Default::default()
        })
        .unwrap();
    let b_uris: Vec<&str> = b_resp
        .related_evidence
        .iter()
        .filter(|h| h.entity_type == "asset")
        .map(|h| h.id.as_str())
        .collect();
    assert_eq!(b_uris.len(), 2, "R2-NEW-P1-04: must return both interior and date-only asset, got {:?}", b_uris);
    assert!(b_uris.contains(&"s3://demo-lab/inner.csv"));
    assert!(b_uris.contains(&"s3://demo-lab/date_only.csv"));
}

#[test]
fn locate_other_scope_hint_recommends_project_scope_all_flag() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:github.com/demo-lab/demo-beta"),
            vec![OpPayload::MemoryUpsert {
                id: new_ulid(),
                key: "beta.only".into(),
                name: "beta-only".into(),
                title: "Beta Only".into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "evergreen".into(),
                description: "Exclusive beta_only_token_88 note".into(),
                body: "Details for beta_only_token_88".into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: "beta.only".into(),
                component: "core".into(),
                kind: "workflow".into(),
                stage: "design".into(),
                actionability: "advisory".into(),
                recurrence_count: 1,
                last_updated_at: "2026-03-10T09:10:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: Value::Object(Default::default()),
            }],
        )
        .unwrap();

    let other_hint = WhiteBoxRetriever::new(&store)
        .locate(LocateRequest {
            query: Some("beta_only_token_88".into()),
            scope: Some(ScopeFilter::Exact {
                scope_id: "project:github.com/demo-lab/demo-alpha".into(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(
        other_hint.diagnostics.hint.contains("--project-scope all"),
        "expected `--project-scope all` in hint, got: {}",
        other_hint.diagnostics.hint
    );
}

#[test]
fn s2_17_locate_propagates_fts_and_catalog_database_errors() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let retriever = WhiteBoxRetriever::new(&store);

    // Baseline all-scope locate succeeds cleanly with SearchReadSession dropped before catalog reads
    let ok = retriever
        .locate(LocateRequest {
            query: Some("demo".into()),
            scopes: vec!["all".into(), "transcripts".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(ok.hits.is_empty());

    // Drop each backing table in index.db one by one and confirm locate fails closed (never silent empty)
    let index_db = dir.path().join("cache").join("index.db");
    for (scope, drop_sql) in [
        ("workstreams", "DROP TABLE workstreams_fts"),
        ("refs", "DROP TABLE workstream_refs_fts"),
        ("learnings", "DROP TABLE learnings_fts"),
        ("transcripts", "DROP TABLE transcript_turns_fts"),
        ("todos", "DROP TABLE todos"),
        ("assets", "DROP TABLE assets"),
        ("views", "DROP TABLE recipes"),
        ("evals", "DROP TABLE eval_cases"),
    ] {
        let sub_dir = tempdir().unwrap();
        let sub_store = Store::open(sub_dir.path()).unwrap();
        let sub_db = sub_dir.path().join("cache").join("index.db");
        let conn = rusqlite::Connection::open(&sub_db).unwrap();
        conn.execute(drop_sql, []).unwrap();
        drop(conn);

        let err = WhiteBoxRetriever::new(&sub_store)
            .locate(LocateRequest {
                query: Some("demo".into()),
                scopes: vec![scope.into()],
                ..Default::default()
            })
            .expect_err(&format!("locate(scope={scope}) must propagate DB error after `{drop_sql}`"));
        assert!(
            !err.to_string().is_empty(),
            "expected non-empty error for scope={scope}"
        );
    }
    assert!(index_db.exists());
}

#[test]
fn wave_c_locate_explicit_scopes_never_auto_cross_leak() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef {
        kind: "test".into(),
        client: "wave-c".into(),
        session_id: None,
    };
    store
        .commit_ops(
            actor,
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_wave_c_cross".into(),
                    slug: "wave-c-cross".into(),
                    title: "Demo Lab Cross Token".into(),
                    goal: "Inspect p99_ms crossonly_needle_991 telemetry".into(),
                    status: "active".into(),
                    current_state: String::new(),
                    decisions: vec![],
                    blockers: vec![],
                    next_steps: vec![],
                    open_questions: vec![],
                    touched_files: vec![],
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    cautions: vec![],
                    provenance: serde_json::json!({}),
                    timestamp: "2026-01-01T00:00:00Z".into(),
                },
                OpPayload::LearningCapture {
                    id: "lrn_wave_c_cross".into(),
                    external_dl_id: None,
                    timestamp: "2026-01-01T00:00:01Z".into(),
                    source_workstream_id: None,
                    source_slug: "wave-c-cross".into(),
                    source_sections: "audit".into(),
                    learning_type: "discovery".into(),
                    pattern_key: "crossonly_needle_991".into(),
                    summary: "crossonly_needle_991 learning observation".into(),
                    details: "crossonly_needle_991 learning details".into(),
                    why_reusable: "reusable".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::TodoUpsert {
                    id: "tod_wave_c_cross".into(),
                    workstream_id: None,
                    title: "Fix crossonly_needle_991 budget".into(),
                    description: String::new(),
                    status: "inbox".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-01T00:00:02Z".into(),
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);

    // Explicit `scopes: ["memories"]` with 0 memory hits MUST NOT auto-cross leak other entities.
    let mem_only = retriever
        .locate(LocateRequest {
            query: Some("crossonly_needle_991".into()),
            scopes: vec!["memories".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(mem_only.hits.is_empty());
    assert!(
        mem_only.related_evidence.is_empty(),
        "explicit memories-only locate must not leak cross-entity hits: {:?}",
        mem_only.related_evidence
    );

    // Explicit `scopes: ["workstreams"]` with 0 memory hits MUST return ONLY workstreams.
    let ws_only = retriever
        .locate(LocateRequest {
            query: Some("crossonly_needle_991".into()),
            scopes: vec!["workstreams".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(ws_only.hits.is_empty());
    assert_eq!(ws_only.related_evidence.len(), 1);
    assert_eq!(ws_only.related_evidence[0].entity_type, "workstream");

    // Unscoped default (`scopes: []`) with 0 memory hits MUST still auto-cross across entities.
    let default_auto = retriever
        .locate(LocateRequest {
            query: Some("crossonly_needle_991".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(default_auto.hits.is_empty());
    assert_eq!(default_auto.related_evidence.len(), 3);
}
