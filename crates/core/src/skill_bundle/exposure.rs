use super::{sanitize_bundle_rel_path, BUNDLE_MANIFEST_FILE};
use crate::error::CoreError;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Safety classification for detaching a host auto-scanned skill directory or symlink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostDetachSafety {
    /// Entry is a symlink; unlinking removes only the link without deleting target data.
    SafeSymlink,
    /// Every non-metadata file inside the entry matches `saved_files` byte-for-byte with zero
    /// unbundled files, symlinks, or divergent edits.
    SafeVerifiedCopy,
    /// Detaching would risk data loss or delete divergent content; explains why.
    Unsafe(String),
}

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

/// Verify whether a host auto-scanned skill path can be detached without losing unbundled
/// files, symlinks, or divergent edits relative to `saved_files`.
pub fn verify_host_exposure_safe_to_detach(
    path: &Path,
    saved_files: &BTreeMap<String, String>,
) -> Result<HostDetachSafety, CoreError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(HostDetachSafety::SafeSymlink);
    }
    if meta.is_file() {
        let matches = path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md")
            && saved_files.len() == 1
            && saved_files
                .get("SKILL.md")
                .is_some_and(|exp| fs::read(path).ok().as_deref() == Some(exp.as_bytes()));
        return Ok(if matches {
            HostDetachSafety::SafeVerifiedCopy
        } else {
            HostDetachSafety::Unsafe("host file does not match saved SKILL.md bundle".into())
        });
    }
    verify_host_dir_matches_saved_files(path, saved_files)
}

fn verify_host_file_entry(
    entry_path: &Path,
    rel_raw: &str,
    meta: &fs::Metadata,
    saved_files: &BTreeMap<String, String>,
    matched: &mut HashSet<String>,
) -> Result<Option<String>, CoreError> {
    let name = entry_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if matches!(name, ".DS_Store" | BUNDLE_MANIFEST_FILE) {
        return Ok(None);
    }
    let Ok(clean_rel) = sanitize_bundle_rel_path(rel_raw) else {
        return Ok(Some(format!(
            "contains unsupported path '{}' not preserved in bundle",
            rel_raw
        )));
    };
    let Some(expected) = saved_files.get(&clean_rel) else {
        return Ok(Some(format!(
            "contains unbundled or divergent file '{}'",
            clean_rel
        )));
    };
    if meta.len() > super::MAX_SKILL_FILE_BYTES || meta.len() != expected.len() as u64 {
        return Ok(Some(format!("file '{}' differs from saved bundle", clean_rel)));
    }
    let actual = fs::read(entry_path)?;
    if actual.as_slice() != expected.as_bytes() {
        return Ok(Some(format!("file '{}' differs from saved bundle", clean_rel)));
    }
    matched.insert(clean_rel);
    Ok(None)
}

fn verify_host_dir_matches_saved_files(
    root: &Path,
    saved_files: &BTreeMap<String, String>,
) -> Result<HostDetachSafety, CoreError> {
    let mut matched = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&cur)? {
            entries.push(entry?.path());
        }
        entries.sort();
        for entry_path in entries {
            let meta = fs::symlink_metadata(&entry_path)?;
            let rel_raw = entry_path
                .strip_prefix(root)
                .unwrap_or(&entry_path)
                .to_string_lossy()
                .replace('\\', "/");
            if meta.file_type().is_symlink() {
                return Ok(HostDetachSafety::Unsafe(format!(
                    "contains symlink '{}' not preserved in bundle",
                    rel_raw
                )));
            }
            if meta.is_dir() {
                stack.push(entry_path);
                continue;
            }
            if !meta.is_file() {
                return Ok(HostDetachSafety::Unsafe(format!(
                    "contains special file '{}' not preserved in bundle",
                    rel_raw
                )));
            }
            if let Some(reason) =
                verify_host_file_entry(&entry_path, &rel_raw, &meta, saved_files, &mut matched)?
            {
                return Ok(HostDetachSafety::Unsafe(reason));
            }
        }
    }
    if matched.len() != saved_files.len() {
        return Ok(HostDetachSafety::Unsafe(
            "directory file set differs from saved bundle".into(),
        ));
    }
    Ok(HostDetachSafety::SafeVerifiedCopy)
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

type VerifiedHostEntries = (Vec<PathBuf>, Vec<(PathBuf, Option<String>)>);

fn collect_verified_host_dir_entries(
    root: &Path,
    saved_files: &BTreeMap<String, String>,
) -> Result<Result<VerifiedHostEntries, String>, CoreError> {
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        dirs.push(cur.clone());
        for entry in fs::read_dir(&cur)? {
            let p = entry?.path();
            let meta = fs::symlink_metadata(&p)?;
            let rel_raw = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");
            if meta.file_type().is_symlink() {
                return Ok(Err(format!("contains symlink '{}' not preserved in bundle", rel_raw)));
            }
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            if !meta.is_file() {
                return Ok(Err(format!("contains special file '{}' not preserved in bundle", rel_raw)));
            }
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            if matches!(name, ".DS_Store" | BUNDLE_MANIFEST_FILE) {
                files.push((p, None));
                continue;
            }
            let Ok(clean_rel) = sanitize_bundle_rel_path(&rel_raw) else {
                return Ok(Err(format!("contains unsupported path '{}' not preserved in bundle", rel_raw)));
            };
            let Some(expected) = saved_files.get(&clean_rel) else {
                return Ok(Err(format!("contains unbundled or divergent file '{}'", clean_rel)));
            };
            files.push((p, Some(expected.clone())));
        }
    }
    Ok(Ok((dirs, files)))
}

fn remove_verified_host_dir(
    root: &Path,
    saved_files: &BTreeMap<String, String>,
) -> Result<Result<bool, String>, CoreError> {
    let (dirs, files) = match collect_verified_host_dir_entries(root, saved_files)? {
        Ok(pair) => pair,
        Err(reason) => return Ok(Err(reason)),
    };
    for (file_path, expected) in files {
        let meta = match fs::symlink_metadata(&file_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(CoreError::Io(e)),
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Ok(Err(format!("file '{}' changed type during detach", file_path.display())));
        }
        if let Some(exp) = expected {
            if meta.len() != exp.len() as u64 || fs::read(&file_path)?.as_slice() != exp.as_bytes() {
                return Ok(Err(format!("file '{}' changed concurrently during detach", file_path.display())));
            }
        }
        match fs::remove_file(&file_path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(CoreError::Io(e)),
        }
    }
    for dir in dirs.into_iter().rev() {
        match fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                return Ok(Err(format!(
                    "directory '{}' gained unverified files concurrently during detach; remaining files preserved",
                    dir.display()
                )));
            }
            Err(e) => return Err(CoreError::Io(e)),
        }
    }
    Ok(Ok(true))
}

/// Detach a host auto-scanned skill entry ONLY after verifying it is either a symlink or a
/// byte-for-byte verified copy of `saved_files` (never deleting unbundled, divergent, or
/// concurrently added files).
pub fn detach_verified_host_skill_exposure(
    path: &Path,
    saved_files: &BTreeMap<String, String>,
) -> Result<Result<bool, String>, CoreError> {
    if !is_host_auto_skill_entry(path) {
        return Ok(Ok(false));
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Ok(Ok(false));
    };
    match verify_host_exposure_safe_to_detach(path, saved_files)? {
        HostDetachSafety::SafeSymlink => {
            fs::remove_file(path)?;
            Ok(Ok(true))
        }
        HostDetachSafety::SafeVerifiedCopy => {
            if meta.is_file() {
                fs::remove_file(path)?;
                Ok(Ok(true))
            } else {
                remove_verified_host_dir(path, saved_files)
            }
        }
        HostDetachSafety::Unsafe(reason) => Ok(Err(reason)),
    }
}
