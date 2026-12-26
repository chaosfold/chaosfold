use crate::error::CoreError;
use std::fs;
use std::path::{Path, PathBuf};

const HOST_SKILL_DIR_SUFFIXES: &[&str] = &[
    ".claude/skills",
    ".codex/skills",
    ".agents/skills",
    ".gemini/config/skills",
    ".gemini/antigravity/skills",
    ".cursor/skills",
];

const HOST_SCAN_ROOT_RELS: &[&str] = &[
    ".claude/skills",
    ".codex/skills",
    ".agents/skills",
    ".gemini/config/skills",
    ".cursor/skills",
];

/// Infer the isolated user home directory from `store_dir` (`<home>/.<app>[/spaces/<id>][/store]`
/// in production/custom homes, or `store_dir.parent()` in plain isolated temp stores) without
/// reading global `$HOME`.
pub fn infer_host_user_home(store_dir: &Path) -> Option<PathBuf> {
    let mut cur = store_dir;
    if cur.file_name().and_then(|n| n.to_str()) == Some("store") {
        cur = cur.parent().unwrap_or(cur);
    }
    if let Some(app_home) = cur
        .parent()
        .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("spaces"))
        .and_then(|p| p.parent())
    {
        cur = app_home;
    }
    if cur
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == crate::branding::DEFAULT_HOME_DIR_NAME || n.starts_with('.'))
    {
        return cur.parent().map(Path::to_path_buf);
    }
    store_dir.parent().map(Path::to_path_buf)
}

/// Walk upward from `cwd` to locate the enclosing Git repository root (`.git` directory or file).
pub fn find_git_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|anc| anc.join(".git").exists())
        .map(Path::to_path_buf)
}

fn exposure_dedup_key(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or(Path::new(""));
    let canon_parent = fs::canonicalize(parent).unwrap_or(parent.to_path_buf());
    canon_parent.join(path.file_name().unwrap_or_default())
}

/// Return true if `path` is a non-bootstrap skill folder/symlink inside a host auto-scanned
/// `skills/` directory (e.g. `~/.claude/skills/<slug>`, `~/.gemini/config/skills/<slug>`).
pub fn is_host_auto_skill_entry(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    let trimmed = norm.trim_end_matches('/');
    let Some((parent, leaf)) = trimmed.rsplit_once('/') else {
        return false;
    };
    if leaf.is_empty()
        || leaf == crate::branding::PLUGIN_NAME
        || leaf == crate::branding::DREAM_SKILL_NAME
        || leaf == crate::branding::DOCTOR_SKILL_NAME
        || leaf == ".system"
    {
        return false;
    }
    HOST_SKILL_DIR_SUFFIXES
        .iter()
        .any(|suf| parent == *suf || parent.ends_with(&format!("/{}", suf)))
}

/// Discover host auto-scanned skill paths (`~/.claude/skills/<slug>`, `<cwd>/.agents/skills/<slug>`,
/// `<git_root>/.claude/skills/<slug>`, etc.) that expose `slug` (or `bundle_target` itself) into
/// host startup context, deduplicated by canonicalized parent + entry name.
pub fn find_host_skill_exposures(
    bundle_target: &Path,
    slug: &str,
    user_home: Option<&Path>,
    workspace_cwd: Option<&Path>,
) -> Vec<PathBuf> {
    if slug == crate::branding::PLUGIN_NAME
        || slug == crate::branding::DREAM_SKILL_NAME
        || slug == crate::branding::DOCTOR_SKILL_NAME
    {
        return Vec::new();
    }
    let mut out: Vec<PathBuf> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    if is_host_auto_skill_entry(bundle_target) && fs::symlink_metadata(bundle_target).is_ok() {
        seen.insert(exposure_dedup_key(bundle_target));
        out.push(bundle_target.to_path_buf());
    }
    let git_root = workspace_cwd.and_then(find_git_root);
    for base in [user_home, workspace_cwd, git_root.as_deref()]
        .into_iter()
        .flatten()
    {
        for rel in HOST_SCAN_ROOT_RELS {
            let cand = base.join(rel).join(slug);
            if fs::symlink_metadata(&cand).is_ok() && seen.insert(exposure_dedup_key(&cand)) {
                out.push(cand);
            }
        }
    }
    out
}

/// Remove a host auto-scanned skill symlink or directory copy without following symlinks into
/// Chaosfold's `cache/skills/<slug>` target.
pub fn detach_host_skill_exposure(path: &Path) -> Result<bool, CoreError> {
    if !is_host_auto_skill_entry(path) {
        return Ok(false);
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(false);
    };
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(path)?;
    } else {
        fs::remove_dir_all(path)?;
    }
    Ok(true)
}
