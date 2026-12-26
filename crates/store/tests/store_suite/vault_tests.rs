use kernel_core::models::{AssetDescriptor, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::vault::{
    VaultExportManifest, VaultExportOptions, VaultImportOptions, VaultLinkStyle, VAULT_MANIFEST_FILENAME,
};
use kernel_store::{export_vault, import_vault, Store};
use serde_json::json;
use std::fs;
use tempfile::TempDir;


pub(super) fn test_actor() -> ActorRef {
    ActorRef {
        kind: "test".into(),
        client: "vault-test".into(),
        session_id: None,
    }
}

pub(super) fn demo_asset_op() -> OpPayload {
    OpPayload::AssetUpsert {
        id: "ast_1".into(),
        uri: "data://assets/report.parquet".into(),
        title: "report.parquet".into(),
        description: "demo".into(),
        kind: "table".into(),
        storage_mode: "managed".into(),
        source_url: "/tmp/report.parquet".into(),
        mount_name: String::new(),
        remote_prefix: String::new(),
        local_blob_sha256: "h1".into(),
        mime_type: "application/vnd.apache.parquet".into(),
        byte_size: 128,
        object_count: 1,
        etag: "e1".into(),
        schema: json!({}),
        descriptor: AssetDescriptor::default(),
        current_version: "v1".into(),
        tags: vec![],
        derived_from: vec![],
        provenance: json!({}),
        verification_status: "verified".into(),
        timestamp: "2026-04-01T10:00:00Z".into(),
    }
}


#[test]
fn export_vault_roundtrip_preserves_memory_graph_edges_metadata_and_safe_clean() {
    let home_a = TempDir::new().unwrap();
    let store_a = Store::open(home_a.path()).unwrap();

    // Seed rich multi-scope memory graph with all 7 EdgeKinds + workstream/todo/learning/timeline + asset
    store_a
        .commit_scoped_ops(
            test_actor(),
            vec![
                ("personal".into(), demo_asset_op()),
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_root".into(),
                        key: "personal.root".into(),
                        name: "personal.root".into(),
                        title: "Personal [Root]".into(),
                        layer: "abstract".into(),
                        status: "active".into(),
                        is_init: true,
                        freshness_profile: "conceptual".into(),
                        description: "Top personal router".into(),
                        body: "Root overview body.".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: "pk.root".into(),
                        component: "core".into(),
                        kind: "router".into(),
                        stage: "stable".into(),
                        actionability: "high".into(),
                        recurrence_count: 2,
                        last_updated_at: "2026-04-01T10:00:00Z".into(),
                        last_confirmed_at: Some("2026-04-02T10:00:00Z".into()),
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_leaf".into(),
                        key: "domain/sub:leaf".into(),
                        name: "domain/sub:leaf".into(),
                        title: "Leaf | Detail".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "workflow".into(),
                        description: String::new(),
                        body: "## Deep Dive\nPure body content.".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T10:05:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "verified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_old".into(),
                        key: "personal.old".into(),
                        name: "personal.old".into(),
                        title: "Old Note".into(),
                        layer: "abstract".into(),
                        status: "archived".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: String::new(),
                        body: String::new(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T09:00:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: String::new(),
                        provenance: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.old".into(),
                        kind: EdgeKind::Related,
                        dst_id: "personal.root".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_old2".into(),
                        key: "personal.old_b".into(),
                        name: "personal.old_b".into(),
                        title: "Old Router B".into(),
                        layer: "abstract".into(),
                        status: "archived".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: "Second non-init router".into(),
                        body: "Body b".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T09:05:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: String::new(),
                        provenance: json!({}),
                    },
                ),
                (
                    "project:alpha".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_orphan2".into(),
                        key: "alpha.orphan_b".into(),
                        name: "alpha.orphan_b".into(),
                        title: "Alpha Orphan B".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "code-env".into(),
                        description: "Second alpha orphan".into(),
                        body: "Alpha body b".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T10:11:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "unverified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "---".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_blank_scope".into(),
                        key: "blank.scope".into(),
                        name: "blank.scope".into(),
                        title: "Blank Scope".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        description: String::new(),
                        body: "x".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T09:30:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: String::new(),
                        provenance: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemorySetAdd {
                        memory_id: "m_root".into(),
                        field: MemorySetField::Tags,
                        value: "kernel/layer/abstract".into(),
                    },
                ),
                (
                    "project:alpha".into(),
                    OpPayload::MemoryUpsert {
                        id: "m_orphan".into(),
                        key: "alpha.orphan".into(),
                        name: "alpha.orphan".into(),
                        title: "Alpha Orphan".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "code-env".into(),
                        description: "Unlinked alpha note".into(),
                        body: "Alpha body".into(),
                        base_op_id: String::new(),
                        causality: None,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-04-01T10:10:00Z".into(),
                        last_confirmed_at: None,
                        verification_status: "unverified".into(),
                        provenance: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemorySetAdd {
                        memory_id: "m_root".into(),
                        field: MemorySetField::Tags,
                        value: "architecture".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemorySetAdd {
                        memory_id: "m_root".into(),
                        field: MemorySetField::Aliases,
                        value: "root-alias".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemorySetAdd {
                        memory_id: "m_root".into(),
                        field: MemorySetField::RelatedFiles,
                        value: "crates/core/src/vault.rs".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::MemorySetAdd {
                        memory_id: "m_root".into(),
                        field: MemorySetField::RelatedSymbols,
                        value: "export_vault".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.root".into(),
                        kind: EdgeKind::LoadNext,
                        dst_id: "domain/sub:leaf".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.root".into(),
                        kind: EdgeKind::Abstracts,
                        dst_id: "domain/sub:leaf".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "domain/sub:leaf".into(),
                        kind: EdgeKind::SubsumedBy,
                        dst_id: "personal.root".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "domain/sub:leaf".into(),
                        kind: EdgeKind::Supersedes,
                        dst_id: "personal.old".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "domain/sub:leaf".into(),
                        kind: EdgeKind::Related,
                        dst_id: "alpha.orphan".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.root".into(),
                        kind: EdgeKind::GovernsAsset,
                        dst_id: "data://assets/report.parquet".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.root".into(),
                        kind: EdgeKind::RoutesSkill,
                        dst_id: "skill-missing".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::WorkstreamUpsert {
                        id: "ws_1".into(),
                        slug: "ws-one".into(),
                        title: "WS One".into(),
                        status: "active".into(),
                        goal: "Ship vault".into(),
                        current_state: "Ready".into(),
                        cautions: vec!["Never break replay".into()],
                        decisions: vec![],
                        blockers: vec![],
                        open_questions: vec![],
                        next_steps: vec![],
                        touched_files: vec![],
                        provenance: json!({}),
                        repo_refs: vec![],
                        canvas_layout: json!({}),
                        timestamp: "2026-04-01T10:15:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::WorkstreamUpsert {
                        id: "ws_empty".into(),
                        slug: "ws-empty".into(),
                        title: "WS Empty".into(),
                        status: "active".into(),
                        goal: "No cautions or refs".into(),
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
                        timestamp: "2026-04-01T10:15:30Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::WorkstreamAddRef {
                        ref_id: "ref_1".into(),
                        workstream_id: "ws_1".into(),
                        name: "spec.md".into(),
                        description: "spec".into(),
                        kind: "reference".into(),
                        content_md: "# Spec\nDetails.".into(),
                        metadata: json!({}),
                        timestamp: "2026-04-01T10:16:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::TodoUpsert {
                        id: "tod_1".into(),
                        workstream_id: Some("ws_1".into()),
                        title: "Check export".into(),
                        description: String::new(),
                        status: "open".into(),
                        priority: 1,
                        due_at: Some("2026-05-01".into()),
                        source: "test".into(),
                        blocker_reason: String::new(),
                        tags: vec![],
                        attachments: vec![],
                        timestamp: "2026-04-01T10:17:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::LearningCapture {
                        id: "lrn_1".into(),
                        external_dl_id: None,
                        timestamp: "2026-04-01T10:18:00Z".into(),
                        source_workstream_id: None,
                        source_slug: String::new(),
                        source_sections: String::new(),
                        learning_type: "correction".into(),
                        pattern_key: String::new(),
                        summary: "Parse controlled edges before stripping".into(),
                        details: "Otherwise typed edges degrade".into(),
                        why_reusable: "Always".into(),
                        suggested_targets: vec![],
                        related_files: vec![],
                        see_also: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::TimelineAppend {
                        id: "tl_1".into(),
                        timestamp: "2026-04-01T10:19:00Z".into(),
                        workstream_id: Some("ws_1".into()),
                        todo_id: None,
                        kind: "milestone".into(),
                        summary: "Exported".into(),
                        details: String::new(),
                        files: vec![],
                        commit_sha: String::new(),
                        metadata: json!({}),
                    },
                ),
            ],
        )
        .unwrap();

    // 1. Export full Vault with Markdown relative links + include_archived
    let vault_dir = TempDir::new().unwrap();
    let exp_opts = VaultExportOptions {
        scope: "all".into(),
        link_style: VaultLinkStyle::Markdown,
        memories_only: false,
        include_archived: true,
        clean: false,
        space: "default".into(),
    };
    let rep = export_vault(&store_a, vault_dir.path(), &exp_opts).unwrap();
    assert!(rep.ok);
    assert_eq!(rep.memories_exported, 7);
    assert_eq!(rep.edges_exported, 8);
    assert_eq!(rep.workstreams_exported, 2);
    assert_eq!(rep.todos_exported, 1);
    assert_eq!(rep.learnings_exported, 1);
    assert_eq!(rep.timeline_exported, 1);
    assert!(vault_dir.path().join("INDEX.md").is_file());
    assert!(vault_dir.path().join(VAULT_MANIFEST_FILENAME).is_file());
    let index_content = fs::read_to_string(vault_dir.path().join("INDEX.md")).unwrap();
    assert!(index_content.contains("./memories/personal.root.md"));
    assert!(index_content.contains("### Other Notes"));
    assert!(index_content.contains("./memories/alpha.orphan.md"));

    // 2. Round-trip import into clean Store B (pre-seeded with ast_1 so GovernsAsset restores while RoutesSkill warns)
    let home_b = TempDir::new().unwrap();
    let store_b = Store::open(home_b.path()).unwrap();
    store_b
        .commit_ops(test_actor(), Some("personal"), vec![demo_asset_op()])
        .unwrap();

    // Only import `memories/` subdir (or whole vault dir; importing whole dir should skip INDEX.md & non-chaosfold workstreams?
    // Import `memories/` directly for clean Memory Graph round-trip!)
    let imp_opts = VaultImportOptions {
        preserve_init: true,
        ..VaultImportOptions::default()
    };
    let imp_rep = import_vault(&store_b, &vault_dir.path().join("memories"), &imp_opts, test_actor()).unwrap();
    assert!(imp_rep.ok);
    assert_eq!(imp_rep.notes_scanned, 7);
    assert_eq!(imp_rep.memories_created, 7);
    assert_eq!(imp_rep.routers_planned, 0);
    assert_eq!(imp_rep.edges_created, 7); // 6 memory edges + 1 GovernsAsset; RoutesSkill warned
    assert!(imp_rep.warnings.iter().any(|w| w.contains("skill-missing")));

    let root_b = store_b.get_memory("personal.root").unwrap().unwrap();
    assert_eq!(root_b.layer, "abstract");
    assert!(root_b.is_init);
    assert_eq!(root_b.description, "Top personal router");
    assert_eq!(root_b.body.trim(), "Root overview body.");
    assert!(!root_b.body.contains("chaosfold:links"));
    assert_eq!(root_b.pattern_key, "pk.root");
    assert_eq!(root_b.component, "core");
    assert_eq!(root_b.kind, "router");
    assert_eq!(root_b.stage, "stable");
    assert_eq!(root_b.actionability, "high");
    assert_eq!(root_b.verification_status, "verified");
    assert_eq!(root_b.last_confirmed_at.as_deref(), Some("2026-04-02T10:00:00Z"));
    assert_eq!(root_b.tags, vec!["architecture"]); // synthetic kernel/layer/* & kernel/scope/* stripped!
    assert_eq!(root_b.aliases, vec!["root-alias"]);
    assert_eq!(root_b.related_files, vec!["crates/core/src/vault.rs"]);
    assert_eq!(root_b.related_symbols, vec!["export_vault"]);
    assert!(root_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::LoadNext && e.dst_id == "domain/sub:leaf"));
    assert!(root_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Abstracts && e.dst_id == "domain/sub:leaf"));
    assert!(root_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::GovernsAsset && e.dst_id == "data://assets/report.parquet"));

    let leaf_b = store_b.get_memory("domain/sub:leaf").unwrap().unwrap();
    assert_eq!(leaf_b.body.trim(), "## Deep Dive\nPure body content.");
    assert!(leaf_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::SubsumedBy && e.dst_id == "personal.root"));
    assert!(leaf_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Supersedes && e.dst_id == "personal.old"));
    assert!(leaf_b
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::Related && e.dst_id == "alpha.orphan"));

    let alpha_b = store_b.get_memory("alpha.orphan").unwrap().unwrap();
    assert_eq!(alpha_b.scope_id, "project:alpha");

    // Verify 100% Snapshot+OpLog replayability parity!
    let doc = store_b.doctor_verify().unwrap();
    assert!(doc.ok, "doctor_verify failed: {:?}", doc);

    // 3. Test Wikilink export + scope filter + safe --clean preserving .obsidian/ and user files + rejecting unsafe manifest paths
    fs::create_dir_all(vault_dir.path().join(".obsidian")).unwrap();
    fs::write(vault_dir.path().join(".obsidian/app.json"), "{}").unwrap();
    fs::write(vault_dir.path().join("MyPersonalNote.md"), "# Keep me").unwrap();
    // Inject an unsafe path in manifest to verify is_safe_manifest_rel_path guard
    let mut man: VaultExportManifest =
        serde_json::from_str(&fs::read_to_string(vault_dir.path().join(VAULT_MANIFEST_FILENAME)).unwrap())
            .unwrap();
    man.files.push("../outside.md".into());
    man.files.push(".obsidian/app.json".into());
    man.files.push("memories/already_deleted.md".into());
    fs::write(
        vault_dir.path().join(VAULT_MANIFEST_FILENAME),
        serde_json::to_string_pretty(&man).unwrap(),
    )
    .unwrap();

    let clean_opts = VaultExportOptions {
        scope: "personal".into(),
        link_style: VaultLinkStyle::Wikilink,
        memories_only: true,
        include_archived: false,
        clean: true,
        space: "default".into(),
    };
    let clean_rep = export_vault(&store_a, vault_dir.path(), &clean_opts).unwrap();
    assert_eq!(clean_rep.memories_exported, 2); // excludes archived personal.old & project:alpha
    assert!(clean_rep.files_removed >= 4); // old memories + workstreams/todos/learnings/timeline removed
    assert!(!vault_dir.path().join("memories/alpha.orphan.md").exists());
    assert!(!vault_dir.path().join("memories/personal.old.md").exists());
    assert!(vault_dir.path().join(".obsidian/app.json").exists());
    assert!(vault_dir.path().join("MyPersonalNote.md").exists());
    let wiki_root = fs::read_to_string(vault_dir.path().join("memories/personal.root.md")).unwrap();
    assert!(wiki_root.contains("[[domain_sub_leaf|Leaf   Detail]]"));

    // Clean export on brand-new directory with no prior manifest succeeds; corrupt manifest fails closed!
    let fresh_clean_dir = TempDir::new().unwrap();
    let fresh_rep = export_vault(&store_a, fresh_clean_dir.path(), &clean_opts).unwrap();
    assert_eq!(fresh_rep.files_removed, 0);
    let idx_before_corrupt = fs::read_to_string(fresh_clean_dir.path().join("INDEX.md")).unwrap();
    fs::write(fresh_clean_dir.path().join(VAULT_MANIFEST_FILENAME), "{bad json").unwrap();
    let corrupt_err = export_vault(&store_a, fresh_clean_dir.path(), &clean_opts).unwrap_err();
    assert!(corrupt_err.to_string().contains("corrupt"));
    assert_eq!(
        fs::read_to_string(fresh_clean_dir.path().join("INDEX.md")).unwrap(),
        idx_before_corrupt
    );

    let empty_home = TempDir::new().unwrap();
    let empty_store = Store::open(empty_home.path()).unwrap();
    let empty_out = TempDir::new().unwrap();
    let empty_rep = export_vault(&empty_store, empty_out.path(), &VaultExportOptions::default()).unwrap();
    assert_eq!(empty_rep.memories_exported, 0);
    assert_eq!(empty_rep.todos_exported, 0);

    // Re-importing from vault root with `.vault-export-manifest.json` skips INDEX.md automatically
    let home_c = TempDir::new().unwrap();
    let store_c = Store::open(home_c.path()).unwrap();
    let imp_c = import_vault(&store_c, vault_dir.path(), &VaultImportOptions::default(), test_actor()).unwrap();
    assert_eq!(imp_c.notes_scanned, 3); // 2 memories + MyPersonalNote.md, INDEX.md skipped!
}

#[test]
fn vault_export_preserves_unmanaged_modified_v1_cross_space_and_symlink_targets() {
    use kernel_core::vault::{VaultExportManifest, VAULT_MANIFEST_FORMAT_VERSION};

    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();
    store
        .commit_scoped_ops(
            test_actor(),
            vec![
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_safe_1".into(),
                        key: "personal.alpha".into(),
                        name: "personal-alpha".into(),
                        title: "Alpha Note".into(),
                        description: "Alpha desc".into(),
                        body: "Alpha body".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: Some("2026-04-02T10:00:00Z".into()),
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
                (
                    "project:beta".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_safe_2".into(),
                        key: "Personal.Alpha".into(),
                        name: "personal-alpha-case".into(),
                        title: "Beta Case Note".into(),
                        description: "Case collision test".into(),
                        body: "Beta body".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: Some("2026-04-02T10:00:00Z".into()),
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
                (
                    "project:beta".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_safe_3".into(),
                        key: "beta.stale".into(),
                        name: "beta-stale".into(),
                        title: "Beta Stale Note".into(),
                        description: "Clean preservation test".into(),
                        body: "Stale body".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: Some("2026-04-02T10:00:00Z".into()),
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
            ],
        )
        .unwrap();

    // 1. Pre-existing handwritten INDEX.md in an existing Obsidian directory:
    //    export_vault MUST refuse BEFORE writing any files and leave INDEX.md untouched.
    let existing_obsidian = TempDir::new().unwrap();
    fs::write(existing_obsidian.path().join("INDEX.md"), "# Handwritten User Index\n").unwrap();
    let err_idx = export_vault(&store, existing_obsidian.path(), &VaultExportOptions::default())
        .unwrap_err();
    assert!(err_idx.to_string().contains("unmanaged existing file 'INDEX.md'"));
    assert_eq!(
        fs::read_to_string(existing_obsidian.path().join("INDEX.md")).unwrap(),
        "# Handwritten User Index\n"
    );
    assert!(!existing_obsidian.path().join("memories").exists());
    assert!(!existing_obsidian.path().join(VAULT_MANIFEST_FILENAME).exists());

    // 2. Clean v2 export disambiguates case-insensitive filename collisions & records per-file digests
    let out = TempDir::new().unwrap();
    let rep = export_vault(&store, out.path(), &VaultExportOptions::default()).unwrap();
    assert_eq!(rep.memories_exported, 3);
    let man: VaultExportManifest =
        serde_json::from_str(&fs::read_to_string(out.path().join(VAULT_MANIFEST_FILENAME)).unwrap())
            .unwrap();
    assert_eq!(man.format_version, VAULT_MANIFEST_FORMAT_VERSION);
    assert_eq!(man.space, "default");
    assert_eq!(man.file_digests.len(), rep.files_written);
    // All 3 memories exist under distinct case-folded paths (even Personal.Alpha vs personal.alpha)
    let lower_mem_paths: std::collections::BTreeSet<String> = man
        .files
        .iter()
        .filter(|p| p.starts_with("memories/"))
        .map(|p| p.to_ascii_lowercase())
        .collect();
    assert_eq!(lower_mem_paths.len(), 3);

    // 3. Modifying a managed file blocks overwrite AND is preserved during narrowed --clean!
    let stale_rel = "memories/beta.stale.md";
    fs::write(out.path().join(stale_rel), "# User Edited After Export\n").unwrap();
    let err_mod = export_vault(&store, out.path(), &VaultExportOptions::default()).unwrap_err();
    assert!(err_mod.to_string().contains("modified externally"));
    assert_eq!(
        fs::read_to_string(out.path().join(stale_rel)).unwrap(),
        "# User Edited After Export\n"
    );

    // Narrowed --clean exporting only project:beta removes unmodified personal.alpha-* while preserving user-modified beta.stale?
    // Even better: narrow to `project:beta` would try to write beta.stale.md; narrow to `personal` with a distinct non-colliding scope:
    let clean_dir = TempDir::new().unwrap();
    let home_clean = TempDir::new().unwrap();
    let store_clean = Store::open(home_clean.path()).unwrap();
    store_clean
        .commit_scoped_ops(
            test_actor(),
            vec![
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_c1".into(),
                        key: "personal.keep".into(),
                        name: "personal-keep".into(),
                        title: "Keep".into(),
                        description: "Keep".into(),
                        body: "Keep".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: None,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
                (
                    "project:beta".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_c2".into(),
                        key: "beta.unmodified".into(),
                        name: "beta-unmodified".into(),
                        title: "Unmodified".into(),
                        description: "Unmodified".into(),
                        body: "Unmodified".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: None,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
                (
                    "project:beta".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_c3".into(),
                        key: "beta.edited".into(),
                        name: "beta-edited".into(),
                        title: "Edited".into(),
                        description: "Edited".into(),
                        body: "Edited".into(),
                        layer: "detailed".into(),
                        status: "active".into(),
                        is_init: false,
                        freshness_profile: "conceptual".into(),
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        verification_status: "verified".into(),
                        last_confirmed_at: None,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        causality: None,
                        recurrence_count: 1,
                        last_updated_at: "2026-04-02T10:00:00Z".into(),
                    },
                ),
            ],
        )
        .unwrap();
    export_vault(&store_clean, clean_dir.path(), &VaultExportOptions::default()).unwrap();
    fs::write(
        clean_dir.path().join("memories/beta.edited.md"),
        "# User Edited Stale File\n",
    )
    .unwrap();
    let clean_personal = VaultExportOptions {
        scope: "personal".into(),
        memories_only: true,
        clean: true,
        ..VaultExportOptions::default()
    };
    let clean_rep = export_vault(&store_clean, clean_dir.path(), &clean_personal).unwrap();
    assert_eq!(clean_rep.memories_exported, 1);
    assert_eq!(clean_rep.files_removed, 1); // beta.unmodified.md removed, beta.edited.md preserved!
    assert!(!clean_dir.path().join("memories/beta.unmodified.md").exists());
    assert_eq!(
        fs::read_to_string(clean_dir.path().join("memories/beta.edited.md")).unwrap(),
        "# User Edited Stale File\n"
    );

    // 4. Legacy v1 manifest (no file_digests) MUST NOT authorize overwriting or deleting existing files
    let v1_dir = TempDir::new().unwrap();
    export_vault(&store, v1_dir.path(), &VaultExportOptions::default()).unwrap();
    let mut v1_man: VaultExportManifest =
        serde_json::from_str(&fs::read_to_string(v1_dir.path().join(VAULT_MANIFEST_FILENAME)).unwrap())
            .unwrap();
    v1_man.format_version = 1;
    v1_man.file_digests.clear();
    fs::write(
        v1_dir.path().join(VAULT_MANIFEST_FILENAME),
        serde_json::to_string_pretty(&v1_man).unwrap(),
    )
    .unwrap();
    let err_v1 = export_vault(&store, v1_dir.path(), &VaultExportOptions::default()).unwrap_err();
    assert!(err_v1.to_string().contains("no trusted digest"));

    // 5. Cross-space export refuses to overwrite directory owned by another space
    let cross_dir = TempDir::new().unwrap();
    export_vault(&store, cross_dir.path(), &VaultExportOptions::default()).unwrap();
    let mut other_man: VaultExportManifest = serde_json::from_str(
        &fs::read_to_string(cross_dir.path().join(VAULT_MANIFEST_FILENAME)).unwrap(),
    )
    .unwrap();
    other_man.space = "other-space".into();
    fs::write(
        cross_dir.path().join(VAULT_MANIFEST_FILENAME),
        serde_json::to_string_pretty(&other_man).unwrap(),
    )
    .unwrap();
    let err_space = export_vault(&store, cross_dir.path(), &VaultExportOptions::default()).unwrap_err();
    assert!(err_space.to_string().contains("belongs to space 'other-space'"));

    // 6. Symlink output dir and symlink target file are rejected fail-closed
    #[cfg(unix)]
    {
        let sym_root = TempDir::new().unwrap();
        let real_target = sym_root.path().join("real_target");
        fs::create_dir_all(&real_target).unwrap();
        let sym_out = sym_root.path().join("sym_out");
        std::os::unix::fs::symlink(&real_target, &sym_out).unwrap();
        let err_sym_dir = export_vault(&store, &sym_out, &VaultExportOptions::default()).unwrap_err();
        assert!(err_sym_dir.to_string().contains("symlink"));

        let sym_file_dir = TempDir::new().unwrap();
        let secret = sym_root.path().join("outside.md");
        fs::write(&secret, "sensitive").unwrap();
        std::os::unix::fs::symlink(&secret, sym_file_dir.path().join("INDEX.md")).unwrap();
        let err_sym_file =
            export_vault(&store, sym_file_dir.path(), &VaultExportOptions::default()).unwrap_err();
        assert!(err_sym_file.to_string().contains("symlink"));
        assert_eq!(fs::read_to_string(&secret).unwrap(), "sensitive");

        let sym_parent_dir = TempDir::new().unwrap();
        std::os::unix::fs::symlink(&real_target, sym_parent_dir.path().join("memories")).unwrap();
        let err_sym_parent =
            export_vault(&store, sym_parent_dir.path(), &VaultExportOptions::default()).unwrap_err();
        assert!(err_sym_parent.to_string().contains("symlink"));
    }

    // 7. Non-clean narrowed export carries forward unmodified managed digests (so subsequent full export succeeds)
    let carry_dir = TempDir::new().unwrap();
    export_vault(&store_clean, carry_dir.path(), &VaultExportOptions::default()).unwrap();
    let narrow_no_clean = VaultExportOptions {
        scope: "personal".into(),
        memories_only: true,
        clean: false,
        ..VaultExportOptions::default()
    };
    let carry_rep = export_vault(&store_clean, carry_dir.path(), &narrow_no_clean).unwrap();
    assert_eq!(carry_rep.files_removed, 0);
    let carry_man: VaultExportManifest = serde_json::from_str(
        &fs::read_to_string(carry_dir.path().join(VAULT_MANIFEST_FILENAME)).unwrap(),
    )
    .unwrap();
    assert!(carry_man.file_digests.contains_key("memories/beta.unmodified.md"));
    export_vault(&store_clean, carry_dir.path(), &VaultExportOptions::default()).unwrap();

    // 8. Structural path hazards, unsupported manifest versions, and mismatched opts.space fail closed
    let hazard_root = TempDir::new().unwrap();
    let file_as_out = hazard_root.path().join("file_not_dir");
    fs::write(&file_as_out, "x").unwrap();
    assert!(export_vault(&store, &file_as_out, &VaultExportOptions::default()).is_err());

    let dir_as_man = hazard_root.path().join("dir_as_man");
    fs::create_dir_all(dir_as_man.join(VAULT_MANIFEST_FILENAME)).unwrap();
    assert!(export_vault(&store, &dir_as_man, &VaultExportOptions::default()).is_err());

    let file_as_parent = hazard_root.path().join("file_as_parent");
    fs::create_dir_all(&file_as_parent).unwrap();
    fs::write(file_as_parent.join("memories"), "blocker").unwrap();
    assert!(export_vault(&store, &file_as_parent, &VaultExportOptions::default()).is_err());

    let dir_as_target = hazard_root.path().join("dir_as_target");
    fs::create_dir_all(dir_as_target.join("INDEX.md")).unwrap();
    assert!(export_vault(&store, &dir_as_target, &VaultExportOptions::default()).is_err());

    for bad_ver in [0u32, VAULT_MANIFEST_FORMAT_VERSION + 5] {
        let bad_ver_dir = hazard_root.path().join(format!("bad_ver_{bad_ver}"));
        fs::create_dir_all(&bad_ver_dir).unwrap();
        let bad_man = VaultExportManifest {
            format_version: bad_ver,
            space: "default".into(),
            exported_at: "2026-04-02T10:00:00Z".into(),
            link_style: "markdown".into(),
            files: vec![],
            file_digests: std::collections::BTreeMap::new(),
            skills: vec![],
        };
        fs::write(
            bad_ver_dir.join(VAULT_MANIFEST_FILENAME),
            serde_json::to_string(&bad_man).unwrap(),
        )
        .unwrap();
        assert!(export_vault(&store, &bad_ver_dir, &VaultExportOptions::default()).is_err());
    }

    let bad_space_opts = VaultExportOptions {
        space: "other-space".into(),
        ..VaultExportOptions::default()
    };
    assert!(export_vault(&store, &hazard_root.path().join("mismatch"), &bad_space_opts).is_err());
}

