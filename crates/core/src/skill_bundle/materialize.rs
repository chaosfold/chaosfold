use super::{
    compute_skill_bundle_hash, derive_skill_cache_slug, extract_inline_skill_files,
    sanitize_bundle_rel_path, should_set_executable, BundleManifest, MaterializedSkill,
    BUNDLE_MANIFEST_FILE,
};
use crate::error::CoreError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn read_bundle_manifest(dir: &Path) -> Option<BundleManifest> {
    let raw = fs::read_to_string(dir.join(BUNDLE_MANIFEST_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

#[cfg(unix)]
fn has_executable_bit(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .map(|m| (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

#[cfg(unix)]
fn apply_file_permissions(path: &Path, executable: bool) -> Result<(), CoreError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if executable { 0o755 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

fn is_cache_valid(
    target_dir: &Path,
    uri: &str,
    expected_hash: &str,
    files: &BTreeMap<String, String>,
) -> bool {
    let Some(manifest) = read_bundle_manifest(target_dir) else {
        return false;
    };
    if manifest.uri != uri
        || manifest.bundle_blake3 != expected_hash
        || manifest.file_count != files.len()
    {
        return false;
    }
    for (rel, content) in files {
        let p = target_dir.join(rel);
        if !p.is_file() {
            return false;
        }
        #[cfg(unix)]
        if should_set_executable(rel, content) && !has_executable_bit(&p) {
            return false;
        }
    }
    true
}

fn clear_directory_children(dir: &Path) -> Result<(), CoreError> {
    if !dir.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let p = entry.path();
        let meta = fs::symlink_metadata(&p)?;
        if meta.is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir_all(&p)?;
        } else {
            fs::remove_file(&p)?;
        }
    }
    Ok(())
}

/// Resolve the collision-safe local cache directory `<cache_root>/skills/<slug[-hash8]>` for a skill URI.
pub fn resolve_materialized_skill_dir(cache_root: &Path, uri: &str, fallback_id: &str) -> PathBuf {
    let skills_root = cache_root.join("skills");
    let base_slug = derive_skill_cache_slug(uri, fallback_id);
    let primary_dir = skills_root.join(&base_slug);
    match read_bundle_manifest(&primary_dir) {
        Some(existing) if !existing.uri.is_empty() && existing.uri != uri => {
            let short = &blake3::hash(uri.as_bytes()).to_hex()[..8];
            skills_root.join(format!("{}-{}", base_slug, short))
        }
        _ => primary_dir,
    }
}

/// Return true if `candidate` resides inside `<cache_root>/skills` (handling macOS `/var` -> `/private/var` symlinks).
pub fn is_within_skills_cache(cache_root: &Path, candidate: &Path) -> bool {
    let skills_dir = cache_root.join("skills");
    if candidate.starts_with(&skills_dir) {
        return true;
    }
    match (fs::canonicalize(&skills_dir), fs::canonicalize(candidate)) {
        (Ok(c_skills), Ok(c_cand)) => c_cand.starts_with(&c_skills),
        _ => false,
    }
}

/// Stamp `.skill-bundle.json` and normalize executable script permissions inside `skill_dir`.
pub fn sync_bundle_manifest(
    skill_dir: &Path,
    uri: &str,
    bundle_blake3: &str,
    files: &BTreeMap<String, String>,
) -> Result<(), CoreError> {
    #[cfg(unix)]
    for (rel, content) in files {
        let p = skill_dir.join(rel);
        apply_file_permissions(&p, should_set_executable(rel, content))?;
    }
    let manifest = BundleManifest {
        uri: uri.to_string(),
        bundle_blake3: bundle_blake3.to_string(),
        file_count: files.len(),
    };
    let manifest_bytes = serde_json::to_vec(&manifest)?;
    fs::write(skill_dir.join(BUNDLE_MANIFEST_FILE), manifest_bytes)?;
    Ok(())
}

/// Materialize an inline skill bundle into `<cache_root>/skills/<slug>/`, using `bundle_blake3`
/// for sub-millisecond idempotent cache hits, cleaning stale files on updates, and setting `+x`
/// on `.sh` and `#!` scripts.
pub fn materialize_skill_bundle(
    cache_root: &Path,
    uri: &str,
    fallback_id: &str,
    schema: &Value,
    subpath: &str,
) -> Result<MaterializedSkill, CoreError> {
    let files = extract_inline_skill_files(schema).ok_or_else(|| {
        CoreError::Validation("asset does not contain an inline skill bundle".into())
    })?;

    let trimmed_sub = subpath.trim().trim_matches('/');
    let clean_sub = if trimmed_sub.is_empty() {
        String::new()
    } else {
        let s = sanitize_bundle_rel_path(trimmed_sub)?;
        let dir_prefix = format!("{}/", s);
        let exists_in_bundle =
            files.contains_key(&s) || files.keys().any(|k| k.starts_with(&dir_prefix));
        if !exists_in_bundle {
            return Err(CoreError::NotFound(format!(
                "subpath '{}' not found in skill bundle '{}'",
                s, uri
            )));
        }
        s
    };

    let expected_hash = schema
        .get("bundle_blake3")
        .and_then(|v| v.as_str())
        .filter(|s| s.len() == 64)
        .map(ToString::to_string)
        .unwrap_or_else(|| compute_skill_bundle_hash(&files));

    let target_dir = resolve_materialized_skill_dir(cache_root, uri, fallback_id);

    let cache_hit = if is_cache_valid(&target_dir, uri, &expected_hash, &files) {
        true
    } else {
        fs::create_dir_all(&target_dir)?;
        clear_directory_children(&target_dir)?;
        for (rel, content) in &files {
            let file_path = target_dir.join(rel);
            if let Some(parent) = file_path.parent().filter(|p| *p != target_dir) {
                fs::create_dir_all(parent)?;
            }
            fs::write(&file_path, content.as_bytes())?;
        }
        sync_bundle_manifest(&target_dir, uri, &expected_hash, &files)?;
        false
    };

    let local_path = if clean_sub.is_empty() {
        target_dir.clone()
    } else {
        target_dir.join(&clean_sub)
    };
    let entry_path = files
        .contains_key("SKILL.md")
        .then(|| target_dir.join("SKILL.md"));
    let file_list = files.keys().cloned().collect();

    Ok(MaterializedSkill {
        local_dir: target_dir,
        local_path,
        entry_path,
        cache_hit,
        bundle_blake3: expected_hash,
        files: file_list,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_directory_children_and_exec_bit_helpers_work() {
        let dir = std::env::temp_dir().join(format!("cf-sk-mat-{}", crate::models::new_ulid()));
        assert!(clear_directory_children(&dir.join("nonexistent-dir")).is_ok());
        fs::create_dir_all(&dir).unwrap();
        let script = dir.join("run.sh");
        fs::write(&script, "echo ok\n").unwrap();
        #[cfg(unix)]
        {
            apply_file_permissions(&script, true).unwrap();
            assert!(has_executable_bit(&script));
            apply_file_permissions(&script, false).unwrap();
            assert!(!has_executable_bit(&script));
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
