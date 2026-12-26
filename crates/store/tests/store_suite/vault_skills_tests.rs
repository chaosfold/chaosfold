use super::vault_tests::test_actor;
use kernel_core::config::RedactMode;
use kernel_core::models::{AssetDescriptor, EdgeKind};
use kernel_core::ops::OpPayload;
use kernel_core::vault::{
    VaultConflictPolicy, VaultExportOptions, VaultImportOptions, VaultLinkStyle,
};
use kernel_store::{export_vault, import_vault, Store};
use serde_json::json;
use std::fs;
use tempfile::TempDir;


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
                        causality: None,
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
                        json!({ "files": { "SKILL.md": "# Retired\n" } }),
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

    let orig_ws_skill_md = fs::read_to_string(ws_skill_dir.join("SKILL.md")).unwrap();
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

    // 3. Re-exporting over externally modified skill file fails closed; restoring original digest allows clean re-export
    assert!(export_vault(&store, out.path(), &VaultExportOptions::default()).is_err());
    fs::write(ws_skill_dir.join("SKILL.md"), &orig_ws_skill_md).unwrap();

    // Wikilink + include_archived exports retired skill & wikilink skill entries in INDEX.md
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

