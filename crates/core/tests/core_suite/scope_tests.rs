use crate::{restore_env, ENV_LOCK};
use kernel_core::branding::ENV_SCOPE;
use kernel_core::models::new_ulid;
use kernel_core::scope::*;
use std::path::{Path, PathBuf};
use std::process::Command;

struct TestDir(PathBuf);
impl TestDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("cf-scope-{}-{}", tag, new_ulid()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn normalizes_all_git_remote_formats_and_rejects_invalid() {
    assert_eq!(
        normalize_git_remote("git@github.com:Example/DemoApp.git").as_deref(),
        Some("project:github.com/example/demoapp")
    );
    assert_eq!(
        normalize_git_remote("https://github.com/Example/DemoApp.git/").as_deref(),
        Some("project:github.com/example/demoapp")
    );
    assert_eq!(
        normalize_git_remote("ssh://git@gitlab.example.com:2222/Team/Sub/App.git").as_deref(),
        Some("project:gitlab.example.com/team/sub/app")
    );
    assert_eq!(
        normalize_git_remote("http://user:tok@code.local:8080/Org/Repo").as_deref(),
        Some("project:code.local/org/repo")
    );
    assert_eq!(
        normalize_git_remote("git://git.example.org/proj/core.git").as_deref(),
        Some("project:git.example.org/proj/core")
    );
    assert_eq!(
        normalize_git_remote("github.com:Org/Repo").as_deref(),
        Some("project:github.com/org/repo")
    );

    assert!(normalize_git_remote("   ").is_none());
    assert!(normalize_git_remote("/local/path/only").is_none());
    assert!(normalize_git_remote("/local/with:colon/repo").is_none());
    assert!(normalize_git_remote("https://github.com/").is_none());
    assert!(normalize_git_remote("https://no-slash-host").is_none());
    assert!(normalize_git_remote(":missing-host").is_none());
}

#[test]
fn sanitizes_scope_segments_and_resolves_four_tiers() {
    assert_eq!(sanitize_scope_segment("My Repo!! v2.0"), "my-repo-v2.0");
    assert_eq!(sanitize_scope_segment("///---"), "workspace");

    let tmp = TestDir::new("tiers");
    let proj = tmp.path().join("Demo App");
    std::fs::create_dir_all(&proj).unwrap();

    let r1 = resolve_project_scope_from_inputs(
        &proj,
        Some("project:custom-override"),
        Some("project:from-env"),
        Some("git@github.com:org/repo.git"),
        Some(&proj),
        Some("1234567890abcdef"),
        None,
    );
    assert_eq!(r1.scope_id, "project:custom-override");
    assert_eq!(r1.source, "explicit");
    assert_eq!(r1.git_remote.as_deref(), Some("project:github.com/org/repo"));

    let r2 = resolve_project_scope_from_inputs(
        &proj,
        Some("   "),
        Some("project:from-env"),
        Some("git@github.com:org/repo.git"),
        Some(&proj),
        None,
        None,
    );
    assert_eq!(r2.scope_id, "project:from-env");
    assert_eq!(r2.source, "env");

    let r3 = resolve_project_scope_from_inputs(
        &proj,
        None,
        None,
        Some("https://github.com/Org/Repo.git"),
        Some(&proj),
        Some("abcdef123456"),
        None,
    );
    assert_eq!(r3.scope_id, "project:github.com/org/repo");
    assert_eq!(r3.source, "git_remote");

    let r4a = resolve_project_scope_from_inputs(
        &proj,
        None,
        None,
        None,
        Some(&proj),
        Some("ABCDEF1299999999"),
        None,
    );
    assert_eq!(r4a.scope_id, "project:git/demo-app-abcdef12");
    assert_eq!(r4a.source, "git_local");

    let common = proj.join(".git");
    std::fs::create_dir_all(&common).unwrap();
    let r4b = resolve_project_scope_from_inputs(
        &proj,
        None,
        None,
        None,
        Some(&proj),
        Some("short"),
        Some(&common),
    );
    assert!(r4b.scope_id.starts_with("project:git/demo-app-"));
    assert_eq!(r4b.source, "git_local");

    let missing_common = proj.join("no-such-git-dir");
    let r4c = resolve_project_scope_from_inputs(
        &proj,
        None,
        None,
        None,
        Some(&proj),
        None,
        Some(&missing_common),
    );
    assert!(r4c.scope_id.starts_with("project:git/demo-app-"));

    let r5 = resolve_project_scope_from_inputs(&proj, None, None, None, None, None, None);
    assert!(r5.scope_id.starts_with("project:local/demo-app-"));
    assert_eq!(r5.source, "local_path");
}

#[test]
fn resolves_live_git_repo_and_non_git_folder() {
    let _g = ENV_LOCK.lock().unwrap();
    let prev = std::env::var(ENV_SCOPE).ok();
    std::env::remove_var(ENV_SCOPE);

    let tmp = TestDir::new("tiers");
    let plain = tmp.path().join("plain_dir");
    std::fs::create_dir_all(&plain).unwrap();
    let resolved_plain = resolve_project_scope(&plain, None);
    assert_eq!(resolved_plain.source, "local_path");
    assert!(resolved_plain.scope_id.starts_with("project:local/plain_dir-"));

    let repo = tmp.path().join("local-repo");
    std::fs::create_dir_all(&repo).unwrap();
    Command::new("git").current_dir(&repo).arg("init").output().unwrap();
    let before_commit = resolve_project_scope(&repo, None);
    assert_eq!(before_commit.source, "git_local");

    std::fs::write(repo.join("README.md"), "hi\n").unwrap();
    Command::new("git").current_dir(&repo).args(["add", "."]).output().unwrap();
    Command::new("git")
        .current_dir(&repo)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "init"])
        .output()
        .unwrap();
    let after_commit = resolve_project_scope(&repo, None);
    assert_eq!(after_commit.source, "git_local");

    let wt_dir = tmp.path().join("demo-worktree");
    let wt_status = Command::new("git")
        .current_dir(&repo)
        .args(["worktree", "add", "-b", "wt-branch"])
        .arg(&wt_dir)
        .output()
        .unwrap();
    assert!(wt_status.status.success());
    let wt_local = resolve_project_scope(&wt_dir, None);
    assert_eq!(wt_local.scope_id, after_commit.scope_id);

    Command::new("git")
        .current_dir(&repo)
        .args(["remote", "add", "origin", "git@github.com:Demo/Proj.git"])
        .output()
        .unwrap();
    let with_remote = resolve_project_scope(&repo, None);
    assert_eq!(with_remote.source, "git_remote");
    assert_eq!(with_remote.scope_id, "project:github.com/demo/proj");
    assert_eq!(resolve_project_scope(&wt_dir, None).scope_id, with_remote.scope_id);

    let root_git = resolve_project_scope_from_inputs(
        Path::new("/"),
        None,
        None,
        None,
        Some(Path::new("/")),
        Some("1234567890abcdef"),
        None,
    );
    assert_eq!(root_git.scope_id, "project:git/repo-12345678");
    let root_local = resolve_project_scope_from_inputs(Path::new("/"), None, None, None, None, None, None);
    assert_eq!(root_local.scope_id, "personal");
    assert_eq!(root_local.source, "no_project");

    assert!(is_non_project_path_with(Path::new("/"), None, None));
    assert!(is_non_project_path_with(Path::new("/tmp"), None, None));
    assert!(is_non_project_path_with(&std::env::temp_dir(), None, None));
    assert!(is_non_project_path_with(Path::new("/Users/demo/.gemini/config/plugins/chaosfold"), None, None));
    assert!(is_non_project_path_with(Path::new("/Users/demo/.cursor/plugins/chaosfold"), None, None));
    assert!(is_non_project_path_with(Path::new("/Users/demo"), Some("/Users/demo"), None));
    assert!(is_non_project_path_with(Path::new("/Users/demo/.chaosfold/spaces/corp"), Some("/Users/demo"), None));
    assert!(is_non_project_path_with(Path::new("/opt/custom-cf/sub"), None, Some("/opt/custom-cf")));
    assert!(!is_non_project_path_with(
        Path::new("/Users/demo/workspace/app"),
        Some("/Users/demo"),
        Some("/opt/custom-cf")
    ));

    let dot_local = resolve_project_scope_from_inputs(Path::new(".."), None, None, None, None, None, None);
    assert!(dot_local.scope_id.starts_with("project:local/"));

    let with_explicit = resolve_project_scope(&repo, Some("project:manual"));
    assert_eq!(with_explicit.source, "explicit");
    assert_eq!(with_explicit.scope_id, "project:manual");

    let no_proj = resolve_project_scope(Path::new(""), None);
    assert_eq!(no_proj.scope_id, "personal");
    assert_eq!(no_proj.source, "no_project");
    assert!(no_proj.repo_root.is_none());
    let no_proj_explicit = resolve_project_scope(Path::new(""), Some("project:manual"));
    assert_eq!(no_proj_explicit.scope_id, "project:manual");
    assert_eq!(no_proj_explicit.source, "explicit");

    let missing = tmp.path().join("does-not-exist");
    let resolved_missing = resolve_project_scope(&missing, None);
    assert_eq!(resolved_missing.source, "local_path");

    restore_env(ENV_SCOPE, prev);
}

#[test]
fn scope_filter_modes_and_matching() {
    assert_eq!(ScopeMode::default(), ScopeMode::Layered);

    let all = build_scope_filter("project:a", ScopeMode::Layered, Some("all"));
    assert_eq!(all, ScopeFilter::All);
    assert!(all.matches("project:z"));
    assert!(all.allowed_scopes().is_none());
    assert_eq!(all.display_label(), "all");

    let unified = build_scope_filter("project:a", ScopeMode::Unified, None);
    assert_eq!(unified, ScopeFilter::All);

    let layered = build_scope_filter("project:a", ScopeMode::Layered, Some("default"));
    assert_eq!(
        layered,
        ScopeFilter::Layered {
            project: "project:a".to_string()
        }
    );
    assert!(layered.matches("project:a"));
    assert!(layered.matches("personal"));
    assert!(!layered.matches("project:b"));
    assert_eq!(layered.allowed_scopes(), Some(vec!["project:a", "personal"]));
    assert_eq!(layered.display_label(), "[project:a, personal]");

    let proj_only = build_scope_filter("project:a", ScopeMode::Layered, Some("project"));
    assert_eq!(
        proj_only,
        ScopeFilter::Exact {
            scope_id: "project:a".to_string()
        }
    );
    assert!(proj_only.matches("project:a"));
    assert!(!proj_only.matches("personal"));
    assert_eq!(proj_only.allowed_scopes(), Some(vec!["project:a"]));
    assert_eq!(proj_only.display_label(), "project:a");

    let proj_empty = build_scope_filter(" ", ScopeMode::Layered, Some("project"));
    assert_eq!(
        proj_empty,
        ScopeFilter::Exact {
            scope_id: "personal".to_string()
        }
    );

    let personal = build_scope_filter("personal", ScopeMode::Layered, None);
    assert_eq!(
        personal,
        ScopeFilter::Exact {
            scope_id: "personal".to_string()
        }
    );

    let explicit = build_scope_filter("project:a", ScopeMode::Layered, Some("project:b"));
    assert_eq!(
        explicit,
        ScopeFilter::Exact {
            scope_id: "project:b".to_string()
        }
    );
}
