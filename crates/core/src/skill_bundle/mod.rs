use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

mod exposure;
mod materialize;

pub use crate::protocol::SKILL_BUNDLE_MANIFEST_FILE as BUNDLE_MANIFEST_FILE;
pub use exposure::{
    detach_host_skill_exposure, detach_verified_host_skill_exposure, find_git_root,
    find_host_skill_exposures, infer_host_user_home, is_host_auto_skill_entry,
    verify_host_exposure_safe_to_detach, HostDetachSafety,
};
pub use materialize::{
    ensure_no_dual_skill_cache_dirs, ensure_skill_cache_writable, inspect_skill_cache_manifest,
    is_owned_skill_cache_dir, is_within_skills_cache, materialize_skill_bundle,
    read_skill_cache_manifest_hash, resolve_materialized_skill_dir, sync_bundle_manifest,
    SkillManifestStatus,
};

pub use crate::limits::{MAX_SKILL_BUNDLE_BYTES, MAX_SKILL_FILE_BYTES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillBundle {
    pub slug: String,
    pub title: String,
    pub description: String,
    pub files: BTreeMap<String, String>,
    pub total_bytes: i64,
    pub bundle_blake3: String,
    pub skipped_files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializedSkill {
    pub local_dir: PathBuf,
    pub local_path: PathBuf,
    pub entry_path: Option<PathBuf>,
    pub cache_hit: bool,
    pub bundle_blake3: String,
    pub files: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct BundleManifest {
    pub(crate) uri: String,
    pub(crate) bundle_blake3: String,
    pub(crate) file_count: usize,
}

fn is_ignored_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | "__pycache__"
            | "node_modules"
            | ".venv"
            | "venv"
            | "target"
            | ".mypy_cache"
            | ".pytest_cache"
            | ".ruff_cache"
            | ".idea"
            | ".vscode"
    )
}

fn is_ignored_file(name: &str) -> bool {
    if matches!(name, ".DS_Store" | BUNDLE_MANIFEST_FILE) {
        return true;
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "pyc" | "pyo" | "so" | "dylib" | "dll" | "exe" | "o" | "a" | "class" | "wasm" | "whl"
            | "zip" | "tar" | "gz" | "zst" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf"
            | "parquet" | "db" | "sqlite" | "sqlite3" | "duckdb"
    )
}

/// Normalize and validate a relative path inside a skill bundle, rejecting empty, NUL, `..`,
/// or reserved manifest filenames.
pub fn sanitize_bundle_rel_path(raw: &str) -> Result<String, CoreError> {
    if raw.contains('\0') {
        return Err(CoreError::Validation("bundle path contains NUL byte".into()));
    }
    let mut clean = Vec::new();
    for seg in raw.trim().split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(CoreError::Validation(
                "invalid relative bundle path containing '..'".into(),
            ));
        }
        clean.push(seg);
    }
    let joined = clean.join("/");
    if joined.is_empty() || joined == BUNDLE_MANIFEST_FILE {
        return Err(CoreError::Validation(format!(
            "invalid bundle relative path: '{}'",
            raw
        )));
    }
    Ok(joined)
}

/// Extract optional `(title/name, description)` from `SKILL.md` YAML frontmatter or first H1.
pub fn parse_skill_frontmatter_summary(raw: &str) -> (Option<String>, Option<String>) {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let mut name: Option<String> = None;
    let mut desc: Option<String> = None;
    let mut body = trimmed;

    if let Some(after_open) = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = after_open.find("\n---") {
            let fm_block = &after_open[..end_idx];
            let rest = &after_open[end_idx + 4..];
            body = rest.strip_prefix('\r').unwrap_or(rest);
            body = body.strip_prefix('\n').unwrap_or(body);
            for line in fm_block.lines() {
                let t = line.trim();
                if let Some((k, v)) = t.split_once(':') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"').trim_matches('\'').trim();
                    if !val.is_empty() {
                        if key == "name" {
                            name = Some(val.to_string());
                        } else if key == "description" {
                            desc = Some(val.to_string());
                        }
                    }
                }
            }
        }
    }

    if name.is_none() {
        name = body
            .lines()
            .find_map(|l| {
                l.trim_start()
                    .strip_prefix("# ")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
            .map(ToString::to_string);
    }

    (name, desc)
}

/// Return true iff `s` is a canonical 64-character ASCII hex BLAKE3 digest.
pub fn is_valid_blake3_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Deterministic BLAKE3 digest over sorted `(rel_path, utf8_content)` pairs.
pub fn compute_skill_bundle_hash(files: &BTreeMap<String, String>) -> String {
    let mut hasher = blake3::Hasher::new();
    for (rel, content) in files {
        hasher.update(&(rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(&(content.len() as u64).to_le_bytes());
        hasher.update(content.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn sanitize_slug_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect::<String>()
        .trim_matches(|c| c == '.' || c == '-')
        .to_string()
}

/// Derive a safe directory slug under `<cache_dir>/skills/<slug>`.
pub fn derive_skill_cache_slug(uri: &str, fallback_id: &str) -> String {
    let rest = uri.trim().strip_prefix("skill://").unwrap_or(uri.trim());
    let candidate = rest
        .split('/')
        .rev()
        .find(|s| !s.trim().is_empty())
        .map(sanitize_slug_token)
        .unwrap_or_default();
    if !candidate.is_empty() {
        return candidate;
    }
    let fb = sanitize_slug_token(fallback_id);
    if fb.is_empty() {
        "skill".to_string()
    } else {
        fb
    }
}

/// Return true if a materialized file should receive executable (`0o755`) permissions on Unix.
pub fn should_set_executable(rel_path: &str, content: &str) -> bool {
    rel_path.to_ascii_lowercase().ends_with(".sh") || content.starts_with("#!")
}

fn derive_bundle_slug(path: &Path) -> String {
    let raw_slug = if path.is_dir() {
        path.file_name()
            .and_then(|s| s.to_str())
            .map(sanitize_slug_token)
            .unwrap_or_default()
    } else {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .map(sanitize_slug_token)
            .unwrap_or_default()
    };
    if raw_slug.is_empty() {
        "skill".to_string()
    } else {
        raw_slug
    }
}

fn collect_single_skill_file(
    path: &Path,
    files: &mut BTreeMap<String, String>,
) -> Result<usize, CoreError> {
    let is_skill_md = path
        .file_name()
        .and_then(|s| s.to_str())
        .map(|n| n == "SKILL.md")
        .unwrap_or(false);
    if !is_skill_md {
        return Err(CoreError::Validation(
            "single-file skill bundle requires SKILL.md".into(),
        ));
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CoreError::Validation(
            "single-file skill bundle SKILL.md must be a regular non-symlink file".into(),
        ));
    }
    if meta.len() > MAX_SKILL_FILE_BYTES {
        return Err(CoreError::Validation(format!(
            "SKILL.md exceeds {} KiB inline limit",
            MAX_SKILL_FILE_BYTES / 1024
        )));
    }
    let bytes = fs::read(path)?;
    if bytes.contains(&0) {
        return Err(CoreError::Validation(
            "SKILL.md contains binary NUL bytes".into(),
        ));
    }
    let content = String::from_utf8(bytes)
        .map_err(|_| CoreError::Validation("SKILL.md must be valid UTF-8".into()))?;
    let len = content.len();
    files.insert("SKILL.md".to_string(), content);
    Ok(len)
}

pub(crate) fn normalize_os_rel_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    {
        raw.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        raw.into_owned()
    }
}

fn collect_skill_dir_file(
    entry_path: &Path,
    rel_lossy: &str,
    meta_len: u64,
    slug: &str,
    total_bytes: &mut usize,
    files: &mut BTreeMap<String, String>,
    skipped_files: &mut Vec<String>,
) -> Result<(), CoreError> {
    let rel = sanitize_bundle_rel_path(rel_lossy)?;
    if rel != rel_lossy {
        return Err(CoreError::Validation(format!(
            "unsupported non-canonical skill filename '{}'",
            rel_lossy
        )));
    }
    if meta_len > MAX_SKILL_FILE_BYTES {
        skipped_files.push(rel);
        return Ok(());
    }
    let bytes = fs::read(entry_path)?;
    if bytes.contains(&0) {
        skipped_files.push(rel);
        return Ok(());
    }
    let Ok(text) = String::from_utf8(bytes) else {
        skipped_files.push(rel);
        return Ok(());
    };
    if *total_bytes + text.len() > MAX_SKILL_BUNDLE_BYTES {
        return Err(CoreError::Validation(format!(
            "skill bundle '{}' exceeds {} MiB inline limit",
            slug,
            MAX_SKILL_BUNDLE_BYTES / (1024 * 1024)
        )));
    }
    if files.contains_key(&rel) {
        return Err(CoreError::Validation(format!(
            "duplicate normalized skill path '{}'",
            rel
        )));
    }
    *total_bytes += text.len();
    files.insert(rel, text);
    Ok(())
}

fn collect_skill_dir(
    root: &Path,
    slug: &str,
    files: &mut BTreeMap<String, String>,
    skipped_files: &mut Vec<String>,
) -> Result<usize, CoreError> {
    let mut total_bytes = 0usize;
    let mut stack = vec![root.to_path_buf()];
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
                .unwrap_or_default()
                .to_string();
            let meta = fs::symlink_metadata(&entry_path)?;
            let rel_lossy = normalize_os_rel_path(entry_path.strip_prefix(root).unwrap_or(&entry_path));
            if meta.file_type().is_symlink() {
                skipped_files.push(rel_lossy);
                continue;
            }
            if meta.is_dir() {
                if !is_ignored_dir(&name) {
                    stack.push(entry_path);
                }
                continue;
            }
            if is_ignored_file(&name) {
                continue;
            }
            collect_skill_dir_file(
                &entry_path,
                &rel_lossy,
                meta.len(),
                slug,
                &mut total_bytes,
                files,
                skipped_files,
            )?;
        }
    }
    Ok(total_bytes)
}

/// Collect a portable inline `SkillBundle` from either a skill directory containing `SKILL.md`
/// or a standalone `SKILL.md` file.
pub fn collect_skill_bundle(path: &Path) -> Result<SkillBundle, CoreError> {
    if !path.exists() {
        return Err(CoreError::NotFound(format!(
            "skill path does not exist: {}",
            path.display()
        )));
    }
    let mut files = BTreeMap::new();
    let mut skipped_files = Vec::new();
    let slug = derive_bundle_slug(path);
    let total_bytes = if path.is_file() {
        collect_single_skill_file(path, &mut files)?
    } else {
        collect_skill_dir(path, &slug, &mut files, &mut skipped_files)?
    };
    let Some(skill_md) = files.get("SKILL.md") else {
        return Err(CoreError::Validation(format!(
            "skill directory '{}' does not contain SKILL.md",
            path.display()
        )));
    };
    let (fm_name, fm_desc) = parse_skill_frontmatter_summary(skill_md);
    let title = fm_name.unwrap_or_else(|| slug.clone());
    let description = fm_desc.unwrap_or_default();
    let bundle_blake3 = compute_skill_bundle_hash(&files);
    skipped_files.sort();
    Ok(SkillBundle {
        slug,
        title,
        description,
        files,
        total_bytes: total_bytes as i64,
        bundle_blake3,
        skipped_files,
    })
}

impl SkillBundle {
    pub fn recompute_integrity(&mut self) {
        self.total_bytes = self.files.values().map(|v| v.len() as i64).sum();
        self.bundle_blake3 = compute_skill_bundle_hash(&self.files);
    }

    pub fn to_schema_json(&self, portable_rel_path: Option<&str>) -> Value {
        let mut obj = Map::new();
        obj.insert("format".into(), json!("skill_bundle"));
        obj.insert("slug".into(), json!(self.slug));
        obj.insert("detected_title".into(), json!(self.title));
        obj.insert("detected_description".into(), json!(self.description));
        obj.insert("bundle_blake3".into(), json!(self.bundle_blake3));
        obj.insert("files".into(), json!(self.files));
        if let Some(rel) = portable_rel_path.filter(|s| !s.is_empty()) {
            obj.insert("portable_rel_path".into(), json!(rel));
        }
        if !self.skipped_files.is_empty() {
            obj.insert("skipped_files".into(), json!(self.skipped_files));
        }
        Value::Object(obj)
    }
}

/// Extract normalized `{rel_path -> utf8_content}` map from canonical `asset.schema.files`.
pub fn extract_inline_skill_files(schema: &Value) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if let Some(files_obj) = schema.get("files").and_then(|v| v.as_object()) {
        for (k, v) in files_obj {
            if let (Ok(clean_k), Some(text)) = (sanitize_bundle_rel_path(k), v.as_str()) {
                out.insert(clean_k, text.to_string());
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn has_inline_skill_content(schema: &Value) -> bool {
    extract_inline_skill_files(schema).is_some()
}

/// Authoritative BLAKE3 digest for a persisted skill asset schema: returns the validated stored
/// `bundle_blake3` when present, or computes it from normalized inline `files` otherwise.
pub fn effective_skill_bundle_hash(schema: &Value) -> Option<String> {
    if let Some(h) = schema
        .get("bundle_blake3")
        .and_then(|v| v.as_str())
        .filter(|s| is_valid_blake3_hex(s))
    {
        return Some(h.to_string());
    }
    extract_inline_skill_files(schema).map(|files| compute_skill_bundle_hash(&files))
}
