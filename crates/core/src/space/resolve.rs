use super::matching::{normalize_path_pattern, normalize_remote_prefix, remote_matches_prefix};
use super::{normalize_path_comparable, validate_space_id, ResolvedSpace, SpacePaths};
use crate::branding::{DEFAULT_SPACE_ID, ENV_SPACE};
use crate::config::{Config, ConfigPath};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Reject any reserved `[spaces.default]` section before routing, resolving, or exporting spaces.
pub fn reject_reserved_default_space(cfg: &Config) -> Result<(), String> {
    if cfg.spaces.contains_key(DEFAULT_SPACE_ID) {
        return Err(format!(
            "space id '{}' is reserved for the root home; configure default settings in top-level [sync]/[mounts]/[data_plane] instead of [spaces.{}]",
            DEFAULT_SPACE_ID, DEFAULT_SPACE_ID
        ));
    }
    Ok(())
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
    reject_reserved_default_space(cfg)?;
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

    let resolve_anchored = |raw: &ConfigPath| -> Result<PathBuf, String> {
        raw.try_resolve_against_with_home(global_home, user_home)
            .map_err(|e| e.to_string())
    };
    let base_dir = if !sp.root_dir.is_empty() {
        resolve_anchored(&sp.root_dir)?
    } else {
        global_home.join("spaces").join(trimmed)
    };
    let memory_dir = if !sp.memory_dir.is_empty() {
        resolve_anchored(&sp.memory_dir)?
    } else {
        base_dir.clone()
    };
    let data_dir = if !sp.data_dir.is_empty() {
        resolve_anchored(&sp.data_dir)?
    } else {
        base_dir
    };
    let credentials_file = if !sp.credentials_file.is_empty() {
        Some(resolve_anchored(&sp.credentials_file)?)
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

    let mut dir_owners: HashMap<PathBuf, String> = HashMap::new();
    let def_mem = normalize_path_comparable(&default_paths.memory_dir);
    let def_data = normalize_path_comparable(&default_paths.data_dir);
    let reserved_store = normalize_path_comparable(&global_home.join("store"));
    let reserved_cache = normalize_path_comparable(&global_home.join("cache"));
    dir_owners.insert(def_mem, DEFAULT_SPACE_ID.to_string());
    dir_owners.insert(def_data, DEFAULT_SPACE_ID.to_string());

    for id in cfg.spaces.keys() {
        validate_space_id(id)?;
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
        if let Some(existing) = dir_owners.get(&norm_mem) {
            return Err(format!(
                "space '{}' memory_dir '{}' collides with space '{}'",
                id,
                paths.memory_dir.display(),
                existing
            ));
        }
        if let Some(existing) = dir_owners.get(&norm_data) {
            return Err(format!(
                "space '{}' data_dir '{}' collides with space '{}'",
                id,
                paths.data_dir.display(),
                existing
            ));
        }
        dir_owners.insert(norm_mem, id.clone());
        dir_owners.insert(norm_data, id.clone());
        all.push(paths);
    }
    Ok(all)
}

fn build_resolved_space(
    paths: SpacePaths,
    source: &str,
    matched_rule: Option<String>,
    git_remote: Option<String>,
    repo_root: Option<String>,
) -> ResolvedSpace {
    ResolvedSpace {
        space: paths.id,
        label: paths.label,
        source: source.to_string(),
        matched_rule,
        memory_dir: paths.memory_dir,
        data_dir: paths.data_dir,
        credentials_file: paths.credentials_file,
        git_remote,
        repo_root,
    }
}

fn match_best_remote_space(cfg: &Config, normalized_remotes: &[String]) -> Option<(String, String)> {
    if normalized_remotes.is_empty() {
        return None;
    }
    let mut best: Option<(
        (usize, usize, usize, i32, std::cmp::Reverse<String>),
        String,
        String,
    )> = None;
    for (sp_id, sp_cfg) in &cfg.spaces {
        if sp_id == DEFAULT_SPACE_ID {
            continue;
        }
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
                if best.as_ref().is_none_or(|(b, _, _)| rank > *b) {
                    best = Some((rank, sp_id.clone(), raw_rule.clone()));
                }
            }
        }
    }
    best.map(|(_, sp_id, rule)| (sp_id, rule))
}

fn match_best_path_space(
    cfg: &Config,
    cwd: &Path,
    repo_root: Option<&Path>,
    git_common_parent: Option<&Path>,
    user_home: Option<&str>,
) -> Option<(String, String)> {
    let mut candidate_paths = Vec::new();
    if !cwd.as_os_str().is_empty() {
        candidate_paths.push(normalize_path_comparable(cwd));
    }
    for extra in [repo_root, git_common_parent].into_iter().flatten() {
        let norm = normalize_path_comparable(extra);
        if !candidate_paths.contains(&norm) {
            candidate_paths.push(norm);
        }
    }

    let mut best: Option<((usize, usize, i32, std::cmp::Reverse<String>), String, String)> = None;
    for (sp_id, sp_cfg) in &cfg.spaces {
        if sp_id == DEFAULT_SPACE_ID {
            continue;
        }
        for raw_rule in &sp_cfg.paths {
            let Some(rule_path) = normalize_path_pattern(raw_rule, user_home) else {
                continue;
            };
            if candidate_paths.iter().any(|c| c.starts_with(&rule_path)) {
                let rank = (
                    rule_path.components().count(),
                    rule_path.as_os_str().len(),
                    sp_cfg.priority,
                    std::cmp::Reverse(sp_id.clone()),
                );
                if best.as_ref().is_none_or(|(b, _, _)| rank > *b) {
                    best = Some((rank, sp_id.clone(), raw_rule.clone()));
                }
            }
        }
    }
    best.map(|(_, sp_id, rule)| (sp_id, rule))
}

/// Input context for pure deterministic space routing (`resolve_space_from_inputs`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SpaceResolveInputs<'a> {
    pub explicit_space: Option<&'a str>,
    pub env_space: Option<&'a str>,
    pub git_remotes: &'a [String],
    pub repo_root: Option<&'a Path>,
    pub git_common_parent: Option<&'a Path>,
    pub user_home: Option<&'a str>,
}

/// Pure, deterministic space router (no subprocess or global env mutation required).
pub fn resolve_space_from_inputs(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    inputs: &SpaceResolveInputs<'_>,
) -> Result<ResolvedSpace, String> {
    reject_reserved_default_space(cfg)?;
    let SpaceResolveInputs {
        explicit_space,
        env_space,
        git_remotes,
        repo_root,
        git_common_parent,
        user_home,
    } = *inputs;
    let normalized_remotes: Vec<String> = git_remotes
        .iter()
        .filter_map(|r| normalize_remote_prefix(r))
        .collect();
    let primary_remote = normalized_remotes.first().cloned();
    let repo_root_str = repo_root.map(|p| p.to_string_lossy().to_string());

    if let Some(explicit) = explicit_space.map(str::trim).filter(|s| !s.is_empty()) {
        let paths = resolve_space_paths_with_home(global_home, cfg, explicit, user_home)?;
        return Ok(build_resolved_space(
            paths,
            "explicit",
            Some(explicit.to_string()),
            primary_remote,
            repo_root_str,
        ));
    }
    if let Some(env_val) = env_space.map(str::trim).filter(|s| !s.is_empty()) {
        let paths = resolve_space_paths_with_home(global_home, cfg, env_val, user_home)?;
        return Ok(build_resolved_space(
            paths,
            "env",
            Some(env_val.to_string()),
            primary_remote,
            repo_root_str,
        ));
    }
    if let Some((sp_id, rule)) = match_best_remote_space(cfg, &normalized_remotes) {
        let paths = resolve_space_paths_with_home(global_home, cfg, &sp_id, user_home)?;
        return Ok(build_resolved_space(
            paths,
            "git_remote",
            Some(rule),
            primary_remote,
            repo_root_str,
        ));
    }
    if let Some((sp_id, rule)) =
        match_best_path_space(cfg, cwd, repo_root, git_common_parent, user_home)
    {
        let paths = resolve_space_paths_with_home(global_home, cfg, &sp_id, user_home)?;
        return Ok(build_resolved_space(
            paths,
            "local_path",
            Some(rule),
            primary_remote,
            repo_root_str,
        ));
    }

    let def = resolve_space_paths_with_home(global_home, cfg, DEFAULT_SPACE_ID, user_home)?;
    Ok(build_resolved_space(
        def,
        "default",
        None,
        primary_remote,
        repo_root_str,
    ))
}

fn run_git_query(cwd: &Path, args: &[&str]) -> Option<String> {
    crate::scope::run_env_clean_git_stdout(cwd, args)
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

fn resolve_git_common_parent(repo_root: Option<&Path>, cwd: &Path) -> Option<PathBuf> {
    repo_root
        .and_then(|r| run_git_query(r, &["rev-parse", "--git-common-dir"]))
        .map(|raw| {
            let p = PathBuf::from(raw);
            let abs = if p.is_absolute() {
                p
            } else {
                repo_root.unwrap_or(cwd).join(p)
            };
            common_dir_parent(abs)
        })
}

fn resolve_space_with_env(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    explicit_space: Option<&str>,
    env_space: Option<&str>,
) -> Result<ResolvedSpace, String> {
    let user_home = std::env::var("HOME").ok();
    if cwd.as_os_str().is_empty()
        || (cfg.spaces.is_empty()
            && non_empty_trimmed(explicit_space).is_none()
            && non_empty_trimmed(env_space).is_none())
    {
        return resolve_space_from_inputs(
            global_home,
            cfg,
            cwd,
            &SpaceResolveInputs {
                explicit_space,
                env_space,
                user_home: user_home.as_deref(),
                ..Default::default()
            },
        );
    }

    let repo_root = run_git_query(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from);
    let remotes = repo_root.as_deref().map(collect_git_remotes).unwrap_or_default();
    let git_common_parent = resolve_git_common_parent(repo_root.as_deref(), cwd);

    resolve_space_from_inputs(
        global_home,
        cfg,
        cwd,
        &SpaceResolveInputs {
            explicit_space,
            env_space,
            git_remotes: &remotes,
            repo_root: repo_root.as_deref(),
            git_common_parent: git_common_parent.as_deref(),
            user_home: user_home.as_deref(),
        },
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
pub fn resolve_space_for_cwd(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
) -> Result<ResolvedSpace, String> {
    resolve_space_for_cwd_and_remotes(global_home, cfg, cwd, &[])
}

/// Resolve the active space from `cwd`, live Git metadata (when `cwd` exists),
/// and any embedded git remote URLs recorded in a transcript header (e.g. Codex `session_meta`).
pub fn resolve_space_for_cwd_and_remotes(
    global_home: &Path,
    cfg: &Config,
    cwd: &Path,
    extra_remotes: &[String],
) -> Result<ResolvedSpace, String> {
    let user_home = std::env::var("HOME").ok();
    if cfg.spaces.is_empty() {
        return resolve_space_from_inputs(
            global_home,
            cfg,
            cwd,
            &SpaceResolveInputs {
                git_remotes: extra_remotes,
                user_home: user_home.as_deref(),
                ..Default::default()
            },
        );
    }
    let repo_root = if !cwd.as_os_str().is_empty() && cwd.exists() {
        run_git_query(cwd, &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
    } else {
        None
    };
    let mut remotes = repo_root.as_deref().map(collect_git_remotes).unwrap_or_default();
    for r in extra_remotes {
        let tr = r.trim();
        if !tr.is_empty() && !remotes.iter().any(|x| x == tr) {
            remotes.push(tr.to_string());
        }
    }
    let git_common_parent = resolve_git_common_parent(repo_root.as_deref(), cwd);
    resolve_space_from_inputs(
        global_home,
        cfg,
        cwd,
        &SpaceResolveInputs {
            git_remotes: &remotes,
            repo_root: repo_root.as_deref(),
            git_common_parent: git_common_parent.as_deref(),
            user_home: user_home.as_deref(),
            ..Default::default()
        },
    )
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
        if id == DEFAULT_SPACE_ID {
            continue;
        }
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

    #[test]
    fn common_dir_parent_preserves_bare_git_dir() {
        assert_eq!(
            common_dir_parent(PathBuf::from("/tmp/bare-repo.git")),
            PathBuf::from("/tmp/bare-repo.git")
        );
    }
}
