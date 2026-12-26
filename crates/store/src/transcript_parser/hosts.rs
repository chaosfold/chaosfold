use super::TranscriptHostFormat;
use kernel_core::models::{now_utc_rfc3339, CompactToolCall};
use serde_json::Value;

pub(super) type ParsedRawTurn = (i64, String, String, String, String, Vec<CompactToolCall>);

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

pub(super) fn parse_antigravity_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<ParsedRawTurn> {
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

fn record_codex_tool_call(payload: &Value, pending_tools: &mut Vec<CompactToolCall>) {
    let name = payload
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        return;
    }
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

fn parse_codex_message(
    payload: &Value,
    seq: i64,
    ts: String,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<ParsedRawTurn> {
    let role = payload.get("role").and_then(|v| v.as_str()).unwrap_or("");
    if role != "user" && role != "assistant" {
        return None;
    }
    let content = payload
        .get("content")
        .map(join_content_parts)
        .unwrap_or_default();
    if content.is_empty() || (role == "user" && is_codex_synthetic_user_frame(&content)) {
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

pub(super) fn parse_codex_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<ParsedRawTurn> {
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
            record_codex_tool_call(payload, pending_tools);
            None
        }
        "message" => parse_codex_message(payload, seq, ts, pending_tools),
        _ => None,
    }
}

fn collect_content_tool_uses(message: &Value, pending_tools: &mut Vec<CompactToolCall>) {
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
}

pub(super) fn parse_claude_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<ParsedRawTurn> {
    let rec_type = obj.get("type").and_then(|v| v.as_str())?;
    if (rec_type != "user" && rec_type != "assistant")
        || obj.get("isMeta").and_then(|v| v.as_bool()).unwrap_or(false)
    {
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
    collect_content_tool_uses(message, pending_tools);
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

pub(super) fn parse_cursor_line(
    obj: &Value,
    line_seq: i64,
    pending_tools: &mut Vec<CompactToolCall>,
) -> Option<ParsedRawTurn> {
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
    collect_content_tool_uses(message, pending_tools);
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

pub(super) fn parse_generic_line(obj: &Value, line_seq: i64) -> Option<ParsedRawTurn> {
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

pub(super) fn detect_line_format(obj: &Value) -> TranscriptHostFormat {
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
