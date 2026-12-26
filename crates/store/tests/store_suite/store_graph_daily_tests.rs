use kernel_core::models::{now_utc_rfc3339, EdgeKind};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;
use std::fs;
use tempfile::tempdir;


#[test]
fn store_covers_remote_prefix_lookup_daily_lww_multi_turn_and_purge_without_dir() {
    use kernel_core::hlc::Hlc;
    use kernel_core::models::AssetDescriptor;
    use kernel_core::ops::OpEnvelope;

    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. find_asset_by_source_or_prefix matching child under remote_prefix
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::AssetUpsert {
                id: "ast_pref_1".into(),
                uri: "asset://s3/b/raw".into(),
                title: "raw".into(),
                description: "raw".into(),
                kind: "parquet_dataset".into(),
                storage_mode: "external".into(),
                source_url: "s3://bucket-a/other".into(),
                mount_name: "m".into(),
                remote_prefix: "datasets/raw".into(),
                local_blob_sha256: String::new(),
                mime_type: "inode/directory".into(),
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
                timestamp: "2026-01-19T00:00:00Z".into(),
            }],
        )
        .unwrap();
    let matched = store
        .find_asset_by_source_or_prefix("datasets/raw/2026/part.parquet")
        .unwrap();
    assert_eq!(matched.unwrap().id, "ast_pref_1");

    // 2. Daily transcript with two user turns preserves first_user_preview on second turn
    let src = dir.path().join("two_turns.jsonl");
    std::fs::write(
        &src,
        concat!(
            "{\"role\":\"user\",\"timestamp\":\"2026-01-19T01:00:00Z\",\"content\":\"First user message\"}\n",
            "{\"role\":\"user\",\"timestamp\":\"2026-01-19T01:05:00Z\",\"content\":\"Second user message\"}\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &src, host_hint: "generic", session_id_override: Some("ses_two_user_turns"), workstream_id: None, cwd: "/tmp/repo", repo_root: "/tmp/repo", actor: ActorRef::default() })
        .unwrap();
    let day = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    assert_eq!(day.sessions[0].preview, "First user message");
    assert_eq!(day.sessions[0].latest_preview, "Second user message");
    assert_eq!(day.sessions[0].user_turn_count, 2);

    let subagent_src = dir.path().join("two_assistant_turns.jsonl");
    std::fs::write(
        &subagent_src,
        concat!(
            "{\"role\":\"assistant\",\"timestamp\":\"2026-01-19T02:00:00Z\",\"content\":\"First assistant step\"}\n",
            "{\"role\":\"assistant\",\"timestamp\":\"2026-01-19T02:05:00Z\",\"content\":\"Final assistant report\"}\n"
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &subagent_src, host_hint: "generic", session_id_override: Some("ses_two_assistant_turns"), workstream_id: None, cwd: "/tmp/repo", repo_root: "/tmp/repo", actor: ActorRef::default() })
        .unwrap();
    let day_after = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    let sub_ses = day_after
        .sessions
        .iter()
        .find(|s| s.session_id == "ses_two_assistant_turns")
        .unwrap();
    assert_eq!(sub_ses.preview, "First assistant step");
    assert_eq!(sub_ses.latest_preview, "Final assistant report");

    // 2b. Composite Workstream activity sorting & updated_at: max(w.updated_at, todo, timeline, ref)
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_comp_old".into(),
                    slug: "ws-comp-old".into(),
                    title: "Older Base Workstream".into(),
                    status: "active".into(),
                    goal: String::new(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: "2026-01-20T01:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_comp_new".into(),
                    slug: "ws-comp-new".into(),
                    title: "Newer Base Workstream".into(),
                    status: "active".into(),
                    goal: String::new(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: serde_json::json!({}),
                    repo_refs: vec![],
                    canvas_layout: serde_json::json!({}),
                    timestamp: "2026-01-20T02:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let init_sums = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(init_sums[0].slug, "ws-comp-new");
    assert_eq!(init_sums[1].slug, "ws-comp-old");

    // TodoUpsert under ws_comp_old promotes ws-comp-old to #0 and updates summary.updated_at
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TodoUpsert {
                id: "tod_comp_1".into(),
                workstream_id: Some("ws_comp_old".into()),
                title: "Fresh todo bumps parent ws".into(),
                description: String::new(),
                status: "inbox".into(),
                priority: 1,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-20T03:00:00Z".into(),
            }],
        )
        .unwrap();
    let after_todo = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_todo[0].slug, "ws-comp-old");
    assert_eq!(after_todo[0].updated_at, "2026-01-20T03:00:00Z");
    assert_eq!(
        store.list_workstreams(Some("active"), &ScopeFilter::All).unwrap()[0].slug,
        "ws-comp-old"
    );

    // TimelineAppend under ws_comp_new promotes ws-comp-new back to #0
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::TimelineAppend {
                id: "tml_comp_1".into(),
                timestamp: "2026-01-20T04:00:00Z".into(),
                workstream_id: Some("ws_comp_new".into()),
                todo_id: None,
                kind: "milestone".into(),
                summary: "Fresh milestone bumps parent ws".into(),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: serde_json::json!({}),
            }],
        )
        .unwrap();
    let after_tml = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_tml[0].slug, "ws-comp-new");
    assert_eq!(after_tml[0].updated_at, "2026-01-20T04:00:00Z");

    // WorkstreamAddRef under ws_comp_old promotes ws-comp-old to #0 again
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamAddRef {
                ref_id: "ref_comp_1".into(),
                workstream_id: "ws_comp_old".into(),
                name: "fresh-note.md".into(),
                description: String::new(),
                kind: "reference".into(),
                content_md: "# Fresh".into(),
                metadata: serde_json::json!({}),
                timestamp: "2026-01-20T05:00:00Z".into(),
            }],
        )
        .unwrap();
    let after_ref = store
        .list_workstream_summaries(Some("active"), &ScopeFilter::All)
        .unwrap();
    assert_eq!(after_ref[0].slug, "ws-comp-old");
    assert_eq!(after_ref[0].updated_at, "2026-01-20T05:00:00Z");

    // 3. Direct apply_ops_batch_in_tx edge cases: stale DailyNoteUpsert HLC ignored + TranscriptSessionPurged with store_dir=None
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    kernel_store::schema::configure_and_init(&conn).unwrap();
    let tx = conn.transaction().unwrap();
    let newer = OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: "op_dn_new".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 2_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-01-19".into(),
            headline: "Newer".into(),
            summary: String::new(),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-01-19T02:00:00Z".into(),
        },
    };
    let older = OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: "op_dn_old".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 1_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::DailyNoteUpsert {
            date: "2026-01-19".into(),
            headline: "Older".into(),
            summary: String::new(),
            user_notes: String::new(),
            highlights: vec![],
            tags: vec![],
            timestamp: "2026-01-19T01:00:00Z".into(),
        },
    };
    let purge = OpEnvelope {
        schema_v: kernel_core::branding::OPLOG_SCHEMA_VERSION,
        op_id: "op_purge_nodir".into(),
        replica_id: "r1".into(),
        hlc: Hlc {
            physical_ms: 3_000_000,
            logical: 0,
            replica_id: "r1".into(),
        },
        actor: ActorRef::default(),
        scope_id: "personal".into(),
        payload: OpPayload::TranscriptSessionPurged {
            session_id: "ses_nodir".into(),
            timestamp: "2026-01-19T03:00:00Z".into(),
        },
    };
    kernel_store::apply::apply_ops_batch_in_tx(&tx, &[newer, older, purge]).unwrap();
    let headline: String = tx
        .query_row(
            "SELECT headline FROM daily_notes WHERE date = '2026-01-19'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(headline, "Newer");
}

#[test]
fn store_graph_reachability_deep_discussion_and_session_helpers() {
    let dir = tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. Graph reachability: init -> child -> grandchild (reachable), standalone island & related-only (unreachable), archived (ignored)
    let ts = now_utc_rfc3339();
    let mk_mem = |id: &str, key: &str, _scope: &str, is_init: bool, status: &str| {
        OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.into(),
            title: key.into(),
            layer: "detailed".into(),
            status: status.into(),
            is_init,
            freshness_profile: "conceptual".into(),
            description: "desc".into(),
            body: "body".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: ts.clone(),
            last_confirmed_at: Some(ts.clone()),
            verification_status: "verified".into(),
            provenance: json!({}),
        }
    };
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                mk_mem("m_root", "personal.root", "personal", true, "active"),
                mk_mem("m_child", "personal.child", "personal", false, "active"),
                mk_mem("m_grand", "personal.grand", "personal", false, "active"),
                mk_mem("m_island", "personal.island", "personal", false, "active"),
                mk_mem("m_rel_only", "personal.rel-only", "personal", false, "active"),
                mk_mem("m_arch", "personal.archived", "personal", false, "archived"),
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "personal.child".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "personal.child".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "personal.grand".into(),
                },
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::Related,
                    dst_id: "personal.rel-only".into(),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:other"),
            vec![
                mk_mem("m_other", "other.child", "project:other", false, "active"),
                OpPayload::EdgeAdd {
                    src_id: "personal.root".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "other.child".into(),
                },
            ],
        )
        .unwrap();

    let g = store.graph();
    let personal_filter = ScopeFilter::Exact {
        scope_id: "personal".into(),
    };
    let reach = g.reachable_from_init(&personal_filter);
    assert!(reach.contains("personal.root"));
    assert!(reach.contains("personal.child"));
    assert!(reach.contains("personal.grand"));
    assert!(!reach.contains("other.child"));
    assert!(!reach.contains("personal.island"));
    assert!(!reach.contains("personal.rel-only"));
    let orphans = g.unreachable_active_keys(&personal_filter);
    assert_eq!(
        orphans,
        vec![
            "personal.island".to_string(),
            "personal.rel-only".to_string()
        ]
    );

    // 2. Deep-discussion signal detection: long prose tagged, long stacktrace dump NOT tagged, short NOT tagged
    let prose = "Architectural trade-off analysis for persistent local-first memory graphs and cognitive recall loops. ".repeat(16);
    let stacktrace = (0..30)
        .map(|i| format!("    at crate::module::fn_{} (src/lib.rs:{})", i, i + 10))
        .collect::<Vec<_>>()
        .join("\n");
    let tr_file = dir.path().join("deep_discussion.jsonl");
    fs::write(
        &tr_file,
        format!(
            "{}\n{}\n{}\n{}\n",
            json!({"role":"user","timestamp":"2026-01-19T04:00:00Z","content":"Explain cognitive memory graph tradeoffs."}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:01:00Z","content": prose}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:02:00Z","content": stacktrace}),
            json!({"role":"assistant","timestamp":"2026-01-19T04:03:00Z","content": "Short summary reply."}),
        ),
    )
    .unwrap();
    store
        .ingest_transcript_file(kernel_store::TranscriptIngestInput { source_path: &tr_file, host_hint: "generic", session_id_override: Some("ses_deep_prose"), workstream_id: None, cwd: "", repo_root: "", actor: ActorRef::default() })
        .unwrap();
    let turns = store.read_transcript_turns("ses_deep_prose", 0, 10).unwrap();
    assert!(turns[1].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(!turns[2].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(!turns[3].signal_tags.contains(&"deep_discussion".to_string()));
    assert!(kernel_store::transcript_parser::tag_turn_signals("system", "sys prompt").is_empty());

    let (total_chars, first_u, last_a) = store
        .transcript_session_detail_stats("ses_deep_prose")
        .unwrap();
    assert!(total_chars > 2500);
    assert!(first_u.contains("cognitive memory graph"));
    assert!(last_a.contains("Short summary reply"));
    assert_eq!(
        store.transcript_session_detail_stats("ses_missing").unwrap(),
        (0, String::new(), String::new())
    );
    let day = store
        .daily_detail("2026-01-19", "2026-01-19", 0, &ScopeFilter::All, true)
        .unwrap();
    assert!(day.sessions[0].deep_discussion);
    assert!(day.sessions[0].total_chars > 2500);

    // 3. Session helpers: is_repo_file_touch, unbound_nudge, last_reminded, recalled_conceptual (cap 3), no-project fallback
    assert!(!kernel_store::is_repo_file_touch(""));
    assert!(!kernel_store::is_repo_file_touch("cmd:git status"));
    assert!(kernel_store::is_repo_file_touch("src/main.rs"));

    store
        .upsert_session("ses_np", "antigravity", "", "", "personal")
        .unwrap();
    store
        .record_session_recalled_conceptual(None, Some("/"), &[])
        .unwrap();
    store
        .record_session_recalled_conceptual(
            None,
            Some("/"),
            &[
                "personal.k1".into(),
                "personal.k2".into(),
                "personal.k3".into(),
                "personal.k4".into(),
                "personal.k5".into(),
                "personal.root".into(),
                "personal.root".into(),
            ],
        )
        .unwrap();
    let s_np = store.get_session("ses_np").unwrap().unwrap();
    assert_eq!(
        s_np.recalled_conceptual_keys,
        vec![
            "personal.k2",
            "personal.k3",
            "personal.k4",
            "personal.k5",
            "personal.root"
        ]
    );

    // No-project fallback matches ses_np from "/" on ack_sessions (sets +5 cooldown)
    // and mark_cwd_sessions_persisted / mark_session_persisted (resets cooldown to 0 while keeping anchors!)
    assert_eq!(store.ack_sessions(None, Some("/")).unwrap(), 1);
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        5
    );
    store.mark_cwd_sessions_persisted("/").unwrap();
    let after_cwd_persist = store.get_session("ses_np").unwrap().unwrap();
    assert_eq!(after_cwd_persist.chat_nudge_cooldown_until, 0);
    assert_eq!(after_cwd_persist.recalled_conceptual_keys.len(), 5);
    assert_eq!(store.ack_sessions(Some("ses_np"), None).unwrap(), 1);
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        5
    );
    store.mark_session_persisted("ses_np").unwrap();
    assert_eq!(
        store
            .get_session("ses_np")
            .unwrap()
            .unwrap()
            .chat_nudge_cooldown_until,
        0
    );

    // Project session helpers: has_active_project_file_touches (missing, personal, project), unbound_nudge_sent, last_reminded_touch_count
    assert!(!store
        .has_active_project_file_touches(Some("ses_does_not_exist"), None)
        .unwrap());
    assert!(!store
        .has_active_project_file_touches(Some("ses_np"), None)
        .unwrap());
    store
        .upsert_session("ses_proj", "antigravity", "/tmp/worktree-a", "/tmp/worktree-a", "project:acme/app")
        .unwrap();
    assert!(!store
        .has_active_project_file_touches(Some("ses_proj"), None)
        .unwrap());
    store.record_session_touch("ses_proj", "src/lib.rs").unwrap();
    assert!(store
        .has_active_project_file_touches(Some("ses_proj"), None)
        .unwrap());
    assert!(store
        .has_active_project_file_touches(None, Some("/tmp/worktree-a"))
        .unwrap());
    store.mark_session_unbound_nudge_sent("ses_proj").unwrap();
    store.set_session_last_reminded_touch_count("ses_proj", 1).unwrap();
    let s_proj = store.get_session("ses_proj").unwrap().unwrap();
    assert!(s_proj.unbound_nudge_sent);
    assert_eq!(s_proj.last_reminded_touch_count, 1);

    // Also exercise bind_session_workstream when workstream row does not exist -> defaults scope_id to personal
    store
        .bind_session_workstream("ses_missing_ws_row", "ws_nonexistent_row", None)
        .unwrap();
    assert_eq!(
        store.get_session("ses_missing_ws_row").unwrap().unwrap().scope_id,
        "personal"
    );

    // Worktree scope workstream ranking: empty/personal scope -> empty; repo_ref prefix match + personal legacy repo_hint match
    assert!(store
        .list_recent_workstreams_for_scope("personal", "/tmp/x", 3)
        .unwrap()
        .is_empty());
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![OpPayload::WorkstreamUpsert {
                id: "ws_legacy_personal".into(),
                slug: "ws-legacy-app".into(),
                title: "Legacy Personal App WS".into(),
                status: "active".into(),
                goal: "g".into(),
                current_state: String::new(),
                cautions: vec![],
                decisions: vec![],
                blockers: vec![],
                open_questions: vec![],
                next_steps: vec![],
                touched_files: vec![],
                provenance: json!({}),
                repo_refs: vec!["/Users/dev/repos/app".into()],
                canvas_layout: json!({}),
                timestamp: "2026-01-19T03:00:00Z".into(),
            }],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:acme/app"),
            vec![
                OpPayload::WorkstreamUpsert {
                    id: "ws_other_dir".into(),
                    slug: "ws-other".into(),
                    title: "Other Dir".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/other-wt".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T05:00:00Z".into(),
                },
                OpPayload::WorkstreamUpsert {
                    id: "ws_same_dir".into(),
                    slug: "ws-same".into(),
                    title: "Same Dir".into(),
                    status: "active".into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/worktree-a".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T04:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    let ranked = store
        .list_recent_workstreams_for_scope("project:acme/app", "/tmp/worktree-a/sub", 3)
        .unwrap();
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0].slug, "ws-same");
    assert!(ranked.iter().any(|w| w.slug == "ws-legacy-app"));

    // Verify `get_cwd_hint_workstream` filters out `done` / `completed` workstreams and `unbind_sessions_from_workstream` clears bindings & hints
    store
        .bind_session_workstream("ses_close_test", "ws_same_dir", Some("/tmp/close-hint-dir"))
        .unwrap();
    assert_eq!(
        store
            .get_cwd_hint_workstream("/tmp/close-hint-dir")
            .unwrap()
            .unwrap()
            .id,
        "ws_same_dir"
    );
    for closed_st in ["done", "completed"] {
        store
            .commit_ops(
                ActorRef::default(),
                Some("project:acme/app"),
                vec![OpPayload::WorkstreamUpsert {
                    id: "ws_same_dir".into(),
                    slug: "ws-same".into(),
                    title: "Same Dir".into(),
                    status: closed_st.into(),
                    goal: "g".into(),
                    current_state: String::new(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec!["/tmp/worktree-a".into()],
                    canvas_layout: json!({}),
                    timestamp: "2026-01-19T06:00:00Z".into(),
                }],
            )
            .unwrap();
        assert!(store
            .get_cwd_hint_workstream("/tmp/close-hint-dir")
            .unwrap()
            .is_none());
    }
    let unbound_n = store.unbind_sessions_from_workstream("ws_same_dir").unwrap();
    assert_eq!(unbound_n, 1);
    assert!(store
        .get_session("ses_close_test")
        .unwrap()
        .unwrap()
        .bound_workstream_id
        .is_none());
    assert!(store
        .get_cwd_hint_workstream("/tmp/close-hint-dir")
        .unwrap()
        .is_none());
}

