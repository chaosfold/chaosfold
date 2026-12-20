use crate::Store;
use anyhow::{bail, Result};
use chrono::Utc;
use kernel_core::branding::DEFAULT_SCOPE_ID;
use kernel_core::config::RedactMode;
use kernel_core::models::{AssetDescriptor, EdgeKind, MemorySetField};
use kernel_core::ops::{ActorRef, OpPayload};
use kernel_core::skill_bundle::{
    collect_skill_bundle, compute_skill_bundle_hash, derive_skill_cache_slug,
};
use kernel_core::vault::{
    extract_markdown_signals, first_heading_title, is_synthetic_export_tag,
    parse_controlled_links_block, parse_frontmatter, safe_vault_filename, slugify_vault_key,
    summarize_body_description, FrontmatterValue, VaultConflictPolicy, VaultExportManifest,
    VaultExportedSkillEntry, VaultFolderRouterMode, VaultImportFormat, VaultImportItemSummary,
    VaultImportOptions, VaultImportReport, VaultSecretFinding, VAULT_MANIFEST_FILENAME,
    VAULT_MAX_MARKDOWN_BYTES,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const SKIPPED_DIR_NAMES: [&str; 5] = [".obsidian", ".trash", ".git", ".stfolder", "node_modules"];
const KNOWN_FRONTMATTER_KEYS: [&str; 22] = [
    kernel_core::protocol::VAULT_KEY_FIELD,
    kernel_core::protocol::VAULT_ID_FIELD,
    kernel_core::protocol::VAULT_SPACE_FIELD,
    "scope_id",
    "title",
    "name",
    "description",
    "layer",
    "status",
    "is_init",
    "freshness_profile",
    "verification_status",
    "last_updated_at",
    "last_confirmed_at",
    "pattern_key",
    "component",
    "kind",
    "stage",
    "actionability",
    "aliases",
    "tags",
    "related_files",
];

#[derive(Debug, Clone)]
struct ScannedNote {
    rel_path: String,
    rel_no_ext: String,
    dir_rel: String,
    stem: String,
    is_vault_export: bool,
    key: String,
    title: String,
    description: String,
    body: String,
    layer: String,
    status: String,
    is_init: bool,
    freshness_profile: String,
    scope_id: String,
    pattern_key: String,
    component: String,
    kind: String,
    stage: String,
    actionability: String,
    verification_status: String,
    last_confirmed_at: Option<String>,
    tags: Vec<String>,
    aliases: Vec<String>,
    related_files: Vec<String>,
    related_symbols: Vec<String>,
    provenance: Value,
    controlled_edges: Vec<(EdgeKind, String)>,
    wikilinks: Vec<String>,
    md_links: Vec<String>,
    embeds: Vec<String>,
}

#[derive(Debug, Clone)]
struct PlannedRouter {
    key: String,
    title: String,
    description: String,
    scope_id: String,
    dir_rel: String,
    parent_key: Option<String>,
}

fn normalize_exclude_prefix(raw: &str) -> String {
    raw.trim()
        .replace('\\', "/")
        .trim_start_matches("./")
        .trim_end_matches("/**")
        .trim_end_matches("/*")
        .trim_end_matches('/')
        .to_string()
}

fn is_excluded_rel(rel: &str, excludes: &[String]) -> bool {
    excludes
        .iter()
        .any(|ex| !ex.is_empty() && (rel == ex || rel.starts_with(&format!("{}/", ex))))
}

#[allow(clippy::too_many_arguments)]
fn walk_vault_entries(
    canon_root: &Path,
    dir: &Path,
    rel_prefix: &str,
    excludes: &[String],
    visited_dirs: &mut HashSet<PathBuf>,
    md_files: &mut Vec<(String, PathBuf)>,
    attachments: &mut BTreeSet<String>,
    warnings: &mut Vec<String>,
) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for entry in fs::read_dir(dir)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        if SKIPPED_DIR_NAMES.contains(&name.as_str())
            || name == VAULT_MANIFEST_FILENAME
            || name == ".DS_Store"
        {
            continue;
        }
        let rel = if rel_prefix.is_empty() {
            name.clone()
        } else {
            format!("{}/{}", rel_prefix, name)
        };
        if is_excluded_rel(&rel, excludes) {
            continue;
        }
        let path = entry.path();
        let Ok(canon) = fs::canonicalize(&path) else {
            warnings.push(format!("Skipped unreadable path: {}", rel));
            continue;
        };
        if !canon.starts_with(canon_root) {
            warnings.push(format!("Skipped symlink escaping vault root: {}", rel));
            continue;
        }
        if canon.is_dir() {
            if !visited_dirs.insert(canon.clone()) {
                warnings.push(format!("Skipped cyclic symlink directory: {}", rel));
                continue;
            }
            walk_vault_entries(
                canon_root,
                &canon,
                &rel,
                excludes,
                visited_dirs,
                md_files,
                attachments,
                warnings,
            )?;
        } else {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".excalidraw.md") {
                attachments.insert(rel);
            } else if lower.ends_with(".md") {
                md_files.push((rel, canon));
            } else {
                attachments.insert(rel);
            }
        }
    }
    Ok(())
}

fn parse_claude_memory_index_hints(raw: &str) -> HashMap<String, String> {
    let mut hints = HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        let Some(open_paren) = t.find("](") else {
            continue;
        };
        let url_start = open_paren + 2;
        let Some(close_paren) = t[url_start..].find(')') else {
            continue;
        };
        let href = t[url_start..url_start + close_paren]
            .trim()
            .trim_start_matches("./")
            .to_ascii_lowercase();
        let after = t[url_start + close_paren + 1..]
            .trim()
            .trim_start_matches(['—', '-', ':', ' '])
            .trim();
        if !href.is_empty() && !after.is_empty() {
            hints.insert(href, after.to_string());
        }
    }
    hints
}

fn resolve_relative_posix_path(base_dir: &str, target: &str) -> String {
    let mut parts: Vec<&str> = if target.starts_with('/') {
        Vec::new()
    } else if base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').filter(|s| !s.is_empty()).collect()
    };
    for seg in target.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn strip_md_ext(s: &str) -> &str {
    if s.len() >= 3 && s[s.len() - 3..].eq_ignore_ascii_case(".md") {
        &s[..s.len() - 3]
    } else {
        s
    }
}

fn is_claude_memory_index(rel: &str) -> bool {
    !rel.contains('/') && strip_md_ext(rel).eq_ignore_ascii_case("memory")
}

fn is_folder_note_candidate(note: &ScannedNote) -> bool {
    let dir_name = note.dir_rel.rsplit('/').next().unwrap_or("");
    let stem_lower = note.stem.to_ascii_lowercase();
    stem_lower == dir_name.to_ascii_lowercase()
        || stem_lower == "readme"
        || stem_lower == "index"
}

fn resolve_link_target(
    raw_target: &str,
    from_dir: &str,
    is_md_link: bool,
    by_memory_key: &HashMap<String, String>,
    by_rel_no_ext: &HashMap<String, String>,
    by_stem: &HashMap<String, Option<String>>,
    by_alias: &HashMap<String, Option<String>>,
) -> Result<Option<String>, String> {
    let trimmed = raw_target.trim();
    if is_md_link {
        let resolved = resolve_relative_posix_path(from_dir, trimmed);
        let no_ext = strip_md_ext(&resolved);
        let lower_rel = no_ext.to_ascii_lowercase();
        if let Some(k) = by_rel_no_ext.get(&lower_rel) {
            return Ok(Some(k.clone()));
        }
        let stem = no_ext.rsplit('/').next().unwrap_or(no_ext);
        if let Some(k) = by_memory_key.get(stem) {
            return Ok(Some(k.clone()));
        }
        return Ok(None);
    }

    if let Some(k) = by_memory_key.get(trimmed) {
        return Ok(Some(k.clone()));
    }
    let no_ext = strip_md_ext(trimmed).trim_start_matches("./");
    let lower_no_ext = no_ext.to_ascii_lowercase();
    if let Some(k) = by_rel_no_ext.get(&lower_no_ext) {
        return Ok(Some(k.clone()));
    }
    if let Some(entry) = by_stem.get(&lower_no_ext) {
        return match entry {
            Some(k) => Ok(Some(k.clone())),
            None => Err(trimmed.to_string()),
        };
    }
    if let Some(entry) = by_alias.get(&lower_no_ext) {
        return match entry {
            Some(k) => Ok(Some(k.clone())),
            None => Err(trimmed.to_string()),
        };
    }
    Ok(None)
}

fn guard_note_fields(
    store: &Store,
    title: &str,
    description: &str,
    body: &str,
) -> Result<(String, String, String, usize), Vec<String>> {
    let mut masked = 0usize;
    let mut findings = Vec::new();

    let mut check = |val: &str| -> String {
        if store.config().redact_mode == RedactMode::Block {
            let (clean, _) = kernel_core::redact::strip_private_tags(val);
            let hits = store.secret_guard().detect_secrets(&clean);
            for h in hits {
                if !findings.contains(&h) {
                    findings.push(h);
                }
            }
            clean
        } else {
            let out = store.guard_text(val).expect("non-block guard cannot error");
            if out != val {
                masked += 1;
            }
            out
        }
    };

    let t = check(title);
    let d = check(description);
    let b = check(body);
    if !findings.is_empty() {
        return Err(findings);
    }
    Ok((t, d, b, masked))
}

fn guard_skill_bundle(
    store: &Store,
    title: &str,
    description: &str,
    when_to_use: &str,
    files: &BTreeMap<String, String>,
) -> Result<(String, String, String, BTreeMap<String, String>, usize), Vec<String>> {
    let mut masked = 0usize;
    let mut findings = Vec::new();
    let is_block = store.config().redact_mode == RedactMode::Block;

    let mut check = |val: &str| -> String {
        if is_block {
            let (clean, _) = kernel_core::redact::strip_private_tags(val);
            for h in store.secret_guard().detect_secrets(&clean) {
                if !findings.contains(&h) {
                    findings.push(h);
                }
            }
            clean
        } else {
            let out = store.guard_text(val).expect("non-block guard cannot error");
            if out != val {
                masked += 1;
            }
            out
        }
    };

    let t = check(title);
    let d = check(description);
    let w = check(when_to_use);
    let mut out_files = BTreeMap::new();
    for (k, v) in files {
        out_files.insert(k.clone(), check(v));
    }
    if !findings.is_empty() {
        return Err(findings);
    }
    Ok((t, d, w, out_files, masked))
}

fn bump_import_skill_version(prev: &str, changed: bool) -> String {
    if !changed {
        return prev.to_string();
    }
    let next = prev
        .strip_prefix('v')
        .and_then(|n| n.parse::<u32>().ok())
        .map(|n| n + 1)
        .unwrap_or(2);
    format!("v{}", next)
}

fn discover_skill_dirs(
    canon_root: &Path,
    excludes: &[String],
    manifest_skills: &HashMap<String, VaultExportedSkillEntry>,
    warnings: &mut Vec<String>,
) -> Result<Vec<(String, String, PathBuf)>> {
    let skills_root = canon_root.join("skills");
    if !skills_root.is_dir() || is_excluded_rel("skills", excludes) {
        return Ok(Vec::new());
    }
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for entry in fs::read_dir(&skills_root)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());

    let mut out = Vec::new();
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        let rel_dir = format!("skills/{}", name);
        if is_excluded_rel(&rel_dir, excludes) {
            continue;
        }
        let canon_entry = match fs::canonicalize(entry.path()) {
            Ok(p) => p,
            Err(_) => {
                warnings.push(format!("Skipped unreadable skill entry: {}", rel_dir));
                continue;
            }
        };
        if !canon_entry.starts_with(canon_root) {
            warnings.push(format!(
                "Skipped symlink escaping vault root: {}",
                rel_dir
            ));
            continue;
        }
        if !canon_entry.is_dir() {
            continue;
        }
        if canon_entry.join("SKILL.md").is_file() || manifest_skills.contains_key(&name) {
            out.push((name, rel_dir, canon_entry));
        }
    }
    Ok(out)
}

/// Import an Obsidian Vault, Chaosfold exported directory, or Claude Code memory directory
/// into the active `Store` via a single atomic OpLog transaction (or report plan on `--dry-run`).
pub fn import_vault(
    store: &Store,
    src_dir: &Path,
    opts: &VaultImportOptions,
    actor: ActorRef,
) -> Result<VaultImportReport> {
    if !src_dir.exists() || !src_dir.is_dir() {
        bail!("vault source directory does not exist: {}", src_dir.display());
    }
    let canon_root = fs::canonicalize(src_dir)?;

    if let Some(ref p) = opts.parent {
        let p_trim = p.trim();
        if !p_trim.is_empty() && store.get_memory(p_trim)?.is_none() {
            bail!("parent router memory not found: {}", p_trim);
        }
    }

    let excludes: Vec<String> = opts
        .exclude
        .iter()
        .map(|e| normalize_exclude_prefix(e))
        .filter(|e| !e.is_empty())
        .collect();

    let mut md_files: Vec<(String, PathBuf)> = Vec::new();
    let mut attachments_set: BTreeSet<String> = BTreeSet::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::from([canon_root.clone()]);
    walk_vault_entries(
        &canon_root,
        &canon_root,
        "",
        &excludes,
        &mut visited_dirs,
        &mut md_files,
        &mut attachments_set,
        &mut warnings,
    )?;

    let manifest_path = canon_root.join(VAULT_MANIFEST_FILENAME);
    let has_vault_manifest = manifest_path.is_file();
    let manifest_skills_by_slug: HashMap<String, VaultExportedSkillEntry> = if has_vault_manifest {
        fs::read_to_string(&manifest_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<VaultExportManifest>(&raw).ok())
            .map(|m| {
                m.skills
                    .into_iter()
                    .map(|s| (s.slug.clone(), s))
                    .collect()
            })
            .unwrap_or_default()
    } else {
        HashMap::new()
    };
    let skill_candidates = discover_skill_dirs(
        &canon_root,
        &excludes,
        &manifest_skills_by_slug,
        &mut warnings,
    )?;
    let skill_dir_prefixes: Vec<String> = skill_candidates
        .iter()
        .map(|(_, rel_dir, _)| rel_dir.clone())
        .collect();
    attachments_set.retain(|a| !is_excluded_rel(a, &skill_dir_prefixes));

    let mut claude_hints: HashMap<String, String> = HashMap::new();
    if opts.format == VaultImportFormat::ClaudeMemory {
        for (rel, path) in &md_files {
            if is_claude_memory_index(rel) {
                let raw = fs::read_to_string(path)?;
                claude_hints = parse_claude_memory_index_hints(&raw);
            }
        }
    }

    let default_prefix = match opts.format {
        VaultImportFormat::Obsidian => "obsidian",
        VaultImportFormat::ClaudeMemory => "claude-memory",
    };
    let effective_prefix = opts
        .key_prefix
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_prefix);
    let default_scope = opts
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SCOPE_ID);

    let now = Utc::now().to_rfc3339();
    let mut used_keys: HashSet<String> = HashSet::new();
    let mut notes: Vec<ScannedNote> = Vec::new();

    for (rel, path) in md_files {
        if is_excluded_rel(&rel, &skill_dir_prefixes) {
            continue;
        }
        if has_vault_manifest
            && (rel.eq_ignore_ascii_case("INDEX.md")
                || rel.starts_with("workstreams/")
                || rel.starts_with("todos/")
                || rel.starts_with("learnings/")
                || rel.starts_with("timeline/"))
        {
            continue;
        }
        if opts.format == VaultImportFormat::ClaudeMemory && is_claude_memory_index(&rel) {
            continue;
        }
        let meta = fs::metadata(&path)?;
        if meta.len() > VAULT_MAX_MARKDOWN_BYTES {
            warnings.push(format!(
                "Skipped oversized Markdown file ({} bytes): {}",
                meta.len(),
                rel
            ));
            continue;
        }
        let raw = fs::read_to_string(&path)?;
        let (fm, body_after_fm) = parse_frontmatter(&raw);
        let (clean_body, controlled_edges) = parse_controlled_links_block(body_after_fm);
        let signals = extract_markdown_signals(&clean_body);

        let rel_no_ext = strip_md_ext(&rel).to_string();
        let (dir_rel, stem) = match rel_no_ext.rsplit_once('/') {
            Some((d, s)) => (d.to_string(), s.to_string()),
            None => (String::new(), rel_no_ext.clone()),
        };

        let vault_key_opt = fm
            .get(kernel_core::protocol::VAULT_KEY_FIELD)
            .and_then(FrontmatterValue::as_scalar)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let is_vault_export = vault_key_opt.is_some();

        let base_key =
            vault_key_opt.unwrap_or_else(|| slugify_vault_key(effective_prefix, &rel_no_ext));
        let mut key = base_key.clone();
        if !used_keys.insert(key.clone()) {
            let mut n = 2usize;
            loop {
                let cand = format!("{}-{}", base_key, n);
                if used_keys.insert(cand.clone()) {
                    warnings.push(format!(
                        "Key collision for '{}' ({}); disambiguated to '{}'",
                        base_key, rel, cand
                    ));
                    key = cand;
                    break;
                }
                n += 1;
            }
        }

        let title = fm
            .get("title")
            .or_else(|| fm.get("name"))
            .and_then(FrontmatterValue::as_scalar)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| first_heading_title(&clean_body))
            .unwrap_or_else(|| stem.clone());

        let description = fm
            .get("description")
            .and_then(FrontmatterValue::as_scalar)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| claude_hints.get(&rel.to_ascii_lowercase()).cloned())
            .unwrap_or_else(|| summarize_body_description(&clean_body, 240));

        let layer = if is_vault_export {
            fm.get("layer")
                .and_then(FrontmatterValue::as_scalar)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("detailed")
                .to_string()
        } else {
            "detailed".to_string()
        };
        let status = if is_vault_export {
            fm.get("status")
                .and_then(FrontmatterValue::as_scalar)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("active")
                .to_string()
        } else {
            "active".to_string()
        };
        let is_init = opts.preserve_init
            && fm
                .get("is_init")
                .and_then(FrontmatterValue::as_scalar)
                .is_some_and(|v| v.eq_ignore_ascii_case("true"));

        let claude_type = fm
            .get("type")
            .and_then(FrontmatterValue::as_scalar)
            .map(|s| s.trim().to_ascii_lowercase());
        let freshness_profile = if is_vault_export {
            fm.get("freshness_profile")
                .and_then(FrontmatterValue::as_scalar)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&opts.freshness)
                .to_string()
        } else if opts.format == VaultImportFormat::ClaudeMemory {
            match claude_type.as_deref() {
                Some("project" | "reference") => "workflow".to_string(),
                _ => "conceptual".to_string(),
            }
        } else {
            opts.freshness.clone()
        };

        let scope_id = if let Some(explicit) =
            opts.scope_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            explicit.to_string()
        } else if is_vault_export {
            fm.get("scope_id")
                .and_then(FrontmatterValue::as_scalar)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default_scope)
                .to_string()
        } else {
            default_scope.to_string()
        };

        let mut tags: Vec<String> = Vec::new();
        let mut seen_tags: HashSet<String> = HashSet::new();
        if let Some(v) = fm.get("tags") {
            for raw_tag in v.as_list() {
                let clean = raw_tag.trim().trim_start_matches('#').to_string();
                if !clean.is_empty()
                    && !is_synthetic_export_tag(&clean)
                    && seen_tags.insert(clean.clone())
                {
                    tags.push(clean);
                }
            }
        }
        for t in signals.tags {
            if seen_tags.insert(t.clone()) {
                tags.push(t);
            }
        }
        if opts.format == VaultImportFormat::ClaudeMemory {
            if let Some(ct) = claude_type.as_deref().filter(|s| !s.is_empty()) {
                let ctag = format!("claude-memory/{}", ct);
                if seen_tags.insert(ctag.clone()) {
                    tags.push(ctag);
                }
            }
        }

        let mut aliases: Vec<String> = Vec::new();
        let mut seen_aliases: HashSet<String> = HashSet::new();
        if let Some(v) = fm.get("aliases") {
            for a in v.as_list() {
                let trimmed = a.trim().to_string();
                if !trimmed.is_empty() && seen_aliases.insert(trimmed.clone()) {
                    aliases.push(trimmed);
                }
            }
        }
        if !is_vault_export && stem != title && stem != key && seen_aliases.insert(stem.clone()) {
            aliases.push(stem.clone());
        }

        let related_files = fm
            .get("related_files")
            .map(FrontmatterValue::as_list)
            .unwrap_or_default();
        let related_symbols = fm
            .get("related_symbols")
            .map(FrontmatterValue::as_list)
            .unwrap_or_default();

        let fm_scalar = |k: &str| -> String {
            fm.get(k)
                .and_then(FrontmatterValue::as_scalar)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let verification_status = {
            let v = fm_scalar("verification_status");
            if v.is_empty() {
                "unverified".to_string()
            } else {
                v
            }
        };
        let last_confirmed_at = {
            let v = fm_scalar("last_confirmed_at");
            if v.is_empty() {
                None
            } else {
                Some(v)
            }
        };

        let mut extra_fm = Map::new();
        for (k, v) in &fm {
            if !KNOWN_FRONTMATTER_KEYS.contains(&k.as_str()) && k != "related_symbols" {
                extra_fm.insert(k.clone(), v.to_json_value());
            }
        }
        let imported_from = if is_vault_export {
            "exported_vault"
        } else if opts.format == VaultImportFormat::ClaudeMemory {
            "claude_memory"
        } else {
            "obsidian"
        };
        let mut prov = json!({
            "imported_from": imported_from,
            "source_rel_path": rel,
            "imported_at": now,
        });
        if !extra_fm.is_empty() {
            prov["frontmatter"] = Value::Object(extra_fm);
        }

        notes.push(ScannedNote {
            rel_path: rel,
            rel_no_ext,
            dir_rel,
            stem,
            is_vault_export,
            key,
            title,
            description,
            body: clean_body,
            layer,
            status,
            is_init,
            freshness_profile,
            scope_id,
            pattern_key: fm_scalar("pattern_key"),
            component: fm_scalar("component"),
            kind: fm_scalar("kind"),
            stage: fm_scalar("stage"),
            actionability: fm_scalar("actionability"),
            verification_status,
            last_confirmed_at,
            tags,
            aliases,
            related_files,
            related_symbols,
            provenance: prov,
            controlled_edges,
            wikilinks: signals.wikilinks,
            md_links: signals.md_links,
            embeds: signals.embeds,
        });
    }

    // Pass 2: Router synthesis for external (non-vault-export) notes
    let external_indices: Vec<usize> = notes
        .iter()
        .enumerate()
        .filter(|(_, n)| !n.is_vault_export)
        .map(|(i, _)| i)
        .collect();

    let mut planned_routers: Vec<PlannedRouter> = Vec::new();
    let mut router_edges: Vec<(String, String)> = Vec::new();

    if !external_indices.is_empty() {
        let root_parent_key = if let Some(p) =
            opts.parent.as_deref().map(str::trim).filter(|s| !s.is_empty())
        {
            p.to_string()
        } else {
            let rk = slugify_vault_key(effective_prefix, "root");
            planned_routers.push(PlannedRouter {
                key: rk.clone(),
                title: format!("{} Imported Knowledge", effective_prefix),
                description: format!(
                    "Imported router root for {} notes from {}",
                    opts.format.as_str(),
                    src_dir.file_name().and_then(|s| s.to_str()).unwrap_or("vault")
                ),
                scope_id: default_scope.to_string(),
                dir_rel: String::new(),
                parent_key: None,
            });
            rk
        };

        if opts.folder_routers == VaultFolderRouterMode::Flat {
            for &idx in &external_indices {
                router_edges.push((root_parent_key.clone(), notes[idx].key.clone()));
            }
        } else {
            // Collect all ancestor directories of external notes in top-down order
            let mut dirs: BTreeSet<String> = BTreeSet::new();
            for &idx in &external_indices {
                let d = &notes[idx].dir_rel;
                if d.is_empty() {
                    continue;
                }
                let mut acc = String::new();
                for seg in d.split('/') {
                    if !acc.is_empty() {
                        acc.push('/');
                    }
                    acc.push_str(seg);
                    dirs.insert(acc.clone());
                }
            }

            // Detect folder-note promotions (e.g. `Tech/Tech.md` or `Tech/README.md`)
            let mut folder_router_key_by_dir: BTreeMap<String, String> = BTreeMap::new();
            let mut promoted_note_indices: HashSet<usize> = HashSet::new();
            for d in &dirs {
                if let Some(&idx) = external_indices
                    .iter()
                    .find(|&&i| notes[i].dir_rel == *d && is_folder_note_candidate(&notes[i]))
                {
                    notes[idx].layer = "abstract".to_string();
                    folder_router_key_by_dir.insert(d.clone(), notes[idx].key.clone());
                    promoted_note_indices.insert(idx);
                }
            }

            for d in &dirs {
                let parent_key = match d.rsplit_once('/') {
                    Some((p_dir, _)) => folder_router_key_by_dir
                        .get(p_dir)
                        .expect("ancestor folder router registered")
                        .clone(),
                    None => root_parent_key.clone(),
                };
                if let Some(existing_note_key) = folder_router_key_by_dir.get(d) {
                    router_edges.push((parent_key, existing_note_key.clone()));
                } else {
                    let r_key = slugify_vault_key(effective_prefix, d);
                    let dir_title = d.rsplit('/').next().unwrap_or(d).to_string();
                    folder_router_key_by_dir.insert(d.clone(), r_key.clone());
                    planned_routers.push(PlannedRouter {
                        key: r_key.clone(),
                        title: dir_title.clone(),
                        description: format!("Imported topic router for folder `{}`.", d),
                        scope_id: default_scope.to_string(),
                        dir_rel: d.clone(),
                        parent_key: Some(parent_key.clone()),
                    });
                    router_edges.push((parent_key, r_key));
                }
            }

            for &idx in &external_indices {
                if promoted_note_indices.contains(&idx) {
                    continue;
                }
                let parent_key = if notes[idx].dir_rel.is_empty() {
                    root_parent_key.clone()
                } else {
                    folder_router_key_by_dir
                        .get(&notes[idx].dir_rel)
                        .expect("folder router registered")
                        .clone()
                };
                router_edges.push((parent_key, notes[idx].key.clone()));
            }
        }
    }

    // Build link lookup tables
    let existing_memories = store.list_memories(true)?;
    let existing_by_key: HashMap<String, &kernel_core::models::MemoryRecord> = existing_memories
        .iter()
        .map(|m| (m.key.clone(), m))
        .collect();

    let mut by_memory_key: HashMap<String, String> = HashMap::new();
    let mut by_rel_no_ext: HashMap<String, String> = HashMap::new();
    let mut by_stem: HashMap<String, Option<String>> = HashMap::new();
    let mut by_alias: HashMap<String, Option<String>> = HashMap::new();

    for m in &existing_memories {
        by_memory_key.insert(m.key.clone(), m.key.clone());
        by_memory_key.insert(safe_vault_filename(&m.key), m.key.clone());
    }
    for n in &notes {
        by_memory_key.insert(n.key.clone(), n.key.clone());
        by_memory_key.insert(safe_vault_filename(&n.key), n.key.clone());
        by_rel_no_ext.insert(n.rel_no_ext.to_ascii_lowercase(), n.key.clone());

        let stem_l = n.stem.to_ascii_lowercase();
        by_stem
            .entry(stem_l)
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| Some(n.key.clone()));

        for a in &n.aliases {
            let al = a.to_ascii_lowercase();
            by_alias
                .entry(al)
                .and_modify(|slot| *slot = None)
                .or_insert_with(|| Some(n.key.clone()));
        }
    }

    // Pass 3: Conflict check, secret guard, and edge planning
    let mut items: Vec<VaultImportItemSummary> = Vec::new();
    let mut blocked_secrets: Vec<VaultSecretFinding> = Vec::new();
    let mut blocked_keys: HashSet<String> = HashSet::new();
    let mut masked_secrets = 0usize;
    let mut memories_created = 0usize;
    let mut memories_updated = 0usize;
    let mut skipped_existing = 0usize;
    let mut ops: Vec<(String, OpPayload)> = Vec::new();

    for router in &planned_routers {
        let exists = existing_by_key.contains_key(&router.key);
        if exists && opts.on_conflict == VaultConflictPolicy::Skip {
            skipped_existing += 1;
            items.push(VaultImportItemSummary {
                key: router.key.clone(),
                title: router.title.clone(),
                layer: "abstract".into(),
                scope_id: router.scope_id.clone(),
                action: "skipped".into(),
                source_rel_path: router.dir_rel.clone(),
            });
            continue;
        }
        let action = if exists {
            memories_updated += 1;
            "updated"
        } else {
            memories_created += 1;
            "created"
        };
        let id = existing_by_key
            .get(&router.key)
            .map(|m| m.id.clone())
            .unwrap_or_else(kernel_core::models::new_ulid);
        let base_op_id = existing_by_key
            .get(&router.key)
            .map(|m| m.revision.clone())
            .unwrap_or_default();
        items.push(VaultImportItemSummary {
            key: router.key.clone(),
            title: router.title.clone(),
            layer: "abstract".into(),
            scope_id: router.scope_id.clone(),
            action: action.into(),
            source_rel_path: router.dir_rel.clone(),
        });
        ops.push((
            router.scope_id.clone(),
            OpPayload::MemoryUpsert {
                id,
                key: router.key.clone(),
                name: router.key.clone(),
                title: router.title.clone(),
                layer: "abstract".into(),
                status: "active".into(),
                is_init: false,
                freshness_profile: "conceptual".into(),
                description: router.description.clone(),
                body: format!("# {}\n\n{}\n", router.title, router.description),
                base_op_id,
                pattern_key: String::new(),
                component: String::new(),
                kind: String::new(),
                stage: String::new(),
                actionability: String::new(),
                recurrence_count: 1,
                last_updated_at: now.clone(),
                last_confirmed_at: None,
                verification_status: "unverified".into(),
                provenance: json!({
                    "imported_from": opts.format.as_str(),
                    "router_dir": router.dir_rel,
                    "parent_key": router.parent_key,
                }),
            },
        ));
    }

    for note in &notes {
        let existing = existing_by_key.get(&note.key).copied();
        if existing.is_some() && opts.on_conflict == VaultConflictPolicy::Skip {
            skipped_existing += 1;
            items.push(VaultImportItemSummary {
                key: note.key.clone(),
                title: note.title.clone(),
                layer: note.layer.clone(),
                scope_id: note.scope_id.clone(),
                action: "skipped".into(),
                source_rel_path: note.rel_path.clone(),
            });
            continue;
        }

        let (g_title, g_desc, g_body, masked) =
            match guard_note_fields(store, &note.title, &note.description, &note.body) {
                Ok(v) => v,
                Err(findings) => {
                    blocked_secrets.push(VaultSecretFinding {
                        path: note.rel_path.clone(),
                        key: note.key.clone(),
                        findings,
                    });
                    blocked_keys.insert(note.key.clone());
                    items.push(VaultImportItemSummary {
                        key: note.key.clone(),
                        title: note.title.clone(),
                        layer: note.layer.clone(),
                        scope_id: note.scope_id.clone(),
                        action: "blocked_secret".into(),
                        source_rel_path: note.rel_path.clone(),
                    });
                    continue;
                }
            };
        masked_secrets += masked;

        let action = if existing.is_some() {
            memories_updated += 1;
            "updated"
        } else {
            memories_created += 1;
            "created"
        };
        let id = existing
            .map(|m| m.id.clone())
            .unwrap_or_else(kernel_core::models::new_ulid);
        let base_op_id = existing.map(|m| m.revision.clone()).unwrap_or_default();

        items.push(VaultImportItemSummary {
            key: note.key.clone(),
            title: g_title.clone(),
            layer: note.layer.clone(),
            scope_id: note.scope_id.clone(),
            action: action.into(),
            source_rel_path: note.rel_path.clone(),
        });

        ops.push((
            note.scope_id.clone(),
            OpPayload::MemoryUpsert {
                id: id.clone(),
                key: note.key.clone(),
                name: note.key.clone(),
                title: g_title,
                layer: note.layer.clone(),
                status: note.status.clone(),
                is_init: note.is_init,
                freshness_profile: note.freshness_profile.clone(),
                description: g_desc,
                body: g_body,
                base_op_id,
                pattern_key: note.pattern_key.clone(),
                component: note.component.clone(),
                kind: note.kind.clone(),
                stage: note.stage.clone(),
                actionability: note.actionability.clone(),
                recurrence_count: 1,
                last_updated_at: now.clone(),
                last_confirmed_at: note.last_confirmed_at.clone(),
                verification_status: note.verification_status.clone(),
                provenance: note.provenance.clone(),
            },
        ));

        for tag in &note.tags {
            ops.push((
                note.scope_id.clone(),
                OpPayload::MemorySetAdd {
                    memory_id: id.clone(),
                    field: MemorySetField::Tags,
                    value: tag.clone(),
                },
            ));
        }
        for alias in &note.aliases {
            ops.push((
                note.scope_id.clone(),
                OpPayload::MemorySetAdd {
                    memory_id: id.clone(),
                    field: MemorySetField::Aliases,
                    value: alias.clone(),
                },
            ));
        }
        for rf in &note.related_files {
            ops.push((
                note.scope_id.clone(),
                OpPayload::MemorySetAdd {
                    memory_id: id.clone(),
                    field: MemorySetField::RelatedFiles,
                    value: rf.clone(),
                },
            ));
        }
        for sym in &note.related_symbols {
            ops.push((
                note.scope_id.clone(),
                OpPayload::MemorySetAdd {
                    memory_id: id.clone(),
                    field: MemorySetField::RelatedSymbols,
                    value: sym.clone(),
                },
            ));
        }
    }

    let mut skills_created = 0usize;
    let mut skills_updated = 0usize;
    let mut skills_skipped = 0usize;
    let mut available_skill_uris: HashSet<String> = HashSet::new();
    let explicit_scope_opt = opts
        .scope_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    for (slug, rel_dir, skill_path) in &skill_candidates {
        let mut bundle = match collect_skill_bundle(skill_path) {
            Ok(b) => b,
            Err(e) => {
                warnings.push(format!("Skipped skill '{}': {}", rel_dir, e));
                continue;
            }
        };
        let m_entry = manifest_skills_by_slug.get(slug);
        let uri = m_entry
            .filter(|m| !m.uri.trim().is_empty())
            .map(|m| m.uri.clone())
            .unwrap_or_else(|| format!("skill://workspace/{}", bundle.slug));
        let scope_id = explicit_scope_opt
            .map(ToString::to_string)
            .or_else(|| {
                m_entry
                    .filter(|m| !m.scope_id.trim().is_empty())
                    .map(|m| m.scope_id.clone())
            })
            .unwrap_or_else(|| default_scope.to_string());
        let raw_title = m_entry
            .filter(|m| !m.title.trim().is_empty())
            .map(|m| m.title.clone())
            .unwrap_or_else(|| bundle.title.clone());
        let raw_desc = m_entry
            .filter(|m| !m.description.trim().is_empty())
            .map(|m| m.description.clone())
            .unwrap_or_else(|| bundle.description.clone());
        let raw_when = m_entry
            .filter(|m| !m.when_to_use.trim().is_empty())
            .map(|m| m.when_to_use.clone())
            .unwrap_or_else(|| raw_desc.clone());
        let verification_status = m_entry
            .filter(|m| !m.verification_status.trim().is_empty())
            .map(|m| m.verification_status.clone())
            .unwrap_or_else(|| "verified".into());

        let existing = store.get_asset(&uri)?;
        if existing.is_some() && opts.on_conflict == VaultConflictPolicy::Skip {
            skills_skipped += 1;
            items.push(VaultImportItemSummary {
                key: uri,
                title: raw_title,
                layer: "skill".into(),
                scope_id,
                action: "skipped".into(),
                source_rel_path: rel_dir.clone(),
            });
            continue;
        }

        let (g_title, g_desc, g_when, g_files, masked) =
            match guard_skill_bundle(store, &raw_title, &raw_desc, &raw_when, &bundle.files) {
                Ok(v) => v,
                Err(findings) => {
                    blocked_secrets.push(VaultSecretFinding {
                        path: rel_dir.clone(),
                        key: uri,
                        findings,
                    });
                    continue;
                }
            };
        masked_secrets += masked;
        bundle.files = g_files;
        bundle.bundle_blake3 = compute_skill_bundle_hash(&bundle.files);
        bundle.total_bytes = bundle.files.values().map(|s| s.len() as i64).sum();

        let canonical_slug = derive_skill_cache_slug(&uri, &bundle.slug);
        let next_etag = format!("bundle:{}", &bundle.bundle_blake3[..16]);
        let (id, version, action) = if let Some(ex) = existing.as_ref() {
            skills_updated += 1;
            (
                ex.id.clone(),
                bump_import_skill_version(&ex.current_version, ex.etag != next_etag),
                "updated",
            )
        } else {
            skills_created += 1;
            let ver = m_entry
                .filter(|m| !m.current_version.trim().is_empty())
                .map(|m| m.current_version.clone())
                .unwrap_or_else(|| "v1".into());
            (
                format!("ast_{}", kernel_core::models::new_ulid()),
                ver,
                "created",
            )
        };

        let portable_rel = format!("./skills/{}", canonical_slug);
        let schema_json = bundle.to_schema_json(Some(&portable_rel));
        let descriptor = AssetDescriptor {
            granularity: "artifact".into(),
            catalog_status: "described".into(),
            when_to_use: g_when,
            not_for: String::new(),
            aliases: vec![canonical_slug.clone()],
            entities: Vec::new(),
            access_recipe: format!("chaosfold skill use {}", canonical_slug),
            coverage: String::new(),
            virtual_path: "Skills".into(),
        }
        .normalized("skill", bundle.files.len() as i64, &g_desc);

        items.push(VaultImportItemSummary {
            key: uri.clone(),
            title: g_title.clone(),
            layer: "skill".into(),
            scope_id: scope_id.clone(),
            action: action.into(),
            source_rel_path: rel_dir.clone(),
        });
        ops.push((
            scope_id,
            OpPayload::AssetUpsert {
                id,
                uri: uri.clone(),
                title: g_title,
                description: g_desc,
                kind: "skill".into(),
                storage_mode: "managed".into(),
                source_url: portable_rel.clone(),
                mount_name: "control_plane".into(),
                remote_prefix: portable_rel,
                local_blob_sha256: String::new(),
                mime_type: "text/markdown".into(),
                byte_size: bundle.total_bytes,
                object_count: bundle.files.len() as i64,
                etag: next_etag,
                schema: schema_json,
                descriptor,
                current_version: version,
                tags: vec!["skill".into()],
                derived_from: Vec::new(),
                provenance: json!({
                    "imported_from": opts.format.as_str(),
                    "skill_dir": rel_dir,
                }),
                verification_status,
                timestamp: now.clone(),
            },
        ));
        available_skill_uris.insert(uri);
    }

    if opts.fail_on_secret && !blocked_secrets.is_empty() {
        let paths: Vec<&str> = blocked_secrets.iter().map(|b| b.path.as_str()).collect();
        bail!(
            "vault import aborted (--fail-on-secret): secrets detected in {}",
            paths.join(", ")
        );
    }

    // Collect deduplicated edges (router LoadNext + controlled typed edges + body links)
    let mut planned_edges: BTreeSet<(String, &'static str, String)> = BTreeSet::new();
    let mut edge_ops: Vec<(String, OpPayload)> = Vec::new();
    let mut unresolved_links: BTreeSet<String> = BTreeSet::new();
    let mut ambiguous_links: BTreeSet<String> = BTreeSet::new();

    let mut push_edge = |scope: &str, src: &str, kind: EdgeKind, dst: &str| {
        if src == dst || blocked_keys.contains(src) || blocked_keys.contains(dst) {
            return;
        }
        if planned_edges.insert((src.to_string(), kind.as_str(), dst.to_string())) {
            edge_ops.push((
                scope.to_string(),
                OpPayload::EdgeAdd {
                    src_id: src.to_string(),
                    kind,
                    dst_id: dst.to_string(),
                },
            ));
        }
    };

    for (src, dst) in router_edges {
        push_edge(default_scope, &src, EdgeKind::LoadNext, &dst);
    }

    for note in &notes {
        if blocked_keys.contains(&note.key) {
            continue;
        }
        // 1. Restore exact typed edges from controlled block
        for (kind, raw_dst) in &note.controlled_edges {
            match kind {
                EdgeKind::GovernsAsset | EdgeKind::RoutesSkill => {
                    if store.get_asset(raw_dst)?.is_some() || available_skill_uris.contains(raw_dst) {
                        push_edge(&note.scope_id, &note.key, *kind, raw_dst);
                    } else {
                        warnings.push(format!(
                            "Skipped {} edge from '{}' -> '{}': target asset/skill not present in space",
                            kind.as_str(),
                            note.key,
                            raw_dst
                        ));
                    }
                }
                _ => {
                    if let Some(dst_key) = by_memory_key.get(raw_dst) {
                        push_edge(&note.scope_id, &note.key, *kind, dst_key);
                    } else {
                        unresolved_links.insert(format!("{} -> {}", note.rel_path, raw_dst));
                    }
                }
            }
        }

        // 2. Body wikilinks
        for wl in &note.wikilinks {
            match resolve_link_target(
                wl,
                &note.dir_rel,
                false,
                &by_memory_key,
                &by_rel_no_ext,
                &by_stem,
                &by_alias,
            ) {
                Ok(Some(dst)) => push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst),
                Ok(None) => {
                    unresolved_links.insert(format!("{} -> [[{}]]", note.rel_path, wl));
                }
                Err(amb) => {
                    ambiguous_links.insert(format!("{} -> [[{}]]", note.rel_path, amb));
                }
            }
        }

        // 3. Body relative Markdown links
        for ml in &note.md_links {
            if let Ok(Some(dst)) = resolve_link_target(
                ml,
                &note.dir_rel,
                true,
                &by_memory_key,
                &by_rel_no_ext,
                &by_stem,
                &by_alias,
            ) {
                push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst);
            } else {
                unresolved_links.insert(format!("{} -> ({})", note.rel_path, ml));
            }
        }

        // 4. Embeds: .md note embeds become Related edges; non-.md embeds register in attachments_found
        for emb in &note.embeds {
            let emb_lower = emb.to_ascii_lowercase();
            let looks_like_asset = emb_lower.contains('.') && !emb_lower.ends_with(".md");
            if looks_like_asset {
                let resolved = resolve_relative_posix_path(&note.dir_rel, emb);
                attachments_set.insert(resolved);
            } else if let Ok(Some(dst)) = resolve_link_target(
                emb,
                &note.dir_rel,
                false,
                &by_memory_key,
                &by_rel_no_ext,
                &by_stem,
                &by_alias,
            ) {
                push_edge(&note.scope_id, &note.key, EdgeKind::Related, &dst);
            }
        }
    }

    let edges_created = edge_ops.len();
    ops.extend(edge_ops);

    if !opts.dry_run && !ops.is_empty() {
        store.commit_scoped_ops(actor, ops)?;
    }

    Ok(VaultImportReport {
        ok: true,
        dry_run: opts.dry_run,
        src_dir: src_dir.to_string_lossy().to_string(),
        format: opts.format.as_str().to_string(),
        notes_scanned: notes.len(),
        routers_planned: planned_routers.len(),
        memories_created,
        memories_updated,
        skipped_existing,
        skills_created,
        skills_updated,
        skills_skipped,
        edges_created,
        unresolved_links: unresolved_links.into_iter().collect(),
        ambiguous_links: ambiguous_links.into_iter().collect(),
        attachments_found: attachments_set.into_iter().collect(),
        blocked_secrets,
        masked_secrets,
        warnings,
        items,
    })
}
