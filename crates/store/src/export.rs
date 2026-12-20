use crate::Store;
use anyhow::Result;
use chrono::Utc;
use kernel_core::models::{AssetRecord, EdgeKind, MemoryRecord};
use kernel_core::scope::ScopeFilter;
use kernel_core::skill_bundle::{
    derive_skill_cache_slug, extract_inline_skill_files, should_set_executable,
};
use kernel_core::vault::{
    edge_kind_label, safe_vault_filename, yaml_single_quote, VaultExportManifest,
    VaultExportOptions, VaultExportReport, VaultExportedSkillEntry, VaultLinkStyle,
    VAULT_LINKS_BEGIN, VAULT_LINKS_END, VAULT_MANIFEST_FILENAME,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Component, Path};

const ORDERED_EDGE_KINDS: [EdgeKind; 7] = [
    EdgeKind::LoadNext,
    EdgeKind::Related,
    EdgeKind::Supersedes,
    EdgeKind::Abstracts,
    EdgeKind::SubsumedBy,
    EdgeKind::GovernsAsset,
    EdgeKind::RoutesSkill,
];

fn sanitize_scope_tag(scope_id: &str) -> String {
    let cleaned = scope_id
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/') {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if cleaned.is_empty() {
        "personal".to_string()
    } else {
        cleaned
    }
}

fn format_memory_link(
    target_key: &str,
    titles_by_key: &HashMap<String, String>,
    link_style: VaultLinkStyle,
    rel_prefix: &str,
) -> String {
    let safe = safe_vault_filename(target_key);
    let title = titles_by_key
        .get(target_key)
        .map(String::as_str)
        .unwrap_or(target_key);
    match link_style {
        VaultLinkStyle::Markdown => {
            let escaped = title.replace('[', "\\[").replace(']', "\\]");
            format!("[{}]({}{}.md)", escaped, rel_prefix, safe)
        }
        VaultLinkStyle::Wikilink => {
            let escaped = title.replace('|', " ");
            format!("[[{}|{}]]", safe, escaped)
        }
    }
}

/// Render a single `MemoryRecord` into lossless Obsidian/Agent-compatible Markdown.
/// Returns `(rendered_markdown, exported_edges_count)`.
pub fn render_memory_markdown(
    mem: &MemoryRecord,
    space: &str,
    link_style: VaultLinkStyle,
    titles_by_key: &HashMap<String, String>,
) -> (String, usize) {
    let mut md = String::new();
    md.push_str("---\n");
    md.push_str(&format!(
        "{}: {}\n",
        kernel_core::protocol::VAULT_KEY_FIELD,
        yaml_single_quote(&mem.key)
    ));
    md.push_str(&format!(
        "{}: {}\n",
        kernel_core::protocol::VAULT_ID_FIELD,
        yaml_single_quote(&mem.id)
    ));
    md.push_str(&format!(
        "{}: {}\n",
        kernel_core::protocol::VAULT_SPACE_FIELD,
        yaml_single_quote(space)
    ));
    md.push_str(&format!("scope_id: {}\n", yaml_single_quote(&mem.scope_id)));
    md.push_str(&format!("title: {}\n", yaml_single_quote(&mem.title)));
    if !mem.description.is_empty() {
        md.push_str(&format!(
            "description: {}\n",
            yaml_single_quote(&mem.description)
        ));
    }
    md.push_str(&format!("layer: {}\n", yaml_single_quote(&mem.layer)));
    md.push_str(&format!("status: {}\n", yaml_single_quote(&mem.status)));
    md.push_str(&format!("is_init: {}\n", mem.is_init));
    md.push_str(&format!(
        "freshness_profile: {}\n",
        yaml_single_quote(&mem.freshness_profile)
    ));
    if !mem.verification_status.is_empty() {
        md.push_str(&format!(
            "verification_status: {}\n",
            yaml_single_quote(&mem.verification_status)
        ));
    }
    md.push_str(&format!(
        "last_updated_at: {}\n",
        yaml_single_quote(&mem.last_updated_at)
    ));
    if let Some(confirmed) = mem.last_confirmed_at.as_deref().filter(|s| !s.is_empty()) {
        md.push_str(&format!(
            "last_confirmed_at: {}\n",
            yaml_single_quote(confirmed)
        ));
    }
    for (field, val) in [
        ("pattern_key", &mem.pattern_key),
        ("component", &mem.component),
        ("kind", &mem.kind),
        ("stage", &mem.stage),
        ("actionability", &mem.actionability),
    ] {
        if !val.is_empty() {
            md.push_str(&format!("{}: {}\n", field, yaml_single_quote(val)));
        }
    }
    if !mem.aliases.is_empty() {
        md.push_str("aliases:\n");
        for a in &mem.aliases {
            md.push_str(&format!("  - {}\n", yaml_single_quote(a)));
        }
    }

    let mut tags: Vec<String> = Vec::new();
    let mut seen_tags: BTreeSet<String> = BTreeSet::new();
    let layer_tag = format!("kernel/layer/{}", mem.layer);
    seen_tags.insert(layer_tag.clone());
    tags.push(layer_tag);
    let scope_tag = format!("kernel/scope/{}", sanitize_scope_tag(&mem.scope_id));
    seen_tags.insert(scope_tag.clone());
    tags.push(scope_tag);
    for t in &mem.tags {
        if seen_tags.insert(t.clone()) {
            tags.push(t.clone());
        }
    }
    md.push_str("tags:\n");
    for t in &tags {
        md.push_str(&format!("  - {}\n", yaml_single_quote(t)));
    }

    if !mem.related_files.is_empty() {
        md.push_str("related_files:\n");
        for rf in &mem.related_files {
            md.push_str(&format!("  - {}\n", yaml_single_quote(rf)));
        }
    }
    if !mem.related_symbols.is_empty() {
        md.push_str("related_symbols:\n");
        for sym in &mem.related_symbols {
            md.push_str(&format!("  - {}\n", yaml_single_quote(sym)));
        }
    }
    md.push_str("---\n\n");

    let clean_body = mem.body.trim_end_matches(['\r', '\n']);
    if !clean_body.is_empty() {
        md.push_str(clean_body);
        md.push('\n');
    }

    let mut edges_by_kind: HashMap<EdgeKind, BTreeSet<String>> = HashMap::new();
    for e in &mem.edges {
        edges_by_kind
            .entry(e.kind)
            .or_default()
            .insert(e.dst_id.clone());
    }
    let mut edges_exported = 0usize;
    if !edges_by_kind.is_empty() {
        if !clean_body.is_empty() {
            md.push('\n');
        }
        md.push_str(VAULT_LINKS_BEGIN);
        md.push_str("\n## Graph Links\n");
        for kind in ORDERED_EDGE_KINDS {
            let Some(targets) = edges_by_kind.get(&kind) else {
                continue;
            };
            let label = edge_kind_label(kind);
            let rendered_targets: Vec<String> = targets
                .iter()
                .map(|dst| {
                    edges_exported += 1;
                    match kind {
                        EdgeKind::GovernsAsset | EdgeKind::RoutesSkill => format!("`{}`", dst),
                        _ => format_memory_link(dst, titles_by_key, link_style, "./"),
                    }
                })
                .collect();
            md.push_str(&format!("- **{}**: {}\n", label, rendered_targets.join(", ")));
        }
        md.push_str(VAULT_LINKS_END);
        md.push('\n');
    }

    (md, edges_exported)
}

#[derive(Debug, Clone)]
struct ExportedSkillMeta {
    uri: String,
    title: String,
    description: String,
    version: String,
    file_count: usize,
    entry_rel: String,
}

fn resolve_unique_skill_export_slug(uri: &str, id: &str, used: &mut BTreeSet<String>) -> String {
    let base = derive_skill_cache_slug(uri, id);
    if used.insert(base.clone()) {
        return base;
    }
    let short = &blake3::hash(uri.as_bytes()).to_hex()[..8];
    let candidate = format!("{}-{}", base, short);
    used.insert(candidate.clone());
    candidate
}

fn format_skill_link(entry_rel: &str, title: &str, link_style: VaultLinkStyle) -> String {
    match link_style {
        VaultLinkStyle::Markdown => {
            let escaped = title.replace('[', "\\[").replace(']', "\\]");
            format!("[{}](./{})", escaped, entry_rel)
        }
        VaultLinkStyle::Wikilink => {
            let escaped = title.replace('|', " ");
            let stem = entry_rel.strip_suffix(".md").unwrap_or(entry_rel);
            format!("[[{}|{}]]", stem, escaped)
        }
    }
}

fn render_fallback_skill_markdown(skill: &AssetRecord) -> String {
    let desc = if !skill.description.trim().is_empty() {
        skill.description.as_str()
    } else {
        skill.descriptor.when_to_use.as_str()
    };
    let mut md = format!(
        "---\nname: {}\n{}: {}\nscope_id: {}\nversion: {}\n",
        yaml_single_quote(&skill.title),
        kernel_core::protocol::VAULT_URI_FIELD,
        yaml_single_quote(&skill.uri),
        yaml_single_quote(&skill.scope_id),
        yaml_single_quote(&skill.current_version),
    );
    if !desc.is_empty() {
        md.push_str(&format!("description: {}\n", yaml_single_quote(desc)));
    }
    if !skill.source_url.is_empty() {
        md.push_str(&format!(
            "source_url: {}\n",
            yaml_single_quote(&skill.source_url)
        ));
    }
    md.push_str(&format!("---\n\n# {}\n", skill.title));
    if !desc.is_empty() {
        md.push_str(&format!("\n{}\n", desc));
    }
    if !skill.source_url.is_empty() {
        md.push_str(&format!("\n- **Source**: `{}`\n", skill.source_url));
    }
    md
}

fn render_index_markdown(
    memories: &[MemoryRecord],
    skills: &[ExportedSkillMeta],
    titles_by_key: &HashMap<String, String>,
    space: &str,
    link_style: VaultLinkStyle,
) -> String {
    let mut md = String::new();
    md.push_str(&format!("# Memory Graph Index ({})\n\n", space));
    md.push_str(
        "> Portable zero-lock-in export: readable directly by Obsidian (Graph View + Properties) and any coding agent via relative file paths.\n\n",
    );

    let mut by_scope: BTreeMap<String, Vec<&MemoryRecord>> = BTreeMap::new();
    for m in memories {
        by_scope.entry(m.scope_id.clone()).or_default().push(m);
    }

    let mut linked_from_index: BTreeSet<String> = BTreeSet::new();
    for (scope, items) in &by_scope {
        md.push_str(&format!("## Scope: `{}`\n\n", scope));
        let mut roots: Vec<&MemoryRecord> = items
            .iter()
            .copied()
            .filter(|m| m.is_init || m.layer == "abstract")
            .collect();
        roots.sort_by(|a, b| b.is_init.cmp(&a.is_init).then_with(|| a.key.cmp(&b.key)));

        for root in &roots {
            linked_from_index.insert(root.key.clone());
            let link = format_memory_link(&root.key, titles_by_key, link_style, "./memories/");
            let badge = if root.is_init { " `[init]`" } else { "" };
            if root.description.is_empty() {
                md.push_str(&format!("- {}{}\n", link, badge));
            } else {
                md.push_str(&format!("- {}{} — {}\n", link, badge, root.description));
            }
            let mut children: Vec<String> = root
                .edges
                .iter()
                .filter(|e| e.kind == EdgeKind::LoadNext)
                .map(|e| e.dst_id.clone())
                .collect();
            children.sort();
            children.dedup();
            for child_key in children {
                linked_from_index.insert(child_key.clone());
                let c_link =
                    format_memory_link(&child_key, titles_by_key, link_style, "./memories/");
                md.push_str(&format!("  - {}\n", c_link));
            }
        }

        let mut remaining: Vec<&MemoryRecord> = items
            .iter()
            .copied()
            .filter(|m| !linked_from_index.contains(&m.key))
            .collect();
        remaining.sort_by(|a, b| a.key.cmp(&b.key));
        if !remaining.is_empty() {
            md.push_str("\n### Other Notes\n");
            for m in remaining {
                let link = format_memory_link(&m.key, titles_by_key, link_style, "./memories/");
                md.push_str(&format!("- {}\n", link));
            }
        }
        md.push('\n');
    }

    if !skills.is_empty() {
        md.push_str("## Skills\n\n");
        for sk in skills {
            let link = format_skill_link(&sk.entry_rel, &sk.title, link_style);
            let meta = format!("`{}` · {} · {} file(s)", sk.uri, sk.version, sk.file_count);
            if sk.description.is_empty() {
                md.push_str(&format!("- {} ({})\n", link, meta));
            } else {
                md.push_str(&format!("- {} ({}) — {}\n", link, meta, sk.description));
            }
        }
        md.push('\n');
    }

    md
}

fn is_safe_manifest_rel_path(rel: &str) -> bool {
    let p = Path::new(rel);
    if p.is_absolute()
        || rel.is_empty()
        || rel.contains('\0')
        || rel.contains('\\')
        || rel.starts_with(".obsidian")
    {
        return false;
    }
    p.components()
        .all(|c| matches!(c, Component::Normal(_)))
}

fn safe_export_segment(raw: &str, fallback: &str) -> String {
    let cleaned: String = safe_vault_filename(raw)
        .replace('\0', "_")
        .trim()
        .to_string();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_string()
    } else {
        cleaned
    }
}

fn allocate_unique_vault_rel(
    prefix: &str,
    safe_stem: &str,
    ext: &str,
    identity: &str,
    written: &BTreeSet<String>,
) -> String {
    let base = format!("{}{}{}", prefix, safe_stem, ext);
    if !written.contains(&base) {
        return base;
    }
    let h = blake3::hash(identity.as_bytes()).to_hex();
    format!("{}{}-{}{}", prefix, safe_stem, &h[..8], ext)
}

fn write_managed_file(
    out_dir: &Path,
    rel_posix: &str,
    content: &str,
    written: &mut BTreeSet<String>,
) -> Result<()> {
    if !is_safe_manifest_rel_path(rel_posix) {
        anyhow::bail!("unsafe vault export path '{}'", rel_posix);
    }
    let full = out_dir.join(rel_posix);
    fs::create_dir_all(full.parent().expect("managed file has parent dir"))?;
    fs::write(&full, content)?;
    written.insert(rel_posix.to_string());
    Ok(())
}

/// Export the Control Plane into a portable Obsidian & Agent-friendly Markdown Vault.
pub fn export_vault(
    store: &Store,
    out_dir: &Path,
    opts: &VaultExportOptions,
) -> Result<VaultExportReport> {
    fs::create_dir_all(out_dir.join("memories"))?;

    let scope_norm = opts.scope.trim();
    let scope_filter = if scope_norm.is_empty() || scope_norm.eq_ignore_ascii_case("all") {
        ScopeFilter::All
    } else {
        ScopeFilter::Exact {
            scope_id: scope_norm.to_string(),
        }
    };

    let all_memories = store.list_memories(true)?;
    let titles_by_key: HashMap<String, String> = all_memories
        .iter()
        .map(|m| (m.key.clone(), m.title.clone()))
        .collect();

    let mut memories: Vec<MemoryRecord> = all_memories
        .into_iter()
        .filter(|m| opts.include_archived || m.status == "active")
        .filter(|m| scope_filter.matches(&m.scope_id))
        .collect();
    memories.sort_by(|a, b| a.key.cmp(&b.key));

    let mut written: BTreeSet<String> = BTreeSet::new();
    let mut edges_exported = 0usize;

    for mem in &memories {
        let (md, edge_cnt) =
            render_memory_markdown(mem, &opts.space, opts.link_style, &titles_by_key);
        edges_exported += edge_cnt;
        let rel = allocate_unique_vault_rel(
            "memories/",
            &safe_vault_filename(&mem.key),
            ".md",
            &format!("{}:{}", mem.key, mem.id),
            &written,
        );
        write_managed_file(out_dir, &rel, &md, &mut written)?;
    }

    let mut skills_exported = 0usize;
    let mut exported_skills: Vec<ExportedSkillMeta> = Vec::new();
    let mut manifest_skills: Vec<VaultExportedSkillEntry> = Vec::new();
    let mut workstreams_exported = 0usize;
    let mut todos_exported = 0usize;
    let mut learnings_exported = 0usize;
    let mut timeline_exported = 0usize;

    if !opts.memories_only {
        let mut skills = store.list_all_assets_of_kind_in_scope(
            "skill",
            &scope_filter,
            opts.include_archived,
        )?;
        skills.sort_by(|a, b| a.uri.cmp(&b.uri));
        let mut used_skill_slugs: BTreeSet<String> = BTreeSet::new();
        for skill in &skills {
            let slug = resolve_unique_skill_export_slug(&skill.uri, &skill.id, &mut used_skill_slugs);
            let desc = if !skill.description.trim().is_empty() {
                skill.description.trim().to_string()
            } else {
                skill.descriptor.when_to_use.trim().to_string()
            };
            let (entry_rel, file_count) =
                if let Some(files) = extract_inline_skill_files(&skill.schema) {
                    for (file_rel, content) in &files {
                        let rel = format!("skills/{}/{}", slug, file_rel);
                        write_managed_file(out_dir, &rel, content, &mut written)?;
                        #[cfg(unix)]
                        if should_set_executable(file_rel, content) {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = fs::set_permissions(
                                out_dir.join(&rel),
                                fs::Permissions::from_mode(0o755),
                            );
                        }
                    }
                    let entry_file = if files.contains_key("SKILL.md") {
                        "SKILL.md"
                    } else {
                        files.keys().next().expect("non-empty skill bundle").as_str()
                    };
                    (format!("skills/{}/{}", slug, entry_file), files.len())
                } else {
                    let rel = format!("skills/{}/SKILL.md", slug);
                    let fallback_md = render_fallback_skill_markdown(skill);
                    write_managed_file(out_dir, &rel, &fallback_md, &mut written)?;
                    (rel, 1)
                };
            exported_skills.push(ExportedSkillMeta {
                uri: skill.uri.clone(),
                title: skill.title.clone(),
                description: desc.clone(),
                version: skill.current_version.clone(),
                file_count,
                entry_rel,
            });
            manifest_skills.push(VaultExportedSkillEntry {
                slug,
                uri: skill.uri.clone(),
                scope_id: skill.scope_id.clone(),
                title: skill.title.clone(),
                description: desc,
                when_to_use: skill.descriptor.when_to_use.clone(),
                current_version: skill.current_version.clone(),
                verification_status: skill.verification_status.clone(),
            });
            skills_exported += 1;
        }
    }

    let index_md = render_index_markdown(
        &memories,
        &exported_skills,
        &titles_by_key,
        &opts.space,
        opts.link_style,
    );
    write_managed_file(out_dir, "INDEX.md", &index_md, &mut written)?;

    if !opts.memories_only {
        for ws in store.list_workstreams(None, &scope_filter)? {
            workstreams_exported += 1;
            let refs = store.list_workstream_refs(&ws.id)?;
            let mut ws_md = format!(
                "---\nslug: {}\ntitle: {}\nscope_id: {}\nstatus: {}\nupdated_at: {}\n---\n\n# {}\n\n## Goal\n{}\n\n",
                yaml_single_quote(&ws.slug),
                yaml_single_quote(&ws.title),
                yaml_single_quote(&ws.scope_id),
                yaml_single_quote(&ws.status),
                yaml_single_quote(&ws.updated_at),
                ws.title,
                ws.goal,
            );
            if !ws.cautions.is_empty() {
                ws_md.push_str("## Cautions\n");
                for c in &ws.cautions {
                    ws_md.push_str(&format!("- {}\n", c));
                }
                ws_md.push('\n');
            }
            ws_md.push_str(&format!("## Current State\n{}\n", ws.current_state));
            let base_slug = safe_export_segment(&ws.slug, &ws.id);
            let ws_rel = allocate_unique_vault_rel(
                "workstreams/",
                &base_slug,
                "/workstream.md",
                &format!("{}:{}", ws.slug, ws.id),
                &written,
            );
            let ws_dir_seg = ws_rel
                .strip_prefix("workstreams/")
                .and_then(|s| s.strip_suffix("/workstream.md"))
                .unwrap_or(&base_slug);
            if !refs.is_empty() {
                ws_md.push_str("\n## References\n");
                let ref_prefix = format!("workstreams/{}/references/", ws_dir_seg);
                for rf in &refs {
                    let safe_ref = safe_export_segment(&rf.name, &rf.id);
                    let ref_rel = allocate_unique_vault_rel(
                        &ref_prefix,
                        &safe_ref,
                        "",
                        &format!("{}:{}", rf.id, rf.name),
                        &written,
                    );
                    let ref_file = ref_rel.strip_prefix(&ref_prefix).unwrap_or(&safe_ref);
                    ws_md.push_str(&format!("- [{}](./references/{})\n", rf.name, ref_file));
                    write_managed_file(out_dir, &ref_rel, &rf.content_md, &mut written)?;
                }
            }
            write_managed_file(out_dir, &ws_rel, &ws_md, &mut written)?;
        }

        let todos = store.list_all_todos_in_scope(&scope_filter)?;
        todos_exported = todos.len();
        if !todos.is_empty() {
            let mut md = String::from("# Todos\n\n");
            for t in todos {
                let box_ch = if t.status == "done" { "x" } else { " " };
                let due = t
                    .due_at
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!(" 📅 {}", d))
                    .unwrap_or_default();
                md.push_str(&format!(
                    "- [{}] **[P{}][{}]** {}{} (`{}`)\n",
                    box_ch, t.priority, t.status, t.title, due, t.id
                ));
            }
            write_managed_file(out_dir, "todos/todos.md", &md, &mut written)?;
        }

        let filtered_learnings = store.list_all_learnings_in_scope(&scope_filter)?;
        learnings_exported = filtered_learnings.len();
        if !filtered_learnings.is_empty() {
            let mut md = String::from("# Learnings\n\n");
            for l in filtered_learnings {
                md.push_str(&format!(
                    "## {} ({})\n- Status: {}\n- Summary: {}\n- Details: {}\n\n",
                    l.external_dl_id.as_deref().unwrap_or(&l.id),
                    l.timestamp,
                    l.status,
                    l.summary,
                    l.details
                ));
            }
            write_managed_file(out_dir, "learnings/all-learnings.md", &md, &mut written)?;
        }

        let events = store.list_all_timeline_in_scope(&scope_filter)?;
        timeline_exported = events.len();
        if !events.is_empty() {
            let mut md = String::from("# Timeline\n\n");
            for ev in events {
                md.push_str(&format!(
                    "- `{}` **[{}]** {}\n",
                    ev.timestamp, ev.kind, ev.summary
                ));
            }
            write_managed_file(out_dir, "timeline/timeline.md", &md, &mut written)?;
        }
    }

    let manifest_path = out_dir.join(VAULT_MANIFEST_FILENAME);
    let mut files_removed = 0usize;
    if opts.clean {
        if let Ok(raw) = fs::read_to_string(&manifest_path) {
            if let Ok(prev) = serde_json::from_str::<VaultExportManifest>(&raw) {
                for old_rel in prev.files {
                    if !written.contains(&old_rel) && is_safe_manifest_rel_path(&old_rel) {
                        let target = out_dir.join(&old_rel);
                        if target.is_file() && fs::remove_file(&target).is_ok() {
                            files_removed += 1;
                        }
                    }
                }
            }
        }
    }

    let manifest = VaultExportManifest {
        format_version: 1,
        space: opts.space.clone(),
        exported_at: Utc::now().to_rfc3339(),
        link_style: opts.link_style.as_str().to_string(),
        files: written.iter().cloned().collect(),
        skills: manifest_skills,
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    fs::write(&manifest_path, manifest_json)?;

    Ok(VaultExportReport {
        ok: true,
        out_dir: out_dir.to_string_lossy().to_string(),
        space: opts.space.clone(),
        link_style: opts.link_style.as_str().to_string(),
        memories_exported: memories.len(),
        edges_exported,
        skills_exported,
        workstreams_exported,
        todos_exported,
        learnings_exported,
        timeline_exported,
        files_written: written.len(),
        files_removed,
    })
}

/// Export the entire Control Plane into clean, human-readable Markdown files for zero lock-in backup.
/// Preserves legacy `export_markdown` file count & layout while emitting lossless Obsidian/Agent memory frontmatter & edges.
pub fn export_markdown(store: &Store, out_dir: &Path) -> Result<usize> {
    for sub in ["memories", "workstreams", "todos", "learnings", "timeline"] {
        fs::create_dir_all(out_dir.join(sub))?;
    }

    let mut written_paths: BTreeSet<String> = BTreeSet::new();

    let mut all_memories = store.list_memories(true)?;
    all_memories.sort_by(|a, b| a.key.cmp(&b.key));
    let titles_by_key: HashMap<String, String> = all_memories
        .iter()
        .map(|m| (m.key.clone(), m.title.clone()))
        .collect();

    // 1. Memories
    for mem in &all_memories {
        let (md, _) = render_memory_markdown(
            mem,
            kernel_core::branding::DEFAULT_SPACE_ID,
            VaultLinkStyle::Markdown,
            &titles_by_key,
        );
        let rel = allocate_unique_vault_rel(
            "memories/",
            &safe_vault_filename(&mem.key),
            ".md",
            &format!("{}:{}", mem.key, mem.id),
            &written_paths,
        );
        write_managed_file(out_dir, &rel, &md, &mut written_paths)?;
    }

    // 2. Workstreams
    for ws in store.list_workstreams(None, &ScopeFilter::All)? {
        let base_slug = safe_export_segment(&ws.slug, &ws.id);
        let ws_rel = allocate_unique_vault_rel(
            "workstreams/",
            &base_slug,
            "/workstream.md",
            &format!("{}:{}", ws.slug, ws.id),
            &written_paths,
        );
        let ws_dir_seg = ws_rel
            .strip_prefix("workstreams/")
            .and_then(|s| s.strip_suffix("/workstream.md"))
            .unwrap_or(&base_slug);
        let md = format!(
            "---\nslug: {}\ntitle: {}\nstatus: {}\nupdated_at: {}\n---\n\n# {}\n\n## Goal\n{}\n\n## Current State\n{}\n",
            yaml_single_quote(&ws.slug),
            yaml_single_quote(&ws.title),
            yaml_single_quote(&ws.status),
            yaml_single_quote(&ws.updated_at),
            ws.title,
            ws.goal,
            ws.current_state
        );
        write_managed_file(out_dir, &ws_rel, &md, &mut written_paths)?;
        let ref_prefix = format!("workstreams/{}/references/", ws_dir_seg);
        for rf in store.list_workstream_refs(&ws.id)? {
            let safe_ref = safe_export_segment(&rf.name, &rf.id);
            let ref_rel = allocate_unique_vault_rel(
                &ref_prefix,
                &safe_ref,
                "",
                &format!("{}:{}", rf.id, rf.name),
                &written_paths,
            );
            write_managed_file(out_dir, &ref_rel, &rf.content_md, &mut written_paths)?;
        }
    }

    // 3. Todos
    let todos = store.list_all_todos_in_scope(&ScopeFilter::All)?;
    if !todos.is_empty() {
        let mut md = String::from("# Todos\n\n");
        for t in todos {
            let box_ch = if t.status == "done" { "x" } else { " " };
            md.push_str(&format!(
                "- [{}] **[P{}][{}]** {} (`{}`)\n",
                box_ch, t.priority, t.status, t.title, t.id
            ));
        }
        write_managed_file(out_dir, "todos/todos.md", &md, &mut written_paths)?;
    }

    // 4. Learnings
    let learnings = store.list_all_learnings_in_scope(&ScopeFilter::All)?;
    if !learnings.is_empty() {
        let mut md = String::from("# Learnings\n\n");
        for l in learnings {
            md.push_str(&format!(
                "## {} ({})\n- Status: {}\n- Summary: {}\n- Details: {}\n\n",
                l.external_dl_id.as_deref().unwrap_or(&l.id),
                l.timestamp,
                l.status,
                l.summary,
                l.details
            ));
        }
        write_managed_file(out_dir, "learnings/all-learnings.md", &md, &mut written_paths)?;
    }

    // 5. Timeline
    let events = store.list_all_timeline_in_scope(&ScopeFilter::All)?;
    if !events.is_empty() {
        let mut md = String::from("# Timeline\n\n");
        for ev in events {
            md.push_str(&format!(
                "- `{}` **[{}]** {}\n",
                ev.timestamp, ev.kind, ev.summary
            ));
        }
        write_managed_file(out_dir, "timeline/timeline.md", &md, &mut written_paths)?;
    }

    Ok(written_paths.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_export_guards_reject_traversal_and_sanitize_segments() {
        let dir = tempfile::tempdir().unwrap();
        let mut written = BTreeSet::new();
        assert!(write_managed_file(dir.path(), "../escape.md", "x", &mut written).is_err());
        assert!(write_managed_file(dir.path(), "/abs/escape.md", "x", &mut written).is_err());
        assert!(write_managed_file(dir.path(), "a\\b.md", "x", &mut written).is_err());
        assert!(write_managed_file(dir.path(), "ok/safe.md", "ok", &mut written).is_ok());
        assert!(dir.path().join("ok/safe.md").is_file());
        assert_eq!(safe_export_segment("..", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment(".", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment("  ", "ws_fb"), "ws_fb");
        assert_eq!(safe_export_segment("../evil/ref.md", "ref_fb"), ".._evil_ref.md");
    }
}
