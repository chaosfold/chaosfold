use super::file_ops::{hook_command, read_json_object_strict, write_pretty_json};
use super::ProjectUninstallOutcome;
use anyhow::Result;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

pub(super) fn claude_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "SessionStart",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "session-start", scope_id), "timeout": 10 }]
            }),
        ),
        (
            "UserPromptSubmit",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "user-prompt-submit", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "PostToolUse",
            json!({
                "matcher": "Edit|MultiEdit|Write|NotebookEdit|Read|Bash",
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "post-tool-use", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "Stop",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "claude", "stop", scope_id), "timeout": 10 }]
            }),
        ),
    ]
}

pub(super) fn codex_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "SessionStart",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "session-start", scope_id), "timeout": 10 }]
            }),
        ),
        (
            "UserPromptSubmit",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "user-prompt-submit", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "PostToolUse",
            json!({
                "matcher": "Bash|shell|apply_patch|exec_command",
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "post-tool-use", scope_id), "timeout": 5 }]
            }),
        ),
        (
            "Stop",
            json!({
                "hooks": [{ "type": "command", "command": hook_command(bin, "codex", "stop", scope_id), "timeout": 10 }]
            }),
        ),
    ]
}

pub(super) fn cursor_hooks_map(bin: &str, scope_id: Option<&str>) -> Vec<(&'static str, Value)> {
    vec![
        (
            "sessionStart",
            json!({
                "command": hook_command(bin, "cursor", "session-start", scope_id),
                "timeout": 10
            }),
        ),
        (
            "postToolUse",
            json!({
                "command": hook_command(bin, "cursor", "post-tool-use", scope_id),
                "matcher": "Write|StrReplace|Edit|ApplyPatch|Read|ReadFile|Shell",
                "timeout": 5
            }),
        ),
        (
            "stop",
            json!({
                "command": hook_command(bin, "cursor", "stop", scope_id),
                "timeout": 10
            }),
        ),
    ]
}

pub(super) fn build_hooks_json_value(events: Vec<(&'static str, Value)>) -> Value {
    let mut map = Map::new();
    for (ev, entry) in events {
        map.insert(ev.to_string(), Value::Array(vec![entry]));
    }
    json!({ "hooks": Value::Object(map) })
}

fn strip_managed_hooks_from_array(arr: &mut Vec<Value>, host: &str) -> bool {
    let sig = format!(" hook {} ", host);
    let mut changed = false;
    let mut kept = Vec::with_capacity(arr.len());
    for mut entry in arr.drain(..) {
        if entry
            .get("command")
            .and_then(|c| c.as_str())
            .is_some_and(|cmd| cmd.contains(&sig))
        {
            changed = true;
            continue;
        }
        if let Some(nested) = entry.get_mut("hooks").and_then(|h| h.as_array_mut()) {
            let before = nested.len();
            nested.retain(|item| {
                !item
                    .get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|cmd| cmd.contains(&sig))
            });
            if nested.len() != before {
                changed = true;
                if nested.is_empty() {
                    continue;
                }
            }
        }
        kept.push(entry);
    }
    *arr = kept;
    changed
}

/// Non-destructively merge Chaosfold hooks into `.claude/settings.local.json`, `.codex/hooks.json`,
/// or `.cursor/hooks.json`, preserving all non-hook keys and all third-party hook entries.
pub(super) fn merge_hooks_json(
    path: &Path,
    host: &str,
    desired_events: Vec<(&'static str, Value)>,
) -> Result<()> {
    let mut root = read_json_object_strict(path)?;
    if host == "cursor" {
        root.entry("version".to_string()).or_insert_with(|| json!(1));
    }
    let hooks_val = root
        .entry("hooks".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !hooks_val.is_object() {
        *hooks_val = Value::Object(Map::new());
    }
    let hooks_obj = hooks_val.as_object_mut().expect("hooks object");
    for (event_name, entry) in desired_events {
        let list = hooks_obj
            .entry(event_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if !list.is_array() {
            *list = Value::Array(Vec::new());
        }
        let arr = list.as_array_mut().expect("event hooks array");
        let _ = strip_managed_hooks_from_array(arr, host);
        arr.push(entry);
    }
    write_pretty_json(path, &Value::Object(root))
}

pub(super) fn remove_managed_hooks_from_json(
    path: &Path,
    host: &str,
    out: &mut ProjectUninstallOutcome,
) -> Result<()> {
    if !path.is_file() {
        return Ok(());
    }
    let mut root = read_json_object_strict(path)?;
    let mut changed = false;
    if let Some(hooks_obj) = root.get_mut("hooks").and_then(|v| v.as_object_mut()) {
        let keys: Vec<String> = hooks_obj.keys().cloned().collect();
        for k in keys {
            if let Some(arr) = hooks_obj.get_mut(&k).and_then(|v| v.as_array_mut()) {
                if strip_managed_hooks_from_array(arr, host) {
                    changed = true;
                }
                if arr.is_empty() {
                    hooks_obj.remove(&k);
                }
            }
        }
        if hooks_obj.is_empty() {
            root.remove("hooks");
        }
    }
    if changed {
        if host == "cursor" && root.len() == 1 && root.contains_key("version") {
            root.remove("version");
        }
        if root.is_empty() {
            fs::remove_file(path)?;
            out.removed.push(path.to_path_buf());
        } else {
            write_pretty_json(path, &Value::Object(root))?;
            out.updated.push(path.to_path_buf());
        }
    }
    Ok(())
}
