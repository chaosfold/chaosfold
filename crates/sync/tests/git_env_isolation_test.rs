use anyhow::Result;
use kernel_core::config::{GitSyncConfig, SyncConfig, SyncEncryptionMode};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_store::Store;
use kernel_sync::SyncEngine;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn run_git_ok(cwd: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .env_remove("GIT_AUTHOR_DATE")
        .env_remove("GIT_COMMITTER_NAME")
        .env_remove("GIT_COMMITTER_EMAIL")
        .env_remove("GIT_COMMITTER_DATE")
        .args(args)
        .output()
        .expect("git spawn");
    assert!(
        out.status.success(),
        "git {:?} in {:?} failed: {}",
        args,
        cwd,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn upsert_mem(store: &Store, id: &str, key: &str, body: &str) {
    store
        .commit_ops(
            ActorRef::default(),
            Some("project:demo-lab"),
            vec![OpPayload::MemoryUpsert {
                id: id.into(),
                key: key.into(),
                name: key.replace('.', "-"),
                title: key.into(),
                layer: "detailed".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: "Git env isolation regression".into(),
                body: body.into(),
                base_op_id: String::new(),
                causality: None,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: "2026-02-20T10:00:00Z".into(),
                last_confirmed_at: None,
                verification_status: "verified".into(),
                provenance: json!({}),
            }],
        )
        .unwrap();
}

/// Inherited Git repo-selection, config-override, and identity env vars pointing at an unrelated
/// repository must be stripped before running Chaosfold Git sync & compaction subprocesses, while
/// preserving `extra_env` (`GIT_INDEX_FILE` during compaction) and leaving the foreign repo's HEAD,
/// index, worktree, and config file completely untouched.
#[test]
fn git_sync_and_compaction_ignore_inherited_repo_context_env() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let bare = tmp.path().join("remote.git");
    fs::create_dir_all(&bare)?;
    run_git_ok(&bare, &["init", "--bare", "--initial-branch=main", "-q"]);

    // Populate an unrelated foreign Git repository with a committed file, a staged index edit,
    // and an unstaged worktree edit.
    let foreign = tmp.path().join("foreign-repo");
    fs::create_dir_all(&foreign)?;
    run_git_ok(&foreign, &["init", "-q"]);
    run_git_ok(&foreign, &["config", "--local", "user.email", "demo@example.com"]);
    run_git_ok(&foreign, &["config", "--local", "user.name", "Demo Lab"]);
    fs::write(foreign.join("README.md"), "initial foreign repo\n")?;
    run_git_ok(&foreign, &["add", "README.md"]);
    run_git_ok(&foreign, &["commit", "-q", "-m", "initial"]);
    fs::write(foreign.join("staged.txt"), "staged foreign content\n")?;
    run_git_ok(&foreign, &["add", "staged.txt"]);
    fs::write(foreign.join("unstaged.txt"), "unstaged foreign content\n")?;

    let foreign_head_before = run_git_ok(&foreign, &["rev-parse", "HEAD"]);
    let foreign_status_before = run_git_ok(&foreign, &["status", "--porcelain"]);
    let foreign_cached_before = run_git_ok(&foreign, &["diff", "--cached"]);
    let foreign_git_dir = foreign.join(".git");
    let foreign_index = foreign_git_dir.join("index");
    let foreign_objects = foreign_git_dir.join("objects");
    let foreign_gitconfig = tmp.path().join("foreign.gitconfig");
    let foreign_gitconfig_before = "[user]\n\tname = Foreign Author\n\temail = foreign@example.com\n";
    fs::write(&foreign_gitconfig, foreign_gitconfig_before)?;

    let home_a = tmp.path().join("home-a");
    let home_b = tmp.path().join("home-b");
    let store_a = Arc::new(Store::open(&home_a)?);
    let store_b = Arc::new(Store::open(&home_b)?);

    let key_path = tmp.path().join("test-sync.key");
    kernel_sync::crypto::write_key_file(&key_path, &[0x42u8; 32], true)?;
    let cfg = SyncConfig {
        enabled: true,
        backend: "git".into(),
        encryption: SyncEncryptionMode::XChaCha20Poly1305,
        key_file: key_path.to_string_lossy().into_owned().into(),
        git: GitSyncConfig {
            url: bare.to_string_lossy().into_owned(),
            branch: "main".into(),
            ..Default::default()
        },
        ..Default::default()
    };

    // Pollute process environment with foreign Git repo selection, command-scoped config, and
    // commit identity overrides (isolated integration-test binary).
    std::env::set_var("GIT_DIR", &foreign_git_dir);
    std::env::set_var("GIT_WORK_TREE", &foreign);
    std::env::set_var("GIT_COMMON_DIR", &foreign_git_dir);
    std::env::set_var("GIT_INDEX_FILE", &foreign_index);
    std::env::set_var("GIT_OBJECT_DIRECTORY", &foreign_objects);
    std::env::set_var("GIT_CONFIG", &foreign_gitconfig);
    std::env::set_var("GIT_CONFIG_COUNT", "1");
    std::env::set_var("GIT_CONFIG_KEY_0", "commit.gpgsign");
    std::env::set_var("GIT_CONFIG_VALUE_0", "true");
    std::env::set_var("GIT_CONFIG_PARAMETERS", "'commit.gpgsign=true'");
    std::env::set_var("GIT_AUTHOR_NAME", "Foreign Hook");
    std::env::set_var("GIT_AUTHOR_EMAIL", "foreign-hook@example.com");
    std::env::set_var("GIT_COMMITTER_NAME", "Foreign Hook");
    std::env::set_var("GIT_COMMITTER_EMAIL", "foreign-hook@example.com");

    let eng_a = SyncEngine::new(Arc::clone(&store_a), cfg.clone());
    upsert_mem(&store_a, "mem_sync_env_1", "demo.git-env-1", "First memory");
    let s1 = eng_a.sync_once(false)?;
    assert!(s1.pushed_segments >= 1);

    upsert_mem(&store_a, "mem_sync_env_2", "demo.git-env-2", "Second memory");
    let comp = eng_a.compact_once(false, true)?;
    assert!(comp.remote_head.is_some());

    // Cold Replica B must bootstrap cleanly from the Git mirror despite poisoned env vars.
    let eng_b = SyncEngine::new(Arc::clone(&store_b), cfg);
    let sb = eng_b.sync_once(false)?;
    assert!(sb.snapshot_bootstrapped);
    assert_eq!(
        store_b.get_memory("demo.git-env-1")?.unwrap().body,
        "First memory"
    );
    assert_eq!(
        store_b.get_memory("demo.git-env-2")?.unwrap().body,
        "Second memory"
    );

    // Clean env and verify the foreign repo is 100% untouched and mirror commits did not inherit
    // the foreign hook identity.
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_KEY_0",
        "GIT_CONFIG_VALUE_0",
        "GIT_CONFIG_PARAMETERS",
        "GIT_AUTHOR_NAME",
        "GIT_AUTHOR_EMAIL",
        "GIT_COMMITTER_NAME",
        "GIT_COMMITTER_EMAIL",
    ] {
        std::env::remove_var(var);
    }
    let bare_ident = run_git_ok(
        &bare,
        &["log", "-1", "--format=%an <%ae> | %cn <%ce>", "refs/heads/main"],
    );
    assert!(
        !bare_ident.contains("Foreign Hook") && !bare_ident.contains("foreign-hook@example.com"),
        "sync commit inherited foreign hook identity: {bare_ident}"
    );
    assert_eq!(fs::read_to_string(&foreign_gitconfig)?, foreign_gitconfig_before);
    assert_eq!(run_git_ok(&foreign, &["rev-parse", "HEAD"]), foreign_head_before);
    assert_eq!(run_git_ok(&foreign, &["status", "--porcelain"]), foreign_status_before);
    assert_eq!(run_git_ok(&foreign, &["diff", "--cached"]), foreign_cached_before);
    assert!(!foreign.join("meta").exists());
    assert!(!foreign.join("ops").exists());
    Ok(())
}
