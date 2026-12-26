use crate::branding::DEFAULT_SPACE_ID;
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

mod matching;
mod resolve;

pub use matching::{normalize_path_pattern, normalize_remote_prefix, remote_matches_prefix};
pub use resolve::{
    list_space_configs, resolve_space, resolve_space_for_cwd, resolve_space_for_cwd_and_remotes,
    resolve_space_from_inputs, resolve_space_paths, resolve_space_paths_with_home,
    SpaceResolveInputs,
    validate_space_layouts, validate_space_layouts_with_home,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpacePaths {
    pub id: String,
    pub label: String,
    pub memory_dir: PathBuf,
    pub data_dir: PathBuf,
    pub credentials_file: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolvedSpace {
    pub space: String,
    pub label: String,
    pub source: String, // explicit | env | git_remote | local_path | default
    pub matched_rule: Option<String>,
    pub memory_dir: PathBuf,
    pub data_dir: PathBuf,
    pub credentials_file: Option<PathBuf>,
    pub git_remote: Option<String>,
    pub repo_root: Option<String>,
}

/// Validate a custom space identifier (`^[a-z0-9][a-z0-9_-]{0,31}$`, excluding reserved `"default"`).
pub fn validate_space_id(id: &str) -> Result<(), String> {
    let trimmed = id.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return Err("space id must be 1..=32 characters".to_string());
    }
    if trimmed == DEFAULT_SPACE_ID {
        return Err("space id 'default' is reserved for the root home".to_string());
    }
    let bytes = trimmed.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return Err(format!(
            "space id '{}' must start with lowercase ASCII letter or digit",
            trimmed
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err(format!(
            "space id '{}' may contain only lowercase letters, digits, '-' or '_'",
            trimmed
        ));
    }
    Ok(())
}

/// Expand leading `~` or `~/...` using the current process `HOME`.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let home = std::env::var("HOME").ok();
    expand_tilde_with_home(raw, home.as_deref())
}

pub fn expand_tilde_with_home(raw: &str, home: Option<&str>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(h) = home.filter(|s| !s.is_empty()) {
        if trimmed == "~" {
            return PathBuf::from(h);
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return PathBuf::from(h).join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Canonicalize existing paths or lexically normalize non-existent paths without requiring disk access.
pub fn normalize_path_comparable(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
