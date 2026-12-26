use super::vault_tests::test_actor;
use kernel_core::config::RedactMode;
use kernel_core::models::EdgeKind;
use kernel_core::ops::OpPayload;
use kernel_core::vault::{
    VaultConflictPolicy, VaultExportOptions, VaultFolderRouterMode,
    VaultImportFormat, VaultImportOptions,
    VAULT_MAX_MARKDOWN_BYTES,
};
use kernel_store::{export_vault, import_vault, Store};
use serde_json::json;
use std::fs;
use tempfile::TempDir;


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
                    causality: None,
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
                causality: None,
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
}

#[test]
fn vault_import_overwrite_emits_causal_base_op_id_covering_unresolved_conflicts() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    let dir_c = TempDir::new().unwrap();
    let store_a = Store::open(dir_a.path()).unwrap();
    let store_b = Store::open(dir_b.path()).unwrap();
    let store_c = Store::open(dir_c.path()).unwrap();

    let mk_upsert = |id: &str, body: &str, ts: &str| OpPayload::MemoryUpsert {
        id: id.into(),
        key: "obsidian.shared_note".into(),
        name: "obsidian.shared_note".into(),
        title: "Shared Note".into(),
        layer: "detailed".into(),
        status: "active".into(),
        is_init: false,
        freshness_profile: "conceptual".into(),
        description: format!("Desc {body}"),
        body: body.into(),
        base_op_id: String::new(),
        causality: None,
        pattern_key: String::new(),
        component: String::new(),
        kind: String::new(),
        stage: String::new(),
        actionability: String::new(),
        recurrence_count: 1,
        last_updated_at: ts.into(),
        last_confirmed_at: None,
        verification_status: "verified".into(),
        provenance: json!({}),
    };

    // Concurrent writes on A and B -> A ingests B so A has an active conflict branch
    store_a
        .commit_ops(
            test_actor(),
            Some("personal"),
            vec![mk_upsert("mem_va", "Body from A", "2026-02-14T10:00:00Z")],
        )
        .unwrap();
    store_b
        .commit_ops(
            test_actor(),
            Some("personal"),
            vec![mk_upsert("mem_vb", "Body from B", "2026-02-14T10:01:00Z")],
        )
        .unwrap();
    let seg_a1 = store_a.seal_wal().unwrap().unwrap();
    let seg_b1 = store_b.seal_wal().unwrap().unwrap();
    let rel_seg_dir = seg_a1.parent().unwrap().strip_prefix(dir_a.path()).unwrap();
    let seg_b1_in_a = dir_a
        .path()
        .join(rel_seg_dir)
        .join(seg_b1.file_name().unwrap());
    fs::copy(&seg_b1, &seg_b1_in_a).unwrap();
    store_a
        .ingest_remote_segments(std::slice::from_ref(&seg_b1_in_a))
        .unwrap();
    let conflicted = store_a.get_memory("obsidian.shared_note").unwrap().unwrap();
    assert_eq!(conflicted.conflict_branches.len(), 1);

    // Overwrite via vault_import with actor kind "agent" (not "importer") so convergence relies on causal vv:
    let vault = TempDir::new().unwrap();
    fs::write(
        vault.path().join("shared_note.md"),
        "---\ntitle: Shared Note\n---\nMerged authoritative vault body.\n",
    )
    .unwrap();
    let agent_actor = kernel_core::ops::ActorRef {
        kind: "agent".into(),
        client: "test".into(),
        session_id: None,
    };
    let rep = import_vault(
        &store_a,
        vault.path(),
        &VaultImportOptions {
            on_conflict: VaultConflictPolicy::Overwrite,
            ..VaultImportOptions::default()
        },
        agent_actor,
    )
    .unwrap();
    assert_eq!(rep.memories_updated, 1);

    let seg_a2 = store_a.seal_wal().unwrap().unwrap();
    let ops_a2 = kernel_store::oplog::OpLogManager::read_segments(std::slice::from_ref(&seg_a2))
        .unwrap();
    let (note_base, note_causality) = ops_a2
        .iter()
        .find_map(|env| match &env.payload {
            OpPayload::MemoryUpsert {
                key,
                base_op_id,
                causality,
                ..
            } if key == "obsidian.shared_note" => Some((base_op_id.as_str(), causality.as_ref())),
            _ => None,
        })
        .expect("vault import MemoryUpsert op");
    let causality = note_causality.expect("vault import overwrite must emit MemoryCausality");
    assert_eq!(
        causality.intent,
        kernel_core::ops::MemoryContentIntent::ResolveConflicts
    );
    assert_eq!(
        causality.observed_heads.len(),
        2,
        "vault import causality must cover both conflicting dots: {:?}",
        causality.observed_heads
    );
    assert!(
        note_base.contains("dot:"),
        "vault import overwrite must emit causal dot: base_op_id, got: {note_base}"
    );

    // Replica C ingests in reverse order (seg_a2, seg_b1, seg_a1) and MUST converge with 0 diffs
    let c_seg_dir = dir_c.path().join(rel_seg_dir);
    fs::create_dir_all(&c_seg_dir).unwrap();
    let mut c_segs = Vec::new();
    for seg in [&seg_a2, &seg_b1, &seg_a1] {
        let dst = c_seg_dir.join(seg.file_name().unwrap());
        fs::copy(seg, &dst).unwrap();
        c_segs.push(dst);
    }
    store_c.ingest_remote_segments(&c_segs).unwrap();
    let diffs = store_a.diff_control_plane_with(&store_c, false).unwrap();
    assert!(diffs.is_empty(), "vault import replay diverged: {diffs:#?}");
    assert!(store_c
        .get_memory("obsidian.shared_note")
        .unwrap()
        .unwrap()
        .conflict_branches
        .is_empty());
    let doc_a = store_a.doctor_verify().unwrap();
    assert!(doc_a.ok, "store_a doctor failed: {:?}", doc_a.count_mismatches);
    let doc_c = store_c.doctor_verify().unwrap();
    assert!(doc_c.ok, "store_c doctor failed: {:?}", doc_c.count_mismatches);
}
