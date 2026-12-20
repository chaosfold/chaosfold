use crate::error::CoreError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_SKILL_FILE_BYTES: u64 = 512 * 1024;
pub const MAX_SKILL_BUNDLE_BYTES: usize = 4 * 1024 * 1024;
pub use crate::protocol::SKILL_BUNDLE_MANIFEST_FILE as BUNDLE_MANIFEST_FILE;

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
struct BundleManifest {
    uri: String,
    bundle_blake3: String,
    file_count: usize,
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
        "pyc"
            | "pyo"
            | "so"
            | "dylib"
            | "dll"
            | "exe"
            | "o"
            | "a"
            | "class"
            | "wasm"
            | "whl"
            | "zip"
            | "tar"
            | "gz"
            | "zst"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "pdf"
            | "parquet"
            | "db"
            | "sqlite"
            | "sqlite3"
            | "duckdb"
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
    let mut total_bytes: usize = 0;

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
    let slug = if raw_slug.is_empty() {
        "skill".to_string()
    } else {
        raw_slug
    };

    if path.is_file() {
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
        let meta = fs::metadata(path)?;
        if meta.len() > MAX_SKILL_FILE_BYTES {
            return Err(CoreError::Validation(format!(
                "SKILL.md exceeds {} KiB inline limit",
                MAX_SKILL_FILE_BYTES / 1024
            )));
        }
        let content = fs::read_to_string(path)?;
        total_bytes = content.len();
        files.insert("SKILL.md".to_string(), content);
    } else {
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let mut entries: Vec<PathBuf> = fs::read_dir(&cur)?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .collect();
            entries.sort();
            for entry_path in entries {
                let name = entry_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                let meta = fs::symlink_metadata(&entry_path)?;
                let rel_lossy = entry_path
                    .strip_prefix(path)
                    .unwrap_or(&entry_path)
                    .to_string_lossy()
                    .replace('\\', "/");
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
                let rel = sanitize_bundle_rel_path(&rel_lossy)?;
                if meta.len() > MAX_SKILL_FILE_BYTES {
                    skipped_files.push(rel);
                    continue;
                }
                let bytes = fs::read(&entry_path)?;
                if bytes.contains(&0) {
                    skipped_files.push(rel);
                    continue;
                }
                let Ok(text) = String::from_utf8(bytes) else {
                    skipped_files.push(rel);
                    continue;
                };
                if total_bytes + text.len() > MAX_SKILL_BUNDLE_BYTES {
                    return Err(CoreError::Validation(format!(
                        "skill bundle '{}' exceeds {} MiB inline limit",
                        slug,
                        MAX_SKILL_BUNDLE_BYTES / (1024 * 1024)
                    )));
                }
                total_bytes += text.len();
                files.insert(rel, text);
            }
        }
    }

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
        obj.insert(
            "inline_markdown".into(),
            json!(self.files.get("SKILL.md").cloned().unwrap_or_default()),
        );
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

/// Extract normalized `{rel_path -> utf8_content}` map from `asset.schema`, supporting both
/// multi-file `schema.files` bundles and legacy single-file `schema.inline_markdown` records.
pub fn extract_inline_skill_files(schema: &Value) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    if let Some(files_obj) = schema.get("files").and_then(|v| v.as_object()) {
        for (k, v) in files_obj {
            if let (Ok(clean_k), Some(text)) = (sanitize_bundle_rel_path(k), v.as_str()) {
                out.insert(clean_k, text.to_string());
            }
        }
    }
    if let Some(md) = schema.get("inline_markdown").and_then(|v| v.as_str()) {
        out.entry("SKILL.md".to_string())
            .or_insert_with(|| md.to_string());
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
    if slug == crate::branding::PLUGIN_NAME || slug == crate::branding::DREAM_SKILL_NAME {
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
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "cf-skill-bundle-{}-{}-{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sanitize_and_frontmatter_and_slug_helpers_cover_all_branches() {
        assert_eq!(
            sanitize_bundle_rel_path(" /scripts//./run.sh ").unwrap(),
            "scripts/run.sh"
        );
        assert!(sanitize_bundle_rel_path("bad\0path").is_err());
        assert!(sanitize_bundle_rel_path("../escape.sh").is_err());
        assert!(sanitize_bundle_rel_path("   /./  ").is_err());
        assert!(sanitize_bundle_rel_path(BUNDLE_MANIFEST_FILE).is_err());

        let (n1, d1) = parse_skill_frontmatter_summary(
            "\u{feff}---\r\n# comment\r\nempty:\r\nname: \"my-skill\"\r\ndescription: 'Fast helper'\r\nother: 1\r\n---\r\n# Ignored H1\n",
        );
        assert_eq!(n1.as_deref(), Some("my-skill"));
        assert_eq!(d1.as_deref(), Some("Fast helper"));

        let (n2, d2) = parse_skill_frontmatter_summary("---\nunclosed\n# Heading Fallback\n");
        assert_eq!(n2.as_deref(), Some("Heading Fallback"));
        assert!(d2.is_none());

        let (n3, d3) = parse_skill_frontmatter_summary("#   \nplain body without heading\n");
        assert!(n3.is_none());
        assert!(d3.is_none());

        assert_eq!(
            derive_skill_cache_slug("skill://workspace/service-cluster-ops", "ast_1"),
            "service-cluster-ops"
        );
        assert_eq!(derive_skill_cache_slug("skill:///", "ast_fallback"), "ast_fallback");
        assert_eq!(derive_skill_cache_slug("skill:///", "..."), "skill");

        assert!(should_set_executable("scripts/run.SH", "echo hi"));
        assert!(should_set_executable("scripts/tool.py", "#!/usr/bin/env python3\n"));
        assert!(!should_set_executable("references/guide.md", "# Guide\n"));
    }

    #[test]
    fn collect_and_materialize_multi_file_skill_bundle_with_self_heal_and_collision() {
        let root = unique_tmp_dir("collect");
        let skill_dir = root.join("cluster-ops");
        fs::create_dir_all(skill_dir.join("scripts/__pycache__")).unwrap();
        fs::create_dir_all(skill_dir.join("references")).unwrap();
        fs::create_dir_all(skill_dir.join(".git")).unwrap();

        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: cluster-ops\ndescription: Manage local cluster\n---\n\n# Cluster Ops\n",
        )
        .unwrap();
        fs::write(skill_dir.join("scripts/cluster.sh"), "echo start\n").unwrap();
        fs::write(
            skill_dir.join("scripts/helper.py"),
            "#!/usr/bin/env python3\nprint('ok')\n",
        )
        .unwrap();
        fs::write(skill_dir.join("references/arch.md"), "## Architecture\n").unwrap();
        // Ignored & skipped artifacts
        fs::write(skill_dir.join(".DS_Store"), b"junk").unwrap();
        fs::write(skill_dir.join(".git/config"), "ignored").unwrap();
        fs::write(skill_dir.join("scripts/__pycache__/x.pyc"), b"\x00\x01").unwrap();
        fs::write(skill_dir.join("references/raw.bin"), b"abc\x00def").unwrap();
        fs::write(skill_dir.join("references/bad_utf8.txt"), [0xff, 0xfe, 0xfd]).unwrap();
        fs::write(
            skill_dir.join("references/oversized.txt"),
            vec![b'a'; (MAX_SKILL_FILE_BYTES as usize) + 16],
        )
        .unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            skill_dir.join("SKILL.md"),
            skill_dir.join("references/linked.md"),
        )
        .unwrap();

        let bundle = collect_skill_bundle(&skill_dir).unwrap();
        assert_eq!(bundle.clone(), bundle);
        assert!(format!("{:?}", bundle).contains("cluster-ops"));
        assert_eq!(bundle.slug, "cluster-ops");
        assert_eq!(bundle.title, "cluster-ops");
        assert_eq!(bundle.description, "Manage local cluster");
        assert_eq!(bundle.files.len(), 4);
        assert!(bundle.skipped_files.iter().any(|s| s.ends_with("raw.bin")));
        assert!(bundle.skipped_files.iter().any(|s| s.ends_with("bad_utf8.txt")));
        assert!(bundle.skipped_files.iter().any(|s| s.ends_with("oversized.txt")));

        let schema = bundle.to_schema_json(Some("./skills/cluster-ops"));
        assert!(has_inline_skill_content(&schema));
        assert_eq!(schema["portable_rel_path"], "./skills/cluster-ops");
        assert!(schema["skipped_files"].is_array());

        let cache_dir = root.join("cache");
        // Seed pre-existing stale dir & file inside target cache dir before first materialization
        let target_seed = cache_dir.join("skills/cluster-ops");
        fs::create_dir_all(target_seed.join("old_dir")).unwrap();
        fs::write(target_seed.join("old_dir/stale.txt"), "old").unwrap();
        fs::write(target_seed.join("stale_root.txt"), "old").unwrap();

        let mat1 = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "",
        )
        .unwrap();
        assert!(!mat1.cache_hit);
        assert!(is_within_skills_cache(&cache_dir, &mat1.local_dir));
        assert!(!is_within_skills_cache(&cache_dir, &skill_dir));
        assert!(!is_within_skills_cache(&cache_dir, &root.join("missing-candidate")));
        #[cfg(unix)]
        {
            let sym_cache = root.join("sym-skills-link");
            std::os::unix::fs::symlink(&mat1.local_dir, &sym_cache).unwrap();
            assert!(is_within_skills_cache(&cache_dir, &sym_cache));
        }
        assert_eq!(mat1.clone(), mat1);
        assert!(format!("{:?}", mat1).contains("cluster-ops"));
        assert_eq!(mat1.files.len(), 4);
        assert!(!mat1.local_dir.join("old_dir").exists());
        assert!(!mat1.local_dir.join("stale_root.txt").exists());
        assert_eq!(
            mat1.entry_path.as_deref(),
            Some(mat1.local_dir.join("SKILL.md").as_path())
        );
        #[cfg(unix)]
        {
            assert!(has_executable_bit(&mat1.local_dir.join("scripts/cluster.sh")));
            assert!(has_executable_bit(&mat1.local_dir.join("scripts/helper.py")));
            assert!(!has_executable_bit(&mat1.local_dir.join("references/arch.md")));
        }

        // Second call with subpath -> instant cache_hit: true
        let mat2 = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "scripts/cluster.sh",
        )
        .unwrap();
        assert!(mat2.cache_hit);
        assert_eq!(mat2.local_path, mat1.local_dir.join("scripts/cluster.sh"));

        // Subpath pointing to directory prefix (`scripts`) also resolves cleanly
        let mat_dir = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "scripts",
        )
        .unwrap();
        assert!(mat_dir.cache_hit);
        assert_eq!(mat_dir.local_path, mat1.local_dir.join("scripts"));

        // Missing subpath -> NotFound error
        assert!(matches!(
            materialize_skill_bundle(
                &cache_dir,
                "skill://workspace/cluster-ops",
                "ast_1",
                &schema,
                "scripts/missing.sh",
            ),
            Err(CoreError::NotFound(_))
        ));

        // Self-healing when executable bit is stripped or a file is deleted
        #[cfg(unix)]
        apply_file_permissions(&mat1.local_dir.join("scripts/cluster.sh"), false).unwrap();
        let mat_heal_perm = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "",
        )
        .unwrap();
        assert!(!mat_heal_perm.cache_hit);

        fs::remove_file(mat1.local_dir.join("references/arch.md")).unwrap();
        let mat_heal_missing = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &schema,
            "",
        )
        .unwrap();
        assert!(!mat_heal_missing.cache_hit);
        assert!(mat1.local_dir.join("references/arch.md").is_file());

        // Different namespace sharing same leaf slug gets collision-isolated directory
        let mat_other_ns = materialize_skill_bundle(
            &cache_dir,
            "skill://other-team/cluster-ops",
            "ast_2",
            &schema,
            "",
        )
        .unwrap();
        assert_ne!(mat_other_ns.local_dir, mat1.local_dir);
        assert!(mat_other_ns.local_dir.join("SKILL.md").is_file());

        // Legacy `inline_markdown`-only schema fallback + updated bundle hash invalidates cache + skips bad entries in `files`
        let updated_schema = json!({
            "format": "skill_bundle",
            "files": {
                "../bad": "skip",
                "non_string": 42,
                "SKILL.md": "# Updated Cluster Ops\n"
            }
        });
        let mat_updated = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/cluster-ops",
            "ast_1",
            &updated_schema,
            "",
        )
        .unwrap();
        assert!(!mat_updated.cache_hit);
        assert!(!mat_updated.local_dir.join("scripts").exists());

        let legacy_schema = json!({
            "format": "markdown",
            "inline_markdown": "# Legacy Skill\n"
        });
        let mat_legacy = materialize_skill_bundle(
            &cache_dir,
            "skill://workspace/legacy-only",
            "ast_leg",
            &legacy_schema,
            "",
        )
        .unwrap();
        assert!(!mat_legacy.cache_hit);
        assert_eq!(
            fs::read_to_string(mat_legacy.local_dir.join("SKILL.md")).unwrap(),
            "# Legacy Skill\n"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn collect_and_materialize_error_paths_are_covered() {
        let root = unique_tmp_dir("errors");
        assert!(collect_skill_bundle(&root.join("missing")).is_err());

        // Directory without SKILL.md
        let empty_dir = root.join("empty-skill");
        fs::create_dir_all(&empty_dir).unwrap();
        assert!(collect_skill_bundle(&empty_dir).is_err());

        // Single file not named SKILL.md
        let readme = root.join("README.md");
        fs::write(&readme, "# Not a skill").unwrap();
        assert!(collect_skill_bundle(&readme).is_err());

        // Single SKILL.md exceeding per-file limit & valid single SKILL.md
        let single_dir = root.join("...");
        fs::create_dir_all(&single_dir).unwrap();
        let big_skill = single_dir.join("SKILL.md");
        fs::write(&big_skill, vec![b'x'; (MAX_SKILL_FILE_BYTES as usize) + 8]).unwrap();
        assert!(collect_skill_bundle(&big_skill).is_err());

        fs::write(&big_skill, "# Valid Single\n").unwrap();
        let single_bundle = collect_skill_bundle(&big_skill).unwrap();
        assert_eq!(single_bundle.slug, "skill");
        assert_eq!(single_bundle.title, "Valid Single");
        fs::write(&big_skill, "Plain body without heading\n").unwrap();
        let no_title_bundle = collect_skill_bundle(&big_skill).unwrap();
        assert_eq!(no_title_bundle.title, "skill");
        let schema_no_rel = single_bundle.to_schema_json(None);
        assert!(schema_no_rel.get("portable_rel_path").is_none());
        assert!(schema_no_rel.get("skipped_files").is_none());

        // Total bundle size limit (> 4 MiB across multiple <= 512 KiB files)
        let huge_dir = root.join("huge-bundle");
        fs::create_dir_all(&huge_dir).unwrap();
        fs::write(huge_dir.join("SKILL.md"), "# Huge\n").unwrap();
        let chunk = "a".repeat(500 * 1024);
        for i in 0..9 {
            fs::write(huge_dir.join(format!("part_{}.md", i)), &chunk).unwrap();
        }
        assert!(collect_skill_bundle(&huge_dir).is_err());

        // Empty schema without inline bundle
        assert!(!has_inline_skill_content(&json!({})));
        assert!(materialize_skill_bundle(&root, "skill://x/y", "id", &json!({}), "").is_err());
        assert!(clear_directory_children(&root.join("nonexistent-dir")).is_ok());

        let mut mut_bundle = single_bundle.clone();
        mut_bundle
            .files
            .insert("SKILL.md".into(), "# Sanitized\n".into());
        mut_bundle.recompute_integrity();
        assert_eq!(mut_bundle.total_bytes, "# Sanitized\n".len() as i64);
        assert_ne!(mut_bundle.bundle_blake3, single_bundle.bundle_blake3);

        // Host skill auto-scan exposure detection & safe symlink/directory detachment
        let space_home = root
            .join(crate::branding::DEFAULT_HOME_DIR_NAME)
            .join("spaces")
            .join("work")
            .join("store");
        assert_eq!(infer_host_user_home(&space_home), Some(root.clone()));
        let custom_hidden_home = root.join(".chaosfold").join("store");
        assert_eq!(infer_host_user_home(&custom_hidden_home), Some(root.clone()));
        assert_eq!(
            infer_host_user_home(&root.join("plain-store")),
            Some(root.clone())
        );

        let nested_repo = root.join("nested-git-repo");
        let nested_src = nested_repo.join("src/deep");
        fs::create_dir_all(nested_repo.join(".git")).unwrap();
        fs::create_dir_all(&nested_src).unwrap();
        let nested_proj_skill = nested_repo.join(".claude/skills/nested-sop");
        fs::create_dir_all(&nested_proj_skill).unwrap();
        fs::write(nested_proj_skill.join("SKILL.md"), "# Nested\n").unwrap();
        assert_eq!(find_git_root(&nested_src), Some(nested_repo.clone()));
        assert_eq!(find_git_root(&root), None);
        let nested_exps = find_host_skill_exposures(
            &root.join("scratch/nested-sop"),
            "nested-sop",
            Some(&root),
            Some(&nested_src),
        );
        assert_eq!(nested_exps.len(), 1);
        assert_eq!(nested_exps[0], nested_proj_skill);
        assert!(!is_host_auto_skill_entry(Path::new("bare_name")));
        assert!(!is_host_auto_skill_entry(Path::new(
            "/tmp/.claude/skills/chaosfold"
        )));
        assert!(is_host_auto_skill_entry(Path::new(".claude/skills/my-sop")));
        assert!(is_host_auto_skill_entry(Path::new(
            "/Users/demo/.gemini/config/skills/my-sop"
        )));
        assert!(!is_host_auto_skill_entry(Path::new("/tmp/scratch/my-sop")));
        assert!(find_host_skill_exposures(
            Path::new("/tmp/.claude/skills/chaosfold"),
            "chaosfold",
            Some(&root),
            None
        )
        .is_empty());

        let cache_target = root.join("cache-target");
        fs::create_dir_all(&cache_target).unwrap();
        fs::write(cache_target.join("SKILL.md"), "# Cached\n").unwrap();

        let claude_copy = root.join(".claude/skills/my-sop");
        fs::create_dir_all(&claude_copy).unwrap();
        fs::write(claude_copy.join("SKILL.md"), "# Host Copy\n").unwrap();

        let agy_skills = root.join(".gemini/config/skills");
        fs::create_dir_all(&agy_skills).unwrap();
        let agy_link = agy_skills.join("my-sop");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&cache_target, &agy_link).unwrap();

        let exps = find_host_skill_exposures(&claude_copy, "my-sop", Some(&root), Some(&root));
        assert_eq!(exps.len(), 2);
        assert!(!detach_host_skill_exposure(&cache_target).unwrap());
        assert!(!detach_host_skill_exposure(&root.join(".codex/skills/missing")).unwrap());
        assert!(detach_host_skill_exposure(&agy_link).unwrap());
        assert!(cache_target.join("SKILL.md").is_file());
        assert!(detach_host_skill_exposure(&claude_copy).unwrap());
        assert!(!claude_copy.exists());

        let _ = fs::remove_dir_all(&root);
    }
}
