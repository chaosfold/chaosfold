use super::ExportedSkillMeta;
use kernel_core::models::{AssetRecord, EdgeKind, MemoryRecord};
use kernel_core::vault::{
    edge_kind_label, safe_vault_filename, yaml_single_quote, VaultLinkStyle, VAULT_LINKS_BEGIN,
    VAULT_LINKS_END,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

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

fn push_yaml_list(md: &mut String, field: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    md.push_str(field);
    md.push_str(":\n");
    for item in items {
        md.push_str(&format!("  - {}\n", yaml_single_quote(item)));
    }
}

fn render_memory_frontmatter(mem: &MemoryRecord, space: &str, md: &mut String) {
    md.push_str("---\n");
    for (field, val) in [
        (kernel_core::protocol::VAULT_KEY_FIELD, mem.key.as_str()),
        (kernel_core::protocol::VAULT_ID_FIELD, mem.id.as_str()),
        (kernel_core::protocol::VAULT_SPACE_FIELD, space),
        ("scope_id", mem.scope_id.as_str()),
        ("title", mem.title.as_str()),
    ] {
        md.push_str(&format!("{}: {}\n", field, yaml_single_quote(val)));
    }
    if !mem.description.is_empty() {
        md.push_str(&format!(
            "description: {}\n",
            yaml_single_quote(&mem.description)
        ));
    }
    md.push_str(&format!(
        "layer: {}\nstatus: {}\nis_init: {}\nfreshness_profile: {}\n",
        yaml_single_quote(&mem.layer),
        yaml_single_quote(&mem.status),
        mem.is_init,
        yaml_single_quote(&mem.freshness_profile),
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
    push_yaml_list(md, "aliases", &mem.aliases);
    render_memory_tags(mem, md);
    push_yaml_list(md, "related_files", &mem.related_files);
    push_yaml_list(md, "related_symbols", &mem.related_symbols);
    md.push_str("---\n\n");
}

fn render_memory_tags(mem: &MemoryRecord, md: &mut String) {
    let mut tags: Vec<String> = Vec::new();
    let mut seen_tags: BTreeSet<String> = BTreeSet::new();
    for base in [
        format!("kernel/layer/{}", mem.layer),
        format!("kernel/scope/{}", sanitize_scope_tag(&mem.scope_id)),
    ] {
        seen_tags.insert(base.clone());
        tags.push(base);
    }
    for t in &mem.tags {
        if seen_tags.insert(t.clone()) {
            tags.push(t.clone());
        }
    }
    push_yaml_list(md, "tags", &tags);
}

fn render_memory_graph_links(
    mem: &MemoryRecord,
    has_body: bool,
    link_style: VaultLinkStyle,
    titles_by_key: &HashMap<String, String>,
    md: &mut String,
) -> usize {
    let mut edges_by_kind: HashMap<EdgeKind, BTreeSet<String>> = HashMap::new();
    for e in &mem.edges {
        edges_by_kind
            .entry(e.kind)
            .or_default()
            .insert(e.dst_id.clone());
    }
    if edges_by_kind.is_empty() {
        return 0;
    }
    if has_body {
        md.push('\n');
    }
    md.push_str(VAULT_LINKS_BEGIN);
    md.push_str("\n## Graph Links\n");
    let mut edges_exported = 0usize;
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
    edges_exported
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
    render_memory_frontmatter(mem, space, &mut md);
    let clean_body = mem.body.trim_end_matches(['\r', '\n']);
    if !clean_body.is_empty() {
        md.push_str(clean_body);
        md.push('\n');
    }
    let edges_exported =
        render_memory_graph_links(mem, !clean_body.is_empty(), link_style, titles_by_key, &mut md);
    (md, edges_exported)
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

pub(super) fn render_fallback_skill_markdown(skill: &AssetRecord) -> String {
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

fn render_scope_index_section(
    scope: &str,
    items: &[&MemoryRecord],
    titles_by_key: &HashMap<String, String>,
    link_style: VaultLinkStyle,
    linked_from_index: &mut BTreeSet<String>,
    md: &mut String,
) {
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
            let c_link = format_memory_link(&child_key, titles_by_key, link_style, "./memories/");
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

pub(super) fn render_index_markdown(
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
        render_scope_index_section(
            scope,
            items,
            titles_by_key,
            link_style,
            &mut linked_from_index,
            &mut md,
        );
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
