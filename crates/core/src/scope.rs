use crate::branding::{DEFAULT_HOME_DIR_NAME, DEFAULT_SCOPE_ID, ENV_HOME, ENV_SCOPE};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScopeMode {
    Layered,
    Unified,
}

impl Default for ScopeMode {
    fn default() -> Self {
        Self::Layered
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScopeFilter {
    All,
    Exact { scope_id: String },
    Layered { project: String },
}

impl ScopeFilter {
    pub fn matches(&self, scope_id: &str) -> bool {
        match self {
            Self::All => true,
            Self::Exact { scope_id: target } => scope_id == target,
            Self::Layered { project } => scope_id == project || scope_id == DEFAULT_SCOPE_ID,
        }
    }

    /// Return the exact list of allowed scope IDs, or `None` when unrestricted (`All`).
    pub fn allowed_scopes(&self) -> Option<Vec<&str>> {
        match self {
            Self::All => None,
            Self::Exact { scope_id } => Some(vec![scope_id.as_str()]),
            Self::Layered { project } => Some(vec![project.as_str(), DEFAULT_SCOPE_ID]),
        }
    }

    pub fn display_label(&self) -> String {
        match self {
            Self::All => "all".to_string(),
            Self::Exact { scope_id } => scope_id.clone(),
            Self::Layered { project } => format!("[{}, {}]", project, DEFAULT_SCOPE_ID),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedScope {
    pub scope_id: String,
    pub source: String, // explicit | env | git_remote | git_local | local_path
    pub git_remote: Option<String>,
    pub repo_root: Option<String>,
}

/// Normalize a Git remote URL (SSH, HTTPS, SCP-like) into `project:<host>/<path>`.
pub fn normalize_git_remote(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }

    let (host, path) = if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let (authority, path) = rest.split_once('/')?;
        let host_port = authority
            .rsplit_once('@')
            .map(|(_, h)| h)
            .unwrap_or(authority);
        let host = host_port
            .split_once(':')
            .map(|(h, _)| h)
            .unwrap_or(host_port);
        (host, path)
    } else if let Some((left, path)) = trimmed.split_once(':') {
        // SCP-like syntax: git@github.com:org/repo.git
        if left.contains('/') {
            return None;
        }
        let host = left.rsplit_once('@').map(|(_, h)| h).unwrap_or(left);
        (host, path)
    } else {
        return None;
    };

    let host_clean = host.trim().to_ascii_lowercase();
    let path_clean = path
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(path.trim().trim_start_matches('/').trim_end_matches('/'))
        .to_ascii_lowercase();

    if host_clean.is_empty() || path_clean.is_empty() {
        return None;
    }
    Some(format!("project:{}/{}", host_clean, path_clean))
}

/// Sanitize a directory or repo basename into a safe, lowercase scope identifier segment.
pub fn sanitize_scope_segment(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || lower == '_' || lower == '.' {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "workspace".to_string()
    } else {
        trimmed
    }
}

/// Detect system/home/temp/plugin directories that must NEVER be hashed into fake
/// `project:local/*` scopes when no Git repository is present.
pub fn is_non_project_path(path: &Path) -> bool {
    let user_home = std::env::var("HOME").ok();
    let app_home = std::env::var(ENV_HOME).ok();
    is_non_project_path_with(path, user_home.as_deref(), app_home.as_deref())
}

pub fn is_non_project_path_with(
    path: &Path,
    user_home: Option<&str>,
    app_home: Option<&str>,
) -> bool {
    if path.as_os_str().is_empty() {
        return true;
    }
    let raw_norm = path.to_string_lossy().replace('\\', "/");
    if raw_norm.contains("/.gemini/config/plugins/")
        || raw_norm.contains("/.claude/plugins/")
        || raw_norm.contains("/.codex/plugins/")
        || raw_norm.contains("/.cursor/plugins/")
    {
        return true;
    }
    let trimmed = raw_norm.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "/tmp" || trimmed == "/private/tmp" {
        return true;
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let temp_root = std::env::temp_dir();
    let temp_canon = std::fs::canonicalize(&temp_root).unwrap_or(temp_root);
    if canonical == temp_canon {
        return true;
    }
    if let Some(home) = user_home.map(str::trim).filter(|s| !s.is_empty()) {
        let home_path = Path::new(home);
        let home_canon = std::fs::canonicalize(home_path).unwrap_or_else(|_| home_path.to_path_buf());
        if canonical == home_canon || trimmed == home.trim_end_matches('/') {
            return true;
        }
        let default_app_home = home_canon.join(DEFAULT_HOME_DIR_NAME);
        if canonical.starts_with(&default_app_home) {
            return true;
        }
    }
    if let Some(ah) = app_home.map(str::trim).filter(|s| !s.is_empty()) {
        let app_home_path = Path::new(ah);
        let app_home_canon =
            std::fs::canonicalize(app_home_path).unwrap_or_else(|_| app_home_path.to_path_buf());
        if canonical.starts_with(&app_home_canon) {
            return true;
        }
    }
    false
}

/// Pure, deterministic 4-tier project scope resolver (zero hostname dependency).
pub fn resolve_project_scope_from_inputs(
    cwd: &Path,
    explicit_scope: Option<&str>,
    env_scope: Option<&str>,
    git_remote: Option<&str>,
    git_repo_root: Option<&Path>,
    git_root_commit: Option<&str>,
    git_common_dir: Option<&Path>,
) -> ResolvedScope {
    let repo_root = git_repo_root.map(|p| p.to_string_lossy().to_string());
    let normalized_remote = git_remote.and_then(normalize_git_remote);

    if let Some(s) = explicit_scope.map(str::trim).filter(|s| !s.is_empty()) {
        return ResolvedScope {
            scope_id: s.to_string(),
            source: "explicit".to_string(),
            git_remote: normalized_remote,
            repo_root,
        };
    }

    if let Some(s) = env_scope.map(str::trim).filter(|s| !s.is_empty()) {
        return ResolvedScope {
            scope_id: s.to_string(),
            source: "env".to_string(),
            git_remote: normalized_remote,
            repo_root,
        };
    }

    if let Some(remote_scope) = normalized_remote.clone() {
        return ResolvedScope {
            scope_id: remote_scope,
            source: "git_remote".to_string(),
            git_remote: normalized_remote,
            repo_root,
        };
    }

    if let Some(root) = git_repo_root {
        let name_dir = git_common_dir
            .filter(|cd| cd.file_name().and_then(|n| n.to_str()) == Some(".git"))
            .and_then(|cd| cd.parent())
            .unwrap_or(root);
        let name = name_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(sanitize_scope_segment)
            .unwrap_or_else(|| "repo".to_string());
        let short_id = if let Some(sha) = git_root_commit.map(str::trim).filter(|s| s.len() >= 8) {
            sha[..8].to_ascii_lowercase()
        } else {
            let anchor = git_common_dir.unwrap_or(root);
            let canonical = std::fs::canonicalize(anchor).unwrap_or_else(|_| anchor.to_path_buf());
            blake3::hash(canonical.to_string_lossy().as_bytes()).to_hex()[..8].to_string()
        };
        return ResolvedScope {
            scope_id: format!("project:git/{}-{}", name, short_id),
            source: "git_local".to_string(),
            git_remote: None,
            repo_root,
        };
    }

    if is_non_project_path(cwd) {
        return ResolvedScope {
            scope_id: DEFAULT_SCOPE_ID.to_string(),
            source: "no_project".to_string(),
            git_remote: None,
            repo_root: None,
        };
    }

    let canonical = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let raw_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace");
    let name = sanitize_scope_segment(raw_name);
    let hash8 = blake3::hash(canonical.to_string_lossy().as_bytes()).to_hex()[..8].to_string();
    ResolvedScope {
        scope_id: format!("project:local/{}-{}", name, hash8),
        source: "local_path".to_string(),
        git_remote: None,
        repo_root: None,
    }
}

fn run_git_query(cwd: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git").current_dir(cwd).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Resolve the logical project scope for `cwd`, inspecting env var and live Git metadata.
pub fn resolve_project_scope(cwd: &Path, explicit_scope: Option<&str>) -> ResolvedScope {
    let env_scope = std::env::var(ENV_SCOPE).ok();
    if is_non_project_path(cwd) {
        return resolve_project_scope_from_inputs(
            cwd,
            explicit_scope,
            env_scope.as_deref(),
            None,
            None,
            None,
            None,
        );
    }
    let repo_root = run_git_query(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
    let git_remote = repo_root
        .as_deref()
        .and_then(|r| run_git_query(r, &["remote", "get-url", "origin"]));
    let git_root_commit = repo_root.as_deref().and_then(|r| {
        run_git_query(r, &["rev-list", "--max-parents=0", "HEAD"])
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()))
    });
    let git_common_dir = repo_root
        .as_deref()
        .and_then(|r| run_git_query(r, &["rev-parse", "--git-common-dir"]))
        .map(|raw| {
            let p = PathBuf::from(raw);
            if p.is_absolute() {
                p
            } else {
                repo_root.as_deref().unwrap_or(cwd).join(p)
            }
        });

    resolve_project_scope_from_inputs(
        cwd,
        explicit_scope,
        env_scope.as_deref(),
        git_remote.as_deref(),
        repo_root.as_deref(),
        git_root_commit.as_deref(),
        git_common_dir.as_deref(),
    )
}

/// Build the storage-layer `ScopeFilter` from active session scope, global `ScopeMode`, and optional query override.
pub fn build_scope_filter(
    active_scope: &str,
    scope_mode: ScopeMode,
    requested: Option<&str>,
) -> ScopeFilter {
    let req = requested.map(str::trim).filter(|s| !s.is_empty());
    if let Some(r) = req {
        match r {
            "all" | "*" => return ScopeFilter::All,
            "default" | "layered" => {}
            "project" => {
                let target = if active_scope.trim().is_empty() {
                    DEFAULT_SCOPE_ID
                } else {
                    active_scope.trim()
                };
                return ScopeFilter::Exact {
                    scope_id: target.to_string(),
                };
            }
            explicit => {
                return ScopeFilter::Exact {
                    scope_id: explicit.to_string(),
                };
            }
        }
    }

    if scope_mode == ScopeMode::Unified {
        return ScopeFilter::All;
    }

    let trimmed = active_scope.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_SCOPE_ID {
        ScopeFilter::Exact {
            scope_id: DEFAULT_SCOPE_ID.to_string(),
        }
    } else {
        ScopeFilter::Layered {
            project: trimmed.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::{restore_env, ENV_LOCK};

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "cf-scope-{}-{}",
                tag,
                crate::models::new_ulid()
            ));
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

        // Tier 1: explicit override beats everything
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

        // Tier 2: env var beats git remote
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

        // Tier 3: normalized git remote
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

        // Tier 4a: local git repo with root commit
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

        // Tier 4b: local git repo before first commit (uses git_common_dir hash)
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

        // Non-existent git_common_dir exercises canonicalize fallback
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

        // Tier 5: non-git local folder fallback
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
        // Plain non-git directory
        let plain = tmp.path().join("plain_dir");
        std::fs::create_dir_all(&plain).unwrap();
        let resolved_plain = resolve_project_scope(&plain, None);
        assert_eq!(resolved_plain.source, "local_path");
        assert!(resolved_plain.scope_id.starts_with("project:local/plain_dir-"));

        // Local git repo without remote (before commit -> common-dir, after commit -> root commit)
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

        // Add a git worktree -> covers absolute `--git-common-dir` AND verifies identical scope_id!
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

        // `git tag` emits empty stdout -> covers empty stdout branch in `run_git_query`
        assert_eq!(run_git_query(&repo, &["tag"]), None);

        // Add origin remote -> normalized git_remote
        Command::new("git")
            .current_dir(&repo)
            .args(["remote", "add", "origin", "git@github.com:Demo/Proj.git"])
            .output()
            .unwrap();
        let with_remote = resolve_project_scope(&repo, None);
        assert_eq!(with_remote.source, "git_remote");
        assert_eq!(with_remote.scope_id, "project:github.com/demo/proj");
        assert_eq!(
            resolve_project_scope(&wt_dir, None).scope_id,
            with_remote.scope_id
        );

        // Root path fallback ("repo" & "workspace") when file_name() is None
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
        let root_local = resolve_project_scope_from_inputs(
            Path::new("/"),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(root_local.scope_id, "personal");
        assert_eq!(root_local.source, "no_project");

        // Non-project path guard covers /, /tmp, temp_dir, $HOME, ~/.chaosfold, custom CHAOSFOLD_HOME, and plugin dirs
        assert!(is_non_project_path_with(Path::new("/"), None, None));
        assert!(is_non_project_path_with(Path::new("/tmp"), None, None));
        assert!(is_non_project_path_with(&std::env::temp_dir(), None, None));
        assert!(is_non_project_path_with(
            Path::new("/Users/demo/.gemini/config/plugins/chaosfold"),
            None,
            None
        ));
        assert!(is_non_project_path_with(
            Path::new("/Users/demo/.cursor/plugins/chaosfold"),
            None,
            None
        ));
        assert!(is_non_project_path_with(
            Path::new("/Users/demo"),
            Some("/Users/demo"),
            None
        ));
        assert!(is_non_project_path_with(
            Path::new("/Users/demo/.chaosfold/spaces/corp"),
            Some("/Users/demo"),
            None
        ));
        assert!(is_non_project_path_with(
            Path::new("/opt/custom-cf/sub"),
            None,
            Some("/opt/custom-cf")
        ));
        assert!(!is_non_project_path_with(
            Path::new("/Users/demo/workspace/app"),
            Some("/Users/demo"),
            Some("/opt/custom-cf")
        ));
        // Relative path "." with no file_name exercises the "workspace" segment fallback
        let dot_local = resolve_project_scope_from_inputs(
            Path::new(".."),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(dot_local.scope_id.starts_with("project:local/"));

        // Explicit override on a live git repo
        let with_explicit = resolve_project_scope(&repo, Some("project:manual"));
        assert_eq!(with_explicit.source, "explicit");
        assert_eq!(with_explicit.scope_id, "project:manual");

        // Empty cwd (no-project session) resolves directly to `personal` without hashing a fake path
        let no_proj = resolve_project_scope(Path::new(""), None);
        assert_eq!(no_proj.scope_id, "personal");
        assert_eq!(no_proj.source, "no_project");
        assert!(no_proj.repo_root.is_none());
        let no_proj_explicit = resolve_project_scope(Path::new(""), Some("project:manual"));
        assert_eq!(no_proj_explicit.scope_id, "project:manual");
        assert_eq!(no_proj_explicit.source, "explicit");

        // Non-existent dir covers git spawn error branch gracefully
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
}
