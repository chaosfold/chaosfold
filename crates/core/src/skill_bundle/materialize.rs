use super::{
    compute_skill_bundle_hash, derive_skill_cache_slug, effective_skill_bundle_hash,
    extract_inline_skill_files, is_valid_blake3_hex, sanitize_bundle_rel_path,
    should_set_executable, BundleManifest, MaterializedSkill, BUNDLE_MANIFEST_FILE,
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

fn read_bundle_manifest_strict(dir: &Path) -> Result<Option<BundleManifest>, String> {
    let manifest_path = dir.join(BUNDLE_MANIFEST_FILE);
    let meta = match fs::symlink_metadata(&manifest_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot inspect manifest: {e}")),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("manifest is not a regular file".into());
    }
    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("cannot read manifest: {e}"))?;
    let manifest: BundleManifest =
        serde_json::from_str(&raw).map_err(|e| format!("malformed manifest JSON: {e}"))?;
    if !is_valid_blake3_hex(&manifest.bundle_blake3) {
        return Err("manifest contains invalid bundle_blake3 digest".into());
    }
    Ok(Some(manifest))
}

fn dir_has_any_non_metadata_entry(dir: &Path) -> Result<bool, CoreError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), ".DS_Store" | BUNDLE_MANIFEST_FILE) {
            continue;
        }
        return Ok(true);
    }
    Ok(false)
}

fn collect_cache_disk_bytes(dir: &Path) -> Result<Result<BTreeMap<String, Vec<u8>>, String>, CoreError> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&cur)? {
            entries.push(entry?.path());
        }
        entries.sort();
        for entry_path in entries {
            let name = entry_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let meta = fs::symlink_metadata(&entry_path)?;
            let rel_raw = super::normalize_os_rel_path(entry_path.strip_prefix(dir).unwrap_or(&entry_path));
            if meta.file_type().is_symlink() {
                return Ok(Err(format!("contains local symlink '{}'", rel_raw)));
            }
            if meta.is_dir() {
                stack.push(entry_path);
                continue;
            }
            if !meta.is_file() {
                return Ok(Err(format!("contains special local file '{}'", rel_raw)));
            }
            if matches!(name, ".DS_Store" | BUNDLE_MANIFEST_FILE) {
                continue;
            }
            if meta.len() > super::MAX_SKILL_FILE_BYTES {
                return Ok(Err(format!("contains oversized local file '{}'", rel_raw)));
            }
            let Ok(rel) = sanitize_bundle_rel_path(&rel_raw) else {
                return Ok(Err(format!("contains unsupported local path '{}'", rel_raw)));
            };
            if rel != rel_raw {
                return Ok(Err(format!(
                    "contains non-canonical local filename '{}'",
                    rel_raw
                )));
            }
            if out.insert(rel.clone(), fs::read(&entry_path)?).is_some() {
                return Ok(Err(format!(
                    "contains duplicate normalized local filename '{}'",
                    rel
                )));
            }
        }
    }
    Ok(Ok(out))
}

fn disk_bytes_match_incoming(
    disk_bytes: &BTreeMap<String, Vec<u8>>,
    incoming_files: &BTreeMap<String, String>,
) -> bool {
    disk_bytes.len() == incoming_files.len()
        && incoming_files
            .iter()
            .all(|(rel, content)| disk_bytes.get(rel).map(Vec::as_slice) == Some(content.as_bytes()))
}

fn diff_same_version_disk_bytes(
    disk_bytes: &BTreeMap<String, Vec<u8>>,
    incoming_files: &BTreeMap<String, String>,
) -> Option<String> {
    for (rel, bytes) in disk_bytes {
        match incoming_files.get(rel) {
            None => return Some(format!("contains untracked local file '{}'", rel)),
            Some(expected) if bytes.as_slice() != expected.as_bytes() => {
                return Some(format!("contains unpushed local edit in '{}'", rel));
            }
            _ => {}
        }
    }
    if disk_bytes.len() != incoming_files.len() {
        return Some(
            "local cache is missing tracked bundle file(s); run `chaosfold skill push` or remove the modified cache directory".into(),
        );
    }
    None
}

fn detect_dirty_materialized_cache(
    target_dir: &Path,
    uri: &str,
    incoming_files: &BTreeMap<String, String>,
    expected_hash: &str,
) -> Result<Option<String>, CoreError> {
    let meta = match fs::symlink_metadata(target_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(CoreError::Io(e)),
    };
    if meta.file_type().is_symlink() {
        return Ok(Some("cache target directory is a symlink".into()));
    }
    if !meta.is_dir() {
        return Ok(Some("cache target path exists and is not a directory".into()));
    }
    let manifest = match read_bundle_manifest_strict(target_dir) {
        Ok(Some(m)) => m,
        Ok(None) => {
            if !dir_has_any_non_metadata_entry(target_dir)? {
                return Ok(None);
            }
            if let Ok(disk_bytes) = collect_cache_disk_bytes(target_dir)? {
                if disk_bytes_match_incoming(&disk_bytes, incoming_files) {
                    return Ok(None);
                }
            }
            return Ok(Some(
                "non-empty directory has no ownership manifest; save or remove it manually before rematerializing".into(),
            ));
        }
        Err(reason) => return Ok(Some(reason)),
    };
    if manifest.uri != uri {
        return Ok(Some(format!(
            "cache directory belongs to a different skill '{}'",
            manifest.uri
        )));
    }
    let disk_bytes = match collect_cache_disk_bytes(target_dir)? {
        Ok(map) => map,
        Err(reason) => return Ok(Some(reason)),
    };
    if manifest.bundle_blake3 == expected_hash {
        return Ok(diff_same_version_disk_bytes(&disk_bytes, incoming_files));
    }
    let mut disk_text = BTreeMap::new();
    for (rel, bytes) in disk_bytes {
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok(Some(format!("contains non-UTF-8 local file '{}'", rel)));
        };
        disk_text.insert(rel, text);
    }
    let disk_hash = compute_skill_bundle_hash(&disk_text);
    if (disk_text.len() == manifest.file_count && disk_hash == manifest.bundle_blake3)
        || (disk_text.len() == incoming_files.len() && disk_hash == expected_hash)
    {
        return Ok(None);
    }
    Ok(Some(
        "disk contents differ from last materialized manifest; run `chaosfold skill push` first or remove the modified cache directory".into(),
    ))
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
    if !fs::symlink_metadata(target_dir)
        .ok()
        .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
    {
        return false;
    }
    let Some(manifest) = read_bundle_manifest(target_dir) else {
        return false;
    };
    if manifest.uri != uri
        || manifest.bundle_blake3 != expected_hash
        || manifest.file_count != files.len()
    {
        return false;
    }
    let Ok(Ok(disk_bytes)) = collect_cache_disk_bytes(target_dir) else {
        return false;
    };
    if !disk_bytes_match_incoming(&disk_bytes, files) {
        return false;
    }
    for (rel, content) in files {
        let p = target_dir.join(rel);
        #[cfg(unix)]
        if should_set_executable(rel, content) && !has_executable_bit(&p) {
            return false;
        }
        #[cfg(not(unix))]
        let _ = (p, content);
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
    let short = &blake3::hash(uri.as_bytes()).to_hex()[..8];
    let suffixed_dir = skills_root.join(format!("{}-{}", base_slug, short));
    if read_bundle_manifest(&suffixed_dir).is_some_and(|m| m.uri == uri) {
        return suffixed_dir;
    }
    let primary_dir = skills_root.join(&base_slug);
    match read_bundle_manifest(&primary_dir) {
        Some(existing) if !existing.uri.is_empty() && existing.uri != uri => suffixed_dir,
        _ => primary_dir,
    }
}

/// Return true if `candidate` canonically resides inside `<cache_root>/skills`.
/// Always canonicalizes both paths first so lexical `..` segments or symlinks inside
/// `<cache_root>/skills` pointing outside can never pass the containment check (`S1_05`).
pub fn is_within_skills_cache(cache_root: &Path, candidate: &Path) -> bool {
    let skills_dir = cache_root.join("skills");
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

/// Fail closed if both `<slug>` and `<slug>-<hash8>` cache directories claim `uri`
/// (which could occur after upgrading a previously orphaned collision directory).
pub fn ensure_no_dual_skill_cache_dirs(
    cache_root: &Path,
    uri: &str,
    fallback_id: &str,
) -> Result<(), CoreError> {
    let skills_root = cache_root.join("skills");
    let base_slug = derive_skill_cache_slug(uri, fallback_id);
    let short = &blake3::hash(uri.as_bytes()).to_hex()[..8];
    let primary_dir = skills_root.join(&base_slug);
    let suffixed_dir = skills_root.join(format!("{}-{}", base_slug, short));
    if primary_dir != suffixed_dir
        && is_owned_skill_cache_dir(&primary_dir, uri)
        && is_owned_skill_cache_dir(&suffixed_dir, uri)
    {
        return Err(CoreError::Conflict(format!(
            "both '{}' and '{}' claim skill '{}'; remove the stale duplicate cache directory",
            primary_dir.display(),
            suffixed_dir.display(),
            uri
        )));
    }
    Ok(())
}

/// Preflight whether `materialize_skill_bundle` can safely write to `<cache_root>/skills/<slug>`
/// without clobbering unpushed local edits, symlinked targets, or unowned directories.
pub fn ensure_skill_cache_writable(
    cache_root: &Path,
    uri: &str,
    fallback_id: &str,
    schema: &Value,
) -> Result<(), CoreError> {
    ensure_no_dual_skill_cache_dirs(cache_root, uri, fallback_id)?;
    let files = extract_inline_skill_files(schema).ok_or_else(|| {
        CoreError::Validation("asset does not contain an inline skill bundle".into())
    })?;
    let expected_hash =
        effective_skill_bundle_hash(schema).unwrap_or_else(|| compute_skill_bundle_hash(&files));
    let target_dir = resolve_materialized_skill_dir(cache_root, uri, fallback_id);
    if is_cache_valid(&target_dir, uri, &expected_hash, &files) {
        return Ok(());
    }
    if let Some(reason) = detect_dirty_materialized_cache(&target_dir, uri, &files, &expected_hash)?
    {
        return Err(CoreError::Conflict(format!(
            "refusing to overwrite modified local skill cache '{}': {}",
            target_dir.display(),
            reason
        )));
    }
    Ok(())
}

/// Typed outcome of inspecting a local skill cache directory's `.skill-bundle.json` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillManifestStatus {
    Valid(String),
    Missing,
    Malformed(String),
    WrongUri(String),
}

/// Inspect `.skill-bundle.json` inside `dir` against `expected_uri`, validating symlink safety,
/// URI ownership, and 64-char ASCII hex BLAKE3 digest syntax.
pub fn inspect_skill_cache_manifest(dir: &Path, expected_uri: &str) -> SkillManifestStatus {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
        Ok(_) => return SkillManifestStatus::Malformed("skill directory is a symlink or non-directory".into()),
        Err(_) => return SkillManifestStatus::Missing,
    }
    match read_bundle_manifest_strict(dir) {
        Ok(None) => SkillManifestStatus::Missing,
        Err(reason) => SkillManifestStatus::Malformed(reason),
        Ok(Some(m)) if m.uri != expected_uri => SkillManifestStatus::WrongUri(m.uri),
        Ok(Some(m)) => SkillManifestStatus::Valid(m.bundle_blake3),
    }
}

/// Return true when `dir` is a real non-symlink directory whose bundle manifest belongs to `expected_uri`.
pub fn is_owned_skill_cache_dir(dir: &Path, expected_uri: &str) -> bool {
    matches!(
        inspect_skill_cache_manifest(dir, expected_uri),
        SkillManifestStatus::Valid(_)
    )
}

/// Return the persisted baseline `bundle_blake3` recorded in `.skill-bundle.json` when `dir` is a
/// real non-symlink directory owned by `expected_uri`.
pub fn read_skill_cache_manifest_hash(dir: &Path, expected_uri: &str) -> Option<String> {
    match inspect_skill_cache_manifest(dir, expected_uri) {
        SkillManifestStatus::Valid(hash) => Some(hash),
        _ => None,
    }
}

fn validate_skill_subpath(
    files: &BTreeMap<String, String>,
    uri: &str,
    subpath: &str,
) -> Result<String, CoreError> {
    let trimmed = subpath.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let clean = sanitize_bundle_rel_path(trimmed)?;
    let dir_prefix = format!("{}/", clean);
    let exists_in_bundle =
        files.contains_key(&clean) || files.keys().any(|k| k.starts_with(&dir_prefix));
    if !exists_in_bundle {
        return Err(CoreError::NotFound(format!(
            "subpath '{}' not found in skill bundle '{}'",
            clean, uri
        )));
    }
    Ok(clean)
}

fn cache_dir_already_matches(
    target_dir: &Path,
    files: &BTreeMap<String, String>,
) -> Result<bool, CoreError> {
    if !fs::symlink_metadata(target_dir)
        .ok()
        .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink())
    {
        return Ok(false);
    }
    Ok(match collect_cache_disk_bytes(target_dir)? {
        Ok(disk) => disk_bytes_match_incoming(&disk, files),
        Err(_) => false,
    })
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
    ensure_no_dual_skill_cache_dirs(cache_root, uri, fallback_id)?;
    let files = extract_inline_skill_files(schema).ok_or_else(|| {
        CoreError::Validation("asset does not contain an inline skill bundle".into())
    })?;
    let clean_sub = validate_skill_subpath(&files, uri, subpath)?;
    let expected_hash =
        effective_skill_bundle_hash(schema).unwrap_or_else(|| compute_skill_bundle_hash(&files));
    let target_dir = resolve_materialized_skill_dir(cache_root, uri, fallback_id);

    let cache_hit = if is_cache_valid(&target_dir, uri, &expected_hash, &files) {
        true
    } else {
        if let Some(reason) =
            detect_dirty_materialized_cache(&target_dir, uri, &files, &expected_hash)?
        {
            return Err(CoreError::Conflict(format!(
                "refusing to overwrite modified local skill cache '{}': {}",
                target_dir.display(),
                reason
            )));
        }
        if !cache_dir_already_matches(&target_dir, &files)? {
            fs::create_dir_all(&target_dir)?;
            clear_directory_children(&target_dir)?;
            for (rel, content) in &files {
                let file_path = target_dir.join(rel);
                if let Some(parent) = file_path.parent().filter(|p| *p != target_dir) {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&file_path, content.as_bytes())?;
            }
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
