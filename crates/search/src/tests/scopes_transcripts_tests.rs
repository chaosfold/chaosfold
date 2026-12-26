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
