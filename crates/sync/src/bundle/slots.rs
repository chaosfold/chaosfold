use crate::crypto::resolve_key_path;
use anyhow::{anyhow, Context, Result};
use kernel_core::config::{Config, ConfigPath};
use kernel_core::space::{normalize_path_comparable, resolve_space_paths};
use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub(super) fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(Component::ParentDir),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub(super) fn canonicalize_parent_keep_leaf(path: &Path) -> PathBuf {
    match path.components().next_back() {
        Some(Component::Normal(_)) => {
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                if !parent.as_os_str().is_empty() {
                    return normalize_slot_comparable_path(parent).join(name);
                }
            }
            normalize_lexical(path)
        }
        Some(Component::ParentDir) => normalize_slot_comparable_path(path),
        _ => normalize_lexical(path),
    }
}

pub(super) fn strip_logical_prefix(base: &Path, path: &Path) -> Option<PathBuf> {
    let has_parent_dir = base.components().any(|c| matches!(c, Component::ParentDir))
        || path.components().any(|c| matches!(c, Component::ParentDir));
    if !has_parent_dir {
        let lex_base = normalize_lexical(base);
        let lex_path = normalize_lexical(path);
        if let Ok(rel) = lex_path.strip_prefix(&lex_base) {
            if !rel.as_os_str().is_empty() && is_safe_relative_slot_path(&rel.to_string_lossy()) {
                return Some(rel.to_path_buf());
            }
        }
    }
    let norm_base = normalize_slot_comparable_path(base);
    let keep_leaf = canonicalize_parent_keep_leaf(path);
    if let Ok(rel) = keep_leaf.strip_prefix(&norm_base) {
        if !rel.as_os_str().is_empty() && is_safe_relative_slot_path(&rel.to_string_lossy()) {
            return Some(rel.to_path_buf());
        }
    }
    None
}

pub(super) fn resolve_key_path_with_home(
    base: &Path,
    key_file: &ConfigPath,
    user_home: Option<&str>,
) -> Result<PathBuf> {
    Ok(key_file.try_resolve_against_with_home(base, user_home)?)
}

pub(super) fn portable_tilde_rel(raw: &ConfigPath) -> Option<String> {
    let trimmed = raw.trimmed();
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))?;
    let mut clean = PathBuf::new();
    for c in Path::new(rest).components() {
        match c {
            Component::Normal(p) => clean.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    let s = clean.to_string_lossy().to_string();
    is_safe_relative_slot_path(&s).then_some(s)
}

pub(super) fn encode_slot_for_path(
    global_home: &Path,
    cfg: &Config,
    sp_roots: &[(String, PathBuf)],
    owner_space: Option<&str>,
    raw_ref: &ConfigPath,
    resolved_path: &Path,
) -> String {
    if let Some(rel) = strip_logical_prefix(global_home, resolved_path) {
        return format!("home:{}", rel.to_string_lossy());
    }
    for (sp_id, sp_mem_dir) in sp_roots {
        if let Some(rel) = strip_logical_prefix(sp_mem_dir, resolved_path) {
            let cand = format!("space:{}:{}", sp_id, rel.to_string_lossy());
            if is_portable_cross_space_slot(cfg, owner_space, raw_ref, &cand) {
                return cand;
            }
        }
    }
    let norm_key = canonicalize_parent_keep_leaf(resolved_path);
    format!("ext:{}", norm_key.to_string_lossy())
}

pub(super) fn is_safe_relative_slot_path(rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') || rel.contains('\0') {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

pub(super) fn normalize_slot_comparable_path(path: &Path) -> PathBuf {
    let norm = normalize_path_comparable(path);
    if norm.exists() {
        return norm;
    }
    let mut tail = Vec::new();
    let mut cur = norm.as_path();
    while let (Some(name), Some(parent)) = (cur.file_name(), cur.parent()) {
        tail.push(name.to_os_string());
        cur = parent;
        if let Ok(mut canon) = fs::canonicalize(cur) {
            for part in tail.into_iter().rev() {
                canon.push(part);
            }
            return canon;
        }
    }
    norm
}

pub(super) struct AllowedBundlePaths {
    pub(super) keys: HashSet<PathBuf>,
    pub(super) creds: HashSet<PathBuf>,
}

pub(super) fn collect_allowed_bundle_paths(
    target_home: &Path,
    cfg: &Config,
) -> Result<AllowedBundlePaths> {
    let mut keys = HashSet::new();
    let mut creds = HashSet::new();
    keys.insert(normalize_slot_comparable_path(&resolve_key_path(
        target_home,
        &cfg.sync.key_file,
    )?));
    keys.insert(normalize_slot_comparable_path(&target_home.join("sync.key")));
    let norm_global_cred = normalize_slot_comparable_path(&target_home.join("credentials.toml"));
    for (sp_id, sp_cfg) in &cfg.spaces {
        let sp_paths = resolve_space_paths(target_home, cfg, sp_id)
            .map_err(anyhow::Error::msg)
            .context("resolve space in bundle")?;
        keys.insert(normalize_slot_comparable_path(&resolve_key_path(
            &sp_paths.memory_dir,
            &sp_cfg.sync.key_file,
        )?));
        keys.insert(normalize_slot_comparable_path(
            &sp_paths.memory_dir.join("sync.key"),
        ));
        if let Some(cred_path) = sp_paths.credentials_file {
            let norm_c = normalize_slot_comparable_path(&cred_path);
            if norm_c != norm_global_cred {
                creds.insert(norm_c);
            }
        }
    }
    Ok(AllowedBundlePaths { keys, creds })
}

/// Typed symbolic destination on a clean target machine, keeping application-home-relative,
/// user-home-relative (`~/...`), and absolute paths in disjoint namespaces so they never collide.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum VirtualSlotDest {
    HomeRelative(PathBuf),
    UserHomeRelative(PathBuf),
    Absolute(PathBuf),
}

impl VirtualSlotDest {
    fn join_rel(&self, rel: &Path) -> Self {
        match self {
            Self::HomeRelative(p) => Self::HomeRelative(normalize_lexical(&p.join(rel))),
            Self::UserHomeRelative(p) => Self::UserHomeRelative(normalize_lexical(&p.join(rel))),
            Self::Absolute(p) => Self::Absolute(normalize_lexical(&p.join(rel))),
        }
    }
}

impl std::fmt::Display for VirtualSlotDest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::HomeRelative(p) => write!(f, "home:{}", p.display()),
            Self::UserHomeRelative(p) => write!(f, "user-home:{}", p.display()),
            Self::Absolute(p) => write!(f, "abs:{}", p.display()),
        }
    }
}

fn parse_symbolic_tilde(raw: &ConfigPath) -> Option<VirtualSlotDest> {
    let trimmed = raw.trimmed();
    if trimmed == "~" {
        return Some(VirtualSlotDest::UserHomeRelative(PathBuf::new()));
    }
    let rest = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))?;
    let rel = rest.trim_start_matches(['/', '\\']);
    if rel.is_empty() {
        return Some(VirtualSlotDest::UserHomeRelative(PathBuf::new()));
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute()
        || matches!(rel_path.components().next(), Some(Component::Prefix(_)))
    {
        return Some(VirtualSlotDest::Absolute(normalize_lexical(rel_path)));
    }
    Some(VirtualSlotDest::UserHomeRelative(normalize_lexical(rel_path)))
}

fn virtual_space_memory_dir(cfg: &Config, sp_id: &str) -> Result<VirtualSlotDest> {
    let sp = cfg
        .spaces
        .get(sp_id)
        .ok_or_else(|| anyhow!("unknown space '{}' in bundle", sp_id))?;
    let raw_dir = if !sp.memory_dir.is_empty() {
        Some(&sp.memory_dir)
    } else if !sp.root_dir.is_empty() {
        Some(&sp.root_dir)
    } else {
        None
    };
    let Some(raw) = raw_dir else {
        return Ok(VirtualSlotDest::HomeRelative(
            Path::new("spaces").join(sp_id),
        ));
    };
    if let Some(tilde_dest) = parse_symbolic_tilde(raw) {
        return Ok(tilde_dest);
    }
    let p = Path::new(raw.trimmed());
    if p.is_absolute() {
        Ok(VirtualSlotDest::Absolute(normalize_lexical(p)))
    } else {
        Ok(VirtualSlotDest::HomeRelative(normalize_lexical(p)))
    }
}

pub(super) fn virtual_slot_dest(cfg: &Config, slot: &str) -> Result<VirtualSlotDest> {
    if let Some(rel) = slot.strip_prefix("home:") {
        Ok(VirtualSlotDest::HomeRelative(normalize_lexical(Path::new(
            rel,
        ))))
    } else if let Some(rest) = slot.strip_prefix("space:") {
        let (sp_id, rel) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid space slot '{}' in bundle", slot))?;
        Ok(virtual_space_memory_dir(cfg, sp_id)?.join_rel(Path::new(rel)))
    } else if let Some(ext) = slot.strip_prefix("ext:") {
        Ok(VirtualSlotDest::Absolute(normalize_lexical(Path::new(ext))))
    } else {
        Err(anyhow!("unknown slot '{}' in bundle", slot))
    }
}

fn virtual_config_path_dest(
    cfg: &Config,
    owner_space: Option<&str>,
    raw: &ConfigPath,
) -> Result<VirtualSlotDest> {
    if let Some(tilde_dest) = parse_symbolic_tilde(raw) {
        return Ok(tilde_dest);
    }
    let p = Path::new(raw.trimmed());
    if p.is_absolute() {
        return Ok(VirtualSlotDest::Absolute(normalize_lexical(p)));
    }
    match owner_space {
        None => Ok(VirtualSlotDest::HomeRelative(normalize_lexical(p))),
        Some(sp_id) => Ok(virtual_space_memory_dir(cfg, sp_id)?.join_rel(p)),
    }
}

/// Prove symbolically that emitting an unrewritten cross-space slot (`space:<other>:<rel>`)
/// resolves to the exact same destination as `raw_ref` on any clean target machine regardless
/// of `target_home`, `$HOME`, or OS (rejecting symlinked space roots and tilde/absolute drift).
pub(super) fn is_portable_cross_space_slot(
    cfg: &Config,
    owner_space: Option<&str>,
    raw_ref: &ConfigPath,
    candidate_slot: &str,
) -> bool {
    let Ok(slot_dest) = virtual_slot_dest(cfg, candidate_slot) else {
        return false;
    };
    let Ok(ref_dest) = virtual_config_path_dest(cfg, owner_space, raw_ref) else {
        return false;
    };
    slot_dest == ref_dest
}

pub(super) fn relativize_under_with_home(
    base: &Path,
    raw: &mut ConfigPath,
    user_home: Option<&str>,
) -> Result<bool> {
    if raw.is_empty() {
        return Ok(false);
    }
    let expanded = raw.try_expand_tilde_with_home(user_home)?;
    if !expanded.is_absolute() {
        return Ok(false);
    }
    if let Some(rel) = strip_logical_prefix(base, &expanded) {
        *raw = ConfigPath::from(rel.to_string_lossy().to_string());
        return Ok(true);
    }
    Ok(false)
}

pub(super) fn relativize_home_bound_paths_with_home(
    home: &Path,
    cfg: &mut Config,
    user_home: Option<&str>,
) -> Result<bool> {
    let mut changed = relativize_under_with_home(home, &mut cfg.sync.key_file, user_home)?;
    let sp_ids: Vec<String> = cfg.spaces.keys().cloned().collect();
    for sp_id in sp_ids {
        if let Some(sp_cfg) = cfg.spaces.get_mut(&sp_id) {
            changed |= relativize_under_with_home(home, &mut sp_cfg.root_dir, user_home)?;
            changed |= relativize_under_with_home(home, &mut sp_cfg.memory_dir, user_home)?;
            changed |= relativize_under_with_home(home, &mut sp_cfg.data_dir, user_home)?;
            changed |= relativize_under_with_home(home, &mut sp_cfg.credentials_file, user_home)?;
        }
    }
    Ok(changed)
}

fn resolve_dir_physically_left_to_right(dir: &Path, context_label: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(dir)?;
    let mut acc = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => acc.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(seg) => {
                acc.push(seg);
                if let Ok(canon) = fs::canonicalize(&acc) {
                    acc = canon;
                } else if matches!(fs::symlink_metadata(&acc), Ok(m) if m.file_type().is_symlink())
                {
                    return Err(anyhow!(
                        "bundle slot target '{}' traverses dangling symlink '{}'",
                        context_label.display(),
                        acc.display()
                    ));
                }
            }
            Component::ParentDir => match acc.components().next_back() {
                Some(Component::Normal(_)) => {
                    acc.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => acc.push(Component::ParentDir),
            },
        }
    }
    Ok(acc)
}

fn resolve_parent_physically_keep_leaf(candidate: &Path) -> Result<PathBuf> {
    let Some(Component::Normal(leaf)) = candidate.components().next_back() else {
        return Err(anyhow!(
            "bundle slot target '{}' has no normal file name",
            candidate.display()
        ));
    };
    let parent = candidate.parent().unwrap_or(Path::new(""));
    let resolved_parent = resolve_dir_physically_left_to_right(parent, candidate)?;
    Ok(resolved_parent.join(leaf))
}

fn ensure_slot_within_target_home(target_home: &Path, slot: &str, candidate: &Path) -> Result<()> {
    let norm_home = resolve_dir_physically_left_to_right(target_home, target_home)?;
    let resolved_parent_leaf = match resolve_parent_physically_keep_leaf(candidate) {
        Ok(p) => p,
        Err(err) => {
            return Err(anyhow!(
                "bundle slot '{}' ({}) cannot be verified inside target home '{}'; re-run with --allow-external-paths if intentional",
                slot,
                err,
                target_home.display()
            ));
        }
    };
    let within_home = match resolved_parent_leaf.strip_prefix(&norm_home) {
        Ok(rel) => {
            !rel.as_os_str().is_empty()
                && rel.components().all(|c| matches!(c, Component::Normal(_)))
        }
        Err(_) => false,
    };
    if !within_home {
        return Err(anyhow!(
            "bundle slot '{}' resolves to '{}' outside target home '{}'; re-run with --allow-external-paths to permit writing outside target home",
            slot,
            candidate.display(),
            target_home.display()
        ));
    }
    Ok(())
}

pub(super) fn decode_slot_to_target_path(
    target_home: &Path,
    cfg: &Config,
    slot: &str,
    allowed_paths: &HashSet<PathBuf>,
    allow_external_paths: bool,
) -> Result<PathBuf> {
    let candidate = if let Some(rel) = slot.strip_prefix("home:") {
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid home slot '{}' in bundle", slot));
        }
        target_home.join(rel)
    } else if let Some(rest) = slot.strip_prefix("space:") {
        let (sp_id, rel) = rest
            .split_once(':')
            .ok_or_else(|| anyhow!("invalid space slot '{}' in bundle", slot))?;
        if !is_safe_relative_slot_path(rel) {
            return Err(anyhow!("invalid space path '{}' in bundle", slot));
        }
        let paths = resolve_space_paths(target_home, cfg, sp_id)
            .map_err(|e| anyhow!("resolve space '{}' in bundle: {}", sp_id, e))?;
        paths.memory_dir.join(rel)
    } else if let Some(ext) = slot.strip_prefix("ext:") {
        if !allow_external_paths {
            return Err(anyhow!(
                "bundle contains external path slot '{}' outside target home '{}'; re-run with --allow-external-paths to permit writing outside target home",
                slot,
                target_home.display()
            ));
        }
        let trimmed = ext.trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            return Err(anyhow!("invalid external slot '{}' in bundle", slot));
        }
        let ext_path = PathBuf::from(trimmed);
        if !ext_path.is_absolute()
            || ext_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(anyhow!(
                "external bundle slot '{}' must be a clean absolute path without '..'",
                slot
            ));
        }
        ext_path
    } else {
        return Err(anyhow!("unknown slot '{}' in bundle", slot));
    };
    if !allow_external_paths {
        ensure_slot_within_target_home(target_home, slot, &candidate)?;
    }
    let norm = normalize_slot_comparable_path(&candidate);
    if candidate
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("replica.json"))
        || norm
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("replica.json"))
    {
        return Err(anyhow!(
            "refusing to overwrite machine-local replica.json via bundle slot '{}'",
            slot
        ));
    }
    if !allowed_paths.contains(&norm) {
        return Err(anyhow!(
            "bundle slot '{}' is not referenced by bundled config.toml",
            slot
        ));
    }
    Ok(candidate)
}
