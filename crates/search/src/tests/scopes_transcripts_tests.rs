use crate::*;
use kernel_core::models::now_utc_rfc3339;
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;
use tempfile::tempdir;

#[test]
fn scoped_navigation_and_cross_scope_zero_hit_hint() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = now_utc_rfc3339();
    for (id, scope, key, desc) in [
        ("m_pers", "personal", "personal.rule", "Global personal proxy rule"),
        ("m_pa", "project:alpha", "alpha.secret", "Alpha unique_alpha_token_42 rule"),
        ("m_pb", "project:beta", "beta.rule", "Beta specific beta_only_token"),
    ] {
        store
            .commit_ops(
                ActorRef::default(),
                Some(scope),
                vec![OpPayload::MemoryUpsert {
                    id: id.into(),
                    key: key.into(),
                    name: key.into(),
                    title: key.into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: desc.into(),
                    body: desc.into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "rule".into(),
                    stage: String::new(),
                    actionability: "high".into(),
                    recurrence_count: 1,
                    last_updated_at: now.clone(),
                    last_confirmed_at: Some(now.clone()),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
    }
    let retriever = WhiteBoxRetriever::new(&store);
    let beta_layered = ScopeFilter::Layered {
        project: "project:beta".into(),
    };

    // Layered navigate in project:beta sees personal + project:beta, NEVER project:alpha
    let nav = retriever
        .navigate(NavigateRequest {
            scope: Some(beta_layered.clone()),
            ..Default::default()
        })
        .unwrap();
    let keys: Vec<&str> = nav.nodes.iter().map(|n| n.key.as_str()).collect();
    assert!(keys.contains(&"personal.rule"));
    assert!(keys.contains(&"beta.rule"));
    assert!(!keys.contains(&"alpha.secret"));

    // Explicit start_id from out-of-scope project:alpha is filtered out
    let nav_oob = retriever
        .navigate(NavigateRequest {
            start_ids: vec!["alpha.secret".into()],
            scope: Some(beta_layered.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(nav_oob.nodes.is_empty());

    // Locate alpha token while scoped to project:beta -> 0 hits + cross-scope count hint!
    let loc_hint = retriever
        .locate(LocateRequest {
            query: Some("unique_alpha_token_42".into()),
            scope: Some(beta_layered.clone()),
            ..Default::default()
        })
        .unwrap();
    assert!(loc_hint.hits.is_empty());
    assert_eq!(
        loc_hint.diagnostics.other_scope_matches.get("project:alpha"),
        Some(&1)
    );
    assert!(loc_hint.diagnostics.hint.contains("project:alpha"));

    // Locate with ScopeFilter::All finds alpha.secret cleanly and clears other_scope_matches
    let loc_all = retriever
        .locate(LocateRequest {
            query: Some("unique_alpha_token_42".into()),
            scope: Some(ScopeFilter::All),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_all.hits.len(), 1);
    assert_eq!(loc_all.hits[0].scope_id, "project:alpha");
    assert!(loc_all.diagnostics.other_scope_matches.is_empty());

    // Limit cap respected when multiple in-scope matches exist
    let loc_lim = retriever
        .locate(LocateRequest {
            query: Some("rule".into()),
            limit: Some(1),
            scope: Some(beta_layered),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_lim.hits.len(), 1);
    assert!(loc_lim.diagnostics.other_scope_matches.is_empty());
}

#[test]
fn cold_transcripts_are_strictly_isolated_unless_explicitly_opted_in() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let tpath = dir.path().join("cold-session.jsonl");
    std::fs::write(
        &tpath,
        format!(
            "{}\n{}\n",
            json!({"role": "user", "content": "Hard rule: zebra_cold_token_99 only exists in cold archives", "timestamp": "2026-01-17T06:00:00Z"}),
            json!({"role": "assistant", "content": "Understood, confirmed zebra_cold_token_99 rule.", "timestamp": "2026-01-17T06:00:02Z"})
        ),
    )
    .unwrap();
    let rep = store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tpath, host_hint: "generic", session_id_override: Some("ses_cold_1"), workstream_id: None, cwd: "/repo", repo_root: "/repo", actor: ActorRef::default() })
        .unwrap();
    assert_eq!(rep.new_turns, 2);

    let retriever = WhiteBoxRetriever::new(&store);

    // 1. Default locate (empty scopes) MUST NOT return transcript turns (even when memory hits = 0!)
    let loc_default = retriever
        .locate(LocateRequest {
            query: Some("zebra_cold_token_99".into()),
            ..Default::default()
        })
        .unwrap();
    assert!(loc_default.hits.is_empty());
    assert!(loc_default.related_evidence.is_empty());

    // 2. scopes=["all"] MUST ALSO NOT return transcript turns!
    let loc_all = retriever
        .locate(LocateRequest {
            query: Some("zebra_cold_token_99".into()),
            scopes: vec!["all".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(loc_all.related_evidence.is_empty());

    // 3. Explicit scopes=["transcripts"] DOES return transcript turns (and supports OR fallback)
    let loc_optin = retriever
        .locate(LocateRequest {
            query: Some("zebra_cold_token_99 nonexistent_word_xyz".into()),
            scopes: vec!["transcripts".into()],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(loc_optin.related_evidence.len(), 2);
    assert_eq!(loc_optin.related_evidence[0].entity_type, "transcript_turn");
    assert!(loc_optin.related_evidence[0].id.starts_with("ses_cold_1#"));

    // 4. Direct helper: empty query -> empty vec; filtered by session_id -> matches; wrong session -> empty
    assert!(search_transcript_turns(&store, "   ", None, 10)
        .unwrap()
        .is_empty());
    let direct_filtered =
        search_transcript_turns(&store, "zebra_cold_token_99", Some("ses_cold_1"), 10).unwrap();
    assert_eq!(direct_filtered.len(), 2);
    let wrong_sess =
        search_transcript_turns(&store, "zebra_cold_token_99", Some("ses_other"), 10).unwrap();
    assert!(wrong_sess.is_empty());
}

#[test]
fn locate_surfaces_todos_by_exact_id_and_keywords() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_fetch_batch_1".into(),
                    slug: "checkout-api-perf".into(),
                    title: "Checkout API Perf".into(),
                    goal: "Eliminate serial RPC overhead".into(),
                    status: "active".into(),
                    current_state: "Investigating".into(),
                    decisions: vec![],
                    blockers: vec![],
                    next_steps: vec![],
                    open_questions: vec![],
                    cautions: vec![],
                    repo_refs: vec![],
                    touched_files: vec![],
                    canvas_layout: json!({}),
                    provenance: json!({}),
                    timestamp: "2026-01-27T00:00:00Z".into(),
                },
                // 1. Both description + blocker_reason + linked workstream
                OpPayload::TodoUpsert {
                    id: "tod_01DEMO00000000000000000001".into(),
                    workstream_id: Some("ws_fetch_batch_1".into()),
                    title: "checkout_api BatchFetch parallel read bottlenecks".into(),
                    description: "Fix serial FetchProfile RPC and cold connection setup".into(),
                    status: "blocked".into(),
                    priority: 1,
                    due_at: None,
                    source: "agent".into(),
                    blocker_reason: "Waiting on edge cache repro".into(),
                    tags: vec!["perf".into(), "api".into()],
                    attachments: vec![],
                    timestamp: "2026-01-29T06:00:00Z".into(),
                },
                // 2. Description only + standalone (no workstream)
                OpPayload::TodoUpsert {
                    id: "tod_01DESC0NLY00000000000002".into(),
                    workstream_id: None,
                    title: "Benchmark parallel fetch throughput".into(),
                    description: "Compare BatchFetch latency across 16 workers".into(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec!["benchmark".into()],
                    attachments: vec![],
                    timestamp: "2026-01-28T00:00:00Z".into(),
                },
                // 3. Blocker reason only (empty description)
                OpPayload::TodoUpsert {
                    id: "tod_01BLCK0NLY00000000000003".into(),
                    workstream_id: None,
                    title: "Verify BatchFetch memory ceiling".into(),
                    description: String::new(),
                    status: "blocked".into(),
                    priority: 2,
                    due_at: None,
                    source: "agent".into(),
                    blocker_reason: "Need multi-region BatchFetch fixture".into(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-27T00:00:00Z".into(),
                },
                // 4. Title only (neither description nor blocker_reason)
                OpPayload::TodoUpsert {
                    id: "tod_01TITL0NLY00000000000004".into(),
                    workstream_id: None,
                    title: "Archive BatchFetch notes".into(),
                    description: String::new(),
                    status: "done".into(),
                    priority: 3,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-26T00:00:00Z".into(),
                },
                // 5. Unrelated todo (non-matching branch)
                OpPayload::TodoUpsert {
                    id: "tod_01UNRELATE00000000000005".into(),
                    workstream_id: None,
                    title: "Rotate TLS certs".into(),
                    description: "Renew staging wildcard cert".into(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec!["ops".into()],
                    attachments: vec![],
                    timestamp: "2026-01-25T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);

    // 1. Exact tod_* ID lookup via default `all` scope returns todo ranked #1 with workstream_slug
    let by_id = retriever
        .locate(LocateRequest {
            query: Some("tod_01DEMO00000000000000000001".into()),
            scopes: vec!["all".into()],
            limit: Some(10),
            ..Default::default()
        })
        .unwrap();
    let hit = by_id
        .related_evidence
        .iter()
        .find(|e| e.entity_type == "todo" && e.id == "tod_01DEMO00000000000000000001")
        .expect("exact tod_* ID must match in locate(scopes=all)");
    assert_eq!(hit.workstream_slug, "checkout-api-perf");
    assert_eq!(hit.score, 100.0);
    assert!(hit.subtitle.contains("tod_01DEMO00000000000000000001"));
    assert!(hit.subtitle.contains("checkout-api-perf"));

    // 2. Explicit `todos` scope returns keyword matches sorted by score DESC then timestamp DESC
    let by_kw = retriever
        .locate(LocateRequest {
            query: Some("BatchFetch".into()),
            scopes: vec!["todos".into()],
            limit: Some(10),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_kw.related_evidence.len(), 4);
    assert!(by_kw.related_evidence.iter().all(|e| e.entity_type == "todo"));
    // Equal keyword score -> newer timestamp comes first
    assert_eq!(by_kw.related_evidence[0].id, "tod_01DEMO00000000000000000001");
    assert_eq!(by_kw.related_evidence[1].id, "tod_01DESC0NLY00000000000002");
    assert!(by_kw.related_evidence[1].subtitle.contains("personal"));
    assert_eq!(by_kw.related_evidence[2].id, "tod_01BLCK0NLY00000000000003");
    assert_eq!(by_kw.related_evidence[3].id, "tod_01TITL0NLY00000000000004");

    // 3. `todo` singular alias also works
    let by_singular = retriever
        .locate(LocateRequest {
            query: Some("wildcard cert".into()),
            scopes: vec!["todo".into()],
            limit: Some(10),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_singular.related_evidence.len(), 1);
    assert_eq!(by_singular.related_evidence[0].id, "tod_01UNRELATE00000000000005");
}

#[test]
fn s3_09_catalog_search_matches_snowball_inflected_terms() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let now = now_utc_rfc3339();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::AssetUpsert {
                    id: "ast_s309".into(),
                    uri: "data://demo-lab/indexing_pipeline".into(),
                    title: "Automated Indexing Pipeline".into(),
                    description: "Continuous document indexing throughput".into(),
                    kind: "structured_table".into(),
                    storage_mode: "managed".into(),
                    source_url: String::new(),
                    mount_name: String::new(),
                    remote_prefix: String::new(),
                    local_blob_sha256: String::new(),
                    mime_type: "application/vnd.apache.parquet".into(),
                    byte_size: 1024,
                    object_count: 1,
                    etag: String::new(),
                    schema: json!({}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec!["indexing".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: now.clone(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_s309_view".into(),
                    uri: "view://nav/deployment-benchmarks".into(),
                    title: "Deployment Benchmarks".into(),
                    description: "Tracks rolling deployments across regions".into(),
                    tier: "view_v1".into(),
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    version: 1,
                    timestamp: now.clone(),
                },
                OpPayload::EvalCaseUpsert {
                    id: "evc_s309".into(),
                    case_id: "evc_s309".into(),
                    suite: "demo".into(),
                    case_type: "qa".into(),
                    question: "How does request batching improve latency?".into(),
                    description: "Batching evaluation".into(),
                    active_answer_id: "ans_1".into(),
                    current_answer: json!({ "summary": "batching amortizes lock overhead" }),
                    answer_history: json!([]),
                    evidence: json!([]),
                    diagnostics: json!({}),
                    tags: vec!["batching".into()],
                    status: "active".into(),
                    timestamp: now.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_s309".into(),
                    workstream_id: None,
                    title: "Investigate caching regressions".into(),
                    description: "Audit cache invalidation paths".into(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec!["caching".into()],
                    attachments: vec![],
                    timestamp: now,
                },
            ],
        )
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);
    let asset_res = retriever
        .locate(LocateRequest {
            query: Some("indexed".into()),
            scopes: vec!["assets".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(asset_res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "asset" && h.id == "data://demo-lab/indexing_pipeline"));

    let view_res = retriever
        .locate(LocateRequest {
            query: Some("deploying".into()),
            scopes: vec!["views".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(view_res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "view" && h.id == "view://nav/deployment-benchmarks"));

    let eval_res = retriever
        .locate(LocateRequest {
            query: Some("batched".into()),
            scopes: vec!["evals".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(eval_res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "eval_case" && h.id == "evc_s309"));

    let todo_res = retriever
        .locate(LocateRequest {
            query: Some("cached".into()),
            scopes: vec!["todos".into()],
            ..Default::default()
        })
        .unwrap();
    assert!(todo_res
        .related_evidence
        .iter()
        .any(|h| h.entity_type == "todo" && h.id == "tod_s309"));
}

#[test]
fn s3_10_locate_transcripts_enforces_scope_filter() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let path_a = dir.path().join("repo-a.jsonl");
    let path_b = dir.path().join("repo-b.jsonl");
    std::fs::write(
        &path_a,
        format!(
            "{}\n",
            json!({"role": "user", "timestamp": "2026-02-10T01:00:00Z", "content": "Investigate quasar_transcript_token in repo A"})
        ),
    )
    .unwrap();
    std::fs::write(
        &path_b,
        format!(
            "{}\n",
            json!({"role": "user", "timestamp": "2026-02-10T02:00:00Z", "content": "Investigate quasar_transcript_token in repo B"})
        ),
    )
    .unwrap();

    store
        .upsert_session(
            "ses_repo_a",
            "generic",
            "/demo/repo-a",
            "/demo/repo-a",
            "project:team-alpha/repo-a",
        )
        .unwrap();
    store
        .upsert_session(
            "ses_repo_b",
            "generic",
            "/demo/repo-b",
            "/demo/repo-b",
            "project:team-alpha/repo-b",
        )
        .unwrap();

    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &path_a,
            host_hint: "generic",
            session_id_override: Some("ses_repo_a"),
            workstream_id: None,
            cwd: "/demo/repo-a",
            repo_root: "/demo/repo-a",
            actor: ActorRef::default(),
        })
        .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &path_b,
            host_hint: "generic",
            session_id_override: Some("ses_repo_b"),
            workstream_id: None,
            cwd: "/demo/repo-b",
            repo_root: "/demo/repo-b",
            actor: ActorRef::default(),
        })
        .unwrap();

    let retriever = WhiteBoxRetriever::new(&store);
    let scoped = retriever
        .locate(LocateRequest {
            query: Some("quasar_transcript_token".into()),
            scopes: vec!["transcripts".into()],
            scope: Some(ScopeFilter::Exact {
                scope_id: "project:team-alpha/repo-a".into(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(scoped.related_evidence.len(), 1);
    assert!(scoped.related_evidence[0].id.starts_with("ses_repo_a#"));

    let all = retriever
        .locate(LocateRequest {
            query: Some("quasar_transcript_token".into()),
            scopes: vec!["transcripts".into()],
            scope: Some(ScopeFilter::All),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all.related_evidence.len(), 2);
}

#[test]
fn transcript_turn_hits_use_kwic_window_for_deep_matches() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let filler = "neutral background prose for demo-lab service_metrics latency analysis. ".repeat(12);
    let long_turn = format!(
        "{}Use atomic_write_bytes instead of direct fs::write in storage.",
        filler
    );
    let path = dir.path().join("kwic-session.jsonl");
    std::fs::write(
        &path,
        format!(
            "{}\n",
            json!({"role": "assistant", "content": long_turn, "timestamp": "2026-01-17T08:00:00Z"})
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &path,
            host_hint: "generic",
            session_id_override: Some("ses_kwic_1"),
            workstream_id: None,
            cwd: "/demo/repo",
            repo_root: "/demo/repo",
            actor: ActorRef::default(),
        })
        .unwrap();

    let hits = search_transcript_turns(&store, "fs::write", None, 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].snippet.contains("fs::write"),
        "expected KWIC snippet centered on deep match, got: {}",
        hits[0].snippet
    );
    assert!(hits[0].snippet.starts_with('…'));

    // Unicode lowercase expansion ('İ' -> 'i' + combining dot) and 1-char CJK must map back to original char offsets
    let expanded_turn = format!(
        "{} needle_after_unicode {} 锁 {}",
        "İ".repeat(130),
        "tail context ".repeat(35),
        "after cjk ".repeat(10),
    );
    let uni_path = dir.path().join("kwic-unicode.jsonl");
    std::fs::write(
        &uni_path,
        format!(
            "{}\n",
            json!({"role": "assistant", "content": expanded_turn, "timestamp": "2026-01-17T08:01:00Z"})
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput {
            source_path: &uni_path,
            host_hint: "generic",
            session_id_override: Some("ses_kwic_unicode"),
            workstream_id: None,
            cwd: "/demo/repo",
            repo_root: "/demo/repo",
            actor: ActorRef::default(),
        })
        .unwrap();

    let uni_hits = search_transcript_turns(&store, "needle_after_unicode", Some("ses_kwic_unicode"), 5).unwrap();
    assert_eq!(uni_hits.len(), 1);
    assert!(
        uni_hits[0].snippet.contains("needle_after_unicode"),
        "KWIC snippet drifted after Unicode lowercase expansion: {}",
        uni_hits[0].snippet
    );
    let cjk_hits = search_transcript_turns(&store, "锁", Some("ses_kwic_unicode"), 5).unwrap();
    assert_eq!(cjk_hits.len(), 1);
    assert!(
        cjk_hits[0].snippet.contains('锁'),
        "KWIC snippet skipped 1-char CJK term: {}",
        cjk_hits[0].snippet
    );

    // Greek final sigma ("ΟΣ") must normalize identically for haystack and needle in KWIC extraction
    let sigma_doc = format!("{} trailing ΟΣ", "alpha beta ".repeat(40));
    let sigma_kwic = crate::fts::extract_kwic_snippet(&sigma_doc, "", &["ΟΣ".to_string()], 60);
    assert!(
        sigma_kwic.contains("ΟΣ"),
        "expected Greek final-sigma KWIC window around match, got: {sigma_kwic}"
    );
}
