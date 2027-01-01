use crate::shell::classify_tool_call;
use crate::{HookEventKind, HostKind, NormalizedHookInput, ToolTouchKind};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Detect host plugin installation directories so no-project hooks spawned inside
/// a plugin folder (e.g. `~/.gemini/config/plugins/chaosfold`) are never mistaken
/// for a user workspace.
pub fn is_host_plugin_dir(path: &str) -> bool {
    let norm = path.replace('\\', "/");
    norm.contains("/.gemini/config/plugins/")
        || norm.contains("/.claude/plugins/")
        || norm.contains("/.codex/plugins/")
        || norm.contains("/.cursor/plugins/")
}

fn first_non_empty_array_str(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(|a| a.as_array())
        .and_then(|arr| {
            arr.iter()
                .find_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()))
        })
        .map(|s| s.to_string())
}

pub(crate) fn pick_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
    }
    None
}

/// Pure workspace `cwd` resolver for host hook payloads.
/// Returns `""` for explicit no-project sessions (e.g. Antigravity `workspacePaths: []` or
/// Cursor `workspace_roots: []`) or when the fallback process directory is inside a host plugin folder.
pub fn resolve_hook_cwd(host: HostKind, v: &Value, fallback_cwd: &str) -> String {
    let explicit = match host {
        HostKind::Antigravity => {
            if v.get("workspacePaths").and_then(Value::as_array).is_some() {
                return first_non_empty_array_str(v, "workspacePaths").unwrap_or_default();
            }
            pick_str(v, &["cwd", "workspacePath"])
        }
        HostKind::Cursor => {
            if v.get("workspace_roots").and_then(Value::as_array).is_some() {
                return first_non_empty_array_str(v, "workspace_roots").unwrap_or_default();
            }
            pick_str(v, &["cwd", "working_directory", "workspacePath"])
        }
        HostKind::Codex | HostKind::Claude => pick_str(v, &["cwd", "working_directory"]),
    };
    if let Some(dir) = explicit {
        return dir;
    }
    if (host == HostKind::Antigravity && v.get("workspacePaths").is_some())
        || (host == HostKind::Cursor && v.get("workspace_roots").is_some())
    {
        return String::new();
    }
    if is_host_plugin_dir(fallback_cwd) {
        return String::new();
    }
    fallback_cwd.to_string()
}

fn extract_session_id(host: HostKind, v: &Value) -> String {
    match host {
        HostKind::Antigravity => pick_str(v, &["conversationId", "sessionId", "session_id"]),
        HostKind::Cursor => pick_str(
            v,
            &["conversation_id", "conversationId", "session_id", "sessionId"],
        ),
        HostKind::Codex => pick_str(v, &["thread-id", "thread_id", "session_id"]),
        HostKind::Claude => pick_str(v, &["session_id", "sessionId"]),
    }
    .unwrap_or_else(|| format!("hook-{}-default", host.client_name()))
}

fn resolve_transcript_for_host(
    host: HostKind,
    v: &Value,
    session_id: &str,
    home: Option<&Path>,
    codex_home: Option<&Path>,
    claude_home: Option<&Path>,
) -> Option<String> {
    match host {
        HostKind::Antigravity => pick_str(v, &["transcriptPath", "transcript_path"])
            .or_else(|| resolve_antigravity_transcript_path(home, session_id)),
        HostKind::Cursor => pick_str(v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_cursor_transcript_path(home, session_id)),
        HostKind::Codex => pick_str(v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_codex_transcript_path(codex_home, home, session_id)),
        HostKind::Claude => pick_str(v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_claude_transcript_path(claude_home, home, session_id)),
    }
}

fn should_suppress_stop_nudge(event: HookEventKind, v: &Value) -> bool {
    if event != HookEventKind::Stop {
        return false;
    }
    let already_continued = v
        .get("continuationActive")
        .or_else(|| v.get("stop_hook_active"))
        .or_else(|| v.get("stopHookActive"))
        .and_then(|x| x.as_bool())
        .unwrap_or(false)
        || v.get("loop_count").and_then(|x| x.as_u64()).unwrap_or(0) > 0;
    let non_normal_stop = v
        .get("terminationReason")
        .and_then(|x| x.as_str())
        .map(|r| !r.is_empty() && r != "NO_TOOL_CALL")
        .unwrap_or(false)
        || v.get("status")
            .and_then(|x| x.as_str())
            .is_some_and(|s| matches!(s, "aborted" | "error"));
    already_continued || non_normal_stop
}

fn extract_touched_target(v: &Value, tool_name: Option<&str>) -> (Option<String>, Option<String>) {
    let input = v
        .get("toolCall")
        .and_then(|tc| tc.get("args"))
        .or_else(|| v.get("tool_input"))
        .or_else(|| v.get("toolInput"));
    if let Some(obj) = input {
        if let Some(p) = pick_str(
            obj,
            &[
                "file_path",
                "notebook_path",
                "path",
                "Path",
                "TargetFile",
                "target_file",
                "AbsolutePath",
                "DirectoryPath",
                "SearchPath",
            ],
        ) {
            return (Some(p), None);
        }
        if let Some(cmd) = pick_str(obj, &["command", "CommandLine"]) {
            let short: String = cmd.chars().take(80).collect();
            let full: String = cmd.chars().take(4096).collect();
            return (Some(format!("cmd:{}", short)), Some(full));
        }
    }
    (tool_name.map(|t| format!("tool:{}", t)), None)
}

/// Parse native stdin JSON payload from Claude Code, Codex CLI, Cursor, or Google Antigravity.
pub fn parse_host_hook_stdin(
    host: HostKind,
    event: HookEventKind,
    raw_stdin: &str,
) -> NormalizedHookInput {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let codex_home = std::env::var_os("CODEX_HOME").map(PathBuf::from);
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    parse_host_hook_stdin_with_env(
        host,
        event,
        raw_stdin,
        home.as_deref(),
        codex_home.as_deref(),
        claude_home.as_deref(),
    )
}

pub fn parse_host_hook_stdin_with_env(
    host: HostKind,
    event: HookEventKind,
    raw_stdin: &str,
    home: Option<&Path>,
    codex_home: Option<&Path>,
    claude_home: Option<&Path>,
) -> NormalizedHookInput {
    let v: Value = serde_json::from_str(raw_stdin).unwrap_or_else(|_| json!({}));
    let session_id = extract_session_id(host, &v);
    let fallback_cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let cwd = resolve_hook_cwd(host, &v, &fallback_cwd);
    let transcript_path =
        resolve_transcript_for_host(host, &v, &session_id, home, codex_home, claude_home);

    // Antigravity PostToolUse sends `{ "toolCall": { "name": "...", "args": {...} } }`.
    let tool_name = v
        .get("toolCall")
        .and_then(|tc| tc.get("name"))
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .or_else(|| pick_str(&v, &["tool_name", "toolName", "stepType"]));
    let (touched_target, raw_command) = extract_touched_target(&v, tool_name.as_deref());
    let touch_kind = classify_tool_call(tool_name.as_deref(), raw_command.as_deref());
    let is_read_only = touch_kind == ToolTouchKind::None;
    let turn_chars = pick_str(
        &v,
        &[
            "last-assistant-message",
            "lastAssistantMessage",
            "assistantResponse",
            "prompt",
        ],
    )
    .map(|s| s.chars().count());
    let suppress_stop_nudge = should_suppress_stop_nudge(event, &v);

    NormalizedHookInput {
        host,
        event,
        session_id,
        cwd,
        scope_id: None,
        transcript_path,
        tool_name,
        touched_target,
        raw_command,
        is_read_only,
        touch_kind,
        turn_chars,
        suppress_stop_nudge,
    }
}

fn is_safe_hook_session_id(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with("hook-")
        && !raw.contains('/')
        && !raw.contains('\\')
        && !raw.contains("..")
}

/// Derive Antigravity's on-disk conversation transcript path from `conversationId` when
/// the host hook payload omits an explicit `transcriptPath`.
pub fn resolve_antigravity_transcript_path(
    home: Option<&Path>,
    conversation_id: &str,
) -> Option<String> {
    let cid = conversation_id.trim();
    if !is_safe_hook_session_id(cid) {
        return None;
    }
    let candidate = home?
        .join(".gemini/antigravity/brain")
        .join(cid)
        .join(".system_generated/logs/transcript.jsonl");
    candidate
        .is_file()
        .then(|| candidate.to_string_lossy().to_string())
}

fn find_codex_rollout_in_dir(
    dir: &Path,
    suffix: &str,
    exact: &str,
    max_depth: usize,
) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    let mut matched_files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() && max_depth > 0 {
            subdirs.push((name, path));
        } else if path.is_file() && (name == exact || name.ends_with(suffix)) {
            matched_files.push((name, path));
        }
    }
    if !matched_files.is_empty() {
        matched_files.sort_by(|a, b| b.0.cmp(&a.0));
        return Some(matched_files.remove(0).1);
    }
    subdirs.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, sub) in subdirs {
        if let Some(found) = find_codex_rollout_in_dir(&sub, suffix, exact, max_depth - 1) {
            return Some(found);
        }
    }
    None
}

/// Derive Codex's rollout JSONL path (`$CODEX_HOME/sessions/YYYY/MM/DD/rollout-<ts>-<thread-id>.jsonl`
/// or `~/.codex/sessions/...`) when the host hook payload omits an explicit `transcript_path`.
pub fn resolve_codex_transcript_path(
    codex_home: Option<&Path>,
    home: Option<&Path>,
    session_id: &str,
) -> Option<String> {
    let sid = session_id.trim();
    if !is_safe_hook_session_id(sid) {
        return None;
    }
    let sessions_dir = match codex_home.filter(|p| !p.as_os_str().is_empty()) {
        Some(ch) => ch.join("sessions"),
        None => home?.join(".codex/sessions"),
    };
    let suffix = format!("-{sid}.jsonl");
    let exact = format!("{sid}.jsonl");
    find_codex_rollout_in_dir(&sessions_dir, &suffix, &exact, 3)
        .map(|p| p.to_string_lossy().to_string())
}

fn sorted_child_dirs(parent: &Path) -> Option<Vec<(String, PathBuf)>> {
    let entries = std::fs::read_dir(parent).ok()?;
    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            p.is_dir()
                .then(|| (e.file_name().to_string_lossy().to_string(), p))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Some(dirs)
}

/// Derive Claude Code's transcript JSONL path (`$CLAUDE_CONFIG_DIR/projects/<project>/<session_id>.jsonl`
/// or `~/.claude/projects/<project>/<session_id>.jsonl`) when the host hook payload omits an explicit `transcript_path`.
pub fn resolve_claude_transcript_path(
    claude_home: Option<&Path>,
    home: Option<&Path>,
    session_id: &str,
) -> Option<String> {
    let sid = session_id.trim();
    if !is_safe_hook_session_id(sid) {
        return None;
    }
    let projects_dir = match claude_home.filter(|p| !p.as_os_str().is_empty()) {
        Some(ch) => ch.join("projects"),
        None => home?.join(".claude/projects"),
    };
    for (_, proj_dir) in sorted_child_dirs(&projects_dir)? {
        let candidate = proj_dir.join(format!("{sid}.jsonl"));
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

/// Derive Cursor's transcript JSONL path (`~/.cursor/projects/<project>/agent-transcripts/<cid>/<cid>.jsonl`)
/// when the host hook payload omits an explicit `transcript_path`.
pub fn resolve_cursor_transcript_path(home: Option<&Path>, conversation_id: &str) -> Option<String> {
    let cid = conversation_id.trim();
    if !is_safe_hook_session_id(cid) {
        return None;
    }
    let projects_dir = home?.join(".cursor/projects");
    let exact = format!("{cid}.jsonl");
    for (_, proj_dir) in sorted_child_dirs(&projects_dir)? {
        let base = proj_dir.join("agent-transcripts");
        for cand in [base.join(cid).join(&exact), base.join(&exact)] {
            if cand.is_file() {
                return Some(cand.to_string_lossy().to_string());
            }
        }
    }
    None
}
