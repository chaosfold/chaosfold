use crate::branding::{DEFAULT_HOME_DIR_NAME, DEFAULT_SCOPE_ID, ENV_HOME, ENV_SCOPE};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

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
    let trimmed = raw_norm.trim_end_matches('/');
    const PLUGIN_MARKERS: [&str; 4] = [
        "/.gemini/config/plugins",
        "/.claude/plugins",
        "/.codex/plugins",
        "/.cursor/plugins",
    ];
    if PLUGIN_MARKERS.iter().any(|m| {
        trimmed.ends_with(m)
            || trimmed.contains(&format!("{m}/"))
    }) {
        return true;
    }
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

fn resolve_git_local_scope(
    root: &Path,
    git_root_commit: Option<&str>,
    git_common_dir: Option<&Path>,
    repo_root: Option<String>,
) -> ResolvedScope {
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
    ResolvedScope {
        scope_id: format!("project:git/{}-{}", name, short_id),
        source: "git_local".to_string(),
        git_remote: None,
        repo_root,
    }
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

    if let Some(s) = explicit_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
    {
        return ResolvedScope {
            scope_id: s.to_string(),
            source: "explicit".to_string(),
            git_remote: normalized_remote,
            repo_root,
        };
    }
    if let Some(s) = env_scope
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_scope_filter_keyword(s))
    {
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
        return resolve_git_local_scope(root, git_root_commit, git_common_dir, repo_root);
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

const GIT_QUERY_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_GIT_QUERY_STDOUT_BYTES: u64 = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CwdScopeError {
    NotAbsolute,
    Missing,
    NotDirectory,
    PermissionDenied,
    GitProbeFailed(String),
    Io(String),
}

impl std::fmt::Display for CwdScopeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute => write!(f, "cwd must be an absolute path"),
            Self::Missing => write!(f, "cwd does not exist"),
            Self::NotDirectory => write!(f, "cwd is not a directory"),
            Self::PermissionDenied => write!(f, "permission denied inspecting cwd"),
            Self::GitProbeFailed(msg) => write!(f, "git probe failed: {msg}"),
            Self::Io(msg) => write!(f, "failed to inspect cwd: {msg}"),
        }
    }
}

impl std::error::Error for CwdScopeError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CwdScopeResolution {
    NonProjectPath,
    ProjectScope(ResolvedScope),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GitQueryOutcome {
    Output(String),
    NoResult,
    Failed(String),
}

fn spawn_env_clean_git(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Child> {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .env_remove(ENV_SCOPE)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.spawn()
}

fn wait_child_bounded(
    child: &mut std::process::Child,
    timeout: Duration,
) -> Result<std::process::ExitStatus, String> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("git query timed out".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait git query: {e}"));
            }
        }
    }
}

fn run_git_query_bounded_with_timeout(
    cwd: &Path,
    args: &[&str],
    timeout: Duration,
) -> GitQueryOutcome {
    let mut child = match spawn_env_clean_git(cwd, args) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return GitQueryOutcome::NoResult,
        Err(e) => return GitQueryOutcome::Failed(format!("spawn git: {e}")),
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return GitQueryOutcome::Failed("git stdout pipe unavailable".to_string());
    };
    let exceeded_limit = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let exceeded_flag = std::sync::Arc::clone(&exceeded_limit);
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let res = (&mut stdout)
            .take(MAX_GIT_QUERY_STDOUT_BYTES + 1)
            .read_to_end(&mut buf);
        if (buf.len() as u64) > MAX_GIT_QUERY_STDOUT_BYTES {
            exceeded_flag.store(true, std::sync::atomic::Ordering::Release);
        }
        res.map(|_| buf)
    });
    let status = match wait_child_bounded(&mut child, timeout) {
        Ok(st) => st,
        Err(msg) => return GitQueryOutcome::Failed(msg),
    };
    if exceeded_limit.load(std::sync::atomic::Ordering::Acquire) {
        return GitQueryOutcome::Failed("git query stdout exceeded 16 KiB limit".to_string());
    }
    if !status.success() {
        return GitQueryOutcome::NoResult;
    }
    let buf = match reader.join() {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => return GitQueryOutcome::Failed(format!("read git stdout: {e}")),
        Err(_) => return GitQueryOutcome::Failed("git stdout reader panicked".to_string()),
    };
    if (buf.len() as u64) > MAX_GIT_QUERY_STDOUT_BYTES {
        return GitQueryOutcome::Failed("git query stdout exceeded 16 KiB limit".to_string());
    }
    let text = String::from_utf8_lossy(&buf).trim().to_string();
    if text.is_empty() {
        GitQueryOutcome::NoResult
    } else {
        GitQueryOutcome::Output(text)
    }
}

pub(crate) fn run_env_clean_git_stdout(cwd: &Path, args: &[&str]) -> Option<String> {
    match run_git_query_bounded_with_timeout(cwd, args, GIT_QUERY_TIMEOUT) {
        GitQueryOutcome::Output(s) => Some(s),
        GitQueryOutcome::NoResult | GitQueryOutcome::Failed(_) => None,
    }
}

fn run_git_query_opt(cwd: &Path, args: &[&str]) -> Result<Option<String>, CwdScopeError> {
    match run_git_query_bounded_with_timeout(cwd, args, GIT_QUERY_TIMEOUT) {
        GitQueryOutcome::Output(s) => Ok(Some(s)),
        GitQueryOutcome::NoResult => Ok(None),
        GitQueryOutcome::Failed(msg) => Err(CwdScopeError::GitProbeFailed(msg)),
    }
}

#[derive(Default)]
struct GitCwdFacts {
    repo_root: Option<PathBuf>,
    git_remote: Option<String>,
    git_root_commit: Option<String>,
    git_common_dir: Option<PathBuf>,
}

/// Probe bounded Git metadata for `cwd`, short-circuiting `rev-list` and `--git-common-dir`
/// immediately whenever `origin` remote already normalizes into a canonical project scope.
/// Propagates transient timeout / oversized-output / I/O failures instead of degrading to a
/// different durable `scope_id`.
fn query_git_facts_for_cwd(cwd: &Path) -> Result<GitCwdFacts, CwdScopeError> {
    let repo_root = run_git_query_opt(cwd, &["rev-parse", "--show-toplevel"])?.map(PathBuf::from);
    let Some(root_ref) = repo_root.as_deref() else {
        return Ok(GitCwdFacts::default());
    };
    let git_remote = run_git_query_opt(root_ref, &["remote", "get-url", "origin"])?;
    if git_remote.as_deref().and_then(normalize_git_remote).is_some() {
        return Ok(GitCwdFacts {
            repo_root,
            git_remote,
            git_root_commit: None,
            git_common_dir: None,
        });
    }
    let git_root_commit =
        run_git_query_opt(root_ref, &["rev-list", "--max-parents=0", "--max-count=1", "HEAD"])?
            .and_then(|s| s.lines().next().map(|l| l.trim().to_string()));
    let git_common_dir =
        run_git_query_opt(root_ref, &["rev-parse", "--git-common-dir"])?.map(|raw| {
            let p = PathBuf::from(raw);
            if p.is_absolute() {
                p
            } else {
                root_ref.join(p)
            }
        });
    Ok(GitCwdFacts {
        repo_root,
        git_remote,
        git_root_commit,
        git_common_dir,
    })
}

/// Deterministic fallback for missing/unmounted absolute workspace paths (e.g., remote SSH CWDs)
/// shared between hooks and HTTP/app scope derivation so both derive identical `project:local/*`
/// identities without inheriting daemon `CHAOSFOLD_SCOPE` or spawning subprocesses.
pub fn resolve_missing_workspace_scope(cwd: &Path) -> CwdScopeResolution {
    if is_non_project_path(cwd) {
        CwdScopeResolution::NonProjectPath
    } else {
        CwdScopeResolution::ProjectScope(resolve_project_scope_from_inputs(
            cwd, None, None, None, None, None, None,
        ))
    }
}

/// Environment-free, bounded project scope resolver for daemon/server-side `cwd` derivation.
/// Never reads `CHAOSFOLD_SCOPE` or inherited `GIT_*` from the server process environment.
pub fn resolve_project_scope_for_cwd(cwd: &Path) -> Result<CwdScopeResolution, CwdScopeError> {
    if !cwd.is_absolute() {
        return Err(CwdScopeError::NotAbsolute);
    }
    match std::fs::metadata(cwd) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(CwdScopeError::NotDirectory),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CwdScopeError::Missing);
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotADirectory => {
            return Err(CwdScopeError::NotDirectory);
        }
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(CwdScopeError::PermissionDenied);
        }
        Err(err) => return Err(CwdScopeError::Io(err.to_string())),
    }
    if is_non_project_path(cwd) {
        return Ok(CwdScopeResolution::NonProjectPath);
    }
    let facts = query_git_facts_for_cwd(cwd)?;
    let resolved = resolve_project_scope_from_inputs(
        cwd,
        None,
        None,
        facts.git_remote.as_deref(),
        facts.repo_root.as_deref(),
        facts.git_root_commit.as_deref(),
        facts.git_common_dir.as_deref(),
    );
    Ok(CwdScopeResolution::ProjectScope(resolved))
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
    let facts = query_git_facts_for_cwd(cwd).unwrap_or_default();
    resolve_project_scope_from_inputs(
        cwd,
        explicit_scope,
        env_scope.as_deref(),
        facts.git_remote.as_deref(),
        facts.repo_root.as_deref(),
        facts.git_root_commit.as_deref(),
        facts.git_common_dir.as_deref(),
    )
}

/// Return `true` when `raw` is a query/filter scope keyword (`all`, `*`, `project`, `layered`,
/// `default`) rather than a concrete logical `scope_id` (`S6_04`).
pub fn is_scope_filter_keyword(raw: &str) -> bool {
    matches!(raw.trim(), "all" | "*" | "project" | "layered" | "default")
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

    #[test]
    fn run_git_query_bounded_and_resolve_project_scope_for_cwd_contract() {
        assert_eq!(
            resolve_project_scope_for_cwd(Path::new("relative/dir")),
            Err(CwdScopeError::NotAbsolute)
        );
        let dir = std::env::temp_dir().join(format!("cf-scope-git-{}", crate::models::new_ulid()));
        assert_eq!(resolve_project_scope_for_cwd(&dir), Err(CwdScopeError::Missing));
        match resolve_missing_workspace_scope(&dir) {
            CwdScopeResolution::ProjectScope(r) => assert!(r.scope_id.starts_with("project:local/")),
            other => panic!("expected ProjectScope for missing workspace, got {other:?}"),
        }
        assert_eq!(
            resolve_missing_workspace_scope(Path::new("/Users/demo/.claude/plugins")),
            CwdScopeResolution::NonProjectPath
        );
        assert!(is_non_project_path(Path::new("/Users/demo/.claude/plugins")));
        assert!(is_non_project_path(Path::new("/Users/demo/.claude/plugins/")));
        assert!(is_non_project_path(Path::new("/Users/demo/.claude/plugins/sub")));

        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("not-a-dir.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(resolve_project_scope_for_cwd(&file), Err(CwdScopeError::NotDirectory));
        // ENOTDIR (`file/sub`) must classify as NotDirectory, never Io/500!
        assert_eq!(
            resolve_project_scope_for_cwd(&file.join("sub")),
            Err(CwdScopeError::NotDirectory)
        );
        assert_eq!(
            resolve_project_scope_for_cwd(Path::new("/tmp")),
            Ok(CwdScopeResolution::NonProjectPath)
        );

        // Plain non-git directory -> local_path
        match resolve_project_scope_for_cwd(&dir).unwrap() {
            CwdScopeResolution::ProjectScope(r) => {
                assert_eq!(r.source, "local_path");
                assert!(r.scope_id.starts_with("project:local/"));
            }
            other => panic!("expected ProjectScope(local_path), got {other:?}"),
        }

        // Git repo without remote -> git_local; empty tag query returns NoResult
        Command::new("git").current_dir(&dir).arg("init").output().unwrap();
        assert_eq!(run_git_query_opt(&dir, &["tag"]), Ok(None));
        match resolve_project_scope_for_cwd(&dir).unwrap() {
            CwdScopeResolution::ProjectScope(r) => {
                assert_eq!(r.source, "git_local");
                assert!(r.scope_id.starts_with("project:git/"));
            }
            other => panic!("expected ProjectScope(git_local), got {other:?}"),
        }

        // Deterministic bounded timeout test using a controlled child process
        let mut slow_child = Command::new("sleep")
            .arg("2")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        assert!(wait_child_bounded(&mut slow_child, Duration::from_millis(20)).is_err());

        // Git repo WITH origin remote -> short-circuits straight to git_remote (even with 0 commits!)
        Command::new("git")
            .current_dir(&dir)
            .args(["remote", "add", "origin", "https://example.com/demo/alpha.git"])
            .output()
            .unwrap();
        match resolve_project_scope_for_cwd(&dir).unwrap() {
            CwdScopeResolution::ProjectScope(r) => {
                assert_eq!(r.source, "git_remote");
                assert_eq!(r.scope_id, "project:example.com/demo/alpha");
            }
            other => panic!("expected ProjectScope(git_remote), got {other:?}"),
        }

        // Filter keyword vocabulary matches `build_scope_filter` (S6_04 exact lowercase contract)
        for kw in ["all", "layered", "default", "project", "*"] {
            assert!(is_scope_filter_keyword(kw), "expected keyword: {kw}");
        }
        assert!(!is_scope_filter_keyword("PROJECT"));

        // Display impl coverage for CwdScopeError
        assert!(CwdScopeError::NotAbsolute.to_string().contains("absolute"));
        assert!(CwdScopeError::Missing.to_string().contains("exist"));
        assert!(CwdScopeError::NotDirectory.to_string().contains("directory"));
        assert!(CwdScopeError::PermissionDenied.to_string().contains("permission"));
        assert!(CwdScopeError::GitProbeFailed("timeout".into()).to_string().contains("timeout"));
        assert!(CwdScopeError::Io("perm".into()).to_string().contains("perm"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
