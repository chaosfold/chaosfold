use kernel_core::config::{RedactMode, SignalCuesConfig};
use kernel_core::models::{compute_revision, now_utc_rfc3339, CompactToolCall, TranscriptTurn};
use kernel_core::redact::{strip_private_tags, SecretGuard};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptHostFormat {
    Auto,
    Antigravity,
    Codex,
    Claude,
    Cursor,
    Generic,
}

impl TranscriptHostFormat {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "antigravity" | "agy" => Self::Antigravity,
            "codex" | "codex-cli" => Self::Codex,
            "claude" | "claude-code" | "claudecode" => Self::Claude,
            "cursor" | "cursor-ide" | "cursor-agent" => Self::Cursor,
            "generic" => Self::Generic,
            _ => Self::Auto,
        }
    }

    pub fn canonical_host(self, detected: &str) -> String {
        match self {
            Self::Antigravity => "antigravity".into(),
            Self::Codex => "codex".into(),
            Self::Claude => "claude-code".into(),
            Self::Cursor => "cursor".into(),
            Self::Generic => "generic".into(),
            Self::Auto => detected.to_string(),
        }
    }
}

/// Detect substantive long-form assistant analysis (excluding raw compiler/stack-trace dumps)
/// so open-ended strategic/architectural discussions without explicit user correction keywords
/// still surface cleanly in Daily & `/chaosfold-dream`.
fn is_substantive_deep_discussion(content: &str) -> bool {
    let trimmed = content.trim();
    if trimmed.chars().count() < 1200 {
        return false;
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    let noise_lines = lines
        .iter()
        .filter(|l| {
            let t = l.trim();
            t.starts_with("error[")
                || t.starts_with("Traceback ")
                || t.starts_with("--> ")
                || t.starts_with('|')
                || t.starts_with("at ")
        })
        .count();
    noise_lines * 3 < lines.len().max(1)
}

const ASSISTANT_RETRACTION_CUES: &[&str] = &[
    "i retract",
    "retract my earlier",
    "reversing my earlier",
    "correcting my earlier",
    "correcting my previous",
    "my earlier assessment was wrong",
];

fn matches_any_cue(lower: &str, defaults: &[&str], custom: &[String]) -> bool {
    for cue in defaults {
        if lower.contains(cue) {
            return true;
        }
    }
    for cue in custom {
        let trimmed = cue.trim();
        if !trimmed.is_empty() && lower.contains(&trimmed.to_lowercase()) {
            return true;
        }
    }
    false
}

pub fn has_assistant_self_retraction(content: &str) -> bool {
    has_assistant_self_retraction_with_cues(content, &[])
}

pub fn has_assistant_self_retraction_with_cues(content: &str, custom_cues: &[String]) -> bool {
    let lower = content.to_lowercase();
    matches_any_cue(&lower, ASSISTANT_RETRACTION_CUES, custom_cues)
}

/// Deterministic zero-token signal tagger applied to conversation turns, supporting
/// optional user-configured `custom_signal_cues` for additional languages or phrases.
pub fn tag_turn_signals(role: &str, content: &str) -> Vec<String> {
    tag_turn_signals_with_cues(role, content, None)
}

pub fn tag_turn_signals_with_cues(
    role: &str,
    content: &str,
    custom: Option<&SignalCuesConfig>,
) -> Vec<String> {
    let empty: &[String] = &[];
    if role == "assistant" {
        let mut tags = Vec::new();
        if is_substantive_deep_discussion(content) {
            tags.push("deep_discussion".to_string());
        }
        let custom_retract = match custom {
            Some(c) => c.retraction.as_slice(),
            None => empty,
        };
        if has_assistant_self_retraction_with_cues(content, custom_retract) {
            tags.push("self_retraction".to_string());
        }
        return tags;
    }
    if role != "user" {
        return Vec::new();
    }
    let lower = content.to_lowercase();
    let mut tags = Vec::new();

    const CORRECTION_CUES: &[&str] = &[
        "don't ",
        "do not ",
        "stop doing",
        "actually,",
        "that's wrong",
        "incorrect",
        "instead of",
    ];
    let custom_corr = match custom {
        Some(c) => c.correction.as_slice(),
        None => empty,
    };
    if matches_any_cue(&lower, CORRECTION_CUES, custom_corr) {
        tags.push("user_correction".to_string());
    }

    const RULE_CUES: &[&str] = &[
        "always ",
        "never ",
        "from now on",
        "hard rule",
        "must always",
        "mandatory",
    ];
    let custom_rule = match custom {
        Some(c) => c.durable_rule.as_slice(),
        None => empty,
    };
    if matches_any_cue(&lower, RULE_CUES, custom_rule) {
        tags.push("durable_rule".to_string());
    }

    const DECISION_CUES: &[&str] = &[
        "let's go with",
        "decided to",
        "we will use",
        "go ahead with",
    ];
    let custom_dec = match custom {
        Some(c) => c.decision.as_slice(),
        None => empty,
    };
    if matches_any_cue(&lower, DECISION_CUES, custom_dec) {
        tags.push("decision".to_string());
    }

    const PREF_CUES: &[&str] = &[
        "i prefer",
        "i want ",
        "please always",
        "my preference",
    ];
    let custom_pref = match custom {
        Some(c) => c.preference.as_slice(),
        None => empty,
    };
    if matches_any_cue(&lower, PREF_CUES, custom_pref) {
        tags.push("preference".to_string());
    }

    tags
}

pub fn cap_utf8_chars(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in s.chars() {
        if count >= max_chars {
            out.push_str("\n...[truncated]");
            return out;
        }
        out.push(ch);
        count += 1;
    }
    out
}

fn sanitize_turn_content(raw: &str, max_chars: usize, guard: &SecretGuard) -> (String, bool) {
    let trimmed = raw.trim();
    let (without_priv, stripped_priv) = strip_private_tags(trimmed);
    let had_secret = stripped_priv || !guard.detect_secrets(&without_priv).is_empty();
    let masked = guard.apply(trimmed, &RedactMode::Mask).unwrap_or_default();
    let capped = cap_utf8_chars(&masked, max_chars.max(64));
    (capped, had_secret)
}

fn extract_antigravity_user_text(raw: &str) -> Option<String> {
    let mut text = raw.to_string();
    if let Some(start) = text.find("<USER_REQUEST>") {
        let after = &text[start + "<USER_REQUEST>".len()..];
        let body = match after.find("</USER_REQUEST>") {
            Some(end) => &after[..end],
            None => after,
        };
        let cleaned = body.trim();
        if !cleaned.is_empty() {
            return Some(cleaned.to_string());
        }
        return None;
    }
    // Skip pure system/task notification frames injected by the runtime when no user prompt exists.
    if text.contains("<SYSTEM_MESSAGE>") || text.contains("<CONTEXT_SUMMARY>") {
        return None;
    }
    if let Some(meta_idx) = text.find("<ADDITIONAL_METADATA>") {
        text.truncate(meta_idx);
    }
    let cleaned = text.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn extract_tool_target(args: Option<&Value>) -> String {
    let Some(obj) = args.and_then(|v| v.as_object()) else {
        return String::new();
    };
    for key in [
        "Path",
        "path",
        "file_path",
        "TargetFile",
        "target_file",
        "uri",
        "query",
        "glob_pattern",
        "pattern",
        "CommandLine",
        "command",
        "cmd",
    ] {
        if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return t.chars().take(256).collect();
            }
        }
    }
    String::new()
}

fn parse_antigravity_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<(i64, String, String, String, String, Vec<CompactToolCall>)> {
    let step_type = obj.get("type").and_then(|v| v.as_str())?;
    let seq = obj
        .get("step_index")
        .and_then(|v| v.as_i64())
        .unwrap_or(line_seq);
    let ts = obj
        .get("created_at")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(now_utc_rfc3339);

    match step_type {
        "USER_INPUT" => {
            let raw = obj.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let cleaned = extract_antigravity_user_text(raw)?;
            Some((seq, "user".into(), String::new(), ts, cleaned, Vec::new()))
        }
        "PLANNER_RESPONSE" => {
            if let Some(arr) = obj.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in arr {
                    let name = tc
                        .get("name")
                        .or_else(|| tc.get("function").and_then(|f| f.get("name")))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !name.is_empty() {
                        let args = tc.get("arguments").or_else(|| tc.get("args"));
                        pending_tools.push(CompactToolCall {
                            name: name.to_string(),
                            target: extract_tool_target(args),
                        });
                    }
                }
            }
            let content = obj
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if content.is_empty() {
                return None;
            }
            let tools = std::mem::take(pending_tools);
            Some((
                seq,
                "assistant".into(),
                "final_answer".into(),
                ts,
                content.to_string(),
                tools,
            ))
        }
        _ => None,
    }
}

fn join_content_parts(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.trim().to_string();
    }
    let Some(arr) = val.as_array() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in arr {
        let ptype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if matches!(ptype, "input_text" | "output_text" | "text") {
            if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                let tr = t.trim();
                if !tr.is_empty() {
                    parts.push(tr.to_string());
                }
            }
        }
    }
    parts.join("\n")
}

fn is_codex_synthetic_user_frame(content: &str) -> bool {
    content.starts_with("<environment_context>")
        || content.starts_with("# AGENTS.md instructions for ")
        || content.starts_with("<INSTRUCTIONS>")
        || content.starts_with("<skill>")
        || content.starts_with("<external_codex_apps_open_page>")
        || content.starts_with("<permissions instructions>")
        || content.starts_with("<subagent_notification>")
}

fn parse_codex_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<(i64, String, String, String, String, Vec<CompactToolCall>)> {
    if obj.get("type").and_then(|v| v.as_str()) != Some("response_item") {
        return None;
    }
    let payload = obj.get("payload")?;
    let ptype = payload.get("type").and_then(|v| v.as_str())?;
    let seq = obj
        .get("ordinal")
        .and_then(|v| v.as_i64())
        .unwrap_or(line_seq);
    let ts = obj
        .get("timestamp")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(now_utc_rfc3339);

    match ptype {
        "function_call" | "custom_tool_call" => {
            let name = payload
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if !name.is_empty() {
                let parsed_args = payload
                    .get("arguments")
                    .or_else(|| payload.get("input"))
                    .and_then(|v| {
                        if let Some(s) = v.as_str() {
                            serde_json::from_str::<Value>(s).ok()
                        } else {
                            Some(v.clone())
                        }
                    });
                let mut target = extract_tool_target(parsed_args.as_ref());
                if target.is_empty() {
                    if let Some(raw_in) = payload.get("input").and_then(|v| v.as_str()) {
                        target = raw_in.trim().chars().take(100).collect();
                    }
                }
                pending_tools.push(CompactToolCall {
                    name: name.to_string(),
                    target,
                });
            }
            None
        }
        "message" => {
            let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
            if role != "user" && role != "assistant" {
                return None;
            }
            let content = payload
                .get("content")
                .map(join_content_parts)
                .unwrap_or_default();
            if content.is_empty() {
                return None;
            }
            if role == "user" && is_codex_synthetic_user_frame(&content) {
                return None;
            }
            let phase = payload
                .get("phase")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let tools = if role == "assistant" {
                std::mem::take(pending_tools)
            } else {
                Vec::new()
            };
            Some((seq, role.to_string(), phase, ts, content, tools))
        }
        _ => None,
    }
}

fn parse_claude_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<(i64, String, String, String, String, Vec<CompactToolCall>)> {
    let rec_type = obj.get("type").and_then(|v| v.as_str())?;
    if rec_type != "user" && rec_type != "assistant" {
        return None;
    }
    if obj.get("isMeta").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    let message = obj.get("message")?;
    let role = message
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or(rec_type);
    if role != "user" && role != "assistant" {
        return None;
    }
    let ts = obj
        .get("timestamp")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(now_utc_rfc3339);

    if let Some(arr) = message.get("content").and_then(|v| v.as_array()) {
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !name.is_empty() {
                    pending_tools.push(CompactToolCall {
                        name: name.to_string(),
                        target: extract_tool_target(item.get("input")),
                    });
                }
            }
        }
    }

    let content = message
        .get("content")
        .map(join_content_parts)
        .unwrap_or_default();
    if content.is_empty() {
        return None;
    }
    let tools = if role == "assistant" {
        std::mem::take(pending_tools)
    } else {
        Vec::new()
    };
    Some((line_seq, role.to_string(), String::new(), ts, content, tools))
}

fn clean_cursor_user_text(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some((_, after)) = s
        .strip_prefix("<timestamp>")
        .and_then(|rest| rest.split_once("</timestamp>"))
    {
        s = after.trim();
    }
    if let Some(start) = s.find("<user_query>") {
        let after = &s[start + "<user_query>".len()..];
        let body = match after.find("</user_query>") {
            Some(end) => &after[..end],
            None => after,
        };
        return body.trim().to_string();
    }
    s.to_string()
}

fn parse_cursor_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<(i64, String, String, String, String, Vec<CompactToolCall>)> {
    let role = obj.get("role").and_then(|v| v.as_str())?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let message = obj.get("message")?;
    let ts = obj
        .get("timestamp")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(now_utc_rfc3339);

    if let Some(arr) = message.get("content").and_then(|v| v.as_array()) {
        for item in arr {
            if item.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if !name.is_empty() {
                    pending_tools.push(CompactToolCall {
                        name: name.to_string(),
                        target: extract_tool_target(item.get("input")),
                    });
                }
            }
        }
    }

    let raw_content = message
        .get("content")
        .map(join_content_parts)
        .unwrap_or_default();
    let content = if role == "user" {
        clean_cursor_user_text(&raw_content)
    } else {
        raw_content
    };
    if content.is_empty() {
        return None;
    }
    let tools = if role == "assistant" {
        std::mem::take(pending_tools)
    } else {
        Vec::new()
    };
    Some((line_seq, role.to_string(), String::new(), ts, content, tools))
}

fn parse_generic_line(
    obj: &Value,
    line_seq: i64,
) -> Option<(i64, String, String, String, String, Vec<CompactToolCall>)> {
    let role = obj.get("role").and_then(|v| v.as_str())?;
    if role != "user" && role != "assistant" {
        return None;
    }
    let content = obj.get("content").map(join_content_parts).unwrap_or_default();
    if content.is_empty() {
        return None;
    }
    let ts = obj
        .get("timestamp")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(now_utc_rfc3339);
    Some((line_seq, role.to_string(), String::new(), ts, content, Vec::new()))
}

fn detect_line_format(obj: &Value) -> TranscriptHostFormat {
    if let Some(t) = obj.get("type").and_then(|v| v.as_str()) {
        if matches!(t, "USER_INPUT" | "PLANNER_RESPONSE" | "GENERIC") {
            return TranscriptHostFormat::Antigravity;
        }
        if matches!(
            t,
            "session_meta"
                | "turn_context"
                | "compacted"
                | "response_item"
                | "event_msg"
                | "token_usage_record"
                | "world_state"
        ) {
            return TranscriptHostFormat::Codex;
        }
        if matches!(t, "user" | "assistant") && obj.get("message").is_some() {
            return TranscriptHostFormat::Claude;
        }
        if t == "turn_ended" {
            return TranscriptHostFormat::Cursor;
        }
    }
    if obj.get("role").is_some() && obj.get("message").is_some() {
        return TranscriptHostFormat::Cursor;
    }
    if obj.get("role").is_some() {
        return TranscriptHostFormat::Generic;
    }
    TranscriptHostFormat::Auto
}

pub struct ParseTranscriptInput<'a> {
    pub lines: &'a [&'a str],
    pub format: TranscriptHostFormat,
    pub session_id: &'a str,
    pub workstream_id: Option<&'a str>,
    pub start_line_no: i64,
    pub start_turn_index: i64,
    pub max_turn_chars: usize,
    pub secret_guard: Option<&'a SecretGuard>,
    pub custom_signal_cues: Option<&'a SignalCuesConfig>,
}

pub struct ParseTranscriptOutput {
    pub detected_host: String,
    pub turns: Vec<TranscriptTurn>,
    pub next_turn_index: i64,
}

/// Parse a batch of JSONL lines from Antigravity, Codex, Claude Code, or Generic transcripts
/// into normalized, secret-masked, signal-tagged `TranscriptTurn` records.
pub fn parse_transcript_lines(input: ParseTranscriptInput<'_>) -> ParseTranscriptOutput {
    let default_guard = SecretGuard::default();
    let guard = input.secret_guard.unwrap_or(&default_guard);
    let mut detected_fmt = input.format;
    let mut turns = Vec::new();
    let mut pending_tools: Vec<CompactToolCall> = Vec::new();
    let mut next_turn_index = input.start_turn_index;

    for (offset, raw_line) in input.lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let line_seq = input.start_line_no + offset as i64;
        if detected_fmt == TranscriptHostFormat::Auto {
            detected_fmt = detect_line_format(&obj);
        }
        let parsed = match detected_fmt {
            TranscriptHostFormat::Antigravity => {
                parse_antigravity_line(&obj, line_seq, &mut pending_tools)
            }
            TranscriptHostFormat::Codex => parse_codex_line(&obj, line_seq, &mut pending_tools),
            TranscriptHostFormat::Claude => parse_claude_line(&obj, line_seq, &mut pending_tools),
            TranscriptHostFormat::Cursor => parse_cursor_line(&obj, line_seq, &mut pending_tools),
            TranscriptHostFormat::Generic | TranscriptHostFormat::Auto => {
                parse_generic_line(&obj, line_seq)
            }
        };

        if let Some((source_seq, role, phase, timestamp, raw_content, mut tool_calls)) = parsed {
            let (content, mut redacted) =
                sanitize_turn_content(&raw_content, input.max_turn_chars, guard);
            if tool_calls.len() > 20 {
                tool_calls.truncate(20);
            }
            for tc in &mut tool_calls {
                if !tc.target.is_empty() {
                    let (clean_target, tc_redacted) = sanitize_turn_content(&tc.target, 100, guard);
                    tc.target = clean_target;
                    redacted |= tc_redacted;
                }
            }
            let signal_tags = tag_turn_signals_with_cues(&role, &content, input.custom_signal_cues);
            let turn_id = format!(
                "trn_{}",
                compute_revision(&[
                    input.session_id,
                    &next_turn_index.to_string(),
                    &source_seq.to_string(),
                    &role,
                ])
            );
            let char_len = content.chars().count() as i64;
            let host_name = detected_fmt.canonical_host("generic");
            turns.push(TranscriptTurn {
                turn_id,
                session_id: input.session_id.to_string(),
                workstream_id: input.workstream_id.map(|s| s.to_string()),
                host: host_name,
                turn_index: next_turn_index,
                source_seq,
                role,
                phase,
                timestamp,
                content,
                tool_calls,
                signal_tags,
                redacted,
                char_len,
            });
            next_turn_index += 1;
        }
    }

    let detected_host = detected_fmt.canonical_host("generic");
    ParseTranscriptOutput {
        detected_host,
        turns,
        next_turn_index,
    }
}

/// Fast (<1ms) byte-delta dialogue character counter and unpersisted self-retraction detector.
/// Reads only newly appended complete JSONL lines since `prev_byte_off` (capped at 512 KiB).
/// `saw_unpersisted_retraction` is true only when BOTH a user prompt AND an assistant explicit
/// self-retraction occurred after `prev_byte_off` (preventing false positives when the agent
/// already ran `chaosfold memory upsert` mid-turn before emitting its final retraction explanation).
pub fn inspect_transcript_dialogue_delta(
    path: &std::path::Path,
    prev_byte_off: i64,
) -> (i64, i64, bool) {
    inspect_transcript_dialogue_delta_with_cues(path, prev_byte_off, None)
}

pub fn inspect_transcript_dialogue_delta_with_cues(
    path: &std::path::Path,
    prev_byte_off: i64,
    custom_signal_cues: Option<&SignalCuesConfig>,
) -> (i64, i64, bool) {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return (0, prev_byte_off.max(0), false);
    };
    let file_len = f.metadata().map(|m| m.len() as i64).unwrap_or(0);
    let start = if prev_byte_off < 0 || prev_byte_off > file_len {
        0
    } else {
        prev_byte_off
    };
    if file_len == start {
        return (0, file_len, false);
    }
    let _ = f.seek(SeekFrom::Start(start as u64));
    let mut buf = Vec::new();
    let _ = f.take(512 * 1024).read_to_end(&mut buf);
    let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') else {
        return (0, start, false);
    };
    let complete_len = last_nl + 1;
    let text = String::from_utf8_lossy(&buf[..complete_len]);
    let raw_lines: Vec<&str> = text.lines().collect();
    let parsed = parse_transcript_lines(ParseTranscriptInput {
        lines: &raw_lines,
        format: TranscriptHostFormat::Auto,
        session_id: "delta",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 16_000,
        secret_guard: None,
        custom_signal_cues,
    });
    let added_chars: i64 = parsed.turns.iter().map(|t| t.char_len).sum();
    let saw_user_turn = parsed.turns.iter().any(|t| t.role == "user");
    let saw_retraction = parsed
        .turns
        .iter()
        .any(|t| t.signal_tags.iter().any(|s| s == "self_retraction"));
    (
        added_chars,
        start + complete_len as i64,
        saw_user_turn && saw_retraction,
    )
}

pub fn measure_transcript_dialogue_delta(
    path: &std::path::Path,
    prev_byte_off: i64,
) -> (i64, i64) {
    let (added, next_off, _) = inspect_transcript_dialogue_delta(path, prev_byte_off);
    (added, next_off)
}
