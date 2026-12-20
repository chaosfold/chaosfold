use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    Claude,
    Codex,
    Antigravity,
    Cursor,
}

impl HostKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_lowercase().as_str() {
            "claude" | "claude-code" | "claudecode" => Ok(Self::Claude),
            "codex" | "codex-cli" => Ok(Self::Codex),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "cursor" | "cursor-ide" | "cursor-agent" => Ok(Self::Cursor),
            other => Err(anyhow!("unsupported hook host '{}'", other)),
        }
    }

    pub fn client_name(&self) -> &'static str {
        match self {
            Self::Claude => "claude-code",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Cursor => "cursor",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HookEventKind {
    SessionStart,
    UserPromptSubmit,
    PreInvocation,
    PostToolUse,
    Stop,
}

impl HookEventKind {
    pub fn parse(s: &str) -> Result<Self> {
        match s.to_lowercase().replace('-', "_").as_str() {
            "session_start" | "sessionstart" => Ok(Self::SessionStart),
            "user_prompt_submit"
            | "userpromptsubmit"
            | "before_submit_prompt"
            | "beforesubmitprompt" => Ok(Self::UserPromptSubmit),
            "pre_invocation" | "preinvocation" => Ok(Self::PreInvocation),
            "post_tool_use" | "posttooluse" | "after_tool" => Ok(Self::PostToolUse),
            "stop" | "session_end" | "sessionend" | "agent_turn_complete" => Ok(Self::Stop),
            other => Err(anyhow!("unsupported hook event '{}'", other)),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ToolTouchKind {
    None,
    Exploration,
    #[default]
    Mutation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedHookInput {
    pub host: HostKind,
    pub event: HookEventKind,
    pub session_id: String,
    pub cwd: String,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub transcript_path: Option<String>,
    pub tool_name: Option<String>,
    pub touched_target: Option<String>,
    #[serde(default)]
    pub raw_command: Option<String>,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub touch_kind: ToolTouchKind,
    #[serde(default)]
    pub turn_chars: Option<usize>,
    #[serde(default)]
    pub suppress_stop_nudge: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookDaemonDecision {
    pub inject_context: Option<String>,
    pub reminder: Option<String>,
    pub touched_count: usize,
}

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

/// Pure workspace `cwd` resolver for host hook payloads.
/// Returns `""` for explicit no-project sessions (e.g. Antigravity `workspacePaths: []` or
/// Cursor `workspace_roots: []`) or when the fallback process directory is inside a host plugin folder.
pub fn resolve_hook_cwd(host: HostKind, v: &Value, fallback_cwd: &str) -> String {
    let explicit = match host {
        HostKind::Antigravity => first_non_empty_array_str(v, "workspacePaths")
            .or_else(|| pick_str(v, &["cwd", "workspacePath"])),
        HostKind::Cursor => first_non_empty_array_str(v, "workspace_roots")
            .or_else(|| pick_str(v, &["cwd", "working_directory", "workspacePath"])),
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

/// Parse native stdin JSON payload from Claude Code, Codex CLI, Cursor, or Google Antigravity.
pub fn parse_host_hook_stdin(
    host: HostKind,
    event: HookEventKind,
    raw_stdin: &str,
) -> NormalizedHookInput {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let codex_home = std::env::var_os("CODEX_HOME").map(std::path::PathBuf::from);
    let claude_home = std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from);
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
    home: Option<&std::path::Path>,
    codex_home: Option<&std::path::Path>,
    claude_home: Option<&std::path::Path>,
) -> NormalizedHookInput {
    let v: Value = serde_json::from_str(raw_stdin).unwrap_or_else(|_| json!({}));

    let session_id = match host {
        HostKind::Antigravity => pick_str(&v, &["conversationId", "sessionId", "session_id"]),
        HostKind::Cursor => pick_str(
            &v,
            &["conversation_id", "conversationId", "session_id", "sessionId"],
        ),
        HostKind::Codex => pick_str(&v, &["thread-id", "thread_id", "session_id"]),
        HostKind::Claude => pick_str(&v, &["session_id", "sessionId"]),
    }
    .unwrap_or_else(|| format!("hook-{}-default", host.client_name()));

    let fallback_cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let cwd = resolve_hook_cwd(host, &v, &fallback_cwd);

    let transcript_path = match host {
        HostKind::Antigravity => pick_str(&v, &["transcriptPath", "transcript_path"])
            .or_else(|| resolve_antigravity_transcript_path(home, &session_id)),
        HostKind::Cursor => pick_str(&v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_cursor_transcript_path(home, &session_id)),
        HostKind::Codex => pick_str(&v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_codex_transcript_path(codex_home, home, &session_id)),
        HostKind::Claude => pick_str(&v, &["transcript_path", "transcriptPath"])
            .or_else(|| resolve_claude_transcript_path(claude_home, home, &session_id)),
    };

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
        &["last-assistant-message", "lastAssistantMessage", "assistantResponse", "prompt"],
    )
    .map(|s| s.chars().count());

    // Prevent infinite Stop continuation loops and avoid nudging on user cancel / error.
    let suppress_stop_nudge = if event == HookEventKind::Stop {
        let already_continued = v
            .get("continuationActive")
            .or_else(|| v.get("stop_hook_active"))
            .or_else(|| v.get("stopHookActive"))
            .and_then(|x| x.as_bool())
            .unwrap_or(false)
            || v.get("loop_count")
                .and_then(|x| x.as_u64())
                .unwrap_or(0)
                > 0;
        let non_normal_stop = v
            .get("terminationReason")
            .and_then(|x| x.as_str())
            .map(|r| !r.is_empty() && r != "NO_TOOL_CALL")
            .unwrap_or(false)
            || v.get("status")
                .and_then(|x| x.as_str())
                .is_some_and(|s| matches!(s, "aborted" | "error"));
        already_continued || non_normal_stop
    } else {
        false
    };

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
    home: Option<&std::path::Path>,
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
    if candidate.is_file() {
        Some(candidate.to_string_lossy().to_string())
    } else {
        None
    }
}

fn find_codex_rollout_in_dir(
    dir: &std::path::Path,
    suffix: &str,
    exact: &str,
    max_depth: usize,
) -> Option<std::path::PathBuf> {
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
    codex_home: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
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

/// Derive Claude Code's transcript JSONL path (`$CLAUDE_CONFIG_DIR/projects/<project>/<session_id>.jsonl`
/// or `~/.claude/projects/<project>/<session_id>.jsonl`) when the host hook payload omits an explicit `transcript_path`.
pub fn resolve_claude_transcript_path(
    claude_home: Option<&std::path::Path>,
    home: Option<&std::path::Path>,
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
    let entries = std::fs::read_dir(&projects_dir).ok()?;
    let mut dirs: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            p.is_dir()
                .then(|| (e.file_name().to_string_lossy().to_string(), p))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, proj_dir) in dirs {
        let candidate = proj_dir.join(format!("{sid}.jsonl"));
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

/// Derive Cursor's transcript JSONL path (`~/.cursor/projects/<project>/agent-transcripts/<cid>/<cid>.jsonl`)
/// when the host hook payload omits an explicit `transcript_path`.
pub fn resolve_cursor_transcript_path(
    home: Option<&std::path::Path>,
    conversation_id: &str,
) -> Option<String> {
    let cid = conversation_id.trim();
    if !is_safe_hook_session_id(cid) {
        return None;
    }
    let projects_dir = home?.join(".cursor/projects");
    let entries = std::fs::read_dir(&projects_dir).ok()?;
    let mut dirs: Vec<(String, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            p.is_dir()
                .then(|| (e.file_name().to_string_lossy().to_string(), p))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    let exact = format!("{cid}.jsonl");
    for (_, proj_dir) in dirs {
        let base = proj_dir.join("agent-transcripts");
        for cand in [base.join(cid).join(&exact), base.join(&exact)] {
            if cand.is_file() {
                return Some(cand.to_string_lossy().to_string());
            }
        }
    }
    None
}

pub fn classify_tool_call(tool_name: Option<&str>, raw_command: Option<&str>) -> ToolTouchKind {
    let Some(name) = tool_name else {
        return ToolTouchKind::Mutation;
    };
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "read_file"
            | "readfile"
            | "view_file"
            | "view_file_outline"
            | "view_code_item"
            | "read"
            | "list_dir"
            | "ls"
            | "find_by_name"
            | "find_files"
            | "grep_search"
            | "glob"
            | "grep"
            | "search_web"
            | "manage_task"
            | "updatecurrentstep"
            | "getdynamictools"
            | "await"
            | "awaitshell"
    ) {
        return ToolTouchKind::None;
    }
    if matches!(
        lower.as_str(),
        "run_command" | "bash" | "shell" | "exec_command" | "terminal"
    ) {
        return raw_command
            .map(classify_shell_command)
            .unwrap_or(ToolTouchKind::Exploration);
    }
    ToolTouchKind::Mutation
}

/// Strip heredoc bodies (`<<EOF`, `<<'EOF'`, `<<"EOF"`, `<<-EOF`) from a multi-line shell script
/// so Markdown tables, `->` arrows, and quoted payloads inside heredocs never confuse shell parsing.
pub fn strip_heredocs(cmd: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut pending_delims: Vec<String> = Vec::new();

    for line in cmd.lines() {
        if let Some(delim) = pending_delims.first() {
            if line.trim() == delim.as_str() {
                pending_delims.remove(0);
            }
            continue;
        }
        let cleaned = strip_heredoc_markers_on_line(line, &mut pending_delims);
        out_lines.push(cleaned);
    }
    out_lines.join("\n")
}

fn strip_heredoc_markers_on_line(line: &str, pending_delims: &mut Vec<String>) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                out.push('\\');
                i += 1;
                let ch = line[i..].chars().next().expect("valid utf8 boundary");
                out.push(ch);
                i += ch.len_utf8();
                continue;
            }
            if b == q {
                quote = None;
            }
            let ch = line[i..].chars().next().expect("valid utf8 boundary");
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'<' && i + 1 < bytes.len() && bytes[i + 1] == b'<' {
            // Skip `<<<` here-string cleanly
            if i + 2 < bytes.len() && bytes[i + 2] == b'<' {
                out.push_str("<<<");
                i += 3;
                continue;
            }
            let mut j = i + 2;
            if j < bytes.len() && bytes[j] == b'-' {
                j += 1;
            }
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t') {
                j += 1;
            }
            let mut delim = String::new();
            while j < bytes.len() {
                let ch = line[j..].chars().next().expect("valid utf8 boundary");
                if matches!(ch, ' ' | '\t' | ';' | '|' | '&' | ')' | '>' | '<') {
                    break;
                }
                if ch != '\'' && ch != '"' && ch != '\\' {
                    delim.push(ch);
                }
                j += ch.len_utf8();
            }
            if !delim.is_empty() {
                pending_delims.push(delim);
                out.push(' ');
                i = j;
                continue;
            }
        }
        let ch = line[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn harmless_redirection_len(bytes: &[u8], gt_idx: usize) -> Option<usize> {
    let rest = std::str::from_utf8(&bytes[gt_idx..]).ok()?;
    for prefix in [">&1", ">&2", ">/dev/null", "> /dev/null"] {
        if rest.starts_with(prefix) {
            return Some(prefix.len());
        }
    }
    None
}

fn push_pipeline(pipelines: &mut Vec<Vec<String>>, current: &mut Vec<String>) {
    if !current.is_empty() {
        pipelines.push(std::mem::take(current));
    }
}

fn split_shell_pipelines(cmd: &str) -> (Vec<Vec<String>>, bool) {
    let mut pipelines: Vec<Vec<String>> = Vec::new();
    let mut current_pipeline: Vec<String> = Vec::new();
    let bytes = cmd.as_bytes();
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    let mut i = 0usize;
    let mut has_file_redirect = false;

    let flush_stage = |seg_raw: &str, cur_pipe: &mut Vec<String>| {
        let s = seg_raw.trim();
        if !s.is_empty() {
            cur_pipe.push(s.to_string());
        }
    };

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && q == b'"' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b'>' => {
                if let Some(skip) = harmless_redirection_len(bytes, i) {
                    i += skip;
                } else {
                    has_file_redirect = true;
                    i += 1;
                }
            }
            b'|' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    push_pipeline(&mut pipelines, &mut current_pipeline);
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            b';' | b'\n' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                push_pipeline(&mut pipelines, &mut current_pipeline);
                i += 1;
                start = i;
            }
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                flush_stage(&cmd[start..i], &mut current_pipeline);
                push_pipeline(&mut pipelines, &mut current_pipeline);
                i += 2;
                start = i;
            }
            _ => i += 1,
        }
    }
    flush_stage(&cmd[start..], &mut current_pipeline);
    push_pipeline(&mut pipelines, &mut current_pipeline);
    (pipelines, has_file_redirect)
}

fn extract_stage_bin_and_args(stage: &str) -> Option<(&str, Vec<&str>)> {
    let tokens: Vec<&str> = stage.split_whitespace().collect();
    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx];
        if matches!(tok, "do" | "then" | "else" | "elif" | "!") {
            idx += 1;
            continue;
        }
        if tok.contains('=') && !tok.starts_with('-') {
            if tok.contains("$(") && !tok.contains(')') {
                idx += 1;
                while idx < tokens.len() && !tokens[idx].contains(')') {
                    idx += 1;
                }
            }
            idx += 1;
            continue;
        }
        break;
    }
    let raw_bin = *tokens.get(idx)?;
    if matches!(raw_bin, "for" | "in" | "done" | "fi" | "if" | "while") {
        return None;
    }
    let clean_bin = raw_bin.trim_matches(|c| c == '"' || c == '\'');
    let bin = clean_bin.rsplit('/').next().unwrap_or(clean_bin);
    Some((bin, tokens[idx + 1..].to_vec()))
}

fn is_cli_control_pipeline(stages: &[String]) -> bool {
    let mut has_cli = false;
    for stage in stages {
        let Some((bin, _)) = extract_stage_bin_and_args(stage) else {
            continue;
        };
        if bin == kernel_core::branding::CLI_BIN {
            has_cli = true;
            continue;
        }
        if !matches!(
            bin,
            "cat" | "echo" | "printf" | "jq" | "head" | "tail" | "python" | "python3" | "set"
                | "export" | "unset" | "true" | "false"
        ) {
            return false;
        }
    }
    has_cli
}

fn is_read_only_sqlite(stage: &str) -> bool {
    let upper = stage.to_ascii_uppercase();
    let has_read = upper.contains("SELECT ")
        || upper.contains(".SCHEMA")
        || upper.contains(".TABLES")
        || upper.contains("PRAGMA ");
    let has_write = upper.contains("INSERT ")
        || upper.contains("UPDATE ")
        || upper.contains("DELETE ")
        || upper.contains("DROP ")
        || upper.contains("ALTER ")
        || upper.contains("CREATE ")
        || upper.contains("REPLACE ");
    has_read && !has_write
}

fn classify_shell_stage(stage: &str) -> (ToolTouchKind, bool) {
    let Some((bin, rest)) = extract_stage_bin_and_args(stage) else {
        return (ToolTouchKind::None, false);
    };
    let kind = match bin {
        "ls" | "ll" | "pwd" | "cat" | "head" | "tail" | "wc" | "grep" | "egrep" | "fgrep"
        | "rg" | "ag" | "find" | "fd" | "stat" | "file" | "du" | "df" | "mount" | "which"
        | "whereis" | "type" | "echo" | "printf" | "env" | "printenv" | "whoami" | "id"
        | "uname" | "uptime" | "sw_vers" | "date" | "ps" | "pgrep" | "lsof" | "jq" | "cut"
        | "sort" | "uniq" | "tr" | "awk" | "sed" | "diff" | "cmp" | "shasum" | "sha256sum"
        | "md5" | "tree" | "realpath" | "dirname" | "basename" | "readlink" | "test" | "["
        | "true" | "false" | "set" | "export" | "unset" => ToolTouchKind::None,
        b if b == kernel_core::branding::CLI_BIN => ToolTouchKind::None,
        "git" => {
            if is_read_only_git_subcommand(&rest) {
                ToolTouchKind::None
            } else if is_mutating_git_subcommand(&rest) {
                ToolTouchKind::Mutation
            } else {
                ToolTouchKind::Exploration
            }
        }
        "curl" => {
            if rest.iter().any(|t| {
                matches!(
                    *t,
                    "-X" | "--request" | "-d" | "--data" | "--data-raw" | "-F" | "--form" | "-T"
                        | "-o" | "-O"
                )
            }) {
                ToolTouchKind::Mutation
            } else {
                ToolTouchKind::None
            }
        }
        "launchctl" => {
            if rest
                .first()
                .is_some_and(|s| matches!(*s, "list" | "print" | "print-disabled"))
            {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        "crontab" => {
            if rest.contains(&"-l") && !rest.iter().any(|s| matches!(*s, "-e" | "-r")) {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        "sqlite3" => {
            if is_read_only_sqlite(stage) {
                ToolTouchKind::None
            } else {
                ToolTouchKind::Mutation
            }
        }
        "rm" | "mv" | "cp" | "mkdir" | "rmdir" | "touch" | "chmod" | "chown" | "ln" | "tee"
        | "kill" | "pkill" | "killall" => ToolTouchKind::Mutation,
        "cargo" | "npm" | "pnpm" | "yarn" | "brew" | "pip" | "pip3" => {
            if rest.first().is_some_and(|s| {
                matches!(
                    *s,
                    "install" | "uninstall" | "add" | "remove" | "build" | "publish" | "update"
                        | "upgrade"
                )
            }) {
                ToolTouchKind::Mutation
            } else {
                ToolTouchKind::Exploration
            }
        }
        _ => ToolTouchKind::Exploration,
    };
    (kind, true)
}

/// Classify a shell command into `None` (pure read-only or CLI control-plane),
/// `Exploration` (diagnostic/test/script without obvious writes), or `Mutation` (writes/edits).
pub fn classify_shell_command(cmd: &str) -> ToolTouchKind {
    let stripped = strip_heredocs(cmd);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return ToolTouchKind::Exploration;
    }
    if stripped.contains("sed -i") {
        return ToolTouchKind::Mutation;
    }
    let (pipelines, has_file_redirect) = split_shell_pipelines(trimmed);
    if has_file_redirect {
        return ToolTouchKind::Mutation;
    }
    let mut worst = ToolTouchKind::None;
    let mut saw_command = false;
    for stages in &pipelines {
        if is_cli_control_pipeline(stages) {
            saw_command = true;
            continue;
        }
        for stage in stages {
            let (kind, is_cmd) = classify_shell_stage(stage);
            if is_cmd {
                saw_command = true;
            }
            match (worst, kind) {
                (ToolTouchKind::Mutation, _) | (_, ToolTouchKind::Mutation) => {
                    worst = ToolTouchKind::Mutation;
                }
                (ToolTouchKind::Exploration, _) | (_, ToolTouchKind::Exploration) => {
                    worst = ToolTouchKind::Exploration;
                }
                _ => {}
            }
        }
    }
    if !saw_command {
        return ToolTouchKind::Exploration;
    }
    worst
}

/// Conservative heuristic classifying purely observational shell commands & CLI control-plane
/// commands (including heredoc payloads) as read-only so Stop hooks do not falsely count them
/// as modified workspace items.
pub fn is_read_only_shell_command(cmd: &str) -> bool {
    classify_shell_command(cmd) == ToolTouchKind::None
}

fn is_mutating_git_subcommand(args: &[&str]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i];
        if a == "-C" || a == "--git-dir" || a == "--work-tree" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        const MUTATING: &[&str] = &[
            "add", "commit", "push", "pull", "merge", "rebase", "checkout", "switch",
            "reset", "stash", "cherry-pick", "apply", "rm", "mv", "clean",
        ];
        return MUTATING.contains(&a);
    }
    false
}

fn is_read_only_git_subcommand(args: &[&str]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i];
        if a == "-C" || a == "--git-dir" || a == "--work-tree" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return matches!(
            a,
            "status"
                | "log"
                | "diff"
                | "show"
                | "branch"
                | "remote"
                | "rev-parse"
                | "ls-files"
                | "ls-tree"
                | "ls-remote"
                | "describe"
                | "tag"
        );
    }
    false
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

fn pick_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
    }
    None
}

/// Format the daemon's hook decision back into each host's expected stdout JSON contract.
pub fn format_host_hook_stdout(
    host: HostKind,
    event: HookEventKind,
    decision: &HookDaemonDecision,
) -> Value {
    let message = decision
        .inject_context
        .as_deref()
        .or(decision.reminder.as_deref());

    match (host, event) {
        (
            HostKind::Claude,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PostToolUse,
        ) => {
            if let Some(ctx) = message {
                let ev_name = match event {
                    HookEventKind::SessionStart => "SessionStart",
                    HookEventKind::UserPromptSubmit => "UserPromptSubmit",
                    _ => "PostToolUse",
                };
                json!({
                    "hookSpecificOutput": {
                        "hookEventName": ev_name,
                        "additionalContext": ctx
                    }
                })
            } else {
                json!({})
            }
        }
        // Claude Code Stop official contract: { "decision": "block", "reason": "..." } or {}
        (HostKind::Claude, HookEventKind::Stop) => {
            if let Some(rem) = &decision.reminder {
                json!({
                    "decision": "block",
                    "reason": rem
                })
            } else {
                json!({})
            }
        }
        // Antigravity SessionStart / UserPromptSubmit / PreInvocation official contract:
        // { "injectSteps": [{ "systemMessage": { "systemMessage": "..." } }] }
        (
            HostKind::Antigravity,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PreInvocation,
        ) => {
            if let Some(ctx) = message {
                json!({
                    "injectSteps": [
                        {
                            "systemMessage": {
                                "systemMessage": ctx
                            }
                        }
                    ]
                })
            } else {
                json!({})
            }
        }
        // Antigravity Stop official contract: { "decision": "continue", "reason": "..." } or {}
        (HostKind::Antigravity, HookEventKind::Stop) => {
            if let Some(rem) = &decision.reminder {
                json!({
                    "decision": "continue",
                    "reason": rem
                })
            } else {
                json!({})
            }
        }
        // Codex SessionStart / UserPromptSubmit / PostToolUse official contract
        (
            HostKind::Codex,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PostToolUse,
        ) => {
            if let Some(ctx) = message {
                let ev_name = match event {
                    HookEventKind::SessionStart => "SessionStart",
                    HookEventKind::UserPromptSubmit => "UserPromptSubmit",
                    _ => "PostToolUse",
                };
                json!({
                    "hookSpecificOutput": {
                        "hookEventName": ev_name,
                        "additionalContext": ctx
                    }
                })
            } else {
                json!({})
            }
        }
        // Codex Stop official contract: { "decision": "block", "reason": "..." } or { "continue": true }
        (HostKind::Codex, HookEventKind::Stop) => {
            if let Some(rem) = &decision.reminder {
                json!({
                    "decision": "block",
                    "reason": rem
                })
            } else {
                json!({ "continue": true })
            }
        }
        // Cursor sessionStart / beforeSubmitPrompt / postToolUse contract: { "additional_context": "..." } or {}
        (
            HostKind::Cursor,
            HookEventKind::SessionStart
            | HookEventKind::UserPromptSubmit
            | HookEventKind::PostToolUse,
        ) => {
            if let Some(ctx) = message {
                json!({
                    "additional_context": ctx
                })
            } else {
                json!({})
            }
        }
        // Cursor stop official contract: { "followup_message": "..." } or {}
        (HostKind::Cursor, HookEventKind::Stop) => {
            if let Some(rem) = &decision.reminder {
                json!({
                    "followup_message": rem
                })
            } else {
                json!({})
            }
        }
        _ => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_three_host_payloads() {
        let claude = parse_host_hook_stdin(
            HostKind::Claude,
            HookEventKind::PostToolUse,
            r#"{"session_id":"c-1","cwd":"/ws/a","tool_name":"Edit","tool_input":{"file_path":"src/main.rs"}}"#,
        );
        assert_eq!(claude.session_id, "c-1");
        assert_eq!(claude.touched_target.as_deref(), Some("src/main.rs"));

        let codex = parse_host_hook_stdin(
            HostKind::Codex,
            HookEventKind::Stop,
            r#"{"thread-id":"t-9","cwd":"/ws/b","stop_hook_active":true}"#,
        );
        assert_eq!(codex.session_id, "t-9");
        assert_eq!(codex.cwd, "/ws/b");
        assert!(codex.suppress_stop_nudge);

        let agy_start = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::SessionStart,
            r#"{"conversationId":"agy-42","workspacePaths":["/ws/c"],"transcriptPath":"/tmp/t.jsonl"}"#,
        );
        assert_eq!(agy_start.session_id, "agy-42");
        assert_eq!(agy_start.cwd, "/ws/c");
        assert_eq!(agy_start.transcript_path.as_deref(), Some("/tmp/t.jsonl"));

        // No-project Antigravity sessions (empty/whitespace workspacePaths or plugin install dir fallback)
        let agy_no_proj = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::SessionStart,
            r#"{"conversationId":"agy-np-1","workspacePaths":[]}"#,
        );
        assert_eq!(agy_no_proj.cwd, "");
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Antigravity,
                &json!({"workspacePaths": ["  ", ""]}),
                "/Users/u/workspace/real"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Antigravity,
                &json!({}),
                "/Users/u/.gemini/config/plugins/chaosfold"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Claude,
                &json!({}),
                "/Users/u/.claude/plugins/chaosfold"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Codex,
                &json!({}),
                "/Users/u/.codex/plugins/chaosfold"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Cursor,
                &json!({}),
                "/Users/u/.cursor/plugins/chaosfold"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Cursor,
                &json!({"workspace_roots": []}),
                "/Users/u/workspace/real"
            ),
            ""
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Cursor,
                &json!({"workspace_roots": ["/ws/cur"]}),
                "/Users/u/workspace/real"
            ),
            "/ws/cur"
        );
        assert_eq!(
            resolve_hook_cwd(
                HostKind::Cursor,
                &json!({"cwd": "/ws/cur-fallback"}),
                "/Users/u/workspace/real"
            ),
            "/ws/cur-fallback"
        );
        assert_eq!(
            resolve_hook_cwd(HostKind::Antigravity, &json!({}), "/Users/u/workspace/real"),
            "/Users/u/workspace/real"
        );

        let agy_tool = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::PostToolUse,
            r#"{"conversationId":"agy-42","cwd":"/ws/c","toolCall":{"name":"edit_file","args":{"Path":"/ws/c/lib.rs"}}}"#,
        );
        assert_eq!(agy_tool.tool_name.as_deref(), Some("edit_file"));
        assert_eq!(agy_tool.touched_target.as_deref(), Some("/ws/c/lib.rs"));

        let agy_out = format_host_hook_stdout(
            HostKind::Antigravity,
            HookEventKind::SessionStart,
            &HookDaemonDecision {
                inject_context: Some("hello".into()),
                reminder: None,
                touched_count: 0,
            },
        );
        assert_eq!(
            agy_out["injectSteps"][0]["systemMessage"]["systemMessage"],
            "hello"
        );
    }

    #[test]
    fn covers_all_host_event_parsers_fallbacks_and_formatters() {
        // HostKind parse & client_name
        assert_eq!(HostKind::parse("claude").unwrap(), HostKind::Claude);
        assert_eq!(HostKind::parse("claude-code").unwrap(), HostKind::Claude);
        assert_eq!(HostKind::parse("claudecode").unwrap(), HostKind::Claude);
        assert_eq!(HostKind::parse("codex").unwrap(), HostKind::Codex);
        assert_eq!(HostKind::parse("codex-cli").unwrap(), HostKind::Codex);
        assert_eq!(HostKind::parse("antigravity").unwrap(), HostKind::Antigravity);
        assert_eq!(HostKind::parse("agy").unwrap(), HostKind::Antigravity);
        assert_eq!(HostKind::parse("cursor").unwrap(), HostKind::Cursor);
        assert_eq!(HostKind::parse("cursor-ide").unwrap(), HostKind::Cursor);
        assert_eq!(HostKind::parse("cursor-agent").unwrap(), HostKind::Cursor);
        assert!(HostKind::parse("unknown").is_err());

        assert_eq!(HostKind::Claude.client_name(), "claude-code");
        assert_eq!(HostKind::Codex.client_name(), "codex");
        assert_eq!(HostKind::Antigravity.client_name(), "antigravity");
        assert_eq!(HostKind::Cursor.client_name(), "cursor");

        // HookEventKind parse
        assert_eq!(HookEventKind::parse("session_start").unwrap(), HookEventKind::SessionStart);
        assert_eq!(HookEventKind::parse("SessionStart").unwrap(), HookEventKind::SessionStart);
        assert_eq!(
            HookEventKind::parse("user-prompt-submit").unwrap(),
            HookEventKind::UserPromptSubmit
        );
        assert_eq!(
            HookEventKind::parse("beforeSubmitPrompt").unwrap(),
            HookEventKind::UserPromptSubmit
        );
        assert_eq!(HookEventKind::parse("PreInvocation").unwrap(), HookEventKind::PreInvocation);
        assert_eq!(HookEventKind::parse("pre-invocation").unwrap(), HookEventKind::PreInvocation);
        assert_eq!(HookEventKind::parse("PostToolUse").unwrap(), HookEventKind::PostToolUse);
        assert_eq!(HookEventKind::parse("after_tool").unwrap(), HookEventKind::PostToolUse);
        assert_eq!(HookEventKind::parse("stop").unwrap(), HookEventKind::Stop);
        assert_eq!(HookEventKind::parse("session_end").unwrap(), HookEventKind::Stop);
        assert_eq!(HookEventKind::parse("agent_turn_complete").unwrap(), HookEventKind::Stop);
        assert!(HookEventKind::parse("nope").is_err());

        // Invalid JSON -> defaults session_id & current_dir cwd
        let fallback = parse_host_hook_stdin(HostKind::Claude, HookEventKind::SessionStart, "not-json");
        assert_eq!(fallback.session_id, "hook-claude-code-default");
        assert!(!fallback.cwd.is_empty());

        // Antigravity cwd fallback + whitespace-only value skipped + terminationReason branches
        let agy_term = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::Stop,
            r#"{"conversationId":"  ","sessionId":"s2","cwd":"/ws/x","terminationReason":"USER_CANCEL"}"#,
        );
        assert_eq!(agy_term.session_id, "s2");
        assert_eq!(agy_term.cwd, "/ws/x");
        assert!(agy_term.suppress_stop_nudge);

        let agy_normal_stop = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::Stop,
            r#"{"conversationId":"s3","cwd":"/ws/x","terminationReason":"NO_TOOL_CALL"}"#,
        );
        assert!(!agy_normal_stop.suppress_stop_nudge);

        let agy_camel_active = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::Stop,
            r#"{"conversationId":"s3b","cwd":"/ws/x","stopHookActive":true}"#,
        );
        assert!(agy_camel_active.suppress_stop_nudge);

        // extract_touched_target: command, toolInput fallback, bare tool_name fallback
        let cmd_hook = parse_host_hook_stdin(
            HostKind::Claude,
            HookEventKind::PostToolUse,
            r#"{"session_id":"s4","cwd":"/ws","tool_name":"Bash","toolInput":{"CommandLine":"cargo test --workspace"}}"#,
        );
        assert_eq!(cmd_hook.touched_target.as_deref(), Some("cmd:cargo test --workspace"));
        assert_eq!(cmd_hook.raw_command.as_deref(), Some("cargo test --workspace"));
        assert!(!cmd_hook.is_read_only);

        let bare_tool = parse_host_hook_stdin(
            HostKind::Codex,
            HookEventKind::PostToolUse,
            r#"{"session_id":"s5","cwd":"/ws","tool_name":"Read","tool_input":{"other":"ignored"}}"#,
        );
        assert_eq!(bare_tool.touched_target.as_deref(), Some("tool:Read"));
        assert!(bare_tool.is_read_only);
        assert!(bare_tool.raw_command.is_none());

        // format_host_hook_stdout: every arm (with message and empty)
        let with_ctx = HookDaemonDecision {
            inject_context: Some("ctx".into()),
            reminder: None,
            touched_count: 1,
        };
        let with_rem = HookDaemonDecision {
            inject_context: None,
            reminder: Some("save now".into()),
            touched_count: 2,
        };
        let empty = HookDaemonDecision {
            inject_context: None,
            reminder: None,
            touched_count: 0,
        };

        // Claude
        assert_eq!(
            format_host_hook_stdout(HostKind::Claude, HookEventKind::SessionStart, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Claude, HookEventKind::UserPromptSubmit, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Claude, HookEventKind::SessionStart, &empty),
            json!({})
        );
        let claude_stop = format_host_hook_stdout(HostKind::Claude, HookEventKind::Stop, &with_rem);
        assert_eq!(claude_stop["decision"], "block");
        assert_eq!(claude_stop["reason"], "save now");
        assert_eq!(
            format_host_hook_stdout(HostKind::Claude, HookEventKind::Stop, &empty),
            json!({})
        );
        let claude_nb = parse_host_hook_stdin(
            HostKind::Claude,
            HookEventKind::PostToolUse,
            r#"{"session_id":"c-nb","cwd":"/ws","tool_name":"NotebookEdit","tool_input":{"notebook_path":"nb.ipynb"}}"#,
        );
        assert_eq!(claude_nb.touched_target.as_deref(), Some("nb.ipynb"));
        assert_eq!(claude_nb.touch_kind, ToolTouchKind::Mutation);
        assert_eq!(classify_tool_call(Some("LS"), None), ToolTouchKind::None);

        // Antigravity
        assert_eq!(
            format_host_hook_stdout(HostKind::Antigravity, HookEventKind::UserPromptSubmit, &empty),
            json!({})
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Antigravity, HookEventKind::Stop, &with_rem)["decision"],
            "continue"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Antigravity, HookEventKind::Stop, &empty),
            json!({})
        );

        // Codex
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::SessionStart, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::UserPromptSubmit, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "UserPromptSubmit"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::SessionStart, &empty),
            json!({})
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::Stop, &with_rem)["decision"],
            "block"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::Stop, &empty)["continue"],
            true
        );

        // Claude PostToolUse, Codex PostToolUse, Antigravity PreInvocation & Antigravity PostToolUse wildcard
        assert_eq!(
            format_host_hook_stdout(HostKind::Claude, HookEventKind::PostToolUse, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "PostToolUse"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Codex, HookEventKind::PostToolUse, &with_ctx)
                ["hookSpecificOutput"]["hookEventName"],
            "PostToolUse"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Antigravity, HookEventKind::PreInvocation, &with_ctx)
                ["injectSteps"][0]["systemMessage"]["systemMessage"],
            "ctx"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Antigravity, HookEventKind::PostToolUse, &with_ctx),
            json!({})
        );

        // Cursor stdout + loop_count / aborted stop suppression + ReadFile/UpdateCurrentStep read-only
        assert_eq!(
            format_host_hook_stdout(HostKind::Cursor, HookEventKind::SessionStart, &with_ctx)
                ["additional_context"],
            "ctx"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Cursor, HookEventKind::PostToolUse, &with_ctx)
                ["additional_context"],
            "ctx"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Cursor, HookEventKind::SessionStart, &empty),
            json!({})
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Cursor, HookEventKind::Stop, &with_rem)
                ["followup_message"],
            "save now"
        );
        assert_eq!(
            format_host_hook_stdout(HostKind::Cursor, HookEventKind::Stop, &empty),
            json!({})
        );
        let cur_loop = parse_host_hook_stdin(
            HostKind::Cursor,
            HookEventKind::Stop,
            r#"{"conversation_id":"cur-1","workspace_roots":["/ws"],"status":"completed","loop_count":1}"#,
        );
        assert!(cur_loop.suppress_stop_nudge);
        let cur_abort = parse_host_hook_stdin(
            HostKind::Cursor,
            HookEventKind::Stop,
            r#"{"conversation_id":"cur-2","workspace_roots":["/ws"],"status":"aborted","loop_count":0}"#,
        );
        assert!(cur_abort.suppress_stop_nudge);
        let cur_ok = parse_host_hook_stdin(
            HostKind::Cursor,
            HookEventKind::Stop,
            r#"{"conversation_id":"cur-3","workspace_roots":["/ws"],"status":"completed","loop_count":0}"#,
        );
        assert!(!cur_ok.suppress_stop_nudge);
        assert_eq!(classify_tool_call(Some("ReadFile"), None), ToolTouchKind::None);
        assert_eq!(classify_tool_call(Some("UpdateCurrentStep"), None), ToolTouchKind::None);

        // Read-only shell command heuristic covers pure reads vs writes/redirections
        assert!(is_read_only_shell_command("ls -la && git -C /tmp --no-pager status | head -n 5"));
        assert!(is_read_only_shell_command("FOO=1 grep -rn foo src/ | wc -l"));
        assert!(is_read_only_shell_command("chaosfold status && curl -sS http://127.0.0.1:23653/healthz"));
        assert!(is_read_only_shell_command(
            r#"/Users/dev/.local/bin/chaosfold timeline log "a; b -> \"c\"" --details 'x > y; z' && chaosfold doctor"#
        ));
        assert!(!is_read_only_shell_command(""));
        assert!(!is_read_only_shell_command(";;;"));
        assert!(!is_read_only_shell_command("FOO=1"));
        assert!(!is_read_only_shell_command("echo hi > out.txt"));
        assert!(!is_read_only_shell_command("sed -i '' 's/a/b/' file.txt"));
        assert!(!is_read_only_shell_command("git commit -m test"));
        assert!(!is_read_only_shell_command("git --version"));
        assert!(!is_read_only_shell_command("curl -X POST http://127.0.0.1:23653/api"));
        assert!(!is_read_only_shell_command("cargo test --workspace"));

        let ro_cmd = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::PostToolUse,
            r#"{"conversationId":"c1","toolCall":{"name":"run_command","args":{"CommandLine":"git diff --stat"}}}"#,
        );
        assert!(ro_cmd.is_read_only);
        let rw_cmd = parse_host_hook_stdin(
            HostKind::Antigravity,
            HookEventKind::PostToolUse,
            r#"{"conversationId":"c1","toolCall":{"name":"run_command","args":{"CommandLine":"rm -rf tmp"}}}"#,
        );
        assert!(!rw_cmd.is_read_only);

        // Antigravity automatic transcript path resolution from conversationId
        assert_eq!(resolve_antigravity_transcript_path(None, "cid-1"), None);
        assert_eq!(resolve_antigravity_transcript_path(Some(std::path::Path::new("/tmp")), "../bad"), None);
        let tmp_home = std::env::temp_dir().join(format!("cf-hook-agy-{}", std::process::id()));
        let t_file = tmp_home
            .join(".gemini/antigravity/brain/conv-123/.system_generated/logs/transcript.jsonl");
        std::fs::create_dir_all(t_file.parent().unwrap()).unwrap();
        std::fs::write(&t_file, "{}\n").unwrap();
        assert_eq!(
            resolve_antigravity_transcript_path(Some(&tmp_home), "conv-123").as_deref(),
            Some(t_file.to_string_lossy().as_ref())
        );
        assert_eq!(resolve_antigravity_transcript_path(Some(&tmp_home), "missing-conv"), None);
        assert_eq!(resolve_antigravity_transcript_path(Some(&tmp_home), "hook-agy-default"), None);

        // Codex & Claude automatic transcript path resolution + parse_host_hook_stdin fallback
        assert_eq!(resolve_codex_transcript_path(None, None, "sid-1"), None);
        assert_eq!(resolve_codex_transcript_path(None, Some(&tmp_home), "hook-codex-default"), None);
        assert_eq!(resolve_claude_transcript_path(None, None, "sid-1"), None);
        assert_eq!(resolve_claude_transcript_path(None, Some(&tmp_home), "../bad"), None);
        assert_eq!(resolve_claude_transcript_path(None, Some(&tmp_home), "missing-claude"), None);

        let codex_rollout = tmp_home
            .join(".codex/sessions/2026/01/20/rollout-2026-01-20T06-30-00-cdx-thread-1.jsonl");
        let codex_older = tmp_home
            .join(".codex/sessions/2026/01/16/rollout-2026-01-16T01-00-00-cdx-other.jsonl");
        std::fs::create_dir_all(codex_rollout.parent().unwrap()).unwrap();
        std::fs::create_dir_all(codex_older.parent().unwrap()).unwrap();
        std::fs::write(&codex_rollout, "{}\n").unwrap();
        std::fs::write(&codex_older, "{}\n").unwrap();
        assert_eq!(
            resolve_codex_transcript_path(None, Some(&tmp_home), "cdx-thread-1").as_deref(),
            Some(codex_rollout.to_string_lossy().as_ref())
        );
        assert_eq!(
            resolve_codex_transcript_path(None, Some(&tmp_home), "cdx-missing"),
            None
        );

        let custom_codex_home = tmp_home.join("custom-codex");
        let flat_rollout_a = custom_codex_home.join("sessions/rollout-2026-01-20T01-cdx-flat.jsonl");
        let flat_rollout_b = custom_codex_home.join("sessions/rollout-2026-01-20T02-cdx-flat.jsonl");
        std::fs::create_dir_all(flat_rollout_a.parent().unwrap()).unwrap();
        std::fs::write(&flat_rollout_a, "{}\n").unwrap();
        std::fs::write(&flat_rollout_b, "{}\n").unwrap();
        assert_eq!(
            resolve_codex_transcript_path(Some(&custom_codex_home), Some(&tmp_home), "cdx-flat").as_deref(),
            Some(flat_rollout_b.to_string_lossy().as_ref())
        );

        let claude_empty_proj = tmp_home.join(".claude/projects/-Users-dev-alpha");
        let claude_proj_dir = tmp_home.join(".claude/projects/-Users-dev-repo");
        std::fs::create_dir_all(&claude_empty_proj).unwrap();
        std::fs::create_dir_all(&claude_proj_dir).unwrap();
        std::fs::write(tmp_home.join(".claude/projects/not-a-dir.txt"), "x").unwrap();
        let claude_file = claude_proj_dir.join("claude-ses-42.jsonl");
        std::fs::write(&claude_file, "{}\n").unwrap();
        assert_eq!(
            resolve_claude_transcript_path(None, Some(&tmp_home), "claude-ses-42").as_deref(),
            Some(claude_file.to_string_lossy().as_ref())
        );
        assert_eq!(
            resolve_claude_transcript_path(None, Some(&tmp_home), "claude-missing"),
            None
        );
        let custom_claude_home = tmp_home.join("custom-claude");
        let custom_claude_file = custom_claude_home.join("projects/-Users-dev-custom/claude-cfg-1.jsonl");
        std::fs::create_dir_all(custom_claude_file.parent().unwrap()).unwrap();
        std::fs::write(&custom_claude_file, "{}\n").unwrap();
        assert_eq!(
            resolve_claude_transcript_path(Some(&custom_claude_home), Some(&tmp_home), "claude-cfg-1").as_deref(),
            Some(custom_claude_file.to_string_lossy().as_ref())
        );

        let codex_auto = parse_host_hook_stdin_with_env(
            HostKind::Codex,
            HookEventKind::Stop,
            r#"{"thread-id":"cdx-thread-1","cwd":"/ws"}"#,
            Some(&tmp_home),
            None,
            None,
        );
        assert_eq!(
            codex_auto.transcript_path.as_deref(),
            Some(codex_rollout.to_string_lossy().as_ref())
        );
        let claude_auto = parse_host_hook_stdin_with_env(
            HostKind::Claude,
            HookEventKind::Stop,
            r#"{"session_id":"claude-ses-42","cwd":"/ws"}"#,
            Some(&tmp_home),
            None,
            None,
        );
        assert_eq!(
            claude_auto.transcript_path.as_deref(),
            Some(claude_file.to_string_lossy().as_ref())
        );
        let claude_cfg_auto = parse_host_hook_stdin_with_env(
            HostKind::Claude,
            HookEventKind::Stop,
            r#"{"session_id":"claude-cfg-1","cwd":"/ws"}"#,
            Some(&tmp_home),
            None,
            Some(&custom_claude_home),
        );
        assert_eq!(
            claude_cfg_auto.transcript_path.as_deref(),
            Some(custom_claude_file.to_string_lossy().as_ref())
        );

        assert_eq!(resolve_cursor_transcript_path(None, "cur-1"), None);
        assert_eq!(resolve_cursor_transcript_path(Some(&tmp_home), "../bad"), None);
        assert_eq!(resolve_cursor_transcript_path(Some(&tmp_home), "cur-missing"), None);
        let cursor_proj = tmp_home.join(".cursor/projects/Users-dev-repo/agent-transcripts");
        let cursor_proj_other = tmp_home.join(".cursor/projects/Users-dev-other/agent-transcripts");
        let cursor_nested = cursor_proj.join("cur-ses-77/cur-ses-77.jsonl");
        let cursor_flat = cursor_proj.join("cur-ses-flat.jsonl");
        std::fs::create_dir_all(cursor_nested.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&cursor_proj_other).unwrap();
        std::fs::write(tmp_home.join(".cursor/projects/.cleanup"), "x").unwrap();
        std::fs::write(&cursor_nested, "{}\n").unwrap();
        std::fs::write(&cursor_flat, "{}\n").unwrap();
        assert_eq!(
            resolve_cursor_transcript_path(Some(&tmp_home), "cur-ses-77").as_deref(),
            Some(cursor_nested.to_string_lossy().as_ref())
        );
        assert_eq!(
            resolve_cursor_transcript_path(Some(&tmp_home), "cur-ses-flat").as_deref(),
            Some(cursor_flat.to_string_lossy().as_ref())
        );
        assert_eq!(
            resolve_cursor_transcript_path(Some(&tmp_home), "cur-still-missing"),
            None
        );
        let cursor_auto = parse_host_hook_stdin_with_env(
            HostKind::Cursor,
            HookEventKind::Stop,
            r#"{"conversation_id":"cur-ses-77","workspace_roots":["/ws"]}"#,
            Some(&tmp_home),
            None,
            None,
        );
        assert_eq!(
            cursor_auto.transcript_path.as_deref(),
            Some(cursor_nested.to_string_lossy().as_ref())
        );

        let _ = std::fs::remove_dir_all(&tmp_home);

        // Heredoc stripping + CLI control-plane exemption
        let heredoc_cli = r#"set -euo pipefail
export PATH="$HOME/.local/bin:$PATH"
chaosfold memory upsert strategy.demo --body-file - <<'EOF'
| Player | Model -> Edge |
| ServiceA | Cache-First > Direct-DB |
EOF
cat <<- "DONE" | "$HOME/.local/bin/chaosfold" ws update demo --json-stdin
	{"current_state": "a -> b"}
	DONE
python3 - <<'PY' | chaosfold timeline log "ok" | python3 -c 'print(1)'
print("x > y")
PY"#;
        assert_eq!(classify_shell_command(heredoc_cli), ToolTouchKind::None);
        assert!(is_read_only_shell_command(heredoc_cli));

        // Quoted heredoc syntax, empty heredoc delimiter, & here-string `<<<` preserved cleanly
        let quoted_and_hs = r#"echo "literal <<EOF \"quoted\"" && grep foo <<< "bar" 2>/dev/null || true"#;
        assert_eq!(classify_shell_command(quoted_and_hs), ToolTouchKind::None);
        assert_eq!(classify_shell_command("cat << ''"), ToolTouchKind::None);

        // Non-ASCII UTF-8 inside quotes, escaped multi-byte chars (`"\αβ"`), and UTF-8 heredoc delimiters
        let utf8_cmd = "echo \"\\αβ\" 'テスト한글' && cat <<'끝'\nデータ > αβ\n끝";
        assert_eq!(classify_shell_command(utf8_cmd), ToolTouchKind::None);
        let mut delims = Vec::new();
        let stripped = strip_heredoc_markers_on_line("echo \"\\αβ\" 'テスト'", &mut delims);
        assert_eq!(stripped, "echo \"\\αβ\" 'テスト'");
        assert!(delims.is_empty());

        // Expanded read-only diagnostics vs exploration vs mutation
        assert_eq!(
            classify_shell_command(
                "UID_NUM=$(id -u -n)\nfor svc in a b; do launchctl print gui/$UID_NUM/$svc 2>&1; done"
            ),
            ToolTouchKind::None
        );
        assert_eq!(classify_shell_command("launchctl list && crontab -l"), ToolTouchKind::None);
        assert_eq!(
            classify_shell_command(r#"sqlite3 ~/.chaosfold/cache/index.db "SELECT * FROM todos;""#),
            ToolTouchKind::None
        );
        assert_eq!(
            classify_shell_command(r#"sqlite3 db.sqlite "DELETE FROM todos;""#),
            ToolTouchKind::Mutation
        );
        assert_eq!(classify_shell_command("launchctl bootout gui/501/x"), ToolTouchKind::Mutation);
        assert_eq!(classify_shell_command("crontab -r"), ToolTouchKind::Mutation);
        assert_eq!(classify_shell_command("git -C /tmp --no-pager commit -m hi"), ToolTouchKind::Mutation);
        assert_eq!(classify_shell_command("git --version"), ToolTouchKind::Exploration);
        assert_eq!(classify_shell_command("cargo test --workspace"), ToolTouchKind::Exploration);
        assert_eq!(classify_shell_command("cargo build --release"), ToolTouchKind::Mutation);
        assert_eq!(classify_shell_command("rm -rf tmp | chaosfold status"), ToolTouchKind::Mutation);
        assert_eq!(classify_shell_command("python3 -c 'print(1)' && echo ok"), ToolTouchKind::Exploration);
        assert_eq!(classify_tool_call(None, None), ToolTouchKind::Mutation);
        assert_eq!(classify_tool_call(Some("run_command"), None), ToolTouchKind::Exploration);

        let codex_turn = parse_host_hook_stdin(
            HostKind::Codex,
            HookEventKind::Stop,
            r#"{"thread-id":"t-chat","cwd":"/ws","last-assistant-message":"Deep framework summary"}"#,
        );
        assert_eq!(codex_turn.turn_chars, Some(22));
    }
}
