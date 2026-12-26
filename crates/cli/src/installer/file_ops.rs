use super::ProjectUninstallOutcome;
use anyhow::Result;
use kernel_core::branding::{APP_NAME, CLI_INSTRUCTIONS, PLUGIN_NAME};
use serde_json::{Map, Value};
use std::fs;
use std::path::Path;

pub(super) fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    let bytes = content.as_ref();
    if fs::read(path).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    kernel_core::atomic_fs::atomic_write_bytes_preserving_permissions(path, bytes)?;
    Ok(())
}

pub(super) fn write_pretty_json(path: &Path, value: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    write_if_changed(path, text)
}

pub(super) fn read_json_object_strict(path: &Path) -> Result<Map<String, Value>> {
    if !path.exists() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(Map::new());
    }
    let val: Value = serde_json::from_str(&raw).map_err(|e| {
        anyhow::anyhow!(
            "refusing to modify malformed JSON at {}: {}",
            path.display(),
            e
        )
    })?;
    val.as_object()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("expected top-level JSON object at {}", path.display()))
}

fn shell_quote_arg(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b':' | b'@')
        })
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub(super) fn hook_command(bin: &str, host: &str, event: &str, scope_id: Option<&str>) -> String {
    let quoted_bin = shell_quote_arg(bin.trim());
    match scope_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(scope) => format!(
            "{} hook {} {} --scope {}",
            quoted_bin,
            host,
            event,
            shell_quote_arg(scope)
        ),
        None => format!("{} hook {} {}", quoted_bin, host, event),
    }
}

pub(super) fn marked_instructions_block() -> (String, String, String) {
    let start_m = format!("<!-- {}:start -->", PLUGIN_NAME);
    let end_m = format!("<!-- {}:end -->", PLUGIN_NAME);
    let block = format!(
        "{0}\n## {1}\n{2}\n{3}\n",
        start_m, APP_NAME, CLI_INSTRUCTIONS, end_m
    );
    (start_m, end_m, block)
}

fn strip_marked_block(existing: &str, start_marker: &str, end_marker: &str) -> String {
    if let (Some(s), Some(e)) = (existing.find(start_marker), existing.find(end_marker)) {
        if s <= e {
            let after = e + end_marker.len();
            let prefix = existing[..s].trim_end();
            let suffix = existing[after..].trim_start();
            return match (prefix.is_empty(), suffix.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!("{}\n", prefix),
                (true, false) => format!("{}\n", suffix.trim_end()),
                (false, false) => format!("{}\n\n{}\n", prefix, suffix.trim_end()),
            };
        }
    }
    existing.to_string()
}

pub(super) fn remove_marked_block_from_file(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(path)?;
    let stripped = strip_marked_block(&existing, start_marker, end_marker);
    if stripped != existing {
        if stripped.trim().is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_if_changed(path, stripped)?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}

pub(super) fn upsert_marked_file(
    path: &Path,
    start_marker: &str,
    end_marker: &str,
    block: &str,
) -> Result<()> {
    if path.exists() {
        let existing = fs::read_to_string(path)?;
        if let (Some(s), Some(e)) = (existing.find(start_marker), existing.find(end_marker)) {
            if s <= e {
                let after = e + end_marker.len();
                let mut next = String::new();
                next.push_str(&existing[..s]);
                next.push_str(block.trim_end());
                next.push_str(&existing[after..]);
                return write_if_changed(path, next);
            }
        }
        let sep = if existing.ends_with('\n') || existing.is_empty() {
            "\n"
        } else {
            "\n\n"
        };
        write_if_changed(path, format!("{}{}{}", existing, sep, block))?;
    } else {
        write_if_changed(path, block)?;
    }
    Ok(())
}
