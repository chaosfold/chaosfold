use super::file_ops::write_if_changed;
use super::ProjectUninstallOutcome;
use anyhow::Result;
use kernel_core::branding::PLUGIN_NAME;
use std::fs;
use std::path::Path;

fn toml_section_header(trimmed: &str) -> Option<&str> {
    let head = trimmed.split('#').next().unwrap_or("").trim();
    if head.starts_with('[') && head.ends_with(']') {
        Some(head)
    } else {
        None
    }
}

fn parse_features_hooks_value(trimmed: &str) -> Option<&str> {
    let (k, rhs) = trimmed.split_once('=')?;
    if k.trim() == "hooks" {
        Some(rhs.split('#').next().unwrap_or("").trim())
    } else {
        None
    }
}

fn is_legacy_codex_mcp_header(header: &str) -> bool {
    let exact = format!("[mcp_servers.{}]", PLUGIN_NAME);
    let prefix = format!("[mcp_servers.{}.", PLUGIN_NAME);
    header == exact || header.starts_with(&prefix)
}

fn has_valid_codex_markers(text: &str, start_marker: &str, end_marker: &str) -> bool {
    let mut saw_start = false;
    for line in text.lines() {
        let t = line.trim();
        if t == start_marker {
            saw_start = true;
        } else if t == end_marker && saw_start {
            return true;
        }
    }
    false
}

fn parse_codex_config_toml(path: &Path, raw: &str) -> Result<Option<toml::Value>> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let val = toml::from_str::<toml::Value>(raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing to modify malformed TOML at {}: {}",
            path.display(),
            e
        )
    })?;
    Ok(Some(val))
}

fn filter_codex_toml_lines(existing: &str, remove_hooks_flag: bool) -> (Vec<(String, bool)>, bool) {
    let start_marker = format!("# {}:start", PLUGIN_NAME);
    let end_marker = format!("# {}:end", PLUGIN_NAME);
    let managed_hdr = format!("[features] # {}", PLUGIN_NAME);
    let managed_line = format!("hooks = true # {}", PLUGIN_NAME);
    let valid_markers = has_valid_codex_markers(existing, &start_marker, &end_marker);

    let mut kept: Vec<(String, bool)> = Vec::new();
    let mut modified = false;
    let mut in_legacy_mcp = false;
    let mut just_saw_start = false;
    let mut in_legacy_marked_features = false;

    for line in existing.lines() {
        let trimmed = line.trim();
        if valid_markers && trimmed == start_marker {
            just_saw_start = true;
            modified = true;
            continue;
        }
        if valid_markers && trimmed == end_marker {
            in_legacy_mcp = false;
            just_saw_start = false;
            in_legacy_marked_features = false;
            modified = true;
            continue;
        }
        if let Some(sec) = toml_section_header(trimmed) {
            in_legacy_mcp = is_legacy_codex_mcp_header(sec);
            if in_legacy_mcp {
                just_saw_start = false;
                in_legacy_marked_features = false;
                modified = true;
                continue;
            }
            let is_managed_hdr = trimmed == managed_hdr || (just_saw_start && sec == "[features]");
            in_legacy_marked_features = just_saw_start && sec == "[features]";
            just_saw_start = false;
            kept.push((line.to_string(), is_managed_hdr));
            continue;
        }
        if in_legacy_mcp {
            modified = true;
            continue;
        }
        if !trimmed.is_empty() {
            just_saw_start = false;
        }
        if remove_hooks_flag
            && (trimmed == managed_line || (in_legacy_marked_features && trimmed == "hooks = true"))
        {
            modified = true;
            continue;
        }
        kept.push((line.to_string(), false));
    }
    (kept, modified)
}

fn prune_empty_managed_headers(kept: &[(String, bool)], modified: &mut bool) -> Vec<String> {
    let mut final_lines: Vec<String> = Vec::new();
    for i in 0..kept.len() {
        let (ref line, is_managed_hdr) = kept[i];
        if is_managed_hdr {
            let mut has_body = false;
            for (next_line, _) in &kept[(i + 1)..] {
                let nt = next_line.trim();
                if toml_section_header(nt).is_some() {
                    break;
                }
                if !nt.is_empty() && !nt.starts_with('#') {
                    has_body = true;
                    break;
                }
            }
            if !has_body {
                *modified = true;
                continue;
            }
        }
        final_lines.push(line.clone());
    }
    final_lines
}

/// Surgically remove Chaosfold-owned entries from Codex `config.toml` WITHOUT ever deleting
/// user-owned or Codex Desktop-managed tables (such as `[hooks.state."..."]`) even when
/// Codex's `toml_edit` appended them between legacy `# chaosfold:start` and `# chaosfold:end`
/// comment markers.
fn clean_codex_config_toml(existing: &str, remove_hooks_flag: bool) -> String {
    let (kept, mut modified) = filter_codex_toml_lines(existing, remove_hooks_flag);
    let mut final_lines = prune_empty_managed_headers(&kept, &mut modified);

    if !modified {
        return existing.to_string();
    }
    while final_lines.first().is_some_and(|l| l.trim().is_empty()) {
        final_lines.remove(0);
    }
    while final_lines.last().is_some_and(|l| l.trim().is_empty()) {
        final_lines.pop();
    }
    if final_lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", final_lines.join("\n"))
    }
}

fn enable_hooks_in_features_section(base_text: &str, managed_line: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_features = false;
    let mut saw_hooks = false;
    for line in base_text.lines() {
        let trimmed = line.trim();
        if let Some(sec) = toml_section_header(trimmed) {
            if in_features && !saw_hooks {
                out_lines.push(managed_line.to_string());
                saw_hooks = true;
            }
            in_features = sec == "[features]";
            out_lines.push(line.to_string());
        } else if in_features {
            if parse_features_hooks_value(trimmed).is_some() {
                saw_hooks = true;
                out_lines.push(managed_line.to_string());
            } else {
                out_lines.push(line.to_string());
            }
        } else {
            out_lines.push(line.to_string());
        }
    }
    if in_features && !saw_hooks {
        out_lines.push(managed_line.to_string());
    }
    format!("{}\n", out_lines.join("\n"))
}

fn build_codex_hooks_toml(
    path: &Path,
    base_text: &str,
    parsed_val: Option<toml::Value>,
) -> Result<String> {
    let managed_line = format!("hooks = true # {}", PLUGIN_NAME);
    let user_has_features = base_text
        .lines()
        .any(|l| toml_section_header(l.trim()) == Some("[features]"));
    let parsed_has_features = parsed_val
        .as_ref()
        .and_then(|v| v.get("features"))
        .is_some();

    if user_has_features {
        Ok(enable_hooks_in_features_section(base_text, &managed_line))
    } else if parsed_has_features {
        // User declared `features` via dotted keys (`features.hooks = false`) or inline table:
        // update structurally so we never emit a duplicate `[features]` table declaration.
        let mut doc = parsed_val.expect("parsed_has_features guarantees parsed_val is Some");
        let Some(features_tbl) = doc.get_mut("features").and_then(|v| v.as_table_mut()) else {
            anyhow::bail!(
                "refusing to modify non-table `features` entry in {}",
                path.display()
            );
        };
        features_tbl.insert("hooks".to_string(), toml::Value::Boolean(true));
        Ok(toml::to_string_pretty(&doc)?)
    } else {
        let block = format!("[features] # {0}\nhooks = true # {0}\n", PLUGIN_NAME);
        if base_text.trim().is_empty() {
            Ok(block)
        } else {
            Ok(format!("{}\n\n{}", base_text.trim_end(), block))
        }
    }
}

/// Safely ensure `[features]\nhooks = true` is enabled in `.codex/config.toml` without creating
/// a duplicate `[features]` table header, flipping `hooks = false` to `true`, validating TOML,
/// preserving Codex Desktop `[hooks.state.*]` trust entries, and stripping any legacy Chaosfold
/// MCP server table.
pub(super) fn upsert_codex_hooks_feature(path: &Path) -> Result<()> {
    let existing_raw = if path.exists() {
        fs::read_to_string(path)?
    } else {
        String::new()
    };

    let parsed_initial = parse_codex_config_toml(path, &existing_raw)?;
    let has_legacy_mcp = parsed_initial
        .as_ref()
        .and_then(|v| v.get("mcp_servers"))
        .and_then(|m| m.get(PLUGIN_NAME))
        .is_some();

    let base_text = if has_legacy_mcp {
        clean_codex_config_toml(&existing_raw, false)
    } else {
        existing_raw
    };
    let parsed_val = parse_codex_config_toml(path, &base_text)?;
    let already_enabled = parsed_val
        .as_ref()
        .and_then(|v| v.get("features"))
        .and_then(|f| f.get("hooks"))
        .and_then(toml::Value::as_bool)
        == Some(true);
    if already_enabled {
        return write_if_changed(path, base_text);
    }

    let final_text = build_codex_hooks_toml(path, &base_text, parsed_val)?;
    toml::from_str::<toml::Value>(&final_text)?;
    write_if_changed(path, final_text)?;
    Ok(())
}

pub(super) fn remove_codex_hooks_feature(
    path: &Path,
    hooks_still_exist: bool,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(path)?;
    let next = clean_codex_config_toml(&existing, !hooks_still_exist);
    if next != existing {
        if next.trim().is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_if_changed(path, next)?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}
