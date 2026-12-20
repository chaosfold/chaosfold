use kernel_core::config::RedactMode;
use kernel_core::models::{AssetDescriptor, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::vault::{
    VaultConflictPolicy, VaultExportManifest, VaultExportOptions, VaultFolderRouterMode,
    VaultImportFormat, VaultImportOptions, VaultLinkStyle, VAULT_MANIFEST_FILENAME,
    VAULT_MAX_MARKDOWN_BYTES,
};
use kernel_store::{export_vault, import_vault, Store};
use serde_json::json;
use std::fs;
use tempfile::TempDir;

fn test_actor() -> ActorRef {
    ActorRef {
        kind: "test".into(),
        client: "vault-test".into(),
        session_id: None,
    }
}

fn demo_asset_op() -> OpPayload {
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

    // Clean export on brand-new directory with no prior manifest & malformed manifest & empty store
    let fresh_clean_dir = TempDir::new().unwrap();
    let fresh_rep = export_vault(&store_a, fresh_clean_dir.path(), &clean_opts).unwrap();
    assert_eq!(fresh_rep.files_removed, 0);
    fs::write(fresh_clean_dir.path().join(VAULT_MANIFEST_FILENAME), "{bad json").unwrap();
    let corrupt_rep = export_vault(&store_a, fresh_clean_dir.path(), &clean_opts).unwrap();
    assert_eq!(corrupt_rep.files_removed, 0);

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
fn import_obsidian_and_claude_memory_cover_routers_links_redaction_conflicts_and_errors() {
    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();

    // Error checks: missing dir & missing parent
    assert!(import_vault(
        &store,
        &home.path().join("does-not-exist"),
        &VaultImportOptions::default(),
        test_actor()
    )
    .is_err());
    assert!(import_vault(
        &store,
        home.path(),
        &VaultImportOptions {
            parent: Some("missing.router".into()),
            ..VaultImportOptions::default()
        },
        test_actor()
    )
    .is_err());

    // Build realistic external Obsidian Vault
    let vault = TempDir::new().unwrap();
    fs::create_dir_all(vault.path().join(".obsidian")).unwrap();
    fs::write(vault.path().join(".obsidian/ignore.md"), "skip").unwrap();
    fs::create_dir_all(vault.path().join("Templates")).unwrap();
    fs::write(vault.path().join("Templates/tpl.md"), "{{date}}").unwrap();
    fs::create_dir_all(vault.path().join("Tech/Rust")).unwrap();
    fs::create_dir_all(vault.path().join("DupA")).unwrap();
    fs::create_dir_all(vault.path().join("DupB")).unwrap();
    fs::write(vault.path().join("chart.png"), b"\x89PNG").unwrap();
    fs::write(vault.path().join("sketch.excalidraw.md"), "{}").unwrap();

    // Folder note promotion (`Tech/README.md`) + custom frontmatter + wikilinks + relative links + embeds
    fs::write(
        vault.path().join("Tech/README.md"),
        "---\ntitle: Tech Hub\nauthor: alice\nrating: 5\ntags: [tech/systems]\naliases: [tech-home, tech-home]\nis_init: true\n---\n\n\
Overview of tech.\n\
See [[Rust Guide#Borrowing|Rust]] and [[Tech/Rust/Rust Guide]] and [Macro](../DupA/Shared.md) and [Abs](/Tech/Rust/Rust Guide.md) and [[Shared]] and [[GhostNote]] and [BadRel](./missing.md).\n\
Embeds: ![[chart.png]] ![[Rust Guide]] ![[MissingEmbedNote]]\n\
Inline #tech/systems #extra_inline\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("Tech/Rust/Rust Guide.md"),
        "# Rust Ownership\n\nDetailed rust ownership rules.\nSee [[tech-home]] and [[ambig-alias]].\n",
    )
    .unwrap();
    // Ambiguous stems (`DupA/Shared.md` and `DupB/Shared.md`) + ambiguous alias
    fs::write(
        vault.path().join("DupA/Shared.md"),
        "---\naliases: [ambig-alias]\n---\nDup A body\n",
    )
    .unwrap();
    fs::write(
        vault.path().join("DupB/Shared.md"),
        "---\naliases: [ambig-alias]\n---\nDup B body\n",
    )
    .unwrap();
    // 3-way key collision (`Foo Bar.md`, `foo-bar.md`, `foo!bar.md`) + root-level embed & direct key link
    fs::write(
        vault.path().join("Foo Bar.md"),
        "First collision note ![[root_img.png]] [[personal.hub]] [HubKey](./personal.hub.md)",
    )
    .unwrap();
    fs::write(vault.path().join("foo-bar.md"), "Second collision note").unwrap();
    fs::write(vault.path().join("foo!bar.md"), "Third collision note").unwrap();
    // Oversized file (> 2 MiB)
    fs::write(
        vault.path().join("huge.md"),
        "a".repeat((VAULT_MAX_MARKDOWN_BYTES + 10) as usize),
    )
    .unwrap();
    // Secret file (duplicate secret kind across description & body covers dedup branch)
    fs::write(
        vault.path().join("secret_note.md"),
        "---\ntitle: Secret AKIAIOSFODNN7EXAMPLE\ndescription: Key AKIAIOSFODNN7EXAMPLE\n---\nLeaked key: AKIAIOSFODNN7EXAMPLE\n",
    )
    .unwrap();

    // Symlink escaping vault root
    #[cfg(unix)]
    {
        let outside = TempDir::new().unwrap();
        let ext_file = outside.path().join("escape.md");
        fs::write(&ext_file, "outside").unwrap();
        std::os::unix::fs::symlink(&ext_file, vault.path().join("escape_link.md")).unwrap();
        std::os::unix::fs::symlink(vault.path().join("nonexistent_target"), vault.path().join("broken_link.md"))
            .unwrap();

        // 1. Dry-run with Block redaction (default)
        let dry_opts = VaultImportOptions {
            exclude: vec!["Templates/**".into()],
            dry_run: true,
            ..VaultImportOptions::default()
        };
        let dry = import_vault(&store, vault.path(), &dry_opts, test_actor()).unwrap();
        assert!(dry.dry_run);
        assert_eq!(dry.blocked_secrets.len(), 1);
        assert!(dry.warnings.iter().any(|w| w.contains("oversized")));
        assert!(dry.warnings.iter().any(|w| w.contains("escaping")));
        assert!(dry.warnings.iter().any(|w| w.contains("unreadable")));
        assert!(dry.warnings.iter().any(|w| w.contains("Key collision")));
        assert!(dry.ambiguous_links.iter().any(|s| s.contains("Shared")));
        assert!(dry.ambiguous_links.iter().any(|s| s.contains("ambig-alias")));
        assert!(dry.unresolved_links.iter().any(|s| s.contains("GhostNote")));
        assert!(dry.unresolved_links.iter().any(|s| s.contains("missing.md")));
        assert!(dry.attachments_found.iter().any(|a| a.contains("chart.png")));
        assert!(dry.attachments_found.iter().any(|a| a.contains("sketch.excalidraw.md")));
        assert!(store.list_memories(true).unwrap().is_empty());

        // 2. `--fail-on-secret` aborts cleanly
        assert!(import_vault(
            &store,
            vault.path(),
            &VaultImportOptions {
                exclude: vec!["Templates".into()],
                fail_on_secret: true,
                ..VaultImportOptions::default()
            },
            test_actor()
        )
        .is_err());

        // 3. Live import (skips secret note, commits all valid routers + notes + edges)
        let live_opts = VaultImportOptions {
            exclude: vec!["Templates/**".into()],
            ..VaultImportOptions::default()
        };
        let live = import_vault(&store, vault.path(), &live_opts, test_actor()).unwrap();
        assert!(!live.dry_run);
        assert!(live.memories_created >= 6);
        assert_eq!(live.blocked_secrets.len(), 1);

        let tech_hub = store.get_memory("obsidian.tech.readme").unwrap().unwrap();
        assert_eq!(tech_hub.layer, "abstract"); // promoted folder note!
        assert!(!tech_hub.is_init); // forced false!
        assert_eq!(tech_hub.provenance["frontmatter"]["author"], json!("alice"));
        assert!(tech_hub.tags.contains(&"tech/systems".to_string()));
        assert!(tech_hub
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Related && e.dst_id == "obsidian.tech.rust.rust-guide"));
        assert!(tech_hub
            .edges
            .iter()
            .any(|e| e.kind == EdgeKind::Related && e.dst_id == "obsidian.dupa.shared"));

        // 4. Re-run with Skip vs Overwrite
        let skipped = import_vault(&store, vault.path(), &live_opts, test_actor()).unwrap();
        assert_eq!(skipped.memories_created, 0);
        assert!(skipped.skipped_existing >= 6);

        let overwrite = import_vault(
            &store,
            vault.path(),
            &VaultImportOptions {
                exclude: vec!["Templates".into()],
                on_conflict: VaultConflictPolicy::Overwrite,
                ..VaultImportOptions::default()
            },
            test_actor(),
        )
        .unwrap();
        assert!(overwrite.memories_updated >= 6);

        // 5. Flat mode attached under existing parent router + Mask redaction mode
        let home_mask = TempDir::new().unwrap();
        fs::write(home_mask.path().join("config.toml"), "redact_mode = \"mask\"\n").unwrap();
        let store_mask = Store::open(home_mask.path()).unwrap();
        assert_eq!(store_mask.config().redact_mode, RedactMode::Mask);
        store_mask
            .commit_ops(
                test_actor(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: "p_root".into(),
                    key: "personal.hub".into(),
                    name: "personal.hub".into(),
                    title: "Hub".into(),
                    layer: "abstract".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Hub".into(),
                    body: String::new(),
                    base_op_id: String::new(),
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: String::new(),
                    stage: String::new(),
                    actionability: String::new(),
                    recurrence_count: 1,
                    last_updated_at: "2026-04-01T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: json!({}),
                }],
            )
            .unwrap();
        let flat_rep = import_vault(
            &store_mask,
            vault.path(),
            &VaultImportOptions {
                scope_id: Some("personal".into()),
                parent: Some("personal.hub".into()),
                key_prefix: Some("custom".into()),
                folder_routers: VaultFolderRouterMode::Flat,
                exclude: vec!["Templates".into()],
                ..VaultImportOptions::default()
            },
            test_actor(),
        )
        .unwrap();
        assert_eq!(flat_rep.routers_planned, 0);
        assert!(flat_rep.masked_secrets >= 1);
        let masked_mem = store_mask.get_memory("custom.secret_note").unwrap().unwrap();
        assert!(masked_mem.body.contains("[REDACTED:aws_access_key]"));
    }

    // 6. Claude Code memory format (`--format claude-memory`)
    let claude_dir = TempDir::new().unwrap();
    let claude_index_name = ["MEMORY", "md"].join(".");
    fs::write(
        claude_dir.path().join(&claude_index_name),
        "# Memory Index\n- [Testing Rules](./testing.md) — Always run coverage\n- [Sprint Goal](sprint.md) - Ship vault\n- [EmptyDesc](plain.md)\nmalformed line\n- [Broken](no-close\n",
    )
    .unwrap();
    fs::write(
        claude_dir.path().join("testing.md"),
        "---\nname: Testing Rules\ntype: feedback\ntags: [claude-memory/feedback]\n---\nNever skip tests.\n",
    )
    .unwrap();
    fs::write(
        claude_dir.path().join("sprint.md"),
        "---\nname: Sprint Goal\ntype: project\n---\nDeliver this week.\n",
    )
    .unwrap();
    fs::write(
        claude_dir.path().join("plain.md"),
        "---\nname: Plain\n---\nUntyped claude memory.\n",
    )
    .unwrap();

    let claude_rep = import_vault(
        &store,
        claude_dir.path(),
        &VaultImportOptions {
            format: VaultImportFormat::ClaudeMemory,
            ..VaultImportOptions::default()
        },
        test_actor(),
    )
    .unwrap();
    assert_eq!(claude_rep.notes_scanned, 3); // index file skipped
    let fb = store.get_memory("claude-memory.testing").unwrap().unwrap();
    assert_eq!(fb.freshness_profile, "conceptual");
    assert_eq!(fb.description, "Always run coverage");
    assert!(fb.tags.contains(&"claude-memory/feedback".to_string()));
    let prj = store.get_memory("claude-memory.sprint").unwrap().unwrap();
    assert_eq!(prj.freshness_profile, "workflow");
    assert_eq!(prj.description, "Ship vault");
    assert!(prj.tags.contains(&"claude-memory/project".to_string()));
}

#[test]
fn export_vault_exports_portable_skills_with_exec_bits_collision_fallback_clean_and_import_skip() {
    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();

    let make_skill = |id: &str,
                      uri: &str,
                      title: &str,
                      desc: &str,
                      when_to_use: &str,
                      source_url: &str,
                      schema: serde_json::Value,
                      verification_status: &str| {
        let mut descriptor = AssetDescriptor::default();
        descriptor.when_to_use = when_to_use.into();
        OpPayload::AssetUpsert {
            id: id.into(),
            uri: uri.into(),
            title: title.into(),
            description: desc.into(),
            kind: "skill".into(),
            storage_mode: "managed".into(),
            source_url: source_url.into(),
            mount_name: String::new(),
            remote_prefix: String::new(),
            local_blob_sha256: String::new(),
            mime_type: "text/markdown".into(),
            byte_size: 256,
            object_count: 1,
            etag: String::new(),
            schema,
            descriptor,
            current_version: "v2".into(),
            tags: vec![],
            derived_from: vec![],
            provenance: json!({}),
            verification_status: verification_status.into(),
            timestamp: "2026-02-03T03:00:00Z".into(),
        }
    };

    store
        .commit_scoped_ops(
            test_actor(),
            vec![
                (
                    "personal".into(),
                    OpPayload::MemoryUpsert {
                        id: "mem_sk_router".into(),
                        key: "personal.skill-router".into(),
                        name: "skill-router".into(),
                        title: "Skill Router".into(),
                        description: "Routes to demo skill".into(),
                        body: "Use demo-skill.".into(),
                        layer: "abstract".into(),
                        status: "active".into(),
                        is_init: true,
                        pattern_key: String::new(),
                        component: String::new(),
                        kind: String::new(),
                        stage: String::new(),
                        actionability: String::new(),
                        freshness_profile: "conceptual".into(),
                        verification_status: "verified".into(),
                        last_confirmed_at: None,
                        provenance: json!({}),
                        base_op_id: String::new(),
                        recurrence_count: 1,
                        last_updated_at: "2026-02-03T03:00:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::EdgeAdd {
                        src_id: "personal.skill-router".into(),
                        kind: EdgeKind::RoutesSkill,
                        dst_id: "skill://workspace/demo-skill".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::WorkstreamUpsert {
                        id: "ws_sk_skip".into(),
                        slug: "ws-sk-skip".into(),
                        title: "WS Skip".into(),
                        status: "active".into(),
                        goal: "Skip on root import".into(),
                        current_state: "Active".into(),
                        cautions: vec![],
                        decisions: vec![],
                        blockers: vec![],
                        open_questions: vec![],
                        next_steps: vec![],
                        touched_files: vec![],
                        provenance: json!({}),
                        repo_refs: vec![],
                        canvas_layout: json!({}),
                        timestamp: "2026-02-03T03:00:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::TodoUpsert {
                        id: "tod_sk_skip".into(),
                        workstream_id: Some("ws_sk_skip".into()),
                        title: "Skip todo".into(),
                        description: String::new(),
                        status: "inbox".into(),
                        priority: 2,
                        blocker_reason: String::new(),
                        due_at: None,
                        tags: vec![],
                        source: "test".into(),
                        attachments: vec![],
                        timestamp: "2026-02-03T03:00:00Z".into(),
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::LearningCapture {
                        id: "lrn_sk_skip".into(),
                        external_dl_id: None,
                        timestamp: "2026-02-03T03:00:00Z".into(),
                        source_workstream_id: None,
                        source_slug: String::new(),
                        learning_type: "pattern".into(),
                        summary: "Skip learning".into(),
                        details: String::new(),
                        why_reusable: String::new(),
                        pattern_key: String::new(),
                        related_files: vec![],
                        suggested_targets: vec![],
                        see_also: String::new(),
                        source_sections: String::new(),
                        status: "inbox".into(),
                        promoted_memory_ids: vec![],
                    },
                ),
                (
                    "personal".into(),
                    OpPayload::TimelineAppend {
                        id: "tml_sk_skip".into(),
                        timestamp: "2026-02-03T03:00:00Z".into(),
                        workstream_id: None,
                        todo_id: None,
                        kind: "milestone".into(),
                        summary: "Skip timeline".into(),
                        details: String::new(),
                        files: vec![],
                        commit_sha: String::new(),
                        metadata: json!({}),
                    },
                ),
                (
                    "personal".into(),
                    make_skill(
                        "ast_sk_1",
                        "skill://workspace/demo-skill",
                        "Demo Skill",
                        "Portable multi-file workflow skill",
                        "Use demo skill for multi-file workflows",
                        "",
                        json!({
                            "format": "skill_bundle",
                            "files": {
                                "SKILL.md": "---\nname: Demo Skill\ndescription: Portable multi-file workflow skill\n---\n# Demo Skill\n",
                                "scripts/run.sh": "#!/usr/bin/env bash\necho ok\n",
                                "references/guide.md": "# Guide\nRead me.\n"
                            }
                        }),
                        "verified",
                    ),
                ),
                // Colliding base slug `demo-skill`, without SKILL.md, empty description -> falls back to `when_to_use`
                (
                    "personal".into(),
                    make_skill(
                        "ast_sk_2",
                        "skill://other/demo-skill",
                        "Other Demo [Skill]",
                        "",
                        "Fallback when_to_use summary",
                        "",
                        json!({
                            "format": "skill_bundle",
                            "files": {
                                "guide.md": "# Alternate Entry\n"
                            }
                        }),
                        "verified",
                    ),
                ),
                // Legacy external-only skill (no inline files) with description + source_url
                (
                    "personal".into(),
                    make_skill(
                        "ast_sk_3",
                        "skill://external/ext-one",
                        "External One",
                        "External skill description",
                        "",
                        "file:///opt/skills/ext-one",
                        json!({}),
                        "verified",
                    ),
                ),
                // Legacy external-only skill with empty description & empty source_url (covers empty-desc INDEX + fallback branches)
                (
                    "personal".into(),
                    make_skill(
                        "ast_sk_4",
                        "skill://external/ext-bare",
                        "External Bare",
                        "",
                        "",
                        "",
                        json!({}),
                        "verified",
                    ),
                ),
                // Disabled skill: excluded by default, included with `include_archived: true`
                (
                    "personal".into(),
                    make_skill(
                        "ast_sk_5",
                        "skill://workspace/retired-skill",
                        "Retired Skill",
                        "Old workflow",
                        "",
                        "",
                        json!({ "inline_markdown": "# Retired\n" }),
                        "disabled",
                    ),
                ),
            ],
        )
        .unwrap();

    // 1. Default Markdown export: 4 active skills (retired excluded), multi-file unpacked with exec bits + collision suffix
    let out = TempDir::new().unwrap();
    let rep = export_vault(&store, out.path(), &VaultExportOptions::default()).unwrap();
    assert!(rep.ok);
    assert_eq!(rep.skills_exported, 4);
    assert!(out.path().join("skills/demo-skill/guide.md").is_file()); // `skill://other/demo-skill` sorts before `skill://workspace/demo-skill`
    let collided_hash = &blake3::hash(b"skill://workspace/demo-skill").to_hex()[..8];
    let ws_skill_dir = out
        .path()
        .join(format!("skills/demo-skill-{}", collided_hash));
    assert!(ws_skill_dir.join("SKILL.md").is_file());
    assert!(ws_skill_dir.join("references/guide.md").is_file());
    let run_sh = ws_skill_dir.join("scripts/run.sh");
    assert!(run_sh.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&run_sh).unwrap().permissions().mode();
        assert_ne!(mode & 0o111, 0, "exported skill script should preserve executable bit");
    }

    let ext_one_md = fs::read_to_string(out.path().join("skills/ext-one/SKILL.md")).unwrap();
    assert!(ext_one_md.contains("External skill description"));
    assert!(ext_one_md.contains("file:///opt/skills/ext-one"));
    let ext_bare_md = fs::read_to_string(out.path().join("skills/ext-bare/SKILL.md")).unwrap();
    assert!(ext_bare_md.contains("# External Bare"));
    assert!(!ext_bare_md.contains("source_url:"));
    assert!(!out.path().join("skills/retired-skill/SKILL.md").exists());

    let idx_md = fs::read_to_string(out.path().join("INDEX.md")).unwrap();
    assert!(idx_md.contains("## Skills"));
    assert!(idx_md.contains(&format!(
        "[Demo Skill](./skills/demo-skill-{}/SKILL.md)",
        collided_hash
    )));
    assert!(idx_md.contains("[Other Demo \\[Skill\\]](./skills/demo-skill/guide.md)"));
    assert!(idx_md.contains("Fallback when_to_use summary"));
    assert!(idx_md.contains("[External Bare](./skills/ext-bare/SKILL.md)"));

    // 2. Re-importing from full export root skips INDEX.md + workstreams/todos/learnings/timeline,
    //    restores skills/<slug>/ as portable Chaosfold Skills (using manifest exact URIs & versions),
    //    and atomically restores RoutesSkill edges!
    let home_imp = TempDir::new().unwrap();
    let store_imp = Store::open(home_imp.path()).unwrap();
    let imp_rep =
        import_vault(&store_imp, out.path(), &VaultImportOptions::default(), test_actor()).unwrap();
    assert_eq!(imp_rep.notes_scanned, 1);
    assert_eq!(imp_rep.skills_created, 3); // demo-skill (3 files), ext-one, ext-bare; guide-only warned
    assert_eq!(imp_rep.skills_updated, 0);
    assert_eq!(imp_rep.skills_skipped, 0);
    assert_eq!(imp_rep.edges_created, 1);
    assert!(imp_rep.warnings.iter().any(|w| w.contains("does not contain SKILL.md")));
    assert!(imp_rep.attachments_found.is_empty());

    let router_imp = store_imp.get_memory("personal.skill-router").unwrap().unwrap();
    assert!(router_imp
        .edges
        .iter()
        .any(|e| e.kind == EdgeKind::RoutesSkill && e.dst_id == "skill://workspace/demo-skill"));
    let restored_skill = store_imp
        .get_asset("skill://workspace/demo-skill")
        .unwrap()
        .expect("demo-skill restored with exact original URI");
    assert_eq!(restored_skill.kind, "skill");
    assert_eq!(restored_skill.current_version, "v2");
    assert_eq!(
        restored_skill.descriptor.when_to_use,
        "Use demo skill for multi-file workflows"
    );
    let restored_files =
        kernel_core::skill_bundle::extract_inline_skill_files(&restored_skill.schema).unwrap();
    assert_eq!(restored_files.len(), 3);
    assert!(restored_files.contains_key("scripts/run.sh"));
    assert!(restored_files.contains_key("references/guide.md"));
    assert!(store_imp.doctor_verify().unwrap().ok);

    // 2b. Conflict Skip vs Overwrite (unchanged version preserved vs changed version bumped)
    let skip_rep =
        import_vault(&store_imp, out.path(), &VaultImportOptions::default(), test_actor()).unwrap();
    assert_eq!(skip_rep.skills_skipped, 3);
    assert_eq!(skip_rep.skills_created, 0);
    assert_eq!(skip_rep.skills_updated, 0);

    let same_ov = import_vault(
        &store_imp,
        out.path(),
        &VaultImportOptions {
            on_conflict: VaultConflictPolicy::Overwrite,
            ..VaultImportOptions::default()
        },
        test_actor(),
    )
    .unwrap();
    assert_eq!(same_ov.skills_updated, 3);
    assert_eq!(
        store_imp
            .get_asset("skill://workspace/demo-skill")
            .unwrap()
            .unwrap()
            .current_version,
        "v2"
    );

    fs::write(
        ws_skill_dir.join("SKILL.md"),
        "---\nname: Demo Skill\ndescription: Updated multi-file workflow skill\n---\n# Demo Skill v3\n",
    )
    .unwrap();
    let bumped_ov = import_vault(
        &store_imp,
        out.path(),
        &VaultImportOptions {
            on_conflict: VaultConflictPolicy::Overwrite,
            ..VaultImportOptions::default()
        },
        test_actor(),
    )
    .unwrap();
    assert_eq!(bumped_ov.skills_updated, 3);
    assert_eq!(
        store_imp
            .get_asset("skill://workspace/demo-skill")
            .unwrap()
            .unwrap()
            .current_version,
        "v3"
    );

    // 2c. Standalone vault (no manifest) with standard skills/<slug>/SKILL.md, loose note, exclude, symlinks & secret guard
    let standalone_dir = TempDir::new().unwrap();
    fs::create_dir_all(standalone_dir.path().join("skills/my-standalone/scripts")).unwrap();
    fs::write(
        standalone_dir.path().join("skills/my-standalone/SKILL.md"),
        "---\nname: My Standalone\ndescription: Standard agent skill\n---\n# My Standalone\n",
    )
    .unwrap();
    fs::write(
        standalone_dir.path().join("skills/my-standalone/scripts/helper.sh"),
        "#!/usr/bin/env bash\necho hi\n",
    )
    .unwrap();
    fs::write(
        standalone_dir.path().join("skills/loose-note.md"),
        "# Loose Skill Note\nNot a skill bundle folder.\n",
    )
    .unwrap();
    fs::create_dir_all(standalone_dir.path().join("skills/misc-folder")).unwrap();
    fs::write(
        standalone_dir.path().join("skills/misc-folder/note.md"),
        "# Misc Folder Note\nRegular subfolder under skills without SKILL.md.\n",
    )
    .unwrap();
    fs::create_dir_all(standalone_dir.path().join("skills/excluded-skill")).unwrap();
    fs::write(
        standalone_dir.path().join("skills/excluded-skill/SKILL.md"),
        "---\nname: Excluded\n---\n# Excluded\n",
    )
    .unwrap();
    fs::create_dir_all(standalone_dir.path().join("skills/secret-skill/scripts")).unwrap();
    let aws_fake = format!("AKIA{}", "IOSFODNN7EXAMPLE");
    fs::write(
        standalone_dir.path().join("skills/secret-skill/SKILL.md"),
        format!("---\nname: Secret Skill\n---\nkey = {}\n", aws_fake),
    )
    .unwrap();
    fs::write(
        standalone_dir.path().join("skills/secret-skill/scripts/leak.sh"),
        format!("#!/usr/bin/env bash\necho {}\n", aws_fake),
    )
    .unwrap();
    #[cfg(unix)]
    {
        let outside = TempDir::new().unwrap();
        fs::create_dir_all(outside.path().join("ext")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("ext"),
            standalone_dir.path().join("skills/escaped-skill"),
        )
        .unwrap();
        std::os::unix::fs::symlink(
            standalone_dir.path().join("skills/does-not-exist"),
            standalone_dir.path().join("skills/dangling-skill"),
        )
        .unwrap();

        let home_st = TempDir::new().unwrap();
        let store_st = Store::open(home_st.path()).unwrap();
        let st_rep = import_vault(
            &store_st,
            standalone_dir.path(),
            &VaultImportOptions {
                scope_id: Some("project:standalone".into()),
                exclude: vec!["skills/excluded-skill".into()],
                ..VaultImportOptions::default()
            },
            test_actor(),
        )
        .unwrap();
        assert_eq!(st_rep.skills_created, 1);
        assert_eq!(st_rep.notes_scanned, 2); // loose-note.md + misc-folder/note.md imported as memories, skill dirs skipped
        assert_eq!(st_rep.blocked_secrets.len(), 1);
        assert!(st_rep.warnings.iter().any(|w| w.contains("escaping vault root")));
        assert!(st_rep.warnings.iter().any(|w| w.contains("unreadable skill entry")));
        let st_skill = store_st
            .get_asset("skill://workspace/my-standalone")
            .unwrap()
            .expect("standalone skill imported");
        assert_eq!(st_skill.scope_id, "project:standalone");
        assert_eq!(st_skill.current_version, "v1");
        assert!(store_st.get_asset("skill://workspace/excluded-skill").unwrap().is_none());

        // Mask mode redacts secret inside skill bundle instead of blocking
        let home_mask = TempDir::new().unwrap();
        let mut cfg_mask = kernel_core::config::Config::load_or_default(home_mask.path());
        cfg_mask.redact_mode = RedactMode::Mask;
        cfg_mask.save(home_mask.path()).unwrap();
        let store_mask = Store::open(home_mask.path()).unwrap();
        let mask_rep = import_vault(
            &store_mask,
            standalone_dir.path(),
            &VaultImportOptions {
                exclude: vec!["skills/excluded-skill".into()],
                ..VaultImportOptions::default()
            },
            test_actor(),
        )
        .unwrap();
        assert_eq!(mask_rep.skills_created, 2);
        assert!(mask_rep.masked_secrets >= 1);
        let masked_sk = store_mask
            .get_asset("skill://workspace/secret-skill")
            .unwrap()
            .unwrap();
        let masked_files =
            kernel_core::skill_bundle::extract_inline_skill_files(&masked_sk.schema).unwrap();
        assert!(!masked_files["SKILL.md"].contains(&aws_fake));
    }

    // 3. Wikilink + include_archived exports retired skill & wikilink skill entries in INDEX.md
    let wiki_rep = export_vault(
        &store,
        out.path(),
        &VaultExportOptions {
            link_style: VaultLinkStyle::Wikilink,
            include_archived: true,
            clean: false,
            ..VaultExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(wiki_rep.skills_exported, 5);
    assert!(out.path().join("skills/retired-skill/SKILL.md").is_file());
    let idx_wiki = fs::read_to_string(out.path().join("INDEX.md")).unwrap();
    assert!(idx_wiki.contains("[[skills/retired-skill/SKILL|Retired Skill]]"));

    // 4. `--clean` with `--memories-only` removes all exported skill files tracked in manifest
    let clean_rep = export_vault(
        &store,
        out.path(),
        &VaultExportOptions {
            memories_only: true,
            clean: true,
            ..VaultExportOptions::default()
        },
    )
    .unwrap();
    assert_eq!(clean_rep.skills_exported, 0);
    assert!(clean_rep.files_removed >= 7);
    assert!(!ws_skill_dir.join("SKILL.md").exists());
    assert!(!out.path().join("skills/retired-skill/SKILL.md").exists());
}

#[test]
fn export_vault_and_markdown_are_unbounded_past_500_rows_and_collision_free() {
    let home = TempDir::new().unwrap();
    let store = Store::open(home.path()).unwrap();
    let mut ops = Vec::new();
    let ts = "2026-02-12T10:00:00Z".to_string();

    // Two memories whose sanitized filenames collide (`domain:item` and `domain_item` -> `domain_item.md`)
    for (id, key, title) in [
        ("mem_col_1", "domain:item", "Colon Item"),
        ("mem_col_2", "domain_item", "Underscore Item"),
    ] {
        ops.push((
            "personal".to_string(),
            OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.into(),
                title: title.into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: format!("Desc for {key}"),
                body: format!("Body for {key}"),
                base_op_id: String::new(),
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: ts.clone(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            },
        ));
    }

    // > 500 todos, learnings, and timeline events to prove exports are unbounded
    for i in 0..505 {
        ops.push((
            "personal".to_string(),
            OpPayload::TodoUpsert {
                id: format!("tod_bulk_{i:04}"),
                workstream_id: None,
                title: format!("Bulk Todo {i:04}"),
                description: String::new(),
                status: "inbox".into(),
                priority: 2,
                due_at: None,
                source: "user".into(),
                blocker_reason: String::new(),
                tags: vec![],
                attachments: vec![],
                timestamp: ts.clone(),
            },
        ));
        ops.push((
            "personal".to_string(),
            OpPayload::LearningCapture {
                id: format!("lrn_bulk_{i:04}"),
                external_dl_id: None,
                timestamp: ts.clone(),
                source_workstream_id: None,
                source_slug: String::new(),
                source_sections: String::new(),
                learning_type: "observation".into(),
                pattern_key: String::new(),
                summary: format!("Bulk Learning {i:04}"),
                details: String::new(),
                why_reusable: String::new(),
                suggested_targets: vec![],
                related_files: vec![],
                see_also: String::new(),
                status: "inbox".into(),
                promoted_memory_ids: vec![],
            },
        ));
        ops.push((
            "personal".to_string(),
            OpPayload::TimelineAppend {
                id: format!("tml_bulk_{i:04}"),
                timestamp: ts.clone(),
                workstream_id: None,
                todo_id: None,
                kind: "note".into(),
                summary: format!("Bulk Timeline {i:04}"),
                details: String::new(),
                files: vec![],
                commit_sha: String::new(),
                metadata: json!({}),
            },
        ));
    }
    store.commit_scoped_ops(test_actor(), ops).unwrap();

    // 1. export_vault exports all 505 todos/learnings/timeline AND distinct files for colliding memories
    let vault_dir = TempDir::new().unwrap();
    let vrep = export_vault(&store, vault_dir.path(), &VaultExportOptions::default()).unwrap();
    assert_eq!(vrep.memories_exported, 2);
    assert_eq!(vrep.todos_exported, 505);
    assert_eq!(vrep.learnings_exported, 505);
    let mem_files: Vec<_> = fs::read_dir(vault_dir.path().join("memories"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(mem_files.len(), 2, "colliding keys must produce 2 distinct files: {mem_files:?}");
    let todo_md = fs::read_to_string(vault_dir.path().join("todos/todos.md")).unwrap();
    assert!(todo_md.contains("Bulk Todo 0000"));
    assert!(todo_md.contains("Bulk Todo 0504"));
    let lrn_md = fs::read_to_string(vault_dir.path().join("learnings/all-learnings.md")).unwrap();
    assert!(lrn_md.contains("Bulk Learning 0000"));
    assert!(lrn_md.contains("Bulk Learning 0504"));
    let tl_md = fs::read_to_string(vault_dir.path().join("timeline/timeline.md")).unwrap();
    assert!(tl_md.contains("Bulk Timeline 0000"));
    assert!(tl_md.contains("Bulk Timeline 0504"));

    // 2. export_markdown is also unbounded past 500 rows
    let md_dir = TempDir::new().unwrap();
    let mcount = kernel_store::export::export_markdown(&store, md_dir.path()).unwrap();
    assert!(mcount >= 4);
    let md_todo = fs::read_to_string(md_dir.path().join("todos/todos.md")).unwrap();
    assert!(md_todo.contains("Bulk Todo 0000"));
    assert!(md_todo.contains("Bulk Todo 0504"));
    let md_lrn = fs::read_to_string(md_dir.path().join("learnings/all-learnings.md")).unwrap();
    assert!(md_lrn.contains("Bulk Learning 0000"));
    assert!(md_lrn.contains("Bulk Learning 0504"));
    let md_tl = fs::read_to_string(md_dir.path().join("timeline/timeline.md")).unwrap();
    assert!(md_tl.contains("Bulk Timeline 0000"));
    assert!(md_tl.contains("Bulk Timeline 0504"));
}
