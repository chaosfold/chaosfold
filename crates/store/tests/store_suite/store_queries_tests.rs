use super::store_tests::sample_memory_upsert;
use kernel_core::models::{EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use tempfile::tempdir;


#[test]
fn store_all_entity_queries_and_doctor_verify() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    let ts1 = "2026-06-01T10:00:00Z".to_string();
    let ts2 = "2026-06-01T11:00:00Z".to_string();
    let ts3 = "2026-06-01T12:00:00Z".to_string();

    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![
                // Memories: active init, active child, inactive archived
                sample_memory_upsert("m1", "mem.active", "active", true, &ts2),
                sample_memory_upsert("m2", "mem.child", "active", false, &ts1),
                sample_memory_upsert("m3", "mem.archived", "archived", false, &ts1),
                // All 6 MemorySetField variants on m1
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::Tags,
                    value: "t1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::Aliases,
                    value: "a1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RelatedFiles,
                    value: "src/store.rs".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RelatedSymbols,
                    value: "Store".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::SourceLearningIds,
                    value: "lrn_1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::RecentConfirmationIds,
                    value: "conf_1".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "m1".into(),
                    field: MemorySetField::WhenCues,
                    value: "stage:plan_to_exec".into(),
                },
                // Valid load_next edge + dangling active load_next + dangling inactive load_next
                OpPayload::EdgeAdd {
                    src_id: "m1".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "m2".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "m1".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.dangling".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "m3".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "mem.ignored_inactive".into(),
                },
                // Workstreams (active with canvas, paused without canvas)
                OpPayload::WorkstreamUpsert {
                    id: "ws1".into(),
                    slug: "ws-active".into(),
                    title: "Active WS".into(),
                    status: "active".into(),
                    goal: "Goal 1".into(),
                    current_state: "State 1".into(),
                    cautions: vec!["C1".into()],
                    decisions: vec!["D1".into()],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec!["N1".into()],
                    touched_files: vec!["f1.rs".into()],
                    provenance: json!({}),
                    repo_refs: vec!["/repo/1".into()],
                    canvas_layout: json!({"x": 1}),
                    timestamp: ts2.clone(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws2".into(),
                    slug: "ws-paused".into(),
                    title: "Paused WS".into(),
                    status: "paused".into(),
                    goal: "Goal 2".into(),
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
                // Workstream refs
                OpPayload::WorkstreamAddRef {
                    ref_id: "r1".into(),
                    workstream_id: "ws1".into(),
                    name: "architecture.md".into(),
                    description: "System design overview".into(),
                    kind: "design".into(),
                    content_md: "# Arch".into(),
                    metadata: json!({"author": "test"}),
                    timestamp: ts1.clone(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "r2".into(),
                    workstream_id: "ws1".into(),
                    name: "notes.md".into(),
                    description: "Misc notes".into(),
                    kind: "note".into(),
                    content_md: "Notes body".into(),
                    metadata: json!({}),
                    timestamp: ts2.clone(),
                },
                // Todos (open & done)
                OpPayload::TodoUpsert {
                    id: "td1".into(),
                    workstream_id: Some("ws1".into()),
                    title: "Open task".into(),
                    description: "Do it".into(),
                    status: "in_progress".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: "".into(),
                    tags: vec!["p1".into()],
                    attachments: vec![],
                    timestamp: ts2.clone(),
                },
                OpPayload::TodoUpsert {
                    id: "td2".into(),
                    workstream_id: Some("ws1".into()),
                    title: "Done task".into(),
                    description: "Finished".into(),
                    status: "done".into(),
                    priority: 2,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: "".into(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: ts1.clone(),
                },
                // Learnings (non-empty summary & empty summary for list_unified_activity!)
                OpPayload::LearningCapture {
                    id: "lrn1".into(),
                    external_dl_id: Some("DL-001".into()),
                    timestamp: ts2.clone(),
                    source_workstream_id: Some("ws1".into()),
                    source_slug: "ws-active".into(),
                    source_sections: "s1".into(),
                    learning_type: "correction".into(),
                    pattern_key: "pat.k1".into(),
                    summary: "Always validate schema".into(),
                    details: "Full details here".into(),
                    why_reusable: "Universal".into(),
                    suggested_targets: vec!["mem.active".into()],
                    related_files: vec!["src/store.rs".into()],
                    see_also: "".into(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn2".into(),
                    external_dl_id: Some("DL-002".into()),
                    timestamp: ts1.clone(),
                    source_workstream_id: None,
                    source_slug: "ws-paused".into(),
                    source_sections: "".into(),
                    learning_type: "observation".into(),
                    pattern_key: "pat.k2".into(),
                    summary: "".into(), // empty summary -> fallback to DL-002 in list_unified_activity!
                    details: "Fallback title test".into(),
                    why_reusable: "".into(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: "".into(),
                    status: "promoted".into(),
                    promoted_memory_ids: vec!["m1".into()],
                },
                // Timeline
                OpPayload::TimelineAppend {
                    id: "tl1".into(),
                    timestamp: ts3.clone(),
                    workstream_id: Some("ws1".into()),
                    todo_id: Some("td1".into()),
                    kind: "checkpoint".into(),
                    summary: "Checkpoint reached".into(),
                    details: "All systems nominal".into(),
                    files: vec!["src/store.rs".into()],
                    commit_sha: "deadbeef".into(),
                    metadata: json!({"step": 1}),
                },
                // Assets
                OpPayload::AssetUpsert {
                    id: "as1".into(),
                    uri: "asset://telemetry/metrics".into(),
                    title: "Service Metrics".into(),
                    description: "Daily p99 latencies".into(),
                    kind: "dataset".into(),
                    storage_mode: "managed".into(),
                    source_url: "https://example.com/metrics".into(),
                    mount_name: "local".into(),
                    remote_prefix: "telemetry/".into(),
                    local_blob_sha256: "abcd".into(),
                    mime_type: "application/parquet".into(),
                    byte_size: 2048,
                    object_count: 2,
                    etag: "etag1".into(),
                    schema: json!({"cols": ["p99_ms"]}),
                    descriptor: Default::default(),
                    current_version: "v1".into(),
                    tags: vec!["telemetry".into()],
                    derived_from: vec![],
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts2.clone(),
                },
                // Recipe
                OpPayload::RecipeUpsert {
                    id: "rc1".into(),
                    uri: "recipe://telemetry/rollups".into(),
                    title: "Compute Rollups".into(),
                    description: "Hourly rollups".into(),
                    tier: "sql".into(),
                    version: 1,
                    body: "SELECT 1".into(),
                    input_assets: vec!["asset://telemetry/metrics".into()],
                    output_asset: "asset://telemetry/rollups".into(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: ts2.clone(),
                },
                // Eval cases
                OpPayload::EvalCaseUpsert {
                    id: "ec1".into(),
                    case_id: "eval.schema.1".into(),
                    suite: "memory-behavior".into(),
                    case_type: "behavior".into(),
                    status: "active".into(),
                    description: "Schema check".into(),
                    question: "What validates schema?".into(),
                    active_answer_id: "a1".into(),
                    current_answer: json!({"answer": "check_schema_version"}),
                    answer_history: json!([]),
                    evidence: json!({}),
                    diagnostics: json!({}),
                    tags: vec!["schema".into()],
                    timestamp: ts2.clone(),
                },
                // Recall trace
                OpPayload::RecallTraceUpsert {
                    trace_id: "tr1".into(),
                    session_id: Some("s1".into()),
                    question: "How is schema checked?".into(),
                    step: Some(json!({"node": "mem.active"})),
                    outcome: Some("hit".into()),
                    notes: Some("Fast".into()),
                    missing_target: Some("".into()),
                    timestamp: ts2.clone(),
                },
                // Reflection proposals
                OpPayload::ReflectionProposalUpsert {
                    id: "rp1".into(),
                    kind: "add_edge".into(),
                    status: "pending".into(),
                    title: "Link child".into(),
                    rationale: "Improve nav".into(),
                    target_memory_key: "mem.active".into(),
                    payload: json!({"dst": "mem.child"}),
                    source_trace_ids: vec!["tr1".into()],
                    source_learning_ids: vec!["lrn1".into()],
                    source_turn_refs: vec!["ses_1#0".into()],
                    dream_run_id: Some("drm_1".into()),
                    timestamp: ts2.clone(),
                },
            ],
        )
        .unwrap();

    // Inject unknown set field and unknown edge kind directly in cache/index.db to test `_ => {}` and `EdgeKind::parse == None` in get_memory
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT INTO memory_set_items(memory_id, field, value, last_hlc, deleted)
             VALUES ('m1', 'unknown_field', 'v', '999', 0)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO memory_edges(src_id, kind, dst_id, last_hlc, deleted)
             VALUES ('m1', 'unknown_edge_kind', 'm2', '999', 0)",
            [],
        )
        .unwrap();
    }

    // get_memory (found with all 6 set fields + unknown + edges, and missing)
    assert!(store.get_memory("nonexistent").unwrap().is_none());
    let mem = store.get_memory("mem.active").unwrap().unwrap();
    assert_eq!(mem.tags, vec!["t1"]);
    assert_eq!(mem.aliases, vec!["a1"]);
    assert_eq!(mem.related_files, vec!["src/store.rs"]);
    assert_eq!(mem.related_symbols, vec!["Store"]);
    assert_eq!(mem.source_learning_ids, vec!["lrn_1"]);
    assert_eq!(mem.recent_confirmation_ids, vec!["conf_1"]);
    assert_eq!(mem.edges.len(), 2); // unknown_edge_kind skipped!

    // list_memories (active only vs include_inactive)
    assert_eq!(store.list_memories(false).unwrap().len(), 2);
    assert_eq!(store.list_memories(true).unwrap().len(), 3);

    // Workstreams & refs & summaries & search
    assert!(store.get_workstream_by_id_or_slug("missing").unwrap().is_none());
    assert_eq!(
        store.get_workstream_by_id_or_slug("ws-active").unwrap().unwrap().id,
        "ws1"
    );
    assert_eq!(store.list_workstreams(None, &ScopeFilter::All).unwrap().len(), 2);
    assert_eq!(
        store
            .list_workstreams(Some("active"), &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(store.list_workstream_refs("ws1").unwrap().len(), 2);

    let all_summaries = store
        .list_workstream_summaries(None, &ScopeFilter::All)
        .unwrap();
    assert_eq!(all_summaries.len(), 2);
    let active_summaries = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(active_summaries.len(), 1);
    assert!(active_summaries[0].has_canvas);
    assert_eq!(active_summaries[0].refs_count, 2);
    assert_eq!(active_summaries[0].open_todos_count, 1);
    assert_eq!(active_summaries[0].cautions_count, 1);
    assert_eq!(active_summaries[0].caution_preview, "C1");
    let pending_corrs = store
        .list_workstream_pending_corrections("ws1", "ws-active", 5)
        .unwrap();
    assert_eq!(pending_corrs.len(), 1);
    assert_eq!(pending_corrs[0].id, "lrn1");
    assert_eq!(
        store
            .list_workstream_summaries(Some(""), &ScopeFilter::All)
            .unwrap()
            .len(),
        2
    );

    let (refs_all, refs_total) = store.search_workstream_refs("ws1", None, 10, 0).unwrap();
    assert_eq!(refs_total, 2);
    assert_eq!(refs_all.len(), 2);
    let (refs_blank, _) = store.search_workstream_refs("ws1", Some("  "), 10, 0).unwrap();
    assert_eq!(refs_blank.len(), 2);
    let (refs_q, refs_q_total) = store
        .search_workstream_refs("ws1", Some("design"), 10, 0)
        .unwrap();
    assert_eq!(refs_q_total, 1);
    assert_eq!(refs_q[0].name, "architecture.md");

    assert!(store.get_workstream_ref("ws1", "missing").unwrap().is_none());
    assert_eq!(
        store
            .get_workstream_ref("ws1", "architecture.md")
            .unwrap()
            .unwrap()
            .id,
        "r1"
    );

    // Todos (verify default ordering: open before done, newest updated_at first ahead of older higher-priority todos)
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::TodoUpsert {
                id: "td3".into(),
                workstream_id: Some("ws1".into()),
                title: "Newer P2 task".into(),
                description: "".into(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: "".into(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts3.clone(),
            }],
        )
        .unwrap();

    let all_todos = store.list_todos(None, None, 10, &ScopeFilter::All).unwrap();
    assert_eq!(all_todos.len(), 3);
    assert_eq!(all_todos[0].id, "td3");
    assert_eq!(all_todos[1].id, "td1");
    assert_eq!(all_todos[2].id, "td2");
    assert_eq!(
        store
            .list_todos(Some("ws1"), Some("open"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .list_todos(Some("ws1"), Some("done"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert!(store.get_todo("missing").unwrap().is_none());
    assert_eq!(store.get_todo("td1").unwrap().unwrap().title, "Open task");

    // Learnings
    assert_eq!(store.list_learnings(None, 10).unwrap().len(), 2);
    assert_eq!(store.list_learnings(Some("inbox"), 10).unwrap().len(), 1);
    assert_eq!(
        store.find_learning_id_by_external_dl_id("DL-001").unwrap(),
        Some("lrn1".into())
    );
    assert!(store
        .find_learning_id_by_external_dl_id("DL-MISSING")
        .unwrap()
        .is_none());

    let (lrn_all, lrn_tot, lrn_counts) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: None, status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(lrn_tot, 2);
    assert_eq!(lrn_all.len(), 2);
    assert_eq!(lrn_counts.get("inbox"), Some(&1));
    let (lrn_filtered, lrn_ftot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("schema"), status: Some("inbox"), learning_type: Some("correction"), source_slug: Some("ws-active"), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(lrn_ftot, 1);
    assert_eq!(lrn_filtered[0].id, "lrn1");

    // Direct lookup by canonical learning `id` works when `external_dl_id` is absent, and `_`/`%` are literal
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::LearningCapture {
                id: "lrn_noext_1".into(),
                external_dl_id: None,
                timestamp: "2026-01-16T00:02:00Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "observation".into(),
                pattern_key: String::new(),
                summary: "Canonical ID lookup target".into(),
                details: "Literal percent 100% check".into(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    let (lrn_by_id, lrn_id_tot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("  lrn_noext_1  "), status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(lrn_id_tot, 1);
    assert_eq!(lrn_by_id[0].id, "lrn_noext_1");
    assert_eq!(lrn_by_id[0].external_dl_id, None);
    // If `_` were an unescaped LIKE wildcard, `"lrn_"` would also match `lrn1` and `lrn2`.
    let (underscore_hits, underscore_tot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("lrn_"), status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(underscore_tot, 1);
    assert_eq!(underscore_hits[0].id, "lrn_noext_1");
    // If `%` were an unescaped LIKE wildcard, `"lrn%1"` would match `lrn1` and `lrn_noext_1`.
    let (_, pct_wildcard_tot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("lrn%1"), status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(pct_wildcard_tot, 0);
    let (pct_hits, pct_tot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("100%"), status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 10, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(pct_tot, 1);
    assert_eq!(pct_hits[0].id, "lrn_noext_1");

    // Exact canonical ID match must rank first even when newer learnings reference that ID in details
    store
        .commit_ops(
            ActorRef::default(),
            None,
            vec![OpPayload::LearningCapture {
                id: "lrn_newer_ref".into(),
                external_dl_id: None,
                timestamp: "2026-01-17T00:00:00Z".into(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "observation".into(),
                pattern_key: String::new(),
                summary: "Follow-up referencing lrn_noext_1".into(),
                details: "See lrn_noext_1 for background".into(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            }],
        )
        .unwrap();
    let (ranked, ranked_tot, _) = store
        .search_learnings(&kernel_store::LearningSearchFilter { query: Some("lrn_noext_1"), status: Some("all"), learning_type: Some("all"), source_slug: Some(""), limit: 1, offset: 0 }, &ScopeFilter::All)
        .unwrap();
    assert_eq!(ranked_tot, 2);
    assert_eq!(ranked[0].id, "lrn_noext_1");

    // Timeline
    assert_eq!(store.list_timeline(None, 10, &ScopeFilter::All).unwrap().len(), 1);
    assert_eq!(
        store
            .list_timeline(Some("ws1"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );

    // Assets
    assert!(store.get_asset("missing").unwrap().is_none());
    assert_eq!(
        store.get_asset("asset://telemetry/metrics").unwrap().unwrap().id,
        "as1"
    );
    assert_eq!(
        store.list_assets(None, None, 10, &ScopeFilter::All).unwrap().len(),
        1
    );
    assert_eq!(
        store
            .list_assets(Some("metrics"), Some("dataset"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_assets(Some("  "), None, 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );

    // Recipes
    let recipes = store.list_recipes(10).unwrap();
    assert_eq!(recipes.len(), 1);
    assert_eq!(recipes[0].uri, "recipe://telemetry/rollups");

    // Eval cases + runs
    assert_eq!(store.list_eval_cases(10).unwrap().len(), 1);
    assert_eq!(
        store.get_eval_case("eval.schema.1").unwrap().unwrap().id,
        "ec1"
    );
    assert!(store.get_eval_case("missing").unwrap().is_none());
    let run_id = store
        .record_eval_run(
            "eval.schema.1",
            "personal",
            "pass",
            "tr1",
            &serde_json::json!({"verdict": "pass"}),
        )
        .unwrap();
    assert!(!run_id.is_empty());
    let blank_run_id = store
        .record_eval_run(
            "eval.schema.1",
            "   ",
            "pass",
            "tr1",
            &serde_json::json!({"verdict": "pass"}),
        )
        .unwrap();
    assert!(!blank_run_id.is_empty());
    assert_eq!(store.latest_eval_runs(10).unwrap().len(), 1);
    let (ev_all, ev_tot) = store
        .search_eval_cases(None, Some("all"), 10, 0, &ScopeFilter::All)
        .unwrap();
    assert_eq!(ev_tot, 1);
    assert_eq!(ev_all.len(), 1);
    let (ev_filt, ev_ftot) = store
        .search_eval_cases(Some("schema"), Some("active"), 10, 0, &ScopeFilter::All)
        .unwrap();
    assert_eq!(ev_ftot, 1);
    assert_eq!(ev_filt[0].case_id, "eval.schema.1");

    // Recall traces
    assert!(store.get_recall_trace("missing").unwrap().is_none());
    assert_eq!(
        store.get_recall_trace("tr1").unwrap().unwrap().outcome,
        "hit"
    );
    assert_eq!(store.list_recall_traces(10).unwrap().len(), 1);

    // Unified activity (timeline + learning with empty summary + learning with summary + memories)
    let activity = store.list_unified_activity(50, &ScopeFilter::All).unwrap();
    assert!(activity.iter().any(|a| a.source_type == "timeline"));
    assert!(activity.iter().any(|a| a.source_type == "learning" && a.title == "DL-002"));
    assert!(activity
        .iter()
        .any(|a| a.source_type == "learning" && a.title == "Always validate schema"));
    assert!(activity.iter().any(|a| a.source_type == "memory"));

    // Reflection proposals
    assert_eq!(
        store
            .list_reflection_proposals(None, 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_reflection_proposals(Some("all"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .list_reflection_proposals(Some("pending"), 10, &ScopeFilter::All)
            .unwrap()
            .len(),
        1
    );
    assert!(store.get_reflection_proposal("missing").unwrap().is_none());
    assert_eq!(
        store.get_reflection_proposal("rp1").unwrap().unwrap().title,
        "Link child"
    );

    // Scope isolation, list_scopes, merge_scope, & entity_history
    let blank_sess = store
        .upsert_session("ses_blank_scope", "cli", "/tmp", "/tmp", "   ")
        .unwrap();
    assert_eq!(blank_sess.scope_id, "personal");
    let scopes = store.list_scopes().unwrap();
    assert!(scopes.iter().any(|s| s.scope_id == "personal" && s.memory_count >= 1));
    assert!(store
        .list_workstreams(
            None,
            &ScopeFilter::Exact {
                scope_id: "project:empty".into()
            }
        )
        .unwrap()
        .is_empty());
    assert!(store
        .merge_scope("personal", "personal", ActorRef::default())
        .is_err());
    let merged = store
        .merge_scope("personal", "project:migrated", ActorRef::default())
        .unwrap();
    assert_eq!(merged["ok"], true);
    let scopes_after = store.list_scopes().unwrap();
    assert!(scopes_after
        .iter()
        .any(|s| s.scope_id == "project:migrated" && s.workstream_count == 2));
    assert!(store.entity_history("   ", 10).unwrap().is_empty());
    let hist = store.entity_history("ws-active", 5).unwrap();
    assert!(!hist.is_empty());
    let mem_hist = store.entity_history("mem.active", 5).unwrap();
    assert!(!mem_hist.is_empty());
    let hist_cap = store.entity_history("project:migrated", 1).unwrap();
    assert_eq!(hist_cap.len(), 1);

    // Clean out the rogue injected edge/set item first: projection parity holds,
    // while dangling active load_next edge MUST mark doctor_verify.ok == false!
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "DELETE FROM memory_set_items WHERE field = 'unknown_field'",
            [],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM memory_edges WHERE kind = 'unknown_edge_kind'",
            [],
        )
        .unwrap();
    }
    let clean_doc = store.doctor_verify().unwrap();
    assert!(!clean_doc.ok);
    assert!(clean_doc.count_mismatches.is_empty());
    assert!(clean_doc.content_mismatches.is_empty());
    assert_eq!(
        clean_doc.dangling_active_load_next,
        vec!["mem.active -> mem.dangling".to_string()]
    );

    // Inject a rogue row into live cache/index.db to verify doctor_verify detects count_mismatches!
    {
        let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "INSERT INTO todos(id, scope_id, title, revision, hlc_sort, created_at, updated_at, deleted)
             VALUES (?1, 'personal', 'rogue', 'r', '0', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', 0)",
            params!["rogue_todo"],
        )
        .unwrap();
    }
    let bad_doc = store.doctor_verify().unwrap();
    assert!(!bad_doc.ok);
    assert!(bad_doc
        .count_mismatches
        .iter()
        .any(|m| m.starts_with("todos:")));

    // Confirm Value import used for clean compile check
    let _v: Value = json!(bad_doc);
}

#[test]
fn wave_c_list_recipes_excludes_views_before_limit_and_folder_rename_scan_is_scoped_and_bounded() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef {
        kind: "test".into(),
        client: "wave-c".into(),
        session_id: None,
    };

    // Seed 2 real recipes (older timestamps) + 3 dynamic views (newer timestamps, both tier=view_v1 and view:// URI)
    store
        .commit_ops(
            actor.clone(),
            Some("personal"),
            vec![
                OpPayload::RecipeUpsert {
                    id: "rcp_sql_1".into(),
                    uri: "recipe://demo-lab/p99_ms".into(),
                    title: "Service Metrics SQL".into(),
                    description: "p99_ms rollup".into(),
                    tier: "sql".into(),
                    version: 1,
                    body: "SELECT 1".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:01Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_chart_1".into(),
                    uri: "recipe://demo-lab/chart_p99".into(),
                    title: "Service Metrics Chart".into(),
                    description: "ui_spec chart".into(),
                    tier: "ui_spec".into(),
                    version: 1,
                    body: r#"{"type":"line"}"#.into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-01T00:00:02Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_view_1".into(),
                    uri: "view://shared/ops/latency_a".into(),
                    title: "View A".into(),
                    description: "Dynamic view A".into(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-02T00:00:01Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_view_2".into(),
                    uri: "view://shared/ops/latency_b".into(),
                    title: "View B".into(),
                    description: "Legacy view URI with non-view tier".into(),
                    tier: "sql".into(),
                    version: 1,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-02T00:00:02Z".into(),
                },
                OpPayload::RecipeUpsert {
                    id: "rcp_view_3".into(),
                    uri: "recipe://demo-lab/legacy_view_tier".into(),
                    title: "View Tier Only".into(),
                    description: "tier=view_v1".into(),
                    tier: "view_v1".into(),
                    version: 1,
                    body: "{}".into(),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: "2026-01-02T00:00:03Z".into(),
                },
            ],
        )
        .unwrap();

    // LIMIT=2 MUST still return both non-view recipes (views excluded BEFORE SQL LIMIT!)
    let recipes = store.list_recipes(2).unwrap();
    let uris: Vec<&str> = recipes.iter().map(|r| r.uri.as_str()).collect();
    assert_eq!(
        uris,
        vec!["recipe://demo-lab/chart_p99", "recipe://demo-lab/p99_ms"]
    );

    // Seed assets across two project scopes under `Analytics/Metrics` and verify scoped bounded scan
    let mk_asset = |id: &str, uri: &str, vp: &str| OpPayload::AssetUpsert {
        id: id.into(),
        uri: uri.into(),
        title: id.into(),
        description: String::new(),
        kind: "raw_blob".into(),
        storage_mode: "external".into(),
        source_url: format!("file:///tmp/demo-lab/{id}.csv"),
        mount_name: "local_fs".into(),
        remote_prefix: format!("/tmp/demo-lab/{id}.csv"),
        local_blob_sha256: String::new(),
        mime_type: "text/csv".into(),
        byte_size: 16,
        object_count: 1,
        etag: "e1".into(),
        schema: json!({}),
        descriptor: kernel_core::models::AssetDescriptor {
            virtual_path: vp.into(),
            ..Default::default()
        },
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: "2026-01-01T00:00:00Z".into(),
    };
    store
        .commit_ops(
            actor.clone(),
            Some("project:demo-lab"),
            vec![
                mk_asset("ast_demo_1", "data://demo-lab/a", "Analytics/Metrics"),
                mk_asset("ast_demo_2", "data://demo-lab/b", "Analytics/Metrics/Sub"),
                mk_asset("ast_demo_3", "data://demo-lab/c", "Other/Folder"),
            ],
        )
        .unwrap();
    store
        .commit_ops(
            actor,
            Some("project:team-alpha"),
            vec![mk_asset(
                "ast_alpha_1",
                "data://team-alpha/a",
                "Analytics/Metrics",
            )],
        )
        .unwrap();

    let scoped = store
        .list_assets_for_folder_rename(
            &ScopeFilter::Exact {
                scope_id: "project:demo-lab".into(),
            },
            "Analytics/Metrics",
            10,
        )
        .unwrap();
    assert!(!scoped.truncated);
    let scoped_ids: Vec<&str> = scoped.matches.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(scoped_ids, vec!["ast_demo_1", "ast_demo_2"]);

    let capped = store
        .list_assets_for_folder_rename(&ScopeFilter::All, "Analytics/Metrics", 2)
        .unwrap();
    assert!(capped.truncated);
    assert_eq!(capped.matches.len(), 2);

    let empty_from = store
        .list_assets_for_folder_rename(&ScopeFilter::All, "   ", 10)
        .unwrap();
    assert!(!empty_from.truncated);
    assert!(empty_from.matches.is_empty());

    // Also verify empty-virtual-path fallback asset inside AssetFolderScope CAS check
    store
        .commit_ops(
            ActorRef {
                kind: "test".into(),
                client: "wave-c".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![mk_asset("ast_demo_unclass", "data://demo-lab/unclass", "")],
        )
        .unwrap();
    let empty_folder_chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::AssetFolderScope {
            scope_filter: ScopeFilter::Exact {
                scope_id: "project:demo-lab".into(),
            },
            from_folder: "   ".into(),
        },
        expected_revision: kernel_store::compute_folder_assets_state_token(&[]),
    };
    store
        .commit_ops_checked(
            ActorRef {
                kind: "test".into(),
                client: "wave-c".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![mk_asset("ast_demo_unclass", "data://demo-lab/unclass", "Ops/Unclass")],
            &empty_folder_chk,
        )
        .unwrap();

    // Folder membership CAS token MUST detect phantom inserts into the same scoped folder
    let tok_refs: Vec<(&str, &str)> = scoped
        .matches
        .iter()
        .map(|a| (a.id.as_str(), a.revision.as_str()))
        .collect();
    let stale_folder_tok = kernel_store::compute_folder_assets_state_token(&tok_refs);
    store
        .commit_ops(
            ActorRef {
                kind: "test".into(),
                client: "wave-c".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![mk_asset(
                "ast_demo_phantom",
                "data://demo-lab/phantom",
                "Analytics/Metrics/Late",
            )],
        )
        .unwrap();
    let chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::AssetFolderScope {
            scope_filter: ScopeFilter::Exact {
                scope_id: "project:demo-lab".into(),
            },
            from_folder: "Analytics/Metrics".into(),
        },
        expected_revision: stale_folder_tok,
    };
    let conflict = store
        .commit_ops_checked(
            ActorRef {
                kind: "test".into(),
                client: "wave-c".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![mk_asset("ast_demo_1", "data://demo-lab/a", "Ops/Renamed")],
            &chk,
        )
        .unwrap_err();
    assert!(
        conflict
            .downcast_ref::<kernel_store::RevisionConflictError>()
            .is_some(),
        "expected RevisionConflictError on stale AssetFolderScope token, got: {conflict:?}"
    );

    // Deferred Wave C coverage: non-empty fallback_virtual_path matching inside AssetFolderScope
    // (explicit virtual_path == "" falls back to Tagged/<tag> / Crystallized Tables / Cloud S3/<prefix>)
    store
        .commit_ops(
            ActorRef {
                kind: "test".into(),
                client: "wave-d".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![OpPayload::AssetUpsert {
                id: "ast_demo_fallback_tagged".into(),
                uri: "data://demo-lab/fallback_tagged".into(),
                title: "Fallback Tagged Asset".into(),
                description: "No explicit virtual_path; derives Tagged/slo".into(),
                kind: "raw_blob".into(),
                storage_mode: "external".into(),
                source_url: "https://example.com/demo-lab/fallback.csv".into(),
                mount_name: "remote_http".into(),
                remote_prefix: "fallback.csv".into(),
                local_blob_sha256: String::new(),
                mime_type: "text/csv".into(),
                byte_size: 16,
                object_count: 1,
                etag: "e_fb".into(),
                schema: json!({}),
                descriptor: kernel_core::models::AssetDescriptor {
                    virtual_path: String::new(),
                    ..Default::default()
                },
                current_version: "v1".into(),
                tags: vec!["slo".into()],
                derived_from: vec![],
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-15T10:00:00Z".into(),
            }],
        )
        .unwrap();
    let fb_scope = ScopeFilter::Exact {
        scope_id: "project:demo-lab".into(),
    };
    let fb_scan = store
        .list_assets_for_folder_rename(&fb_scope, "Tagged/slo", 10)
        .unwrap();
    assert_eq!(fb_scan.matches.len(), 1);
    assert_eq!(fb_scan.matches[0].id, "ast_demo_fallback_tagged");
    let fb_tok = kernel_store::compute_folder_assets_state_token(&[(
        fb_scan.matches[0].id.as_str(),
        fb_scan.matches[0].revision.as_str(),
    )]);
    let fb_chk = kernel_store::RevisionCheck {
        target: kernel_store::RevisionTarget::AssetFolderScope {
            scope_filter: fb_scope,
            from_folder: "Tagged/slo".into(),
        },
        expected_revision: fb_tok,
    };
    store
        .commit_ops_checked(
            ActorRef {
                kind: "test".into(),
                client: "wave-d".into(),
                session_id: None,
            },
            Some("project:demo-lab"),
            vec![mk_asset(
                "ast_demo_fallback_tagged",
                "data://demo-lab/fallback_tagged",
                "Ops/Classified",
            )],
            &fb_chk,
        )
        .unwrap();
    assert_eq!(
        store
            .get_asset("ast_demo_fallback_tagged")
            .unwrap()
            .unwrap()
            .descriptor
            .virtual_path,
        "Ops/Classified"
    );

    // 4. Scoped list_recipes_scoped must isolate projects BEFORE applying LIMIT
    store
        .commit_ops(
            ActorRef {
                kind: "test".into(),
                client: "stage-a".into(),
                session_id: None,
            },
            Some("project:beta-scope"),
            vec![OpPayload::RecipeUpsert {
                id: "rcp_beta_old".into(),
                uri: "recipe://local/beta_old".into(),
                title: "Beta Old SQL".into(),
                description: String::new(),
                tier: "sql_view".into(),
                version: 1,
                body: "SELECT 1".into(),
                input_assets: vec![],
                output_asset: String::new(),
                assertions: json!([]),
                provenance: json!({}),
                verification_status: "verified".into(),
                timestamp: "2026-01-10T00:00:00Z".into(),
            }],
        )
        .unwrap();
    for i in 0..3 {
        store
            .commit_ops(
                ActorRef {
                    kind: "test".into(),
                    client: "stage-a".into(),
                    session_id: None,
                },
                Some("project:alpha-scope"),
                vec![OpPayload::RecipeUpsert {
                    id: format!("rcp_alpha_new_{i}"),
                    uri: format!("recipe://local/alpha_new_{i}"),
                    title: format!("Alpha New SQL {i}"),
                    description: String::new(),
                    tier: "sql_view".into(),
                    version: 1,
                    body: format!("SELECT {i}"),
                    input_assets: vec![],
                    output_asset: String::new(),
                    assertions: json!([]),
                    provenance: json!({}),
                    verification_status: "verified".into(),
                    timestamp: format!("2026-01-2{i}T00:00:00Z"),
                }],
            )
            .unwrap();
    }
    let beta_only = store
        .list_recipes_scoped(
            &ScopeFilter::Exact {
                scope_id: "project:beta-scope".into(),
            },
            1,
        )
        .unwrap();
    assert_eq!(beta_only.len(), 1);
    assert_eq!(beta_only[0].uri, "recipe://local/beta_old");
}

#[test]
fn test_dream_and_workstream_queries_include_legacy_new_learnings_and_exclude_curated_promoted_archived()
{
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let actor = ActorRef {
        kind: "test".into(),
        client: "dream-compat".into(),
        session_id: None,
    };
    let make_learning = |id: &str, status: &str, ltype: &str, ts: &str| OpPayload::LearningCapture {
        id: id.into(),
        external_dl_id: None,
        timestamp: ts.into(),
        source_workstream_id: Some("ws_compat".into()),
        source_slug: "ws-compat".into(),
        source_sections: String::new(),
        learning_type: ltype.into(),
        pattern_key: format!("pat.{id}"),
        summary: format!("Learning {id}"),
        details: String::new(),
        why_reusable: String::new(),
        suggested_targets: vec![],
        related_files: vec![],
        see_also: String::new(),
        status: status.into(),
        promoted_memory_ids: vec![],
    };

    store
        .commit_ops(
            actor,
            Some("project:demo-lab"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_compat".into(),
                    slug: "ws-compat".into(),
                    title: "Dream Compat".into(),
                    status: "active".into(),
                    goal: "Verify inbox + new compatibility".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-20T00:00:00Z".into(),
                },
                make_learning("lrn_inbox_corr", "inbox", "correction", "2026-01-20T01:00:00Z"),
                make_learning("lrn_new_pitfall", "new", "pitfall", "2026-01-20T02:00:00Z"),
                make_learning("lrn_new_recent_obs", "new", "observation", "2026-01-20T03:00:00Z"),
                make_learning("lrn_new_stale_obs", "new", "observation", "2026-01-01T00:00:00Z"),
                make_learning("lrn_curated_corr", "curated", "correction", "2026-01-20T04:00:00Z"),
                make_learning("lrn_promoted_corr", "promoted", "correction", "2026-01-20T05:00:00Z"),
                make_learning("lrn_archived_corr", "archived", "correction", "2026-01-20T06:00:00Z"),
            ],
        )
        .unwrap();

    let cutoff = "2026-01-15T00:00:00Z";
    let summary = store
        .inbox_learning_summary(cutoff, &ScopeFilter::All)
        .unwrap();
    assert_eq!(summary.total, 4);
    assert_eq!(summary.high_signal, 2);
    assert_eq!(summary.recent_observations, 1);
    assert_eq!(summary.stale_observations, 1);

    let (actionable, stale_obs) = store
        .list_prioritized_inbox_learnings(10, 10, cutoff, 10)
        .unwrap();
    let actionable_ids: Vec<&str> = actionable.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(
        actionable_ids,
        vec!["lrn_new_pitfall", "lrn_inbox_corr", "lrn_new_recent_obs"]
    );
    let stale_ids: Vec<&str> = stale_obs.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(stale_ids, vec!["lrn_new_stale_obs"]);

    let pending_corrs = store
        .list_workstream_pending_corrections("ws_compat", "ws-compat", 10)
        .unwrap();
    let corr_ids: Vec<&str> = pending_corrs.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(corr_ids, vec!["lrn_new_pitfall", "lrn_inbox_corr"]);

    // Default (`None`) and explicit `"inbox"` filter-based archive MUST align with
    // `inbox_learning_summary` (so `hooks_start_tool.rs`'s recommended archive command clears
    // aged legacy `'new'` observations), while explicit `"new"` / `"curated"` keep exact matching.
    let stale_default_archive = store
        .select_learnings_for_archive(&[], Some("observation"), Some(cutoff), None, None, &ScopeFilter::All)
        .unwrap();
    let stale_default_ids: Vec<&str> = stale_default_archive.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(stale_default_ids, vec!["lrn_new_stale_obs"]);

    let inbox_archive = store
        .select_learnings_for_archive(&[], None, None, None, Some("inbox"), &ScopeFilter::All)
        .unwrap();
    let inbox_archive_ids: Vec<&str> = inbox_archive.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(
        inbox_archive_ids,
        vec![
            "lrn_new_stale_obs",
            "lrn_inbox_corr",
            "lrn_new_pitfall",
            "lrn_new_recent_obs",
        ]
    );

    let exact_new_archive = store
        .select_learnings_for_archive(&[], None, None, None, Some("new"), &ScopeFilter::All)
        .unwrap();
    let exact_new_ids: Vec<&str> = exact_new_archive.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(
        exact_new_ids,
        vec!["lrn_new_stale_obs", "lrn_new_pitfall", "lrn_new_recent_obs"]
    );

    let exact_curated_archive = store
        .select_learnings_for_archive(&[], None, None, None, Some("curated"), &ScopeFilter::All)
        .unwrap();
    let exact_curated_ids: Vec<&str> = exact_curated_archive.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(exact_curated_ids, vec!["lrn_curated_corr"]);

    // Compaction retention MUST protect aged legacy `'new'` learnings alongside `'inbox'`
    // while pruning aged `'curated'`, `'promoted'`, and `'archived'` rows.
    let conn = Connection::open(dir.path().join("cache/index.db")).unwrap();
    let now_after_90d = chrono::DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let prune_plan = kernel_store::SnapshotManager::plan_expired_prunes(&conn, 90, now_after_90d).unwrap();
    let mut pruned_ids: Vec<&str> = prune_plan.learnings.iter().map(|l| l.id.as_str()).collect();
    pruned_ids.sort();
    assert_eq!(
        pruned_ids,
        vec!["lrn_archived_corr", "lrn_curated_corr", "lrn_promoted_corr"]
    );
}

