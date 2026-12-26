use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use serde_json::json;


#[test]
fn session_graph_delta_nudge_covers_drift_router_children_long_gap_self_write_and_caps() {
    use chrono::{DateTime, Duration};
    use kernel_core::models::EdgeKind;
    use kernel_core::scope::ScopeFilter;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let scope = ScopeFilter::Exact {
        scope_id: "personal".into(),
    };
    let t0 = DateTime::parse_from_rfc3339("2026-01-19T11:45:00.000Z")
        .unwrap()
        .with_timezone(&chrono::Utc);
    let t0_iso = t0.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);

    // 1. Uninitialized session initializes watermark & returns None; empty/unmatched read/write guards
    assert!(store
        .take_session_graph_delta_nudge("ses_uninit", &scope, t0)
        .unwrap()
        .is_none());
    store
        .record_session_graph_reads(Some("ses_a"), None, &[], &[])
        .unwrap();
    store
        .record_session_graph_reads(None, None, &["missing".into()], &[])
        .unwrap();
    store
        .record_session_graph_self_write(None, None, "missing")
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "missing")
        .unwrap();

    // Seed router + 6 initial leaves at t0
    let mut seed_ops = vec![OpPayload::MemoryUpsert {
        id: "m_router".into(),
        key: "demo.architecture".into(),
        name: "demo-arch".into(),
        title: "Architecture Router".into(),
        layer: "abstract".into(),
        status: "active".into(),
        is_init: true,
        freshness_profile: "conceptual".into(),
        description: "Root".into(),
        body: "Root".into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: t0_iso.clone(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    }];
    for i in 1..=6 {
        let key = format!("chaosfold.leaf{}", i);
        seed_ops.push(OpPayload::MemoryUpsert {
            id: format!("m_leaf{}", i),
            key: key.clone(),
            name: key.replace('.', "-"),
            title: format!("Leaf {}", i),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "v1".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: t0_iso.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        seed_ops.push(OpPayload::EdgeAdd {
            src_id: "demo.architecture".into(),
            kind: EdgeKind::LoadNext,
            dst_id: key,
        });
    }
    store
        .commit_ops(ActorRef::default(), Some("personal"), seed_ops)
        .unwrap();

    // Session A starts at t0 and reads router + all 6 leaves (plus non-router & missing in router_keys)
    store.init_session_graph_watermark("ses_a", &t0_iso).unwrap();
    let read_keys: Vec<String> = (1..=6)
        .map(|i| format!("chaosfold.leaf{}", i))
        .chain(["demo.architecture".into(), "chaosfold.missing".into()])
        .collect();
    store
        .record_session_graph_reads(
            Some("ses_a"),
            None,
            &read_keys,
            &["demo.architecture".into(), "chaosfold.leaf1".into(), "chaosfold.missing".into()],
        )
        .unwrap();

    // 2. Self-write by Session A (both on router itself and adding a self-authored child) MUST NOT echo!
    let t_self = (t0 + Duration::minutes(5)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "m_router".into(),
                    key: "demo.architecture".into(),
                    name: "demo-arch".into(),
                    title: "Architecture Router Updated By Self".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Root".into(),
                    body: "Root v2".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 2,
                    last_updated_at: t_self.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "m_self_child".into(),
                    key: "chaosfold.self-child".into(),
                    name: "cf-self-child".into(),
                    title: "Self Child".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "self".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_self,
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::EdgeAdd {
                    src_id: "demo.architecture".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "chaosfold.self-child".into(),
                },
            ],
        )
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "demo.architecture")
        .unwrap();
    store
        .record_session_graph_self_write(Some("ses_a"), None, "chaosfold.self-child")
        .unwrap();
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(10))
        .unwrap()
        .is_none());

    // 3. External session modifies all 6 read leaves (active, superseded, archived -> >5 cap) & adds 2 new router children
    let t_ext = (t0 + Duration::minutes(20)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut ext_ops = Vec::new();
    for i in 1..=6 {
        let key = format!("chaosfold.leaf{}", i);
        let status = if i == 2 { "archived" } else { "active" };
        ext_ops.push(OpPayload::MemoryUpsert {
            id: format!("m_leaf{}", i),
            key,
            name: format!("chaosfold-leaf{}", i),
            title: format!("Leaf {} v2", i),
            layer: "detailed".into(),
            status: status.into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "v2 external".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 2,
            last_updated_at: t_ext.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
    }
    for (id, key, title) in [
        ("m_new1", "chaosfold.tool_a", "ToolA Benchmark"),
        ("m_new2", "chaosfold.tool_b", "ToolB Benchmark"),
    ] {
        ext_ops.push(OpPayload::MemoryUpsert {
            id: id.into(),
            key: key.into(),
            name: key.replace('.', "-"),
            title: title.into(),
            layer: "detailed".into(),
            status: "active".into(),
            is_init: false,
            freshness_profile: "conceptual".into(),
            description: "d".into(),
            body: "comp".into(),
            base_op_id: String::new(),
            causality: None,
            pattern_key: String::new(),
            component: String::new(),
            kind: String::new(),
            stage: String::new(),
            actionability: String::new(),
            recurrence_count: 1,
            last_updated_at: t_ext.clone(),
            last_confirmed_at: None,
            verification_status: "verified".into(),
            provenance: json!({}),
        });
        ext_ops.push(OpPayload::EdgeAdd {
            src_id: "demo.architecture".into(),
            kind: EdgeKind::LoadNext,
            dst_id: key.into(),
        });
    }
    ext_ops.push(OpPayload::EdgeAdd {
        src_id: "chaosfold.tool_a".into(),
        kind: EdgeKind::Supersedes,
        dst_id: "chaosfold.leaf1".into(),
    });
    store
        .commit_ops(ActorRef::default(), Some("personal"), ext_ops)
        .unwrap();

    // Out-of-scope check returns None without consuming pending personal deltas
    let other_scope = ScopeFilter::Exact {
        scope_id: "project:unrelated".into(),
    };
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &other_scope, t0 + Duration::minutes(24))
        .unwrap()
        .is_none());

    let delta1 = store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(25))
        .unwrap()
        .expect("should emit drift + router child delta");
    assert!(delta1.contains("[Chaosfold Graph Delta]"));
    assert!(delta1.contains("Updated externally since read (6):"));
    assert!(delta1.contains("(+1 more)"));
    assert!(delta1.contains("`chaosfold.leaf1` (superseded -> `chaosfold.tool_a`)"));
    assert!(delta1.contains("`chaosfold.leaf2` (archived)"));
    assert!(delta1.contains("New under router `demo.architecture` (+2):"));
    assert!(delta1.contains("`chaosfold.tool_a`"));
    assert!(delta1.contains("`chaosfold.tool_b`"));

    // Immediate next prompt has zero new changes -> None
    assert!(store
        .take_session_graph_delta_nudge("ses_a", &scope, t0 + Duration::minutes(26))
        .unwrap()
        .is_none());

    // 4. Long-Gap Resume (>= 1h) on an unvisited router/branch + empty last_prompt_at fallback
    let _ = crate::open_ro_index(&store);
    let t_idle_write = (t0 + Duration::minutes(90)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::MemoryUpsert {
                    id: "m_unvisited_1".into(),
                    key: "other.topic-a".into(),
                    name: "other-topic-a".into(),
                    title: "Other Topic A".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "b".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_idle_write.clone(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemoryUpsert {
                    id: "m_unvisited_2".into(),
                    key: "other.topic-b".into(),
                    name: "other-topic-b".into(),
                    title: "Other Topic B".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: false,
                    freshness_profile: "conceptual".into(),
                    description: "d".into(),
                    body: "b".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: t_idle_write,
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
            ],
        )
        .unwrap();

    // Clear last_prompt_at on a second session to exercise the `st.last_prompt_at.is_empty()` fallback to `last_watermark_at`
    store.init_session_graph_watermark("ses_b", &t0_iso).unwrap();
    {
        let conn = rusqlite::Connection::open(dir.path().join("cache/index.db")).unwrap();
        conn.execute(
            "UPDATE session_graph_state SET last_prompt_at = '' WHERE session_id = 'ses_b'",
            [],
        )
        .unwrap();
    }
    let delta_idle = store
        .take_session_graph_delta_nudge("ses_b", &scope, t0 + Duration::hours(3))
        .unwrap()
        .expect("should emit long-gap resume delta");
    assert!(delta_idle.contains("Added/updated while session idle"));
    assert!(delta_idle.contains("`other.topic-a`"));
    assert!(delta_idle.contains("`other.topic-b`"));

    // Subsequent prompt after long-gap resume (even >= 1h later with 0 new writes) stays silent
    assert!(store
        .take_session_graph_delta_nudge("ses_b", &scope, t0 + Duration::hours(5))
        .unwrap()
        .is_none());
}

#[test]
fn commit_scoped_ops_and_session_unlinked_datasets_lifecycle() {
    use kernel_core::models::AssetDescriptor;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();

    // 1. `commit_scoped_ops` empty no-op + atomic multi-scope commit
    assert!(store
        .commit_scoped_ops(ActorRef::default(), vec![])
        .unwrap()
        .is_empty());
    let ts = "2026-01-29T06:00:00Z".to_string();
    let ops = vec![
        (
            "project:acme/app".to_string(),
            OpPayload::AssetUpsert {
                id: "ast_scoped_1".into(),
                uri: "data://ws/s1/a".into(),
                title: "A".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "managed_local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "h1".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e1".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: ts.clone(),
            },
        ),
        (
            "personal".to_string(),
            OpPayload::AssetUpsert {
                id: "ast_scoped_2".into(),
                uri: "data://shared/ops/b".into(),
                title: "B".into(),
                description: "".into(),
                kind: "structured_dataset".into(),
                storage_mode: "managed".into(),
                source_url: "".into(),
                mount_name: "managed_local".into(),
                remote_prefix: "".into(),
                local_blob_sha256: "h2".into(),
                mime_type: "application/vnd.apache.parquet".into(),
                byte_size: 10,
                object_count: 1,
                etag: "e2".into(),
                schema: json!({}),
                descriptor: AssetDescriptor::default(),
                current_version: "v1".into(),
                tags: vec![],
                derived_from: vec![],
                provenance: json!({"versions": []}),
                verification_status: "verified".into(),
                timestamp: ts,
            },
        ),
    ];
    let envs = store.commit_scoped_ops(ActorRef::default(), ops).unwrap();
    assert_eq!(envs.len(), 2);
    assert_eq!(store.get_asset("data://ws/s1/a").unwrap().unwrap().scope_id, "project:acme/app");
    assert_eq!(store.get_asset("data://shared/ops/b").unwrap().unwrap().scope_id, "personal");

    // 2. Session unlinked datasets tracking, deduplication, correlated hook session propagation, partial clear, one-shot drain, and ack clear
    store
        .upsert_session("hook_unlinked_1", "claude-code", "/tmp/unlinked-repo", "/tmp/unlinked-repo", "project:acme/app")
        .unwrap();
    store
        .upsert_session("ses_cli_unlinked", "claude-code", "/tmp/unlinked-repo", "/tmp/unlinked-repo", "project:acme/app")
        .unwrap();

    assert_eq!(
        store.record_session_unlinked_datasets(Some("hook_unlinked_1"), None, &[]).unwrap(),
        0
    );
    assert_eq!(
        store
            .record_session_unlinked_datasets(
                Some("ses_cli_unlinked"),
                None,
                &["data://ws/s1/a".into(), "data://shared/ops/b".into(), "".into()],
            )
            .unwrap(),
        2
    );
    // Deduplication: re-recording same URIs changes 0 rows
    assert_eq!(
        store
            .record_session_unlinked_datasets(
                Some("hook_unlinked_1"),
                None,
                &["data://ws/s1/a".into()],
            )
            .unwrap(),
        0
    );
    // Mark persisted MUST NOT wipe pending_unlinked_datasets_json!
    store.mark_session_persisted("hook_unlinked_1").unwrap();
    store.mark_cwd_sessions_persisted("/tmp/unlinked-repo").unwrap();
    let listed = store
        .list_session_unlinked_datasets(None, Some("/tmp/unlinked-repo"))
        .unwrap();
    assert_eq!(listed, vec!["data://ws/s1/a".to_string(), "data://shared/ops/b".to_string()]);

    // Clear empty is no-op; partial clear removes only the linked URI
    assert_eq!(
        store.clear_session_unlinked_datasets(Some("hook_unlinked_1"), None, &[]).unwrap(),
        0
    );
    assert_eq!(
        store
            .clear_session_unlinked_datasets(
                Some("hook_unlinked_1"),
                None,
                &["data://ws/s1/a".into()],
            )
            .unwrap(),
        1
    );
    // One-shot drain on Stop hook
    let drained = store.take_session_unlinked_datasets("hook_unlinked_1").unwrap();
    assert_eq!(drained, vec!["data://shared/ops/b".to_string()]);
    assert!(store
        .take_session_unlinked_datasets("hook_unlinked_1")
        .unwrap()
        .is_empty());

    // Record again and verify `ack_sessions` clears pending_unlinked_datasets_json
    store
        .record_session_unlinked_datasets(Some("hook_unlinked_1"), None, &["data://ws/s1/a".into()])
        .unwrap();
    store.ack_sessions(Some("hook_unlinked_1"), None).unwrap();
    assert!(store
        .list_session_unlinked_datasets(Some("hook_unlinked_1"), None)
        .unwrap()
        .is_empty());
    assert!(store.doctor_verify().unwrap().ok);
}

#[test]
fn todo_list_status_all_and_unbounded_scope_query() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("personal"),
            vec![
                OpPayload::TodoUpsert {
                    id: "tod_01STOREOPEN00000000000001".into(),
                    workstream_id: None,
                    title: "Open task".into(),
                    description: "Open detail".into(),
                    status: "open".into(),
                    priority: 1,
                    due_at: None,
                    source: "user".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-27T00:00:00Z".into(),
                },
                OpPayload::TodoUpsert {
                    id: "tod_01STOREDONE00000000000002".into(),
                    workstream_id: None,
                    title: "Done task".into(),
                    description: String::new(),
                    status: "done".into(),
                    priority: 2,
                    due_at: None,
                    source: "agent".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-01-28T00:00:00Z".into(),
                },
            ],
        )
        .unwrap();
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:alpha"),
            vec![OpPayload::TodoUpsert {
                id: "tod_01STOREPROJ00000000000003".into(),
                workstream_id: None,
                title: "Project task".into(),
                description: String::new(),
                status: "blocked".into(),
                priority: 0,
                due_at: None,
                source: "agent".into(),
                blocker_reason: "Waiting".into(),
                tags: vec![],
                attachments: vec![],
                timestamp: "2026-01-29T00:00:00Z".into(),
            }],
        )
        .unwrap();

    // `status = Some("all")` behaves identically to `None` (no status filter)
    let all_status = store
        .list_todos(None, Some("all"), 50, &ScopeFilter::All)
        .unwrap();
    assert_eq!(all_status.len(), 3);

    // `list_all_todos_in_scope` respects scope filtering
    let personal_only = store
        .list_all_todos_in_scope(&ScopeFilter::Exact {
            scope_id: "personal".into(),
        })
        .unwrap();
    assert_eq!(personal_only.len(), 2);
    assert!(store.doctor_verify().unwrap().ok);
}

