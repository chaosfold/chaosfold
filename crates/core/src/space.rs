use crate::branding::{DEFAULT_SPACE_ID, ENV_SPACE};
use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpacePaths {
    pub id: String,
    pub label: String,
    pub memory_dir: PathBuf,
    pub data_dir: PathBuf,
    pub credentials_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedSpace {
    pub space: String,
    pub label: String,
    pub source: String, // explicit | env | git_remote | local_path | default
    pub matched_rule: Option<String>,
    pub memory_dir: PathBuf,
    pub data_dir: PathBuf,
    pub credentials_file: Option<PathBuf>,
    pub git_remote: Option<String>,
    pub repo_root: Option<String>,
}

/// Validate a custom space identifier (`^[a-z0-9][a-z0-9_-]{0,31}$`, excluding reserved `"default"`).
pub fn validate_space_id(id: &str) -> Result<(), String> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return Err("space id must be 1..=32 characters".to_string());
    }
    if trimmed == DEFAULT_SPACE_ID {
        return Err("space id 'default' is reserved for the root home".to_string());
    }
    let bytes = trimmed.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(format!(
            "space id '{}' must start with lowercase ASCII letter or digit",
            trimmed
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(format!(
            "space id '{}' may contain only lowercase letters, digits, '-' or '_'",
            trimmed
        ));
    }
    Ok(())
}

/// Expand leading `~` or `~/...` using the current process `HOME`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let home = std::env::var("HOME").ok();
    expand_tilde_with_home(raw, home.as_deref())
}

pub fn expand_tilde_with_home(raw: &str, home: Option<&str>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        if trimmed == "~" {
            return PathBuf::from(h);
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return PathBuf::from(h).join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Canonicalize existing paths or lexically normalize non-existent paths without requiring disk access.
pub fn normalize_path_comparable(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Normalize a Git remote URL or prefix pattern into lowercase `host[/path...]` (segment-boundary ready).
/// Accepts full URLs (`https://git.example.com/ai/repo.git`, `git@git.example.com:ai/repo.git`),
/// host-only prefixes (`git.example.com`), or host/org prefixes (`git.example.com/platform-eng/*`).
pub fn normalize_remote_prefix(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() || s.starts_with('/') {
        return None;
    }
    if let Some(rest) = s.strip_prefix("project:") {
        s = rest.trim();
    }

    let (host, path) = if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .or_else(|| s.strip_prefix("ssh://"))
        .or_else(|| s.strip_prefix("git://"))
    {
        match rest.split_once('/') {
            Some((authority, path)) => (strip_authority_host(authority), path),
            None => (strip_authority_host(rest), ""),
        }
    } else if let Some((left, path)) = s.split_once(':') {
        if left.contains('/') {
            // Bare path containing ':' after '/' -> treat as host/path split on '/'
            let (authority, p) = s.split_once('/').expect("left contains /");
            (strip_authority_host(authority), p)
        } else {
            // SCP-like syntax: git@git.example.com:org/repo.git or git.example.com:org/*
            (strip_authority_host(left), path)
        }
    } else {
        match s.split_once('/') {
            Some((authority, path)) => (strip_authority_host(authority), path),
            None => (strip_authority_host(s), ""),
        }
    };

    let host_clean = host.trim().to_ascii_lowercase();
    if host_clean.trim_matches('*').is_empty() || host_clean.chars().any(char::is_whitespace) {
        return None;
    }

    let mut path_clean = path.trim().trim_start_matches('/').trim_end_matches('/');
    loop {
        if let Some(stripped) = path_clean.strip_suffix("/**") {
            path_clean = stripped.trim_end_matches('/');
        } else if let Some(stripped) = path_clean.strip_suffix("/*") {
            path_clean = stripped.trim_end_matches('/');
        } else if path_clean == "*" || path_clean == "**" {
            path_clean = "";
            break;
        } else {
            break;
        }
    }
    let path_clean = path_clean
        .strip_suffix(".git")
        .unwrap_or(path_clean)
        .trim_end_matches('/')
        .to_ascii_lowercase();

    if path_clean.is_empty() {
        Some(host_clean)
    } else {
        Some(format!("{}/{}", host_clean, path_clean))
    }
}

fn strip_authority_host(authority: &str) -> &str {
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port)
}

fn wildcard_host_matches(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star_pi = Some(pi);
            pi += 1;
            star_ti = ti;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Segment-boundary prefix match with optional host glob (`*git.corp.example*`, `*.git.example.com`):
/// `"git.example.com/ai"` matches `"git.example.com/ai"` and `"git.example.com/ai/svc"`,
/// NEVER `"git.example.com/ai-ops/svc"` or `"git.example.com.untrusted.example.invalid/x"`;
/// `"*git.corp.example*"` matches any remote host containing `git.corp.example` (never repo path components on other hosts).
pub fn remote_matches_prefix(normalized_remote: &str, normalized_prefix: &str) -> bool {
    let (pat_host, pat_path) = normalized_prefix
        .split_once('/')
        .unwrap_or((normalized_prefix, ""));
    if pat_host.contains('*') {
        let (rem_host, rem_path) = normalized_remote
            .split_once('/')
            .unwrap_or((normalized_remote, ""));
        if !wildcard_host_matches(pat_host, rem_host) {
            return false;
        }
        if pat_path.is_empty() {
            return true;
        }
        return !rem_path.is_empty() && remote_matches_prefix(rem_path, pat_path);
    }
    if normalized_remote == normalized_prefix {
        return true;
    }
    normalized_remote
        .strip_prefix(normalized_prefix)
        .map(|rest| rest.starts_with('/'))
        .unwrap_or(false)
}

/// Normalize a local path rule (`~/work/corp/**`, `/Volumes/Work/repo`) to a comparable directory prefix.
pub fn normalize_path_pattern(raw: &str, user_home: Option<&str>) -> Option<PathBuf> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    loop {
        if s.len() > 1 && s.ends_with('/') {
            s = s.trim_end_matches('/');
        } else if let Some(stripped) = s.strip_suffix("/**") {
            s = stripped;
        } else if let Some(stripped) = s.strip_suffix("/*") {
            s = stripped;
        } else {
            break;
        }
    }
    if s.is_empty() {
        return None;
    }
    let expanded = expand_tilde_with_home(s, user_home);
    Some(normalize_path_comparable(&expanded))
}

/// Resolve physical `memory_dir`, `data_dir`, and optional `credentials_file` for `space_id`.
pub fn resolve_space_paths(
    global_home: &Path,
    cfg: &Config,
    space_id: &str,
) -> Result<SpacePaths, String> {
    let home_env = std::env::var("HOME").ok();
    resolve_space_paths_with_home(global_home, cfg, space_id, home_env.as_deref())
}

pub fn resolve_space_paths_with_home(
    global_home: &Path,
    cfg: &Config,
    space_id: &str,
    user_home: Option<&str>,
) -> Result<SpacePaths, String> {
    let trimmed = space_id.trim();
    if trimmed.is_empty() || trimmed == DEFAULT_SPACE_ID {
        return Ok(SpacePaths {
            id: DEFAULT_SPACE_ID.to_string(),
            label: "Default".to_string(),
            memory_dir: global_home.to_path_buf(),
            data_dir: global_home.to_path_buf(),
            credentials_file: None,
        });
    }
    validate_space_id(trimmed)?;
    let Some(sp) = cfg.spaces.get(trimmed) else {
        return Err(format!("unknown space '{}'", trimmed));
    };

    let base_dir = if !sp.root_dir.trim().is_empty() {
        expand_tilde_with_home(&sp.root_dir, user_home)
    } else {
        global_home.join("spaces").join(trimmed)
    };
    let memory_dir = if !sp.memory_dir.trim().is_empty() {
        expand_tilde_with_home(&sp.memory_dir, user_home)
    } else {
        base_dir.clone()
    };
    let data_dir = if !sp.data_dir.trim().is_empty() {
        expand_tilde_with_home(&sp.data_dir, user_home)
    } else {
        base_dir
    };
    let credentials_file = if !sp.credentials_file.trim().is_empty() {
        let p = expand_tilde_with_home(&sp.credentials_file, user_home);
        Some(if p.is_absolute() {
            p
        } else {
            global_home.join(p)
        })
    } else {
        None
    };
    let label = if !sp.label.trim().is_empty() {
        sp.label.trim().to_string()
    } else {
        trimmed.to_string()
    };
    Ok(SpacePaths {
        id: trimmed.to_string(),
        label,
        memory_dir,
        data_dir,
        credentials_file,
    })
}

/// Validate all configured spaces: IDs, non-colliding `memory_dir`/`data_dir`,
/// and guard against pointing inside `default`'s internal `store`/`cache` directories.
pub fn validate_space_layouts(
    global_home: &Path,
    cfg: &Config,
) -> Result<Vec<SpacePaths>, String> {
    let home_env = std::env::var("HOME").ok();
    validate_space_layouts_with_home(global_home, cfg, home_env.as_deref())
}

pub fn validate_space_layouts_with_home(
    global_home: &Path,
    cfg: &Config,
    user_home: Option<&str>,
) -> Result<Vec<SpacePaths>, String> {
    let default_paths =
        resolve_space_paths_with_home(global_home, cfg, DEFAULT_SPACE_ID, user_home)?;
    let mut all = vec![default_paths.clone()];

    let mut mem_owners: HashMap<PathBuf, String> = HashMap::new();
    let mut data_owners: HashMap<PathBuf, String> = HashMap::new();
    let def_mem = normalize_path_comparable(&default_paths.memory_dir);
    let def_data = normalize_path_comparable(&default_paths.data_dir);
    let reserved_store = normalize_path_comparable(&global_home.join("store"));
    let reserved_cache = normalize_path_comparable(&global_home.join("cache"));
    mem_owners.insert(def_mem, DEFAULT_SPACE_ID.to_string());
    data_owners.insert(def_data, DEFAULT_SPACE_ID.to_string());

    for id in cfg.spaces.keys() {
        let paths = resolve_space_paths_with_home(global_home, cfg, id, user_home)?;
        let norm_mem = normalize_path_comparable(&paths.memory_dir);
        let norm_data = normalize_path_comparable(&paths.data_dir);

        if norm_mem.starts_with(&reserved_store)
            || norm_mem.starts_with(&reserved_cache)
            || norm_data.starts_with(&reserved_store)
            || norm_data.starts_with(&reserved_cache)
        {
            return Err(format!(
                "space '{}' cannot place storage inside default store/cache directory",
                id
            ));
        }

        if let Some(existing) = mem_owners.insert(norm_mem.clone(), id.clone()) {
            return Err(format!(
                "space '{}' memory_dir '{}' collides with space '{}'",
                id,
                paths.memory_dir.display(),
                existing
            ));
        }
        if let Some(existing) = data_owners.insert(norm_data.clone(), id.clone()) {
            return Err(format!(
                "space '{}' data_dir '{}' collides with space '{}'",
                id,
                paths.data_dir.display(),
                existing
            ));
        }
        all.push(paths);
    }
    Ok(all)
}

/// Pure, deterministic space router (no subprocess or global env mutation required).
#[allow(clippy::too_many_arguments)]
pub fn resolve_space_from_inputs(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    explicit_space: Option<&str>,
    env_space: Option<&str>,
    git_remotes: &[String],
    repo_root: Option<&Path>,
    git_common_parent: Option<&Path>,
    user_home: Option<&str>,
) -> Result<ResolvedSpace, String> {
    let normalized_remotes: Vec<String> = git_remotes
        .iter()
        .filter_map(|r| normalize_remote_prefix(r))
        .collect();
    let primary_remote = normalized_remotes.first().cloned();
    let repo_root_str = repo_root.map(|p| p.to_string_lossy().to_string());

    // Tier 1: explicit override (--space / X-Kernel-Space) — never silently falls back if unknown.
    if let Some(explicit) = explicit_space.map(str::trim).filter(|s| !s.is_empty()) {
        let paths = resolve_space_paths_with_home(global_home, cfg, explicit, user_home)?;
        return Ok(ResolvedSpace {
            space: paths.id,
            label: paths.label,
            source: "explicit".to_string(),
            matched_rule: Some(explicit.to_string()),
            memory_dir: paths.memory_dir,
            data_dir: paths.data_dir,
            credentials_file: paths.credentials_file,
            git_remote: primary_remote,
            repo_root: repo_root_str,
        });
    }

    // Tier 2: CHAOSFOLD_SPACE environment variable — never silently falls back if unknown.
    if let Some(env_val) = env_space.map(str::trim).filter(|s| !s.is_empty()) {
        let paths = resolve_space_paths_with_home(global_home, cfg, env_val, user_home)?;
        return Ok(ResolvedSpace {
            space: paths.id,
            label: paths.label,
            source: "env".to_string(),
            matched_rule: Some(env_val.to_string()),
            memory_dir: paths.memory_dir,
            data_dir: paths.data_dir,
            credentials_file: paths.credentials_file,
            git_remote: primary_remote,
            repo_root: repo_root_str,
        });
    }

    // Tier 3: git_remotes longest segment-boundary prefix match (cross-machine deterministic).
    if !normalized_remotes.is_empty() {
        let mut best_remote: Option<(
            (usize, usize, usize, i32, std::cmp::Reverse<String>),
            String,
            String,
        )> = None;
        for (sp_id, sp_cfg) in &cfg.spaces {
            for raw_rule in &sp_cfg.git_remotes {
                let Some(norm_prefix) = normalize_remote_prefix(raw_rule) else {
                    continue;
                };
                if normalized_remotes
                    .iter()
                    .any(|r| remote_matches_prefix(r, &norm_prefix))
                {
                    let seg_count = norm_prefix.split('/').count();
                    let exact_host =
                        usize::from(!norm_prefix.split('/').next().unwrap_or("").contains('*'));
                    let literal_len = norm_prefix.chars().filter(|c| *c != '*').count();
                    let rank = (
                        seg_count,
                        exact_host,
                        literal_len,
                        sp_cfg.priority,
                        std::cmp::Reverse(sp_id.clone()),
                    );
                    let replace = match &best_remote {
                        Some((best_rank, _, _)) => rank > *best_rank,
                        None => true,
                    };
                    if replace {
                        best_remote = Some((rank, sp_id.clone(), raw_rule.clone()));
                    }
                }
            }
        }
        if let Some((_, sp_id, rule)) = best_remote {
            let paths = resolve_space_paths_with_home(global_home, cfg, &sp_id, user_home)?;
            return Ok(ResolvedSpace {
                space: paths.id,
                label: paths.label,
                source: "git_remote".to_string(),
                matched_rule: Some(rule),
                memory_dir: paths.memory_dir,
                data_dir: paths.data_dir,
                credentials_file: paths.credentials_file,
                git_remote: primary_remote,
                repo_root: repo_root_str,
            });
        }
    }

    // Tier 4: local path component-boundary prefix match (checking cwd + git worktree main parent).
    let mut candidate_paths = Vec::new();
    if !cwd.as_os_str().is_empty() {
        candidate_paths.push(normalize_path_comparable(cwd));
    }
    if let Some(root) = repo_root {
        let norm = normalize_path_comparable(root);
        if !candidate_paths.contains(&norm) {
            candidate_paths.push(norm);
        }
    }
    if let Some(common_parent) = git_common_parent {
        let norm = normalize_path_comparable(common_parent);
        if !candidate_paths.contains(&norm) {
            candidate_paths.push(norm);
        }
    }

    let mut best_path: Option<((usize, usize, i32, std::cmp::Reverse<String>), String, String)> =
        None;
    for (sp_id, sp_cfg) in &cfg.spaces {
        for raw_rule in &sp_cfg.paths {
            let Some(rule_path) = normalize_path_pattern(raw_rule, user_home) else {
                continue;
            };
            if candidate_paths.iter().any(|c| c.starts_with(&rule_path)) {
                let comp_count = rule_path.components().count();
                let path_len = rule_path.as_os_str().len();
                let rank = (
                    comp_count,
                    path_len,
                    sp_cfg.priority,
                    std::cmp::Reverse(sp_id.clone()),
                );
                let replace = match &best_path {
                    Some((best_rank, _, _)) => rank > *best_rank,
                    None => true,
                };
                if replace {
                    best_path = Some((rank, sp_id.clone(), raw_rule.clone()));
                }
            }
        }
    }
    if let Some((_, sp_id, rule)) = best_path {
        let paths = resolve_space_paths_with_home(global_home, cfg, &sp_id, user_home)?;
        return Ok(ResolvedSpace {
            space: paths.id,
            label: paths.label,
            source: "local_path".to_string(),
            matched_rule: Some(rule),
            memory_dir: paths.memory_dir,
            data_dir: paths.data_dir,
            credentials_file: paths.credentials_file,
            git_remote: primary_remote,
            repo_root: repo_root_str,
        });
    }

    // Tier 5: default space (~/.chaosfold).
    let def = resolve_space_paths_with_home(global_home, cfg, DEFAULT_SPACE_ID, user_home)?;
    Ok(ResolvedSpace {
        space: def.id,
        label: def.label,
        source: "default".to_string(),
        matched_rule: None,
        memory_dir: def.memory_dir,
        data_dir: def.data_dir,
        credentials_file: None,
        git_remote: primary_remote,
        repo_root: repo_root_str,
    })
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

fn collect_git_remotes(repo_root: &Path) -> Vec<String> {
    let mut remotes = Vec::new();
    if let Some(origin) = run_git_query(repo_root, &["remote", "get-url", "origin"]) {
        remotes.push(origin);
    }
    if let Some(names_raw) = run_git_query(repo_root, &["remote"]) {
        let mut others: Vec<&str> = names_raw
            .lines()
            .map(str::trim)
            .filter(|n| !n.is_empty() && *n != "origin")
            .collect();
        others.sort();
        for url in others
            .into_iter()
            .filter_map(|name| run_git_query(repo_root, &["remote", "get-url", name]))
        {
            if !remotes.contains(&url) {
                remotes.push(url);
            }
        }
    }
    remotes
}

fn non_empty_trimmed(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn common_dir_parent(abs: PathBuf) -> PathBuf {
    if abs.file_name().and_then(|n| n.to_str()) == Some(".git") {
        abs.parent().map(Path::to_path_buf).unwrap_or(abs)
    } else {
        abs
    }
}

fn resolve_space_with_env(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    explicit_space: Option<&str>,
    env_space: Option<&str>,
) -> Result<ResolvedSpace, String> {
    let user_home = std::env::var("HOME").ok();

    // Fast path: empty cwd (no-project session) or no named spaces & no overrides
    // skips spawning git subprocesses completely.
    if cwd.as_os_str().is_empty()
        || (cfg.spaces.is_empty()
            && non_empty_trimmed(explicit_space).is_none()
            && non_empty_trimmed(env_space).is_none())
    {
        return resolve_space_from_inputs(
            global_home,
            cfg,
            cwd,
            explicit_space,
            env_space,
            &[],
            None,
            None,
            user_home.as_deref(),
        );
    }

    let repo_root = run_git_query(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
    let remotes = repo_root
        .as_deref()
        .map(collect_git_remotes)
        .unwrap_or_default();
    let git_common_parent = repo_root
        .as_deref()
        .and_then(|r| run_git_query(r, &["rev-parse", "--git-common-dir"]))
        .map(|raw| {
            let p = PathBuf::from(raw);
            let abs = if p.is_absolute() {
                p
            } else {
                repo_root.as_deref().unwrap_or(cwd).join(p)
            };
            common_dir_parent(abs)
        });

    resolve_space_from_inputs(
        global_home,
        cfg,
        cwd,
        explicit_space,
        env_space,
        &remotes,
        repo_root.as_deref(),
        git_common_parent.as_deref(),
        user_home.as_deref(),
    )
}

/// Resolve the active space for `cwd`, inspecting env var and live Git metadata.
pub fn resolve_space(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    explicit_space: Option<&str>,
) -> Result<ResolvedSpace, String> {
    let env_sp = std::env::var(ENV_SPACE)
        .ok()
        .filter(|s| !s.trim().is_empty());
    resolve_space_with_env(global_home, cfg, cwd, explicit_space, env_sp.as_deref())
}

/// Resolve the active space purely from `cwd` and live Git metadata (ignoring process env).
/// Used by the daemon's per-request `X-Kernel-Cwd` routing so its own environment never hijacks clients.
pub fn resolve_space_for_cwd(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
) -> ResolvedSpace {
    resolve_space_for_cwd_and_remotes(global_home, cfg, cwd, &[])
}

/// Resolve the active space from `cwd`, live Git metadata (when `cwd` exists),
/// and any embedded git remote URLs recorded in a transcript header (e.g. Codex `session_meta`).
pub fn resolve_space_for_cwd_and_remotes(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    extra_remotes: &[String],
) -> ResolvedSpace {
    let user_home = std::env::var("HOME").ok();
    if cfg.spaces.is_empty() {
        return resolve_space_from_inputs(
            global_home,
            cfg,
            cwd,
            None,
            None,
            extra_remotes,
            None,
            None,
            user_home.as_deref(),
        )
        .expect("cwd-only space resolution cannot fail");
    }
    let repo_root = if !cwd.as_os_str().is_empty() && cwd.exists() {
        run_git_query(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
    } else {
        None
    };
    let mut remotes = repo_root
        .as_deref()
        .map(collect_git_remotes)
        .unwrap_or_default();
    for r in extra_remotes {
        let tr = r.trim();
        if !tr.is_empty() && !remotes.iter().any(|x| x == tr) {
            remotes.push(tr.to_string());
        }
    }
    let git_common_parent = repo_root
        .as_deref()
        .and_then(|r| run_git_query(r, &["rev-parse", "--git-common-dir"]))
        .map(|raw| {
            let p = PathBuf::from(raw);
            let abs = if p.is_absolute() {
                p
            } else {
                repo_root.as_deref().unwrap_or(cwd).join(p)
            };
            common_dir_parent(abs)
        });
    resolve_space_from_inputs(
        global_home,
        cfg,
        cwd,
        None,
        None,
        &remotes,
        repo_root.as_deref(),
        git_common_parent.as_deref(),
        user_home.as_deref(),
    )
    .expect("cwd-only space resolution cannot fail")
}

/// Build a summary map of configured space paths (always starting with `default`).
pub fn list_space_configs(global_home: &Path, cfg: &Config) -> BTreeMap<String, SpacePaths> {
    let home_env = std::env::var("HOME").ok();
    let mut map = BTreeMap::new();
    map.insert(
        DEFAULT_SPACE_ID.to_string(),
        SpacePaths {
            id: DEFAULT_SPACE_ID.to_string(),
            label: "Default".to_string(),
            memory_dir: global_home.to_path_buf(),
            data_dir: global_home.to_path_buf(),
            credentials_file: None,
        },
    );
    for id in cfg.spaces.keys() {
        if let Ok(paths) =
            resolve_space_paths_with_home(global_home, cfg, id, home_env.as_deref())
        {
            map.insert(id.clone(), paths);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::tests::{restore_env, ENV_LOCK};
    use crate::config::SpaceConfig;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "cf-sp-{}-{}",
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
    fn validates_space_ids_and_tilde_expansion() {
        assert!(validate_space_id("corp").is_ok());
        assert!(validate_space_id("team_a-1").is_ok());
        assert!(validate_space_id("0-analytics").is_ok());

        assert!(validate_space_id("").is_err());
        assert!(validate_space_id(&"a".repeat(33)).is_err());
        assert!(validate_space_id("default").is_err());
        assert!(validate_space_id("-bad").is_err());
        assert!(validate_space_id("BadCase").is_err());
        assert!(validate_space_id("bad/slash").is_err());

        assert_eq!(
            expand_tilde_with_home("~", Some("/Users/dev")),
            PathBuf::from("/Users/dev")
        );
        assert_eq!(
            expand_tilde_with_home("~/work/corp", Some("/Users/dev")),
            PathBuf::from("/Users/dev/work/corp")
        );
        assert_eq!(
            expand_tilde_with_home("/abs/dir", Some("/Users/dev")),
            PathBuf::from("/abs/dir")
        );
        assert_eq!(expand_tilde_with_home("~/work", None), PathBuf::from("~/work"));

        // Exercise live expand_tilde + lexical path normalization with `.` and `..`
        let _ = expand_tilde("~/x");
        assert_eq!(
            normalize_path_comparable(Path::new("./nonexistent/a/b/../c")),
            PathBuf::from("nonexistent/a/c")
        );
        assert_eq!(
            common_dir_parent(PathBuf::from("/tmp/bare-repo.git")),
            PathBuf::from("/tmp/bare-repo.git")
        );
    }

    #[test]
    fn normalizes_git_remote_prefixes_and_enforces_segment_boundaries() {
        assert_eq!(
            normalize_remote_prefix("git.example.com").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            normalize_remote_prefix("https://git.example.com").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            normalize_remote_prefix("https://git.example.com/Platform-Eng/*").as_deref(),
            Some("git.example.com/platform-eng")
        );
        assert_eq!(
            normalize_remote_prefix("ssh://git@git.example.com:2222/Platform-Eng/sub/**").as_deref(),
            Some("git.example.com/platform-eng/sub")
        );
        assert_eq!(
            normalize_remote_prefix("git@git.example.com:Platform-Eng/Repo.git").as_deref(),
            Some("git.example.com/platform-eng/repo")
        );
        assert_eq!(
            normalize_remote_prefix("project:github.com/Example-Org/DemoApp").as_deref(),
            Some("github.com/example-org/demoapp")
        );
        assert_eq!(
            normalize_remote_prefix("git.example.com/*").as_deref(),
            Some("git.example.com")
        );
        assert_eq!(
            normalize_remote_prefix("git.example.com/org:colon/repo").as_deref(),
            Some("git.example.com/org:colon/repo")
        );
        assert_eq!(normalize_remote_prefix(""), None);
        assert_eq!(normalize_remote_prefix("/local/only"), None);
        assert_eq!(normalize_remote_prefix("https://bad host/a"), None);
        assert_eq!(normalize_remote_prefix(":empty-host"), None);

        // Segment-boundary prefix safety
        assert!(remote_matches_prefix("git.example.com/ai/svc", "git.example.com"));
        assert!(remote_matches_prefix("git.example.com/ai/svc", "git.example.com/ai"));
        assert!(remote_matches_prefix("git.example.com/ai", "git.example.com/ai"));
        assert!(!remote_matches_prefix("git.example.com.untrusted.example.invalid/ai", "git.example.com"));
        assert!(!remote_matches_prefix("git.example.com/ai-ops/svc", "git.example.com/ai"));

        // Local path patterns
        assert_eq!(
            normalize_path_pattern("~/work/corp/**", Some("/Users/u")),
            Some(PathBuf::from("/Users/u/work/corp"))
        );
        assert_eq!(
            normalize_path_pattern("/opt/repos/*/", Some("/Users/u")),
            Some(PathBuf::from("/opt/repos"))
        );
        assert_eq!(normalize_path_pattern("/", Some("/Users/u")), Some(PathBuf::from("/")));
        assert_eq!(normalize_path_pattern("   ", Some("/Users/u")), None);
        assert_eq!(normalize_path_pattern("/**", Some("/Users/u")), None);
    }

    #[test]
    fn resolves_paths_and_rejects_overlapping_layouts() {
        let tmp = TestDir::new("layout");
        let global_home = tmp.path().join("cf-home");
        let mut cfg = Config::default();

        // Unified root_dir + relative credentials_file
        let mut corp = SpaceConfig::default();
        corp.label = "Corp Work".into();
        corp.root_dir = tmp.path().join("corp-root").to_string_lossy().to_string();
        corp.credentials_file = "corp-creds.toml".into();
        cfg.spaces.insert("corp".into(), corp);

        // Split memory_dir + data_dir + absolute credentials_file
        let mut analytics = SpaceConfig::default();
        analytics.memory_dir = tmp.path().join("analytics-mem").to_string_lossy().to_string();
        analytics.data_dir = tmp.path().join("analytics-data").to_string_lossy().to_string();
        analytics.credentials_file = tmp.path().join("a-creds.toml").to_string_lossy().to_string();
        cfg.spaces.insert("analytics".into(), analytics);

        // Default auto path under <global_home>/spaces/lab
        cfg.spaces.insert("lab".into(), SpaceConfig::default());

        let all = validate_space_layouts(&global_home, &cfg).unwrap();
        assert_eq!(all.len(), 4);
        let mut with_invalid = cfg.clone();
        with_invalid.spaces.insert("BadKey".into(), SpaceConfig::default());
        let listed = list_space_configs(&global_home, &with_invalid);
        assert_eq!(listed.len(), 4);
        assert_eq!(listed["corp"].memory_dir, listed["corp"].data_dir);
        assert_eq!(
            listed["corp"].credentials_file,
            Some(global_home.join("corp-creds.toml"))
        );
        assert_ne!(listed["analytics"].memory_dir, listed["analytics"].data_dir);
        assert_eq!(listed["analytics"].label, "analytics");
        assert_eq!(listed["lab"].memory_dir, global_home.join("spaces/lab"));

        // Reject unknown space
        assert!(resolve_space_paths(&global_home, &cfg, "nope").is_err());

        // Reject memory_dir collision
        let mut dup_mem = cfg.clone();
        dup_mem.spaces.get_mut("lab").unwrap().memory_dir =
            tmp.path().join("analytics-mem").to_string_lossy().to_string();
        assert!(validate_space_layouts_with_home(&global_home, &dup_mem, None).is_err());

        // Reject data_dir collision
        let mut dup_data = cfg.clone();
        dup_data.spaces.get_mut("lab").unwrap().data_dir =
            tmp.path().join("analytics-data").to_string_lossy().to_string();
        assert!(validate_space_layouts_with_home(&global_home, &dup_data, None).is_err());

        // Reject placing inside default store/cache
        let mut inside_store = cfg.clone();
        inside_store.spaces.get_mut("lab").unwrap().memory_dir =
            global_home.join("store/ops").to_string_lossy().to_string();
        assert!(validate_space_layouts_with_home(&global_home, &inside_store, None).is_err());
    }

    #[test]
    fn routes_precedence_longest_prefix_tiebreak_and_worktrees() {
        let tmp = TestDir::new("routing");
        let global_home = tmp.path().join("cf-home");
        let work_dir = tmp.path().join("work");
        let secret_dir = work_dir.join("secret");
        let work_other = tmp.path().join("work2");
        std::fs::create_dir_all(&secret_dir).unwrap();
        std::fs::create_dir_all(&work_other).unwrap();

        let mut cfg = Config::default();
        let mut corp = SpaceConfig::default();
        corp.label = "Corp".into();
        corp.priority = 1;
        corp.git_remotes = vec!["git.example.com".into(), "".into()];
        corp.paths = vec![format!("{}/**", work_dir.display()), "".into()];
        cfg.spaces.insert("corp".into(), corp);

        let mut plat = SpaceConfig::default();
        plat.label = "Platform Eng".into();
        plat.priority = 5;
        plat.git_remotes = vec!["git.example.com/platform-eng/*".into()];
        plat.paths = vec![secret_dir.to_string_lossy().to_string()];
        cfg.spaces.insert("platform-eng".into(), plat);

        // 1. Explicit override wins (and unknown explicit errors instead of falling back)
        let r_exp = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_dir,
            Some("platform-eng"),
            Some("corp"),
            &["git@git.example.com:other/repo.git".into()],
            Some(&work_dir),
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_exp.space, "platform-eng");
        assert_eq!(r_exp.source, "explicit");
        assert!(resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_dir,
            Some("unknown"),
            None,
            &[],
            None,
            None,
            None
        )
        .is_err());

        // 2. Env override wins over remote/path
        let r_env = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_dir,
            None,
            Some("corp"),
            &["https://git.example.com/platform-eng/svc.git".into()],
            Some(&secret_dir),
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_env.space, "corp");
        assert_eq!(r_env.source, "env");

        // 3. git_remotes longest segment-boundary prefix wins over shorter host prefix
        // Also add a lower-rank rule evaluated AFTER platform-eng so both `replace=true` and `replace=false` run
        let mut z_host = SpaceConfig::default();
        z_host.git_remotes = vec!["git.example.com".into()];
        z_host.paths = vec![work_dir.to_string_lossy().to_string()];
        cfg.spaces.insert("z-corp".into(), z_host);

        let r_plat = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_other,
            None,
            None,
            &["git@git.example.com:platform-eng/gateway.git".into()],
            Some(&work_other),
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_plat.space, "platform-eng");
        assert_eq!(r_plat.source, "git_remote");

        // Segment boundary guard: platform-eng-legacy does NOT match platform-eng, falls into corp host rule
        let r_legacy = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_other,
            None,
            None,
            &["https://git.example.com/platform-eng-legacy/app.git".into()],
            Some(&work_other),
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_legacy.space, "corp");
        assert_eq!(r_legacy.source, "git_remote");

        // 4. Local path longest prefix match (nested cwd under repo_root + work_dir vs secret_dir)
        let nested = secret_dir.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        let r_path = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &nested,
            None,
            None,
            &[],
            Some(&secret_dir),
            Some(&secret_dir),
            None,
        )
        .unwrap();
        assert_eq!(r_path.space, "platform-eng");
        assert_eq!(r_path.source, "local_path");

        // Worktree located outside work_dir whose git_common_parent is inside work_dir still matches corp
        let r_wt = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_other,
            None,
            None,
            &[],
            Some(&work_other),
            Some(&work_dir),
            None,
        )
        .unwrap();
        assert_eq!(r_wt.space, "corp");
        assert_eq!(r_wt.source, "local_path");

        // 5. Fallback to default when nothing matches (work2 != work)
        let r_def = resolve_space_from_inputs(
            &global_home,
            &cfg,
            &work_other,
            None,
            None,
            &["https://github.com/someone/else.git".into()],
            Some(&work_other),
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_def.space, "default");
        assert_eq!(r_def.source, "default");
    }

    #[test]
    fn resolves_live_git_repo_worktree_and_multi_remote() {
        let _g = ENV_LOCK.lock().unwrap();
        let prev = std::env::var(ENV_SPACE).ok();
        std::env::remove_var(ENV_SPACE);

        let tmp = TestDir::new("live-git");
        let global_home = tmp.path().join("cf-home");
        let repo = tmp.path().join("corp-repo");
        std::fs::create_dir_all(&repo).unwrap();

        // Fast path when no spaces configured
        let empty_cfg = Config::default();
        let fast = resolve_space(&global_home, &empty_cfg, &repo, None).unwrap();
        assert_eq!(fast.space, "default");

        // Init live repo + commit (with 0 remotes first so empty `git remote` branch is covered)
        Command::new("git").current_dir(&repo).arg("init").output().unwrap();
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        Command::new("git").current_dir(&repo).args(["add", "."]).output().unwrap();
        Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.name=T", "-c", "user.email=t@e", "commit", "-m", "init"])
            .output()
            .unwrap();

        let mut cfg = Config::default();
        let mut plat = SpaceConfig::default();
        plat.git_remotes = vec!["git.example.com/platform".into()];
        cfg.spaces.insert("platform-eng".into(), plat);

        // Verify CHAOSFOLD_SPACE env resolution before clearing
        std::env::set_var(ENV_SPACE, "platform-eng");
        assert_eq!(
            resolve_space(&global_home, &cfg, &repo, None)
                .unwrap()
                .space,
            "platform-eng"
        );
        std::env::remove_var(ENV_SPACE);

        assert_eq!(
            resolve_space(&global_home, &cfg, &repo, None)
                .unwrap()
                .space,
            "default"
        );

        // Add secondary remote (no origin yet) + worktree
        Command::new("git")
            .current_dir(&repo)
            .args(["remote", "add", "upstream", "git@git.example.com:platform/core.git"])
            .output()
            .unwrap();
        let wt = tmp.path().join("detached-wt");
        Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "add", "-b", "wt"])
            .arg(&wt)
            .output()
            .unwrap();

        // Matches via secondary remote on worktree
        let resolved_wt = resolve_space(&global_home, &cfg, &wt, None).unwrap();
        assert_eq!(resolved_wt.space, "platform-eng");
        assert_eq!(resolved_wt.source, "git_remote");

        // Add origin remote matching upstream URL (exercises dedup) AND a distinct third remote
        Command::new("git")
            .current_dir(&repo)
            .args(["remote", "add", "origin", "git@git.example.com:platform/core.git"])
            .output()
            .unwrap();
        Command::new("git")
            .current_dir(&repo)
            .args(["remote", "add", "mirror", "https://git.example.com/platform/core-mirror.git"])
            .output()
            .unwrap();
        let resolved_origin = resolve_space(&global_home, &cfg, &repo, None).unwrap();
        assert_eq!(resolved_origin.space, "platform-eng");
        let rt_res: ResolvedSpace =
            serde_json::from_str(&serde_json::to_string(&resolved_origin).unwrap()).unwrap();
        assert_eq!(rt_res, resolved_origin);
        let paths_val = resolve_space_paths(&global_home, &cfg, "platform-eng").unwrap();
        let rt_paths: SpacePaths =
            serde_json::from_str(&serde_json::to_string(&paths_val).unwrap()).unwrap();
        assert_eq!(rt_paths, paths_val);

        // Non-git folder outside matches default
        let plain = tmp.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(
            resolve_space(&global_home, &cfg, &plain, None)
                .unwrap()
                .space,
            "default"
        );

        // Fast path with whitespace-only explicit override and cwd-only helper
        let empty_cfg = Config::default();
        assert_eq!(
            resolve_space(&global_home, &empty_cfg, &plain, Some("   "))
                .unwrap()
                .space,
            "default"
        );
        assert_eq!(
            resolve_space(&global_home, &empty_cfg, &plain, Some("default"))
                .unwrap()
                .space,
            "default"
        );
        assert_eq!(
            resolve_space_for_cwd(&global_home, &cfg, &wt).space,
            "platform-eng"
        );
        // Empty cwd (no-project session) skips git and falls back to default unless explicit override
        assert_eq!(
            resolve_space(&global_home, &cfg, Path::new(""), None)
                .unwrap()
                .space,
            "default"
        );
        assert_eq!(
            resolve_space(&global_home, &cfg, Path::new(""), Some("platform-eng"))
                .unwrap()
                .space,
            "platform-eng"
        );

        // Non-existent dir covers git spawn error branch gracefully
        let missing = tmp.path().join("missing-dir");
        assert_eq!(
            resolve_space(&global_home, &cfg, &missing, None)
                .unwrap()
                .space,
            "default"
        );

        // Wildcard git_remotes (*git.corp.example*, *.git.corp.example, *git.corp.example*/team/*) & specificity
        assert_eq!(normalize_remote_prefix("*"), None);
        assert_eq!(normalize_remote_prefix("***"), None);
        let corp_pat = normalize_remote_prefix("*git.corp.example*").unwrap();
        assert_eq!(corp_pat, "*git.corp.example*");
        for matching_url in [
            "git@git.corp.example:dept/proj.git",
            "https://git.corp.example/dept/proj.git",
            "https://sub.git.corp.example/dept/proj",
            "ssh://git@mirror.git.corp.example:2222/dept/proj.git",
            "https://git.corp.example.org/dept/proj.git",
            "git.corp.example",
        ] {
            let norm = normalize_remote_prefix(matching_url).unwrap();
            assert!(
                remote_matches_prefix(&norm, &corp_pat),
                "expected {} ({}) to match {}",
                matching_url,
                norm,
                corp_pat
            );
        }
        for non_matching_url in [
            "https://github.com/org/repo.git",
            "https://github.com/org/git.corp.example-mirror.git",
            "git@gitlab.com:git.corp.example/repo.git",
        ] {
            let norm = normalize_remote_prefix(non_matching_url).unwrap();
            assert!(!remote_matches_prefix(&norm, &corp_pat));
        }
        // Glob backtracking & path-scoped wildcard host rules
        let sub_only = normalize_remote_prefix("*.git.corp.example").unwrap();
        assert!(remote_matches_prefix("mirror.git.corp.example/a/b", &sub_only));
        assert!(!remote_matches_prefix("git.corp.example/a/b", &sub_only));
        let anchored_pat = normalize_remote_prefix("git*corp*example").unwrap();
        assert!(remote_matches_prefix("git-sec-corp-prod-example/a", &anchored_pat));
        assert!(!remote_matches_prefix("github.com/a", &anchored_pat));
        assert!(!remote_matches_prefix("git-corp-net/a", &anchored_pat));
        assert!(!remote_matches_prefix("github.com/a", "alt*corp.example"));
        let scoped_corp = normalize_remote_prefix("*git.corp.example*/ai-team/*").unwrap();
        assert!(remote_matches_prefix("mirror.git.corp.example/ai-team/svc", &scoped_corp));
        assert!(!remote_matches_prefix("mirror.git.corp.example/other/svc", &scoped_corp));
        assert!(!remote_matches_prefix("mirror.git.corp.example", &scoped_corp));

        // Exact host outranks wildcard host of same segment count
        let mut corp_cfg = Config::default();
        corp_cfg.spaces.insert(
            "corp-work".into(),
            SpaceConfig {
                git_remotes: vec!["*git.corp.example*".into()],
                ..Default::default()
            },
        );
        corp_cfg.spaces.insert(
            "corp-primary".into(),
            SpaceConfig {
                git_remotes: vec!["git.corp.example".into()],
                ..Default::default()
            },
        );
        let r_sub = resolve_space_from_inputs(
            &global_home,
            &corp_cfg,
            Path::new("/tmp/x"),
            None,
            None,
            &["https://mirror.git.corp.example/group/svc.git".into()],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_sub.space, "corp-work");
        let r_exact = resolve_space_from_inputs(
            &global_home,
            &corp_cfg,
            Path::new("/tmp/x"),
            None,
            None,
            &["git@git.corp.example:group/svc.git".into()],
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(r_exact.space, "corp-primary");

        // resolve_space_for_cwd_and_remotes: empty spaces fast path, deleted cwd + embedded remote, and live repo dedup
        let empty_cfg = Config::default();
        assert_eq!(
            resolve_space_for_cwd_and_remotes(
                &global_home,
                &empty_cfg,
                Path::new("/deleted/repo"),
                &["git@git.corp.example:team/svc.git".into()],
            )
            .space,
            DEFAULT_SPACE_ID
        );
        assert_eq!(
            resolve_space_for_cwd_and_remotes(
                &global_home,
                &corp_cfg,
                Path::new("/nonexistent/deleted/corp/repo"),
                &["git@mirror.git.corp.example:team/svc.git".into()],
            )
            .space,
            "corp-work"
        );
        let live_repo_dir = TestDir::new("embedded-rem-live");
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(live_repo_dir.path())
            .status()
            .unwrap();
        std::process::Command::new("git")
            .args(["remote", "add", "origin", "https://github.com/org/pub.git"])
            .current_dir(live_repo_dir.path())
            .status()
            .unwrap();
        assert_eq!(
            resolve_space_for_cwd_and_remotes(
                &global_home,
                &corp_cfg,
                live_repo_dir.path(),
                &[
                    "https://github.com/org/pub.git".into(),
                    "   ".into(),
                    "https://sub.git.corp.example/team/internal.git".into(),
                ],
            )
            .space,
            "corp-work"
        );

        restore_env(ENV_SPACE, prev);
    }
}
