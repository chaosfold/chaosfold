use super::file_ops::write_if_changed;
use super::ProjectUninstallOutcome;
use anyhow::Result;
use kernel_core::branding::PLUGIN_NAME;
use std::fs;
use std::path::Path;

fn strip_toml_comment_outside_quotes(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(b'\'') => {
                if b == b'\'' {
                    quote = None;
                }
            }
            Some(b'"') => {
                if b == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if b == b'"' {
                    quote = None;
                }
            }
            None => match b {
                b'\'' | b'"' => quote = Some(b),
                b'#' => return &line[..i],
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
    line
}

fn toml_section_header(trimmed: &str) -> Option<&str> {
    let head = strip_toml_comment_outside_quotes(trimmed).trim();
    if head.starts_with('[') && head.ends_with(']') && toml::from_str::<toml::Value>(head).is_ok() {
        Some(head)
    } else {
        None
    }
}

fn parse_features_hooks_value(trimmed: &str) -> Option<&str> {
    let (k, rhs) = trimmed.split_once('=')?;
    if matches!(k.trim(), "hooks" | "\"hooks\"" | "'hooks'") {
        Some(strip_toml_comment_outside_quotes(rhs).trim())
    } else {
        None
    }
}

fn is_features_table_header(header: &str) -> bool {
    let Some(inner) = header.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    matches!(inner.trim(), "features" | "\"features\"" | "'features'")
}

fn is_legacy_codex_mcp_header(header: &str) -> bool {
    let Some(inner) = header.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let mut parts = inner.split('.').map(str::trim);
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(second) = parts.next() else {
        return false;
    };
    let first_ok = matches!(first, "mcp_servers" | "\"mcp_servers\"" | "'mcp_servers'");
    let second_unquoted = second
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| second.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(second);
    first_ok && second_unquoted == PLUGIN_NAME
}

fn has_valid_codex_markers(text: &str, start_marker: &str, end_marker: &str) -> bool {
    let mut saw_start = false;
    let mut multiline_delim: Option<u8> = None;
    for line in text.lines() {
        if multiline_delim.is_some() {
            advance_multiline_toml_state(line, &mut multiline_delim);
            continue;
        }
        let t = line.trim();
        if t == start_marker {
            saw_start = true;
        } else if t == end_marker && saw_start {
            return true;
        }
        advance_multiline_toml_state(line, &mut multiline_delim);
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

fn advance_multiline_toml_state(line: &str, active_delim: &mut Option<u8>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut single_line_quote: Option<u8> = None;
    while i < bytes.len() {
        if let Some(md) = *active_delim {
            if md == b'"' && bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i] == md && bytes[i + 1] == md && bytes[i + 2] == md {
                // Per TOML 1.0, multiline strings may end with 3, 4, or 5 consecutive quotes
                // (1–2 trailing content quotes immediately before the closing triple-quote).
                let mut run = 3;
                while run < 5 && i + run < bytes.len() && bytes[i + run] == md {
                    run += 1;
                }
                *active_delim = None;
                i += run;
                continue;
            }
            i += 1;
            continue;
        }
        if let Some(sq) = single_line_quote {
            if sq == b'"' && bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == sq {
                single_line_quote = None;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'#' {
            break;
        }
        if (bytes[i] == b'"' || bytes[i] == b'\'')
            && i + 2 < bytes.len()
            && bytes[i + 1] == bytes[i]
            && bytes[i + 2] == bytes[i]
        {
            *active_delim = Some(bytes[i]);
            i += 3;
            continue;
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            single_line_quote = Some(bytes[i]);
        }
        i += 1;
    }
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
    let mut multiline_delim: Option<u8> = None;

    for line in existing.lines() {
        if multiline_delim.is_some() {
            advance_multiline_toml_state(line, &mut multiline_delim);
            if in_legacy_mcp {
                modified = true;
            } else {
                kept.push((line.to_string(), false));
            }
            continue;
        }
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
            let is_managed_hdr =
                trimmed == managed_hdr || (just_saw_start && is_features_table_header(sec));
            in_legacy_marked_features = just_saw_start && is_features_table_header(sec);
            just_saw_start = false;
            kept.push((line.to_string(), is_managed_hdr));
            continue;
        }
        advance_multiline_toml_state(line, &mut multiline_delim);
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

fn has_features_section_header(text: &str) -> bool {
    let mut multiline_delim: Option<u8> = None;
    for line in text.lines() {
        if multiline_delim.is_some() {
            advance_multiline_toml_state(line, &mut multiline_delim);
            continue;
        }
        if toml_section_header(line.trim()).is_some_and(is_features_table_header) {
            return true;
        }
        advance_multiline_toml_state(line, &mut multiline_delim);
    }
    false
}

fn enable_hooks_in_features_section(base_text: &str, managed_line: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut in_features = false;
    let mut saw_hooks = false;
    let mut multiline_delim: Option<u8> = None;
    for line in base_text.lines() {
        if multiline_delim.is_some() {
            advance_multiline_toml_state(line, &mut multiline_delim);
            out_lines.push(line.to_string());
            continue;
        }
        let trimmed = line.trim();
        if let Some(sec) = toml_section_header(trimmed) {
            if in_features && !saw_hooks {
                out_lines.push(managed_line.to_string());
                saw_hooks = true;
            }
            in_features = is_features_table_header(sec);
            out_lines.push(line.to_string());
        } else if in_features {
            advance_multiline_toml_state(line, &mut multiline_delim);
            if parse_features_hooks_value(trimmed).is_some() {
                saw_hooks = true;
                out_lines.push(managed_line.to_string());
            } else {
                out_lines.push(line.to_string());
            }
        } else {
            advance_multiline_toml_state(line, &mut multiline_delim);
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
    let user_has_features = has_features_section_header(base_text);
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

fn strip_owned_codex_paths(
    val: Option<&toml::Value>,
    allow_hooks_change: bool,
    only_true_hooks: bool,
) -> toml::Table {
    let mut tbl = val
        .and_then(toml::Value::as_table)
        .cloned()
        .unwrap_or_default();
    if let Some(mcp) = tbl
        .get_mut("mcp_servers")
        .and_then(toml::Value::as_table_mut)
    {
        mcp.remove(PLUGIN_NAME);
        if mcp.is_empty() {
            tbl.remove("mcp_servers");
        }
    }
    if allow_hooks_change {
        if let Some(features) = tbl.get_mut("features").and_then(toml::Value::as_table_mut) {
            let can_strip = !only_true_hooks
                || features.get("hooks").and_then(toml::Value::as_bool) == Some(true);
            if can_strip {
                features.remove("hooks");
            }
            if features.is_empty() {
                tbl.remove("features");
            }
        }
    }
    tbl
}

fn verify_codex_toml_preservation(
    path: &Path,
    before: Option<&toml::Value>,
    after: Option<&toml::Value>,
    allow_hooks_change: bool,
    only_true_hooks: bool,
) -> Result<()> {
    let before_rest = strip_owned_codex_paths(before, allow_hooks_change, only_true_hooks);
    let after_rest = strip_owned_codex_paths(after, allow_hooks_change, only_true_hooks);
    if before_rest != after_rest {
        anyhow::bail!(
            "refusing to write {}: updated TOML would alter or drop unrelated configuration entries",
            path.display()
        );
    }
    Ok(())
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
        verify_codex_toml_preservation(
            path,
            parsed_initial.as_ref(),
            parsed_val.as_ref(),
            false,
            false,
        )?;
        return write_if_changed(path, base_text);
    }

    let final_text = build_codex_hooks_toml(path, &base_text, parsed_val)?;
    let parsed_final = toml::from_str::<toml::Value>(&final_text)?;
    if parsed_final
        .get("features")
        .and_then(|f| f.get("hooks"))
        .and_then(toml::Value::as_bool)
        != Some(true)
    {
        anyhow::bail!(
            "refusing to write {}: updated TOML did not enable [features].hooks = true",
            path.display()
        );
    }
    verify_codex_toml_preservation(
        path,
        parsed_initial.as_ref(),
        Some(&parsed_final),
        true,
        false,
    )?;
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
    let parsed_before = parse_codex_config_toml(path, &existing)?;
    let next = clean_codex_config_toml(&existing, !hooks_still_exist);
    if next != existing {
        let parsed_after = parse_codex_config_toml(path, &next)?;
        verify_codex_toml_preservation(
            path,
            parsed_before.as_ref(),
            parsed_after.as_ref(),
            !hooks_still_exist,
            true,
        )?;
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
