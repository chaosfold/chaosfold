use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

mod markdown;

pub const VAULT_MANIFEST_FORMAT_VERSION: u32 = 2;

pub use crate::protocol::{VAULT_LINKS_BEGIN, VAULT_LINKS_END, VAULT_MANIFEST_FILENAME};
pub use markdown::{
    edge_kind_label, extract_markdown_signals, first_heading_title, parse_controlled_links_block,
    parse_frontmatter, summarize_body_description,
};

pub use crate::limits::VAULT_MAX_MARKDOWN_BYTES;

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
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_digests: BTreeMap<String, String>,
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
