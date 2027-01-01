use super::{ImportScopePolicy, ScannedNote, VaultScanResult};
use crate::Store;
use anyhow::Result;
use kernel_core::vault::{
    extract_markdown_signals, first_heading_title, is_synthetic_export_tag,
    parse_controlled_links_block, parse_frontmatter, slugify_vault_key, summarize_body_description,
    FrontmatterValue, VaultExportManifest, VaultExportedSkillEntry, VaultImportFormat,
    VaultImportOptions, VAULT_MANIFEST_FILENAME, VAULT_MAX_MARKDOWN_BYTES,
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

pub(super) fn strip_md_ext(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 3 && bytes[bytes.len() - 3..].eq_ignore_ascii_case(b".md") {
        // ASCII ".md" starts with single-byte '.', so `s.len() - 3` is guaranteed on a UTF-8 char boundary (`S3_02`).
        &s[..s.len() - 3]
    } else {
        s
    }
}

fn is_claude_memory_index(rel: &str) -> bool {
    !rel.contains('/') && strip_md_ext(rel).eq_ignore_ascii_case("memory")
}

struct VaultWalkAcc {
    visited_dirs: HashSet<PathBuf>,
    md_files: Vec<(String, PathBuf)>,
    attachments: BTreeSet<String>,
    warnings: Vec<String>,
}

fn walk_vault_entries(
    canon_root: &Path,
    dir: &Path,
    rel_prefix: &str,
    excludes: &[String],
    acc: &mut VaultWalkAcc,
) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = Vec::new();
    for entry in fs::read_dir(dir)? {
        entries.push(entry?);
    }
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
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
        let Ok(canon) = fs::canonicalize(entry.path()) else {
            acc.warnings.push(format!("Skipped unreadable path: {}", rel));
            continue;
        };
        if !canon.starts_with(canon_root) {
            acc.warnings.push(format!("Skipped symlink escaping vault root: {}", rel));
            continue;
        }
        if canon.is_dir() {
            if !acc.visited_dirs.insert(canon.clone()) {
                acc.warnings.push(format!("Skipped cyclic symlink directory: {}", rel));
                continue;
            }
            walk_vault_entries(canon_root, &canon, &rel, excludes, acc)?;
        } else {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".excalidraw.md") || !lower.ends_with(".md") {
                acc.attachments.insert(rel);
            } else {
                acc.md_files.push((rel, canon));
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
        let Ok(canon_entry) = fs::canonicalize(entry.path()) else {
            warnings.push(format!("Skipped unreadable skill entry: {}", rel_dir));
            continue;
        };
        if !canon_entry.starts_with(canon_root) {
            warnings.push(format!("Skipped symlink escaping vault root: {}", rel_dir));
            continue;
        }
        if canon_entry.is_dir()
            && (canon_entry.join("SKILL.md").is_file() || manifest_skills.contains_key(&name))
        {
            out.push((name, rel_dir, canon_entry));
        }
    }
    Ok(out)
}

fn disambiguate_key(
    base_key: &str,
    rel: &str,
    used_keys: &mut HashSet<String>,
    warnings: &mut Vec<String>,
) -> String {
    if used_keys.insert(base_key.to_string()) {
        return base_key.to_string();
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{}-{}", base_key, n);
        if used_keys.insert(cand.clone()) {
            warnings.push(format!(
                "Key collision for '{}' ({}); disambiguated to '{}'",
                base_key, rel, cand
            ));
            return cand;
        }
        n += 1;
    }
}

fn collect_note_tags(
    fm: &BTreeMap<String, FrontmatterValue>,
    body_tags: Vec<String>,
    format: VaultImportFormat,
    claude_type: Option<&str>,
) -> Vec<String> {
    let mut tags = Vec::new();
    let mut seen = HashSet::new();
    if let Some(v) = fm.get("tags") {
        for raw_tag in v.as_list() {
            let clean = raw_tag.trim().trim_start_matches('#').to_string();
            if !clean.is_empty() && !is_synthetic_export_tag(&clean) && seen.insert(clean.clone()) {
                tags.push(clean);
            }
        }
    }
    for t in body_tags {
        if seen.insert(t.clone()) {
            tags.push(t);
        }
    }
    if format == VaultImportFormat::ClaudeMemory {
        if let Some(ct) = claude_type.filter(|s| !s.is_empty()) {
            let ctag = format!("claude-memory/{}", ct);
            if seen.insert(ctag.clone()) {
                tags.push(ctag);
            }
        }
    }
    tags
}

fn collect_note_aliases(
    fm: &BTreeMap<String, FrontmatterValue>,
    is_vault_export: bool,
    stem: &str,
    title: &str,
    key: &str,
) -> Vec<String> {
    let mut aliases = Vec::new();
    let mut seen = HashSet::new();
    if let Some(v) = fm.get("aliases") {
        for a in v.as_list() {
            let trimmed = a.trim().to_string();
            if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
                aliases.push(trimmed);
            }
        }
    }
    if !is_vault_export && stem != title && stem != key && seen.insert(stem.to_string()) {
        aliases.push(stem.to_string());
    }
    aliases
}

fn build_note_provenance(
    fm: &BTreeMap<String, FrontmatterValue>,
    is_vault_export: bool,
    format: VaultImportFormat,
    rel: &str,
    now: &str,
) -> Value {
    let mut extra_fm = Map::new();
    for (k, v) in fm {
        if !KNOWN_FRONTMATTER_KEYS.contains(&k.as_str()) && k != "related_symbols" {
            extra_fm.insert(k.clone(), v.to_json_value());
        }
    }
    let imported_from = if is_vault_export {
        "exported_vault"
    } else if format == VaultImportFormat::ClaudeMemory {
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
    prov
}

fn fm_scalar_trimmed(fm: &BTreeMap<String, FrontmatterValue>, key: &str) -> Option<String> {
    fm.get(key)
        .and_then(FrontmatterValue::as_scalar)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

struct NoteClassification {
    layer: String,
    status: String,
    is_init: bool,
    claude_type: Option<String>,
    freshness_profile: String,
    scope_id: String,
}

fn resolve_note_classification(
    store: &Store,
    fm: &BTreeMap<String, FrontmatterValue>,
    is_vault_export: bool,
    opts: &VaultImportOptions,
    scope_policy: &ImportScopePolicy,
) -> Result<NoteClassification> {
    let layer = if is_vault_export {
        fm_scalar_trimmed(fm, "layer").unwrap_or_else(|| "detailed".into())
    } else {
        "detailed".into()
    };
    let status = if is_vault_export {
        fm_scalar_trimmed(fm, "status").unwrap_or_else(|| "active".into())
    } else {
        "active".into()
    };
    let is_init = opts.preserve_init
        && fm_scalar_trimmed(fm, "is_init").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let claude_type = fm_scalar_trimmed(fm, "type").map(|s| s.to_ascii_lowercase());
    let freshness_profile = if is_vault_export {
        fm_scalar_trimmed(fm, "freshness_profile").unwrap_or_else(|| opts.freshness.clone())
    } else if opts.format == VaultImportFormat::ClaudeMemory {
        match claude_type.as_deref() {
            Some("project" | "reference") => "workflow".into(),
            _ => "conceptual".into(),
        }
    } else {
        opts.freshness.clone()
    };
    let meta_scope = is_vault_export
        .then(|| fm_scalar_trimmed(fm, "scope_id"))
        .flatten();
    let scope_id = scope_policy.resolve_item_scope(store, meta_scope.as_deref())?;
    Ok(NoteClassification {
        layer,
        status,
        is_init,
        claude_type,
        freshness_profile,
        scope_id,
    })
}

struct NoteParseCtx<'a> {
    store: &'a Store,
    opts: &'a VaultImportOptions,
    effective_prefix: &'a str,
    scope_policy: &'a ImportScopePolicy,
    claude_hints: &'a HashMap<String, String>,
    now: &'a str,
}

fn parse_scanned_note(
    rel: String,
    raw: &str,
    ctx: &NoteParseCtx<'_>,
    used_keys: &mut HashSet<String>,
    warnings: &mut Vec<String>,
) -> Result<ScannedNote> {
    let NoteParseCtx { store, opts, effective_prefix, scope_policy, claude_hints, now } = *ctx;
    let (fm, body_after_fm) = parse_frontmatter(raw);
    let (clean_body, controlled_edges) = parse_controlled_links_block(body_after_fm);
    let signals = extract_markdown_signals(&clean_body);

    let rel_no_ext = strip_md_ext(&rel).to_string();
    let (dir_rel, stem) = match rel_no_ext.rsplit_once('/') {
        Some((d, s)) => (d.to_string(), s.to_string()),
        None => (String::new(), rel_no_ext.clone()),
    };
    let vault_key_opt = fm_scalar_trimmed(&fm, kernel_core::protocol::VAULT_KEY_FIELD);
    let is_vault_export = vault_key_opt.is_some();
    let base_key = vault_key_opt.unwrap_or_else(|| slugify_vault_key(effective_prefix, &rel_no_ext));
    let key = disambiguate_key(&base_key, &rel, used_keys, warnings);
    let cls = resolve_note_classification(store, &fm, is_vault_export, opts, scope_policy)?;

    let title = fm_scalar_trimmed(&fm, "title")
        .or_else(|| fm_scalar_trimmed(&fm, "name"))
        .or_else(|| first_heading_title(&clean_body))
        .unwrap_or_else(|| stem.clone());
    let description = fm_scalar_trimmed(&fm, "description")
        .or_else(|| claude_hints.get(&rel.to_ascii_lowercase()).cloned())
        .unwrap_or_else(|| summarize_body_description(&clean_body, 240));
    let tags = collect_note_tags(&fm, signals.tags, opts.format, cls.claude_type.as_deref());
    let aliases = collect_note_aliases(&fm, is_vault_export, &stem, &title, &key);
    let provenance = build_note_provenance(&fm, is_vault_export, opts.format, &rel, now);

    Ok(ScannedNote {
        rel_path: rel, rel_no_ext, dir_rel, stem, is_vault_export, key, title, description,
        body: clean_body, layer: cls.layer, status: cls.status, is_init: cls.is_init,
        freshness_profile: cls.freshness_profile, scope_id: cls.scope_id,
        pattern_key: fm_scalar_trimmed(&fm, "pattern_key").unwrap_or_default(),
        component: fm_scalar_trimmed(&fm, "component").unwrap_or_default(),
        kind: fm_scalar_trimmed(&fm, "kind").unwrap_or_default(),
        stage: fm_scalar_trimmed(&fm, "stage").unwrap_or_default(),
        actionability: fm_scalar_trimmed(&fm, "actionability").unwrap_or_default(),
        verification_status: fm_scalar_trimmed(&fm, "verification_status")
            .unwrap_or_else(|| "unverified".into()),
        last_confirmed_at: fm_scalar_trimmed(&fm, "last_confirmed_at"),
        tags, aliases,
        related_files: fm.get("related_files").map(FrontmatterValue::as_list).unwrap_or_default(),
        related_symbols: fm.get("related_symbols").map(FrontmatterValue::as_list).unwrap_or_default(),
        provenance, controlled_edges,
        wikilinks: signals.wikilinks, md_links: signals.md_links, embeds: signals.embeds,
    })
}

fn load_manifest_skills(canon_root: &Path) -> (bool, HashMap<String, VaultExportedSkillEntry>) {
    let manifest_path = canon_root.join(VAULT_MANIFEST_FILENAME);
    if !manifest_path.is_file() {
        return (false, HashMap::new());
    }
    let map = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<VaultExportManifest>(&raw).ok())
        .map(|m| m.skills.into_iter().map(|s| (s.slug.clone(), s)).collect())
        .unwrap_or_default();
    (true, map)
}

fn should_skip_scanned_md(
    rel: &str,
    skill_dir_prefixes: &[String],
    has_vault_manifest: bool,
    format: VaultImportFormat,
) -> bool {
    is_excluded_rel(rel, skill_dir_prefixes)
        || (has_vault_manifest
            && (rel.eq_ignore_ascii_case("INDEX.md")
                || rel.starts_with("workstreams/")
                || rel.starts_with("todos/")
                || rel.starts_with("learnings/")
                || rel.starts_with("timeline/")))
        || (format == VaultImportFormat::ClaudeMemory && is_claude_memory_index(rel))
}

pub(super) fn scan_vault_source(
    store: &Store,
    canon_root: &Path,
    opts: &VaultImportOptions,
    effective_prefix: &str,
    scope_policy: &ImportScopePolicy,
    now: &str,
) -> Result<VaultScanResult> {
    let excludes: Vec<String> = opts
        .exclude
        .iter()
        .map(|e| normalize_exclude_prefix(e))
        .filter(|e| !e.is_empty())
        .collect();
    let mut walk = VaultWalkAcc {
        visited_dirs: HashSet::from([canon_root.to_path_buf()]),
        md_files: Vec::new(),
        attachments: BTreeSet::new(),
        warnings: Vec::new(),
    };
    walk_vault_entries(canon_root, canon_root, "", &excludes, &mut walk)?;
    let (md_files, mut attachments_set, mut warnings) =
        (walk.md_files, walk.attachments, walk.warnings);

    let (has_vault_manifest, manifest_skills_by_slug) = load_manifest_skills(canon_root);
    let skill_candidates =
        discover_skill_dirs(canon_root, &excludes, &manifest_skills_by_slug, &mut warnings)?;
    let skill_dir_prefixes: Vec<String> =
        skill_candidates.iter().map(|(_, d, _)| d.clone()).collect();
    attachments_set.retain(|a| !is_excluded_rel(a, &skill_dir_prefixes));

    let mut claude_hints = HashMap::new();
    if opts.format == VaultImportFormat::ClaudeMemory {
        for (rel, path) in &md_files {
            if is_claude_memory_index(rel) {
                claude_hints = parse_claude_memory_index_hints(&fs::read_to_string(path)?);
            }
        }
    }

    let parse_ctx = NoteParseCtx {
        store,
        opts,
        effective_prefix,
        scope_policy,
        claude_hints: &claude_hints,
        now,
    };
    let (mut used_keys, mut notes) = (HashSet::new(), Vec::new());
    for (rel, path) in md_files {
        if should_skip_scanned_md(&rel, &skill_dir_prefixes, has_vault_manifest, opts.format) {
            continue;
        }
        let meta = fs::metadata(&path)?;
        if meta.len() > VAULT_MAX_MARKDOWN_BYTES {
            warnings.push(format!("Skipped oversized Markdown file ({} bytes): {}", meta.len(), rel));
            continue;
        }
        let raw = fs::read_to_string(&path)?;
        notes.push(parse_scanned_note(rel, &raw, &parse_ctx, &mut used_keys, &mut warnings)?);
    }

    Ok(VaultScanResult {
        notes, attachments_set, skill_candidates, manifest_skills_by_slug, warnings,
    })
}
