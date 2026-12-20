use crate::models::EdgeKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};

pub use crate::protocol::{VAULT_LINKS_BEGIN, VAULT_LINKS_END, VAULT_MANIFEST_FILENAME};
pub const VAULT_MAX_MARKDOWN_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VaultLinkStyle {
    #[default]
    Markdown,
    Wikilink,
}

impl VaultLinkStyle {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Wikilink => "wikilink",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "markdown" | "md" => Some(Self::Markdown),
            "wikilink" | "wikilinks" | "obsidian" => Some(Self::Wikilink),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum VaultImportFormat {
    #[default]
    Obsidian,
    ClaudeMemory,
}

impl VaultImportFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::ClaudeMemory => "claude-memory",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "obsidian" | "markdown" => Some(Self::Obsidian),
            "claude-memory" | "claude_memory" | "claude" => Some(Self::ClaudeMemory),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VaultFolderRouterMode {
    #[default]
    Auto,
    Flat,
}

impl VaultFolderRouterMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "flat" => Some(Self::Flat),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum VaultConflictPolicy {
    #[default]
    Skip,
    Overwrite,
}

impl VaultConflictPolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "skip" => Some(Self::Skip),
            "overwrite" | "update" => Some(Self::Overwrite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultExportOptions {
    #[serde(default = "default_export_scope")]
    pub scope: String,
    #[serde(default)]
    pub link_style: VaultLinkStyle,
    #[serde(default)]
    pub memories_only: bool,
    #[serde(default)]
    pub include_archived: bool,
    #[serde(default)]
    pub clean: bool,
    #[serde(default = "default_space_name")]
    pub space: String,
}

fn default_export_scope() -> String {
    "all".to_string()
}

fn default_space_name() -> String {
    crate::branding::DEFAULT_SPACE_ID.to_string()
}

impl Default for VaultExportOptions {
    fn default() -> Self {
        Self {
            scope: default_export_scope(),
            link_style: VaultLinkStyle::Markdown,
            memories_only: false,
            include_archived: false,
            clean: false,
            space: default_space_name(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultExportedSkillEntry {
    pub slug: String,
    pub uri: String,
    pub scope_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub when_to_use: String,
    #[serde(default)]
    pub current_version: String,
    #[serde(default)]
    pub verification_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultExportManifest {
    pub format_version: u32,
    pub space: String,
    pub exported_at: String,
    pub link_style: String,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<VaultExportedSkillEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultExportReport {
    pub ok: bool,
    pub out_dir: String,
    pub space: String,
    pub link_style: String,
    pub memories_exported: usize,
    pub edges_exported: usize,
    #[serde(default)]
    pub skills_exported: usize,
    pub workstreams_exported: usize,
    pub todos_exported: usize,
    pub learnings_exported: usize,
    pub timeline_exported: usize,
    pub files_written: usize,
    pub files_removed: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VaultImportOptions {
    #[serde(default)]
    pub format: VaultImportFormat,
    #[serde(default)]
    pub scope_id: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub key_prefix: Option<String>,
    #[serde(default)]
    pub folder_routers: VaultFolderRouterMode,
    #[serde(default = "default_import_freshness")]
    pub freshness: String,
    #[serde(default)]
    pub on_conflict: VaultConflictPolicy,
    #[serde(default)]
    pub preserve_init: bool,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub fail_on_secret: bool,
    #[serde(default)]
    pub dry_run: bool,
}

fn default_import_freshness() -> String {
    "conceptual".to_string()
}

impl Default for VaultImportOptions {
    fn default() -> Self {
        Self {
            format: VaultImportFormat::Obsidian,
            scope_id: None,
            parent: None,
            key_prefix: None,
            folder_routers: VaultFolderRouterMode::Auto,
            freshness: default_import_freshness(),
            on_conflict: VaultConflictPolicy::Skip,
            preserve_init: false,
            exclude: Vec::new(),
            fail_on_secret: false,
            dry_run: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultSecretFinding {
    pub path: String,
    pub key: String,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultImportItemSummary {
    pub key: String,
    pub title: String,
    pub layer: String,
    pub scope_id: String,
    pub action: String,
    pub source_rel_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VaultImportReport {
    pub ok: bool,
    pub dry_run: bool,
    pub src_dir: String,
    pub format: String,
    pub notes_scanned: usize,
    pub routers_planned: usize,
    pub memories_created: usize,
    pub memories_updated: usize,
    pub skipped_existing: usize,
    #[serde(default)]
    pub skills_created: usize,
    #[serde(default)]
    pub skills_updated: usize,
    #[serde(default)]
    pub skills_skipped: usize,
    pub edges_created: usize,
    pub unresolved_links: Vec<String>,
    pub ambiguous_links: Vec<String>,
    pub attachments_found: Vec<String>,
    pub blocked_secrets: Vec<VaultSecretFinding>,
    pub masked_secrets: usize,
    pub warnings: Vec<String>,
    pub items: Vec<VaultImportItemSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrontmatterValue {
    Scalar(String),
    List(Vec<String>),
}

impl FrontmatterValue {
    pub fn as_scalar(&self) -> Option<&str> {
        match self {
            Self::Scalar(s) => Some(s.as_str()),
            Self::List(_) => None,
        }
    }

    pub fn as_list(&self) -> Vec<String> {
        match self {
            Self::List(items) => items.clone(),
            Self::Scalar(s) => s
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(ToString::to_string)
                .collect(),
        }
    }

    pub fn to_json_value(&self) -> Value {
        match self {
            Self::Scalar(s) => Value::String(s.clone()),
            Self::List(items) => Value::Array(items.iter().cloned().map(Value::String).collect()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarkdownSignals {
    pub wikilinks: Vec<String>,
    pub md_links: Vec<String>,
    pub embeds: Vec<String>,
    pub tags: Vec<String>,
}

/// Convert a memory key into a cross-platform filename stem (without `.md`).
pub fn safe_vault_filename(key: &str) -> String {
    key.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '?' | '*' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

/// Format a YAML single-quoted scalar safely on one line.
pub fn yaml_single_quote(s: &str) -> String {
    let flat = s.replace('\r', " ").replace('\n', " ");
    format!("'{}'", flat.replace('\'', "''"))
}

/// Check whether a tag is a synthetic Chaosfold export grouping tag.
pub fn is_synthetic_export_tag(tag: &str) -> bool {
    let lower = tag.trim().trim_start_matches('#').to_ascii_lowercase();
    lower.starts_with("kernel/layer/") || lower.starts_with("kernel/scope/")
}

/// Slugify a single path segment into a key-safe token while preserving Unicode alphanumerics.
pub fn slugify_segment(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if ch.is_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if ch == '_' {
            out.push('_');
            prev_dash = false;
        } else if !out.is_empty() && !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(['-', '_']).to_string();
    if trimmed.is_empty() {
        "note".to_string()
    } else {
        trimmed
    }
}

/// Build a deterministic memory key from an optional prefix and a POSIX relative path without `.md`.
pub fn slugify_vault_key(prefix: &str, rel_no_ext: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for seg in prefix.split(['.', '/']).filter(|s| !s.trim().is_empty()) {
        parts.push(slugify_segment(seg));
    }
    for seg in rel_no_ext.split('/').filter(|s| !s.trim().is_empty()) {
        parts.push(slugify_segment(seg));
    }
    if parts.is_empty() {
        "obsidian.note".to_string()
    } else {
        parts.join(".")
    }
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let s = raw.trim();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return s[1..s.len() - 1].replace("''", "'");
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let inner = &s[1..s.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    s.to_string()
}

fn parse_inline_yaml_list(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']').trim();
    if inner.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in inner.chars() {
        match quote {
            Some(q) if ch == q => {
                cur.push(ch);
                quote = None;
            }
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => {
                cur.push(ch);
                quote = Some(ch);
            }
            None if ch == ',' => {
                let item = unquote_yaml_scalar(&cur);
                if !item.is_empty() {
                    out.push(item);
                }
                cur.clear();
            }
            None => cur.push(ch),
        }
    }
    let tail = unquote_yaml_scalar(&cur);
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

/// Parse leading YAML frontmatter (`--- ... ---`) and return `(properties, remaining_body)`.
pub fn parse_frontmatter(raw: &str) -> (BTreeMap<String, FrontmatterValue>, &str) {
    let cleaned = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let after_open = if let Some(rest) = cleaned.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = cleaned.strip_prefix("---\n") {
        rest
    } else {
        return (BTreeMap::new(), cleaned);
    };

    let mut fm_end_offset: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed == "---" || trimmed == "..." {
            fm_end_offset = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }
    let Some((yaml_end, body_start)) = fm_end_offset else {
        return (BTreeMap::new(), cleaned);
    };

    let yaml_block = &after_open[..yaml_end];
    let body = &after_open[body_start..];
    let mut map: BTreeMap<String, FrontmatterValue> = BTreeMap::new();
    let mut active_list_key: Option<String> = None;

    for raw_line in yaml_block.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item_raw) = trimmed.strip_prefix("- ") {
            if let Some(FrontmatterValue::List(items)) = active_list_key
                .as_deref()
                .and_then(|k| map.get_mut(k))
            {
                let item = unquote_yaml_scalar(item_raw);
                if !item.is_empty() {
                    items.push(item);
                }
            }
            continue;
        }
        active_list_key = None;
        let Some((key_raw, val_raw)) = raw_line.split_once(':') else {
            continue;
        };
        let key = key_raw.trim().to_string();
        if key.is_empty() {
            continue;
        }
        let val = val_raw.trim();
        if val.is_empty() {
            map.insert(key.clone(), FrontmatterValue::List(Vec::new()));
            active_list_key = Some(key);
        } else if val.starts_with('[') && val.ends_with(']') {
            map.insert(key, FrontmatterValue::List(parse_inline_yaml_list(val)));
        } else {
            map.insert(key, FrontmatterValue::Scalar(unquote_yaml_scalar(val)));
        }
    }

    (map, body)
}

pub fn edge_kind_label(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::LoadNext => "Load Next",
        EdgeKind::Related => "Related",
        EdgeKind::Supersedes => "Supersedes",
        EdgeKind::Abstracts => "Abstracts",
        EdgeKind::SubsumedBy => "Subsumed By",
        EdgeKind::GovernsAsset => "Governs Asset",
        EdgeKind::RoutesSkill => "Routes Skill",
    }
}

fn parse_edge_kind_label(label: &str) -> Option<EdgeKind> {
    match label.trim().to_ascii_lowercase().as_str() {
        "load next" | "load_next" => Some(EdgeKind::LoadNext),
        "related" => Some(EdgeKind::Related),
        "supersedes" => Some(EdgeKind::Supersedes),
        "abstracts" => Some(EdgeKind::Abstracts),
        "subsumed by" | "subsumed_by" => Some(EdgeKind::SubsumedBy),
        "governs asset" | "governs_asset" => Some(EdgeKind::GovernsAsset),
        "routes skill" | "routes_skill" => Some(EdgeKind::RoutesSkill),
        _ => None,
    }
}

fn extract_controlled_edge_targets(rest: &str) -> Vec<String> {
    let mut out = Vec::new();
    let bytes = rest.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            if let Some(rel_end) = rest[i + 2..].find("]]") {
                let inner = &rest[i + 2..i + 2 + rel_end];
                let target = inner.split('|').next().unwrap_or("").trim();
                if !target.is_empty() {
                    out.push(target.to_string());
                }
                i += 4 + rel_end;
                continue;
            }
        }
        if bytes[i] == b'[' {
            if let Some(close_br) = rest[i + 1..].find("](") {
                let url_start = i + 1 + close_br + 2;
                if let Some(close_paren) = rest[url_start..].find(')') {
                    let href = rest[url_start..url_start + close_paren].trim();
                    let stem = href
                        .rsplit('/')
                        .next()
                        .unwrap_or(href)
                        .trim_end_matches(".md")
                        .trim();
                    if !stem.is_empty() {
                        out.push(stem.to_string());
                    }
                    i = url_start + close_paren + 1;
                    continue;
                }
            }
        }
        if bytes[i] == b'`' {
            if let Some(end_tick) = rest[i + 1..].find('`') {
                let val = rest[i + 1..i + 1 + end_tick].trim();
                if !val.is_empty() {
                    out.push(val.to_string());
                }
                i += 2 + end_tick;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Extract typed edges from a controlled `<!-- kernel:links:begin --> ... <!-- kernel:links:end -->`
/// block and return `(clean_body, parsed_edges)`.
pub fn parse_controlled_links_block(body: &str) -> (String, Vec<(EdgeKind, String)>) {
    let Some(start) = body.find(VAULT_LINKS_BEGIN) else {
        return (body.to_string(), Vec::new());
    };
    let search_from = start + VAULT_LINKS_BEGIN.len();
    let Some(rel_end) = body[search_from..].find(VAULT_LINKS_END) else {
        return (body.to_string(), Vec::new());
    };
    let block = &body[search_from..search_from + rel_end];
    let after_end = search_from + rel_end + VAULT_LINKS_END.len();

    let mut edges = Vec::new();
    for line in block.lines() {
        let t = line.trim();
        let Some(after_bullet) = t.strip_prefix("- **") else {
            continue;
        };
        let Some((label, rest)) = after_bullet.split_once("**:") else {
            continue;
        };
        if let Some(kind) = parse_edge_kind_label(label) {
            for target in extract_controlled_edge_targets(rest) {
                edges.push((kind, target));
            }
        }
    }

    let before = body[..start].trim_end();
    let after = body[after_end..].trim_start();
    let cleaned = match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (true, false) => after.to_string(),
        (false, true) => before.to_string(),
        (false, false) => format!("{}\n\n{}", before, after),
    };
    (cleaned, edges)
}

fn push_unique(vec: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if !value.is_empty() && seen.insert(value.clone()) {
        vec.push(value);
    }
}

fn normalize_wiki_target(raw: &str) -> String {
    let no_alias = raw.split('|').next().unwrap_or(raw);
    let no_anchor = no_alias.split('#').next().unwrap_or(no_alias);
    no_anchor.trim().to_string()
}

fn normalize_md_link_target(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("mailto:")
        || lower.starts_with("data:")
    {
        return None;
    }
    let no_anchor = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_anchor.split('?').next().unwrap_or(no_anchor).trim();
    if no_query.is_empty() {
        return None;
    }
    Some(no_query.replace("%20", " "))
}

fn is_valid_inline_tag(tag: &str) -> bool {
    if tag.is_empty() || tag.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    if matches!(tag.len(), 3 | 6) && tag.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    tag.chars().any(|c| c.is_alphabetic())
}

/// Extract `[[wikilinks]]`, relative Markdown links, `![[embeds]]`/`![](img)`, and inline `#tags`
/// while skipping fenced code blocks (` ``` ` / `~~~`) and inline backtick code spans.
pub fn extract_markdown_signals(body: &str) -> MarkdownSignals {
    let mut signals = MarkdownSignals::default();
    let mut seen_wiki = HashSet::new();
    let mut seen_md = HashSet::new();
    let mut seen_embed = HashSet::new();
    let mut seen_tag = HashSet::new();

    let mut in_fence: Option<char> = None;

    for line in body.lines() {
        let trimmed = line.trim_start();
        if let Some(fence_ch) = in_fence {
            if (fence_ch == '`' && trimmed.starts_with("```"))
                || (fence_ch == '~' && trimmed.starts_with("~~~"))
            {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            continue;
        }

        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // Skip inline code span
            if bytes[i] == b'`' {
                if let Some(end) = line[i + 1..].find('`') {
                    i += end + 2;
                    continue;
                }
                break;
            }

            // Embed: ![[target]] or ![alt](target)
            if bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                if i + 2 < bytes.len() && bytes[i + 2] == b'[' {
                    if let Some(end) = line[i + 3..].find("]]") {
                        let target = normalize_wiki_target(&line[i + 3..i + 3 + end]);
                        push_unique(&mut signals.embeds, &mut seen_embed, target);
                        i += 5 + end;
                        continue;
                    }
                } else if let Some(close_br) = line[i + 2..].find("](") {
                    let url_start = i + 2 + close_br + 2;
                    if let Some(close_paren) = line[url_start..].find(')') {
                        if let Some(target) =
                            normalize_md_link_target(&line[url_start..url_start + close_paren])
                        {
                            push_unique(&mut signals.embeds, &mut seen_embed, target);
                        }
                        i = url_start + close_paren + 1;
                        continue;
                    }
                }
            }

            // Wikilink: [[target]]
            if bytes[i] == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                if let Some(end) = line[i + 2..].find("]]") {
                    let target = normalize_wiki_target(&line[i + 2..i + 2 + end]);
                    push_unique(&mut signals.wikilinks, &mut seen_wiki, target);
                    i += 4 + end;
                    continue;
                }
            }

            // Standard Markdown link: [text](target)
            if bytes[i] == b'[' {
                if let Some(close_br) = line[i + 1..].find("](") {
                    let url_start = i + 1 + close_br + 2;
                    if let Some(close_paren) = line[url_start..].find(')') {
                        if let Some(target) =
                            normalize_md_link_target(&line[url_start..url_start + close_paren])
                        {
                            push_unique(&mut signals.md_links, &mut seen_md, target);
                        }
                        i = url_start + close_paren + 1;
                        continue;
                    }
                }
            }

            // Inline Obsidian tag: #tag or #nested/tag (preceded by start-of-line or whitespace)
            if bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
                let rest = &line[i + 1..];
                let mut tag_len = 0usize;
                for ch in rest.chars() {
                    if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/') {
                        tag_len += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let raw_tag = rest[..tag_len].trim_matches('/');
                if is_valid_inline_tag(raw_tag) && !is_synthetic_export_tag(raw_tag) {
                    push_unique(&mut signals.tags, &mut seen_tag, raw_tag.to_string());
                }
                i += 1 + tag_len;
                continue;
            }

            // Advance by one UTF-8 character
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }

    signals
}

/// Extract the first Markdown `# H1` title from body text.
pub fn first_heading_title(body: &str) -> Option<String> {
    let mut in_fence = false;
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(h1) = t.strip_prefix("# ") {
            let clean = h1.trim().trim_end_matches('#').trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Extract a concise single-line description from the first non-heading prose paragraph.
pub fn summarize_body_description(body: &str, max_chars: usize) -> String {
    let mut in_fence = false;
    let mut para: Vec<&str> = Vec::new();
    for line in body.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if t.is_empty() {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        if t.starts_with('#') || t.starts_with("---") || t.starts_with("<!--") {
            if !para.is_empty() {
                break;
            }
            continue;
        }
        para.push(t.trim_start_matches(['>', '-', '*', ' ']).trim());
    }
    let joined = para
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let total_chars = joined.chars().count();
    if total_chars <= max_chars {
        joined
    } else {
        let take_n = max_chars.saturating_sub(1);
        let prefix: String = joined.chars().take(take_n).collect();
        format!("{}…", prefix.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_options_filenames_and_slugs_cover_all_branches() {
        assert_eq!(VaultLinkStyle::Markdown.as_str(), "markdown");
        assert_eq!(VaultLinkStyle::Wikilink.as_str(), "wikilink");
        assert_eq!(VaultLinkStyle::parse("md"), Some(VaultLinkStyle::Markdown));
        assert_eq!(VaultLinkStyle::parse("obsidian"), Some(VaultLinkStyle::Wikilink));
        assert_eq!(VaultLinkStyle::parse("bogus"), None);

        assert_eq!(VaultImportFormat::Obsidian.as_str(), "obsidian");
        assert_eq!(VaultImportFormat::ClaudeMemory.as_str(), "claude-memory");
        assert_eq!(VaultImportFormat::parse("markdown"), Some(VaultImportFormat::Obsidian));
        assert_eq!(VaultImportFormat::parse("claude"), Some(VaultImportFormat::ClaudeMemory));
        assert_eq!(VaultImportFormat::parse("other"), None);

        assert_eq!(VaultFolderRouterMode::parse("auto"), Some(VaultFolderRouterMode::Auto));
        assert_eq!(VaultFolderRouterMode::parse("flat"), Some(VaultFolderRouterMode::Flat));
        assert_eq!(VaultFolderRouterMode::parse("bad"), None);

        assert_eq!(VaultConflictPolicy::parse("skip"), Some(VaultConflictPolicy::Skip));
        assert_eq!(VaultConflictPolicy::parse("update"), Some(VaultConflictPolicy::Overwrite));
        assert_eq!(VaultConflictPolicy::parse("bad"), None);

        let exp = VaultExportOptions::default();
        assert_eq!(exp.scope, "all");
        assert_eq!(exp.space, "default");
        let imp = VaultImportOptions::default();
        assert_eq!(imp.freshness, "conceptual");
        assert!(!imp.preserve_init);

        assert_eq!(safe_vault_filename("domain/sub:key?*\"<>|\\"), "domain_sub_key_______");
        assert_eq!(yaml_single_quote("Bob's\r\nNote"), "'Bob''s  Note'");
        assert!(is_synthetic_export_tag("#kernel/layer/detailed"));
        assert!(is_synthetic_export_tag("kernel/scope/personal"));
        assert!(!is_synthetic_export_tag("architecture"));

        assert_eq!(slugify_segment("  ---  "), "note");
        assert_eq!(slugify_segment("αβ_Framework 2026!"), "αβ_framework-2026");
        assert_eq!(slugify_vault_key("obsidian", "Tech/Rust Guide"), "obsidian.tech.rust-guide");
        assert_eq!(slugify_vault_key("", ""), "obsidian.note");
    }

    #[test]
    fn frontmatter_parser_and_value_helpers_cover_all_forms() {
        let raw = "\u{feff}---\r\n# comment\r\nnot_a_pair\r\n: empty_key\r\n\
title: \"Bob's \\\"Guide\\\"\\n\\r\\t\\\\\\x\"\r\n\
trailing_bs: \"abc\\\"\r\n\
single_q: 'it''s ok'\r\n\
plain: hello, world\r\n\
inline_list: ['a,b', '', \"c\", d]\r\n\
trailing_comma: [x, ]\r\n\
empty_inline: []\r\n\
tags:\r\n\
  - ''\r\n\
  - 'alpha'\r\n\
  - beta\r\n\
- orphan_item\r\n\
...\r\nBody line\n";
        let (fm, body) = parse_frontmatter(raw);
        assert_eq!(body, "Body line\n");
        assert_eq!(
            fm.get("title").and_then(FrontmatterValue::as_scalar),
            Some("Bob's \"Guide\"\n\r\t\\\\x")
        );
        assert_eq!(
            fm.get("trailing_bs").and_then(FrontmatterValue::as_scalar),
            Some("abc\\")
        );
        assert_eq!(unquote_yaml_scalar("\"slash\\"), "\"slash\\");
        assert_eq!(unquote_yaml_scalar("\"tail\\\""), "tail\\");
        assert_eq!(
            fm.get("single_q").and_then(FrontmatterValue::as_scalar),
            Some("it's ok")
        );
        assert_eq!(fm.get("plain").unwrap().as_list(), vec!["hello", "world"]);
        assert_eq!(fm.get("inline_list").unwrap().as_list(), vec!["a,b", "c", "d"]);
        assert!(fm.get("inline_list").unwrap().as_scalar().is_none());
        assert!(fm.get("empty_inline").unwrap().as_list().is_empty());
        assert_eq!(fm.get("tags").unwrap().as_list(), vec!["alpha", "beta", "orphan_item"]);
        assert_eq!(
            fm.get("single_q").unwrap().to_json_value(),
            Value::String("it's ok".into())
        );
        assert_eq!(
            fm.get("inline_list").unwrap().to_json_value(),
            serde_json::json!(["a,b", "c", "d"])
        );

        // No frontmatter / unclosed frontmatter / lone backslash inside double quotes
        let (m1, b1) = parse_frontmatter("plain body");
        assert!(m1.is_empty());
        assert_eq!(b1, "plain body");

        let (m2, b2) = parse_frontmatter("---\ntitle: unclosed\nbody");
        assert!(m2.is_empty());
        assert_eq!(b2, "---\ntitle: unclosed\nbody");

        // LF delimiter + orphan list item before any key + ending backslash escape
        let (m3, b3) = parse_frontmatter("---\n- stray\nesc: \"x\\\"\n---\nnext");
        assert_eq!(b3, "next");
        assert_eq!(m3.get("esc").and_then(FrontmatterValue::as_scalar), Some("x\\"));
        assert_eq!(unquote_yaml_scalar("\"\\\""), "\\");
    }

    #[test]
    fn controlled_links_markdown_signals_and_summaries_cover_all_branches() {
        for kind in [
            EdgeKind::LoadNext,
            EdgeKind::Related,
            EdgeKind::Supersedes,
            EdgeKind::Abstracts,
            EdgeKind::SubsumedBy,
            EdgeKind::GovernsAsset,
            EdgeKind::RoutesSkill,
        ] {
            let label = edge_kind_label(kind);
            assert_eq!(parse_edge_kind_label(label), Some(kind));
        }
        assert_eq!(parse_edge_kind_label("unknown"), None);

        let with_links = "Intro\n\n<!-- kernel:links:begin -->\n## Graph Links\n\
- **Load Next**: [Child](./child.key.md), [](.md), [unclosed](no, [bare\n\
- **Related**: [[peer.key|Peer]], [[]], [[unclosed\n\
- **Supersedes**: [Old](./old.md)\n\
- **Abstracts**: [[detail.key]]\n\
- **Subsumed By**: [Root](./root.md)\n\
- **Governs Asset**: `data://shared/assets/a.parquet`, ``, `unclosed\n\
- **Routes Skill**: `my-skill`\n\
- **Unknown**: [[ignored]]\n\
plain line\n\
- **Malformed** no colon\n\
<!-- kernel:links:end -->\n\nFooter";
        let (clean, edges) = parse_controlled_links_block(with_links);
        assert_eq!(clean, "Intro\n\nFooter");
        assert_eq!(edges.len(), 7);
        assert_eq!(edges[0], (EdgeKind::LoadNext, "child.key".into()));
        assert_eq!(edges[1], (EdgeKind::Related, "peer.key".into()));
        assert_eq!(edges[5], (EdgeKind::GovernsAsset, "data://shared/assets/a.parquet".into()));
        assert_eq!(edges[6], (EdgeKind::RoutesSkill, "my-skill".into()));

        // Edge placements of controlled links block
        assert_eq!(parse_controlled_links_block("no block").0, "no block");
        assert_eq!(
            parse_controlled_links_block("<!-- kernel:links:begin -->unclosed").0,
            "<!-- kernel:links:begin -->unclosed"
        );
        assert_eq!(
            parse_controlled_links_block("<!-- kernel:links:begin --><!-- kernel:links:end -->").0,
            ""
        );
        assert_eq!(
            parse_controlled_links_block("<!-- kernel:links:begin --><!-- kernel:links:end -->\nTail").0,
            "Tail"
        );
        assert_eq!(
            parse_controlled_links_block("Head\n<!-- kernel:links:begin --><!-- kernel:links:end -->").0,
            "Head"
        );

        let body = "\
```rust\n\
let fake = \"[[in_fence]] #fake_tag [nope](./fence.md)\";\n\
```\n\
~~~\n\
[[in_tilde]] #tilde\n\
~~~\n\
Inline `[[in_code]] #code_tag` and unclosed `backtick\n\
Unicode [[Note A|Display]] [[Note A]] [[Folder/Note B#Sec]] ![[chart.png|300]] ![img](assets/pic%201.png) ![web](https://example.com/a.png)\n\
[Rel Doc](./sub/doc.md#h2) [Web](https://example.com) [Anchor](#top) [Query](?x=1)\n\
![[unclosed_embed\n\
![unclosed_img](no_close\n\
![bare_img\n\
[[unclosed_wiki\n\
[unclosed_md](no_close\n\
[bare_md\n\
#ops/infra #rust #123 #fff #1a2b3c #kernel/layer/detailed not#tag\n";
        let sig = extract_markdown_signals(body);
        assert_eq!(sig.wikilinks, vec!["Note A", "Folder/Note B"]);
        assert_eq!(sig.md_links, vec!["./sub/doc.md"]);
        assert_eq!(sig.embeds, vec!["chart.png", "assets/pic 1.png"]);
        assert_eq!(sig.tags, vec!["ops/infra", "rust"]);

        let md_doc = "```\n# Not H1\n```\n# ###\n# Real Title #\n\n<!-- c -->\n> First line.\nSecond line.\n\nThird.";
        assert_eq!(first_heading_title(md_doc).as_deref(), Some("Real Title"));
        assert_eq!(first_heading_title("no heading here"), None);
        assert_eq!(summarize_body_description(md_doc, 100), "First line. Second line.");
        assert_eq!(summarize_body_description(md_doc, 10), "First lin…");
        assert_eq!(summarize_body_description("para1\n# heading\npara2", 100), "para1");
        assert_eq!(summarize_body_description("```\ncode\n```\n\nplain", 100), "plain");
    }
}
