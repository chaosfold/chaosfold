use kernel_core::error::CoreError;
use kernel_core::skill_bundle::*;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "cf-skill-bundle-{}-{}-{}",
        tag,
        std::process::id(),
        nanos
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[test]
fn sanitize_and_frontmatter_and_slug_helpers_cover_all_branches() {
    assert_eq!(
        sanitize_bundle_rel_path(" /scripts//./run.sh ").unwrap(),
        "scripts/run.sh"
    );
    assert!(sanitize_bundle_rel_path("bad\0path").is_err());
    assert!(sanitize_bundle_rel_path("../escape.sh").is_err());
    assert!(sanitize_bundle_rel_path("   /./  ").is_err());
    assert!(sanitize_bundle_rel_path(BUNDLE_MANIFEST_FILE).is_err());

    let (n1, d1) = parse_skill_frontmatter_summary(
        "\u{feff}---\r\n# comment\r\nempty:\r\nname: \"my-skill\"\r\ndescription: 'Fast helper'\r\nother: 1\r\n---\r\n# Ignored H1\n",
    );
    assert_eq!(n1.as_deref(), Some("my-skill"));
    assert_eq!(d1.as_deref(), Some("Fast helper"));

    let (n2, d2) = parse_skill_frontmatter_summary("---\nunclosed\n# Heading Fallback\n");
    assert_eq!(n2.as_deref(), Some("Heading Fallback"));
    assert!(d2.is_none());

    let (n3, d3) = parse_skill_frontmatter_summary("#   \nplain body without heading\n");
    assert!(n3.is_none());
    assert!(d3.is_none());

    assert_eq!(
        derive_skill_cache_slug("skill://workspace/service-cluster-ops", "ast_1"),
        "service-cluster-ops"
    );
    assert_eq!(derive_skill_cache_slug("skill:///", "ast_fallback"), "ast_fallback");
    assert_eq!(derive_skill_cache_slug("skill:///", "..."), "skill");

    assert!(should_set_executable("scripts/run.SH", "echo hi"));
    assert!(should_set_executable("scripts/tool.py", "#!/usr/bin/env python3\n"));
    assert!(!should_set_executable("references/guide.md", "# Guide\n"));
}

#[test]
fn collect_and_materialize_multi_file_skill_bundle_with_self_heal_and_collision() {
    let root = unique_tmp_dir("collect");
    let skill_dir = root.join("cluster-ops");
    fs::create_dir_all(skill_dir.join("scripts/__pycache__")).unwrap();
    fs::create_dir_all(skill_dir.join("references")).unwrap();
    fs::create_dir_all(skill_dir.join(".git")).unwrap();

    fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: cluster-ops\ndescription: Manage local cluster\n---\n\n# Cluster Ops\n",
    )
    .unwrap();
    fs::write(skill_dir.join("scripts/cluster.sh"), "echo start\n").unwrap();
    fs::write(
        skill_dir.join("scripts/helper.py"),
        "#!/usr/bin/env python3\nprint('ok')\n",
    )
    .unwrap();
    fs::write(skill_dir.join("references/arch.md"), "## Architecture\n").unwrap();
    fs::write(skill_dir.join(".DS_Store"), b"junk").unwrap();
    fs::write(skill_dir.join(".git/config"), "ignored").unwrap();
    fs::write(skill_dir.join("scripts/__pycache__/x.pyc"), b"\x00\x01").unwrap();
    fs::write(skill_dir.join("references/raw.bin"), b"abc\x00def").unwrap();
    fs::write(skill_dir.join("references/bad_utf8.txt"), [0xff, 0xfe, 0xfd]).unwrap();
    fs::write(
        skill_dir.join("references/oversized.txt"),
        vec![b'a'; (MAX_SKILL_FILE_BYTES as usize) + 16],
    )
    .unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        skill_dir.join("SKILL.md"),
        skill_dir.join("references/linked.md"),
    )
    .unwrap();

    let bundle = collect_skill_bundle(&skill_dir).unwrap();
    assert_eq!(bundle.clone(), bundle);
    assert!(format!("{:?}", bundle).contains("cluster-ops"));
    assert_eq!(bundle.slug, "cluster-ops");
    assert_eq!(bundle.title, "cluster-ops");
    assert_eq!(bundle.description, "Manage local cluster");
    assert_eq!(bundle.files.len(), 4);
    assert!(bundle.skipped_files.iter().any(|s| s.ends_with("raw.bin")));
    assert!(bundle.skipped_files.iter().any(|s| s.ends_with("bad_utf8.txt")));
    assert!(bundle.skipped_files.iter().any(|s| s.ends_with("oversized.txt")));

    let schema = bundle.to_schema_json(Some("./skills/cluster-ops"));
    assert!(has_inline_skill_content(&schema));
    assert_eq!(schema["portable_rel_path"], "./skills/cluster-ops");
    assert!(schema["skipped_files"].is_array());

    let cache_dir = root.join("cache");
    let target_seed = cache_dir.join("skills/cluster-ops");
    fs::create_dir_all(target_seed.join("old_dir")).unwrap();
    fs::write(target_seed.join("old_dir/stale.txt"), "old").unwrap();
    fs::write(target_seed.join("stale_root.txt"), "old").unwrap();
    // Non-empty directory without an ownership manifest MUST be refused (protects user-authored
    // local skills in `cache/skills/<slug>` before first save).
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    // Once stamped with a valid prior ownership manifest matching disk, stale files clean up safely.
    let prior_files = std::collections::BTreeMap::from([
        ("old_dir/stale.txt".to_string(), "old".to_string()),
        ("stale_root.txt".to_string(), "old".to_string()),
    ]);
    let prior_hash = compute_skill_bundle_hash(&prior_files);
    sync_bundle_manifest(
        &target_seed,
        "skill://workspace/cluster-ops",
        &prior_hash,
        &prior_files,
    )
    .unwrap();

    let mat1 = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &schema,
        "",
    )
    .unwrap();
    assert!(!mat1.cache_hit);
    assert!(is_within_skills_cache(&cache_dir, &mat1.local_dir));
    assert!(!is_within_skills_cache(&cache_dir, &skill_dir));
    assert!(!is_within_skills_cache(&cache_dir, &root.join("missing-candidate")));
    #[cfg(unix)]
    {
        let sym_cache = root.join("sym-skills-link");
        std::os::unix::fs::symlink(&mat1.local_dir, &sym_cache).unwrap();
        assert!(is_within_skills_cache(&cache_dir, &sym_cache));
    }
    assert_eq!(mat1.clone(), mat1);
    assert!(format!("{:?}", mat1).contains("cluster-ops"));
    assert_eq!(mat1.files.len(), 4);
    assert!(!mat1.local_dir.join("old_dir").exists());
    assert!(!mat1.local_dir.join("stale_root.txt").exists());
    assert_eq!(
        mat1.entry_path.as_deref(),
        Some(mat1.local_dir.join("SKILL.md").as_path())
    );
    #[cfg(unix)]
    {
        assert!(is_executable(&mat1.local_dir.join("scripts/cluster.sh")));
        assert!(is_executable(&mat1.local_dir.join("scripts/helper.py")));
        assert!(!is_executable(&mat1.local_dir.join("references/arch.md")));
    }

    let mat2 = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &schema,
        "scripts/cluster.sh",
    )
    .unwrap();
    assert!(mat2.cache_hit);
    assert_eq!(mat2.local_path, mat1.local_dir.join("scripts/cluster.sh"));

    let mat_dir = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &schema,
        "scripts",
    )
    .unwrap();
    assert!(mat_dir.cache_hit);
    assert_eq!(mat_dir.local_path, mat1.local_dir.join("scripts"));

    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "scripts/missing.sh",
        ),
        Err(CoreError::NotFound(_))
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            mat1.local_dir.join("scripts/cluster.sh"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }
    let mat_heal_perm = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &schema,
        "",
    )
    .unwrap();
    assert!(!mat_heal_perm.cache_hit);

    // Deleting a tracked file in an active materialized cache is treated as an unpushed local edit
    // (protected from silent overwrite); removing the cache dir cleanly re-materializes it.
    fs::remove_file(mat1.local_dir.join("references/arch.md")).unwrap();
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    fs::remove_dir_all(&mat1.local_dir).unwrap();
    let mat_heal_missing = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &schema,
        "",
    )
    .unwrap();
    assert!(!mat_heal_missing.cache_hit);
    assert!(mat1.local_dir.join("references/arch.md").is_file());

    let mat_other_ns = materialize_skill_bundle(
        &cache_dir,
        "skill://other-team/cluster-ops",
        "ast_2",
        &schema,
        "",
    )
    .unwrap();
    assert_ne!(mat_other_ns.local_dir, mat1.local_dir);
    assert!(mat_other_ns.local_dir.join("SKILL.md").is_file());

    let updated_schema = json!({
        "format": "skill_bundle",
        "files": {
            "../bad": "skip",
            "non_string": 42,
            "SKILL.md": "# Updated Cluster Ops\n"
        }
    });
    let mat_updated = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/cluster-ops",
        "ast_1",
        &updated_schema,
        "",
    )
    .unwrap();
    assert!(!mat_updated.cache_hit);
    assert!(!mat_updated.local_dir.join("scripts").exists());

    // Pure v2: legacy `inline_markdown`-only schema without `files` is rejected
    let legacy_schema = json!({
        "format": "markdown",
        "inline_markdown": "# Legacy Skill\n"
    });
    assert!(materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/legacy-only",
        "ast_leg",
        &legacy_schema,
        "",
    )
    .is_err());

    let canonical_single = json!({
        "format": "skill_bundle",
        "files": { "SKILL.md": "# Canonical Skill\n" }
    });
    let mat_single = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/canonical-only",
        "ast_can",
        &canonical_single,
        "",
    )
    .unwrap();
    assert!(!mat_single.cache_hit);
    assert_eq!(
        fs::read_to_string(mat_single.local_dir.join("SKILL.md")).unwrap(),
        "# Canonical Skill\n"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn collect_and_materialize_error_paths_are_covered() {
    let root = unique_tmp_dir("errors");
    assert!(collect_skill_bundle(&root.join("missing")).is_err());

    let empty_dir = root.join("empty-skill");
    fs::create_dir_all(&empty_dir).unwrap();
    assert!(collect_skill_bundle(&empty_dir).is_err());

    let readme = root.join("README.md");
    fs::write(&readme, "# Not a skill").unwrap();
    assert!(collect_skill_bundle(&readme).is_err());

    let single_dir = root.join("...");
    fs::create_dir_all(&single_dir).unwrap();
    let big_skill = single_dir.join("SKILL.md");
    fs::write(&big_skill, vec![b'x'; (MAX_SKILL_FILE_BYTES as usize) + 8]).unwrap();
    assert!(collect_skill_bundle(&big_skill).is_err());

    fs::write(&big_skill, "# Valid Single\n").unwrap();
    let single_bundle = collect_skill_bundle(&big_skill).unwrap();
    assert_eq!(single_bundle.slug, "skill");
    assert_eq!(single_bundle.title, "Valid Single");
    fs::write(&big_skill, "Plain body without heading\n").unwrap();
    let no_title_bundle = collect_skill_bundle(&big_skill).unwrap();
    assert_eq!(no_title_bundle.title, "skill");
    let schema_no_rel = single_bundle.to_schema_json(None);
    assert!(schema_no_rel.get("portable_rel_path").is_none());
    assert!(schema_no_rel.get("skipped_files").is_none());

    let huge_dir = root.join("huge-bundle");
    fs::create_dir_all(&huge_dir).unwrap();
    fs::write(huge_dir.join("SKILL.md"), "# Huge\n").unwrap();
    let chunk = "a".repeat(500 * 1024);
    for i in 0..9 {
        fs::write(huge_dir.join(format!("part_{}.md", i)), &chunk).unwrap();
    }
    assert!(collect_skill_bundle(&huge_dir).is_err());

    assert!(!has_inline_skill_content(&json!({})));
    assert!(materialize_skill_bundle(&root, "skill://x/y", "id", &json!({}), "").is_err());

    let mut mut_bundle = single_bundle.clone();
    mut_bundle
        .files
        .insert("SKILL.md".into(), "# Sanitized\n".into());
    mut_bundle.recompute_integrity();
    assert_eq!(mut_bundle.total_bytes, "# Sanitized\n".len() as i64);
    assert_ne!(mut_bundle.bundle_blake3, single_bundle.bundle_blake3);

    let space_home = root
        .join(kernel_core::branding::DEFAULT_HOME_DIR_NAME)
        .join("spaces")
        .join("work")
        .join("store");
    assert_eq!(infer_host_user_home(&space_home), Some(root.clone()));
    let custom_hidden_home = root.join(".chaosfold").join("store");
    assert_eq!(infer_host_user_home(&custom_hidden_home), Some(root.clone()));
    assert_eq!(infer_host_user_home(&root.join("plain-store")), Some(root.clone()));

    let nested_repo = root.join("nested-git-repo");
    let nested_src = nested_repo.join("src/deep");
    fs::create_dir_all(nested_repo.join(".git")).unwrap();
    fs::create_dir_all(&nested_src).unwrap();
    let nested_proj_skill = nested_repo.join(".claude/skills/nested-sop");
    fs::create_dir_all(&nested_proj_skill).unwrap();
    fs::write(nested_proj_skill.join("SKILL.md"), "# Nested\n").unwrap();
    assert_eq!(find_git_root(&nested_src), Some(nested_repo.clone()));
    assert_eq!(find_git_root(&root), None);
    let nested_exps = find_host_skill_exposures(
        &root.join("scratch/nested-sop"),
        "nested-sop",
        Some(&root),
        Some(&nested_src),
    );
    assert_eq!(nested_exps.len(), 1);
    assert_eq!(nested_exps[0], nested_proj_skill);
    assert!(!is_host_auto_skill_entry(Path::new("bare_name")));
    assert!(!is_host_auto_skill_entry(Path::new("/tmp/.claude/skills/chaosfold")));
    assert!(!is_host_auto_skill_entry(Path::new("/tmp/.claude/skills/chaosfold-dream")));
    assert!(!is_host_auto_skill_entry(Path::new(
        "/tmp/.claude/skills/chaosfold-agent-doctor"
    )));
    assert!(is_host_auto_skill_entry(Path::new(".claude/skills/my-sop")));
    assert!(is_host_auto_skill_entry(Path::new("/Users/demo/.gemini/config/skills/my-sop")));
    assert!(!is_host_auto_skill_entry(Path::new("/tmp/scratch/my-sop")));
    assert!(find_host_skill_exposures(
        Path::new("/tmp/.claude/skills/chaosfold"),
        "chaosfold",
        Some(&root),
        None
    )
    .is_empty());
    assert!(find_host_skill_exposures(
        Path::new("/tmp/.codex/skills/chaosfold-agent-doctor"),
        kernel_core::branding::DOCTOR_SKILL_NAME,
        Some(&root),
        None
    )
    .is_empty());

    let cache_target = root.join("cache-target");
    fs::create_dir_all(&cache_target).unwrap();
    fs::write(cache_target.join("SKILL.md"), "# Cached\n").unwrap();

    let claude_copy = root.join(".claude/skills/my-sop");
    fs::create_dir_all(&claude_copy).unwrap();
    fs::write(claude_copy.join("SKILL.md"), "# Host Copy\n").unwrap();

    let agy_skills = root.join(".gemini/config/skills");
    fs::create_dir_all(&agy_skills).unwrap();
    let agy_link = agy_skills.join("my-sop");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&cache_target, &agy_link).unwrap();

    let exps = find_host_skill_exposures(&claude_copy, "my-sop", Some(&root), Some(&root));
    assert_eq!(exps.len(), 2);
    assert!(!detach_host_skill_exposure(&cache_target).unwrap());
    assert!(!detach_host_skill_exposure(&root.join(".codex/skills/missing")).unwrap());
    assert!(detach_host_skill_exposure(&agy_link).unwrap());
    assert!(cache_target.join("SKILL.md").is_file());
    assert!(detach_host_skill_exposure(&claude_copy).unwrap());
    assert!(!claude_copy.exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn verified_host_detach_preserves_unbundled_and_divergent_files_and_cache_protects_local_edits() {
    let root = unique_tmp_dir("safe-detach-and-dirty-cache");
    let claude_unbundled = root.join(".claude/skills/doc-skill");
    fs::create_dir_all(&claude_unbundled).unwrap();
    fs::write(claude_unbundled.join("SKILL.md"), "# Doc Skill\n").unwrap();
    fs::write(claude_unbundled.join("manual.pdf"), b"%PDF-1.7 binary").unwrap();
    let bundle = collect_skill_bundle(&claude_unbundled).unwrap();
    assert!(matches!(
        verify_host_exposure_safe_to_detach(&claude_unbundled, &bundle.files).unwrap(),
        HostDetachSafety::Unsafe(ref r) if r.contains("manual.pdf")
    ));
    assert!(detach_verified_host_skill_exposure(&claude_unbundled, &bundle.files)
        .unwrap()
        .is_err());
    assert!(claude_unbundled.join("manual.pdf").is_file());

    // Symlink inside host skill dir is also unsafe to detach
    let claude_nested_link = root.join(".claude/skills/link-skill");
    fs::create_dir_all(&claude_nested_link).unwrap();
    fs::write(claude_nested_link.join("SKILL.md"), "# Doc Skill\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            claude_nested_link.join("SKILL.md"),
            claude_nested_link.join("alias.md"),
        )
        .unwrap();
        assert!(matches!(
            verify_host_exposure_safe_to_detach(&claude_nested_link, &bundle.files).unwrap(),
            HostDetachSafety::Unsafe(ref r) if r.contains("symlink")
        ));
    }

    // Divergent content & missing file & single-file mismatch are refused
    let codex_divergent = root.join(".codex/skills/doc-skill");
    fs::create_dir_all(&codex_divergent).unwrap();
    fs::write(codex_divergent.join("SKILL.md"), "# Independent Codex Edits\n").unwrap();
    assert!(matches!(
        verify_host_exposure_safe_to_detach(&codex_divergent, &bundle.files).unwrap(),
        HostDetachSafety::Unsafe(ref r) if r.contains("differs")
    ));
    let claude_subset = root.join(".claude/skills/subset-skill");
    fs::create_dir_all(&claude_subset).unwrap();
    assert!(matches!(
        verify_host_exposure_safe_to_detach(&claude_subset, &bundle.files).unwrap(),
        HostDetachSafety::Unsafe(ref r) if r.contains("file set differs")
    ));
    let single_file = root.join(".claude/skills/file-skill");
    fs::write(&single_file, "# Not SKILL.md\n").unwrap();
    assert!(matches!(
        verify_host_exposure_safe_to_detach(&single_file, &bundle.files).unwrap(),
        HostDetachSafety::Unsafe(_)
    ));

    // Exact byte-for-byte copy + top-level symlink detach cleanly
    let clean_copy = root.join(".claude/skills/clean-skill");
    fs::create_dir_all(&clean_copy).unwrap();
    fs::write(clean_copy.join("SKILL.md"), "# Doc Skill\n").unwrap();
    fs::write(clean_copy.join(".DS_Store"), b"junk").unwrap();
    assert_eq!(
        verify_host_exposure_safe_to_detach(&clean_copy, &bundle.files).unwrap(),
        HostDetachSafety::SafeVerifiedCopy
    );
    assert_eq!(
        detach_verified_host_skill_exposure(&clean_copy, &bundle.files).unwrap(),
        Ok(true)
    );
    assert!(!clean_copy.exists());
    assert_eq!(
        detach_verified_host_skill_exposure(&root.join("outside-dir"), &bundle.files).unwrap(),
        Ok(false)
    );

    // Materialize v1 -> edit locally -> rematerializing v2 MUST return CoreError::Conflict
    let cache_dir = root.join("cache");
    let v1_schema = json!({
        "format": "skill_bundle",
        "files": { "SKILL.md": "# V1\n", "scripts/run.sh": "echo v1\n" }
    });
    let v2_schema = json!({
        "format": "skill_bundle",
        "files": { "SKILL.md": "# V2\n", "scripts/run.sh": "echo v2\n" }
    });
    let mat1 = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/editable-skill",
        "ast_ed",
        &v1_schema,
        "",
    )
    .unwrap();
    fs::write(mat1.local_dir.join("SKILL.md"), "# Local Unpushed Edit\n").unwrap();
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    assert_eq!(
        fs::read_to_string(mat1.local_dir.join("SKILL.md")).unwrap(),
        "# Local Unpushed Edit\n"
    );

    // Same-version self-heal must also refuse to clobber an edited file when another file is missing
    fs::remove_file(mat1.local_dir.join("scripts/run.sh")).unwrap();
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v1_schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    // Untracked local file & binary local file also trigger Conflict
    fs::write(mat1.local_dir.join("SKILL.md"), "# V1\n").unwrap();
    fs::write(mat1.local_dir.join("notes.bin"), [0xff, 0x00, 0xfe]).unwrap();
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v1_schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));

    // Corrupt manifest JSON -> Conflict; symlinked cache root -> Conflict; matching v2 files with
    // stale v1 manifest -> self-heals manifest without deadlock!
    fs::remove_file(mat1.local_dir.join("notes.bin")).unwrap();
    fs::write(mat1.local_dir.join(BUNDLE_MANIFEST_FILE), "{corrupt").unwrap();
    assert!(matches!(
        ensure_skill_cache_writable(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
        ),
        Err(CoreError::Conflict(_))
    ));
    let v1_files = extract_inline_skill_files(&v1_schema).unwrap();
    let v1_hash = compute_skill_bundle_hash(&v1_files);
    fs::write(mat1.local_dir.join("scripts/run.sh"), "echo v1\n").unwrap();
    sync_bundle_manifest(
        &mat1.local_dir,
        "skill://workspace/editable-skill",
        &v1_hash,
        &v1_files,
    )
    .unwrap();
    fs::write(mat1.local_dir.join("SKILL.md"), "# V2\n").unwrap();
    fs::write(mat1.local_dir.join("scripts/run.sh"), "echo v2\n").unwrap();
    ensure_skill_cache_writable(
        &cache_dir,
        "skill://workspace/editable-skill",
        "ast_ed",
        &v2_schema,
    )
    .unwrap();
    let healed = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/editable-skill",
        "ast_ed",
        &v2_schema,
        "",
    )
    .unwrap();
    assert!(!healed.cache_hit);

    // Same-version in-place edit OR missing tracked file MUST fail with Conflict!
    fs::write(healed.local_dir.join("scripts/run.sh"), "echo edited-in-place\n").unwrap();
    assert!(matches!(
        materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
            "",
        ),
        Err(CoreError::Conflict(_))
    ));
    fs::remove_file(healed.local_dir.join("scripts/run.sh")).unwrap();
    assert!(matches!(
        ensure_skill_cache_writable(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
        ),
        Err(CoreError::Conflict(_))
    ));
    fs::write(healed.local_dir.join("scripts/run.sh"), "echo v2\n").unwrap();

    // Non-canonical leading-space filenames must not collide with or mask tracked files
    fs::write(healed.local_dir.join(" SKILL.md"), "# Unpushed Draft\n").unwrap();
    assert!(matches!(
        ensure_skill_cache_writable(
            &cache_dir,
            "skill://workspace/editable-skill",
            "ast_ed",
            &v2_schema,
        ),
        Err(CoreError::Conflict(_))
    ));
    assert!(matches!(
        collect_skill_bundle(&healed.local_dir),
        Err(CoreError::Validation(_))
    ));
    fs::remove_file(healed.local_dir.join(" SKILL.md")).unwrap();

    // Secondary collision directory stays stable after removing the primary skill's cache directory
    let pri_mat = materialize_skill_bundle(
        &cache_dir,
        "skill://workspace/stable-col",
        "ast_c1",
        &v1_schema,
        "",
    )
    .unwrap();
    let sec_mat = materialize_skill_bundle(
        &cache_dir,
        "skill://team/stable-col",
        "ast_c2",
        &v2_schema,
        "",
    )
    .unwrap();
    assert_ne!(pri_mat.local_dir, sec_mat.local_dir);
    fs::remove_dir_all(&pri_mat.local_dir).unwrap();
    assert_eq!(
        resolve_materialized_skill_dir(&cache_dir, "skill://team/stable-col", "ast_c2"),
        sec_mat.local_dir
    );
    // If both primary and suffixed directories claim the same URI, fail closed with Conflict
    fs::create_dir_all(&pri_mat.local_dir).unwrap();
    fs::copy(
        sec_mat.local_dir.join(BUNDLE_MANIFEST_FILE),
        pri_mat.local_dir.join(BUNDLE_MANIFEST_FILE),
    )
    .unwrap();
    assert!(matches!(
        ensure_no_dual_skill_cache_dirs(&cache_dir, "skill://team/stable-col", "ast_c2"),
        Err(CoreError::Conflict(_))
    ));
    fs::remove_dir_all(&pri_mat.local_dir).unwrap();

    // Typed manifest inspection catches non-ASCII / invalid hashes, wrong URIs, and missing dirs
    assert_eq!(
        inspect_skill_cache_manifest(&root.join("missing-manifest-dir"), "skill://workspace/x"),
        SkillManifestStatus::Missing
    );
    let bad_utf8_dir = root.join("bad-utf8-manifest");
    fs::create_dir_all(&bad_utf8_dir).unwrap();
    let bad_utf8_hash = "0123456789aαbcdef0123456789abcdef0123456789abcdef0123456789abcd";
    assert_eq!(bad_utf8_hash.len(), 64);
    assert!(!bad_utf8_hash.is_char_boundary(12));
    fs::write(
        bad_utf8_dir.join(BUNDLE_MANIFEST_FILE),
        format!(
            "{{\"uri\":\"skill://workspace/x\",\"bundle_blake3\":\"{}\",\"file_count\":1}}",
            bad_utf8_hash
        ),
    )
    .unwrap();
    assert!(matches!(
        inspect_skill_cache_manifest(&bad_utf8_dir, "skill://workspace/x"),
        SkillManifestStatus::Malformed(_)
    ));
    // Single-file collector rejects NUL bytes, invalid UTF-8, and symlinks
    let single_bad_dir = root.join("single-bad");
    fs::create_dir_all(&single_bad_dir).unwrap();
    let nul_skill = single_bad_dir.join("SKILL.md");
    fs::write(&nul_skill, b"# Bad\0Nul\n").unwrap();
    assert!(matches!(collect_skill_bundle(&nul_skill), Err(CoreError::Validation(_))));
    fs::write(&nul_skill, [0xff, 0xfe, 0x01]).unwrap();
    assert!(matches!(collect_skill_bundle(&nul_skill), Err(CoreError::Validation(_))));
    #[cfg(unix)]
    {
        let sym_single_dir = root.join("single-sym");
        fs::create_dir_all(&sym_single_dir).unwrap();
        let target_md = root.join("real-target.md");
        fs::write(&target_md, "# Real\n").unwrap();
        let sym_md = sym_single_dir.join("SKILL.md");
        std::os::unix::fs::symlink(&target_md, &sym_md).unwrap();
        assert!(matches!(collect_skill_bundle(&sym_md), Err(CoreError::Validation(_))));
    }
    assert!(effective_skill_bundle_hash(&v2_schema).is_some());

    // Unmanifested authoring cache dir matching incoming bundle is safe to stamp; divergent is rejected.
    let authored_dir = cache_dir.join("skills/authored-fresh");
    fs::create_dir_all(authored_dir.join("scripts")).unwrap();
    fs::write(authored_dir.join("SKILL.md"), "# V2\n").unwrap();
    fs::write(authored_dir.join("scripts/run.sh"), "echo v2\n").unwrap();
    ensure_skill_cache_writable(
        &cache_dir,
        "skill://workspace/authored-fresh",
        "ast_af",
        &v2_schema,
    )
    .unwrap();
    fs::write(authored_dir.join("SKILL.md"), "# Divergent Draft\n").unwrap();
    assert!(matches!(
        ensure_skill_cache_writable(
            &cache_dir,
            "skill://workspace/authored-fresh",
            "ast_af",
            &v2_schema,
        ),
        Err(CoreError::Conflict(_))
    ));

    #[cfg(unix)]
    {
        let real_user_dir = root.join("real-user-skill");
        fs::create_dir_all(real_user_dir.join("scripts")).unwrap();
        fs::write(real_user_dir.join("SKILL.md"), "# V1\n").unwrap();
        fs::write(real_user_dir.join("scripts/run.sh"), "echo v1\n").unwrap();
        sync_bundle_manifest(
            &real_user_dir,
            "skill://workspace/linked-skill",
            &v1_hash,
            &v1_files,
        )
        .unwrap();
        let sym_cache_dir = cache_dir.join("skills/linked-skill");
        std::os::unix::fs::symlink(&real_user_dir, &sym_cache_dir).unwrap();
        assert!(matches!(
            materialize_skill_bundle(
                &cache_dir,
                "skill://workspace/linked-skill",
                "ast_ln",
                &v1_schema,
                "",
            ),
            Err(CoreError::Conflict(_))
        ));
        assert!(real_user_dir.join("SKILL.md").is_file());

        // S1_05: lexical `..` traversal or symlink inside cache/skills pointing outside must return false.
        let outside = root.join("outside-target");
        fs::create_dir_all(&outside).unwrap();
        let traversal = cache_dir.join("skills").join("..").join("..").join("outside-target");
        assert!(!is_within_skills_cache(&cache_dir, &traversal));
        assert!(!is_within_skills_cache(&cache_dir, &sym_cache_dir));
    }

    let _ = fs::remove_dir_all(&root);
}
