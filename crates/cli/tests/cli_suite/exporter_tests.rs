use kernel_cli::exporter::export_markdown;
use kernel_core::models::{EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use serde_json::json;
use std::fs;
use tempfile::TempDir;

#[test]
fn export_markdown_empty_store_creates_dirs_and_writes_zero_files() {
    let home = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();

    let count = export_markdown(&store, out.path()).unwrap();
    assert_eq!(count, 0);
    for sub in ["memories", "workstreams", "todos", "learnings", "timeline"] {
        assert!(out.path().join(sub).is_dir());
    }
    assert!(!out.path().join("todos/todos.md").exists());
    assert!(!out.path().join("learnings/all-learnings.md").exists());
    assert!(!out.path().join("timeline/timeline.md").exists());
}

#[test]
fn export_markdown_full_store_renders_all_entities_and_escapes() {
    let home = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();

    let actor = ActorRef {
        kind: "test".into(),
        client: "exporter-test".into(),
        session_id: None,
    };

    store
        .commit_ops(
            actor,
            None,
            vec![
                // Memory with pattern_key, aliases (including quote), special chars in key & title
                OpPayload::MemoryUpsert {
                    id: "mem_1".into(),
                    key: "domain/sub:key".into(),
                    name: "domain-sub".into(),
                    title: "Bob's Architecture Guide".into(),
                    layer: "summary".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "stable".into(),
                    description: "Core architecture overview".into(),
                    body: "## Details\nKeep layers isolated.".into(),
                    base_op_id: String::new(),
                    pattern_key: "arch.layers".into(),
                    component: "core".into(),
                    kind: "guide".into(),
                    stage: "design".into(),
                    actionability: "high".into(),
                    recurrence_count: 3,
                    last_updated_at: "2026-04-01T10:00:00Z".into(),
                    last_confirmed_at: Some("2026-04-02T10:00:00Z".into()),
                    verification_status: "verified".into(),
                    provenance: json!({}),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_1".into(),
                    field: MemorySetField::Aliases,
                    value: "bob's-alias".into(),
                },
                OpPayload::MemorySetAdd {
                    memory_id: "mem_1".into(),
                    field: MemorySetField::Tags,
                    value: "architecture".into(),
                },
                // Memory without pattern_key or aliases
                OpPayload::MemoryUpsert {
                    id: "mem_2".into(),
                    key: "plain.mem".into(),
                    name: "plain".into(),
                    title: "Plain Note".into(),
                    layer: "detailed".into(),
                    status: "deprecated".into(),
                    is_init: false,
                    freshness_profile: "workflow".into(),
                    description: "Simple description".into(),
                    body: "Body text".into(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-04-01T11:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "unverified".into(),
                    provenance: json!({}),
                },
                OpPayload::EdgeAdd {
                    src_id: "domain/sub:key".into(),
                    kind: EdgeKind::LoadNext,
                    dst_id: "plain.mem".into(),
                },
                // Workstream with references
                OpPayload::WorkstreamUpsert {
                    id: "ws_1".into(),
                    slug: "alpha-stream".into(),
                    title: "Alpha's Stream".into(),
                    status: "active".into(),
                    goal: "Ship exporter tests".into(),
                    current_state: "In progress".into(),
                    cautions: vec![],
                    decisions: vec!["Use Markdown".into()],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec!["Verify output".into()],
                    touched_files: vec!["src/exporter.rs".into()],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-04-01T12:00:00Z".into(),
                },
                OpPayload::WorkstreamAddRef {
                    ref_id: "ref_1".into(),
                    workstream_id: "ws_1".into(),
                    name: "notes.md".into(),
                    description: "Detailed notes".into(),
                    kind: "reference".into(),
                    content_md: "# Notes\nSome reference details.".into(),
                    metadata: json!({}),
                    timestamp: "2026-04-01T12:05:00Z".into(),
                },
                // Workstream without references
                OpPayload::WorkstreamUpsert {
                    id: "ws_2".into(),
                    slug: "beta-stream".into(),
                    title: "Beta Stream".into(),
                    status: "paused".into(),
                    goal: "Later".into(),
                    current_state: "Idle".into(),
                    cautions: vec![],
                    decisions: vec![],
                    blockers: vec![],
                    open_questions: vec![],
                    next_steps: vec![],
                    touched_files: vec![],
                    provenance: json!({}),
                    repo_refs: vec![],
                    canvas_layout: json!({}),
                    timestamp: "2026-04-01T12:10:00Z".into(),
                },
                // Todos: done and open
                OpPayload::TodoUpsert {
                    id: "todo_done".into(),
                    workstream_id: Some("ws_1".into()),
                    title: "Completed item".into(),
                    description: String::new(),
                    status: "done".into(),
                    priority: 1,
                    due_at: None,
                    source: "test".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-04-01T12:15:00Z".into(),
                },
                OpPayload::TodoUpsert {
                    id: "todo_open".into(),
                    workstream_id: None,
                    title: "Open item".into(),
                    description: String::new(),
                    status: "open".into(),
                    priority: 2,
                    due_at: None,
                    source: "test".into(),
                    blocker_reason: String::new(),
                    tags: vec![],
                    attachments: vec![],
                    timestamp: "2026-04-01T12:16:00Z".into(),
                },
                // Learnings: with and without external_dl_id
                OpPayload::LearningCapture {
                    id: "lrn_ext".into(),
                    external_dl_id: Some("DL-20260401-120000-ext".into()),
                    timestamp: "2026-04-01T12:00:00Z".into(),
                    source_workstream_id: Some("ws_1".into()),
                    source_slug: "alpha-stream".into(),
                    source_sections: "Notes".into(),
                    learning_type: "workflow".into(),
                    pattern_key: "pk.one".into(),
                    summary: "External learning".into(),
                    details: "Detailed explanation".into(),
                    why_reusable: "Reusable".into(),
                    suggested_targets: vec!["plain.mem".into()],
                    related_files: vec!["src/exporter.rs".into()],
                    see_also: String::new(),
                    status: "inbox".into(),
                    promoted_memory_ids: vec![],
                },
                OpPayload::LearningCapture {
                    id: "lrn_internal".into(),
                    external_dl_id: None,
                    timestamp: "2026-04-01T12:20:00Z".into(),
                    source_workstream_id: None,
                    source_slug: String::new(),
                    source_sections: String::new(),
                    learning_type: "observation".into(),
                    pattern_key: String::new(),
                    summary: "Internal learning".into(),
                    details: "Fallback ID used".into(),
                    why_reusable: String::new(),
                    suggested_targets: vec![],
                    related_files: vec![],
                    see_also: String::new(),
                    status: "curated".into(),
                    promoted_memory_ids: vec![],
                },
                // Timeline event
                OpPayload::TimelineAppend {
                    id: "tl_1".into(),
                    timestamp: "2026-04-01T13:00:00Z".into(),
                    workstream_id: Some("ws_1".into()),
                    todo_id: Some("todo_done".into()),
                    kind: "milestone".into(),
                    summary: "Exporter tests authored".into(),
                    details: String::new(),
                    files: vec!["src/exporter.rs".into()],
                    commit_sha: "abc123".into(),
                    metadata: json!({}),
                },
            ],
        )
        .unwrap();

    // 2 memories + 2 workstreams + 1 ref + 1 todos + 1 learnings + 1 timeline = 8 files
    let written = export_markdown(&store, out.path()).unwrap();
    assert_eq!(written, 8);

    // Check sanitized memory filename and lossless Obsidian/Agent YAML fields + controlled edges
    let mem1 = fs::read_to_string(out.path().join("memories/domain_sub_key.md")).unwrap();
    assert!(mem1.contains("memory_key: 'domain/sub:key'"));
    assert!(mem1.contains("title: 'Bob''s Architecture Guide'"));
    assert!(mem1.contains("description: 'Core architecture overview'"));
    assert!(mem1.contains("is_init: true"));
    assert!(mem1.contains("pattern_key: 'arch.layers'"));
    assert!(mem1.contains("aliases:\n  - 'bob''s-alias'"));
    assert!(mem1.contains("Keep layers isolated."));
    assert!(mem1.contains("- **Load Next**: [Plain Note](./plain.mem.md)"));

    let mem2 = fs::read_to_string(out.path().join("memories/plain.mem.md")).unwrap();
    assert!(mem2.contains("status: 'deprecated'"));
    assert!(!mem2.contains("pattern_key:"));
    assert!(!mem2.contains("aliases:"));

    // Check workstreams and refs
    let ws1 = fs::read_to_string(out.path().join("workstreams/alpha-stream/workstream.md")).unwrap();
    assert!(ws1.contains("title: 'Alpha''s Stream'"));
    assert!(ws1.contains("## Goal\nShip exporter tests"));
    let ref1 = fs::read_to_string(out.path().join("workstreams/alpha-stream/references/notes.md")).unwrap();
    assert!(ref1.contains("# Notes"));

    assert!(out.path().join("workstreams/beta-stream/workstream.md").exists());
    assert!(!out.path().join("workstreams/beta-stream/references").exists());

    // Check todos
    let todos_md = fs::read_to_string(out.path().join("todos/todos.md")).unwrap();
    assert!(todos_md.contains("- [x] **[P1][done]** Completed item (`todo_done`)"));
    assert!(todos_md.contains("- [ ] **[P2][open]** Open item (`todo_open`)"));

    // Check learnings
    let learnings_md = fs::read_to_string(out.path().join("learnings/all-learnings.md")).unwrap();
    assert!(learnings_md.contains("## DL-20260401-120000-ext (2026-04-01T12:00:00Z)"));
    assert!(learnings_md.contains("## lrn_internal (2026-04-01T12:20:00Z)"));

    // Check timeline
    let timeline_md = fs::read_to_string(out.path().join("timeline/timeline.md")).unwrap();
    assert!(timeline_md.contains("- `2026-04-01T13:00:00Z` **[milestone]** Exporter tests authored"));
}

#[test]
fn export_markdown_errors_when_out_dir_is_a_regular_file() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let blocker_file = dir.path().join("not_a_dir");
    fs::write(&blocker_file, "file").unwrap();

    let store = Store::open(home.path()).unwrap();
    assert!(export_markdown(&store, &blocker_file).is_err());
}
