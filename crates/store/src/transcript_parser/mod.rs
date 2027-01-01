mod hosts;
mod signals;

pub use signals::{
    has_assistant_self_retraction, has_assistant_self_retraction_with_cues, tag_turn_signals,
    tag_turn_signals_with_cues,
};

use hosts::{
    detect_line_format, parse_antigravity_line, parse_claude_line, parse_codex_line,
    parse_cursor_line, parse_generic_line, ParsedRawTurn,
};
use kernel_core::config::{RedactMode, SignalCuesConfig};
use kernel_core::models::{compute_revision, CompactToolCall, TranscriptTurn};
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
    /// Exact number of leading lines in `input.lines` fully consumed.
    /// When the batch ends with unattached tool-call records (e.g. Codex `function_call`
    /// awaiting the following assistant turn), `consumed_lines` stops before the first
    /// unattached tool-call line so incremental ingest retains it until dialogue commits (`S3_15`).
    pub consumed_lines: usize,
}

fn build_normalized_turn(
    parsed: ParsedRawTurn,
    input: &ParseTranscriptInput<'_>,
    guard: &SecretGuard,
    detected_fmt: TranscriptHostFormat,
    turn_index: i64,
) -> TranscriptTurn {
    let (source_seq, role, phase, timestamp, raw_content, mut tool_calls) = parsed;
    let (content, mut redacted) = sanitize_turn_content(&raw_content, input.max_turn_chars, guard);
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
            &turn_index.to_string(),
            &source_seq.to_string(),
            &role,
        ])
    );
    let char_len = content.chars().count() as i64;
    let host_name = detected_fmt.canonical_host("generic");
    TranscriptTurn {
        turn_id,
        session_id: input.session_id.to_string(),
        workstream_id: input.workstream_id.map(|s| s.to_string()),
        host: host_name,
        turn_index,
        source_seq,
        role,
        phase,
        timestamp,
        content,
        tool_calls,
        signal_tags,
        redacted,
        char_len,
    }
}

/// Parse a batch of JSONL lines from Antigravity, Codex, Claude Code, or Generic transcripts
/// into normalized, secret-masked, signal-tagged `TranscriptTurn` records.
pub fn parse_transcript_lines(input: ParseTranscriptInput<'_>) -> ParseTranscriptOutput {
    let default_guard = SecretGuard::default();
    let guard = input.secret_guard.unwrap_or(&default_guard);
    let mut detected_fmt = input.format;
    let mut turns = Vec::new();
    let mut pending_tools: Vec<CompactToolCall> = Vec::new();
    let mut pending_start_line: Option<usize> = None;
    let mut last_emitted_end: usize = 0;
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
        let prev_pending_len = pending_tools.len();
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

        if let Some(raw_turn) = parsed {
            let is_user = raw_turn.1 == "user";
            turns.push(build_normalized_turn(
                raw_turn,
                &input,
                guard,
                detected_fmt,
                next_turn_index,
            ));
            next_turn_index += 1;
            last_emitted_end = offset + 1;
            if pending_tools.is_empty() || is_user {
                pending_start_line = None;
            }
        } else if pending_tools.len() > prev_pending_len && pending_start_line.is_none() {
            pending_start_line = Some(offset);
        }
    }

    let consumed_lines = pending_start_line
        .filter(|&start| start >= last_emitted_end)
        .unwrap_or(input.lines.len());
    let detected_host = detected_fmt.canonical_host("generic");
    ParseTranscriptOutput {
        detected_host,
        turns,
        next_turn_index,
        consumed_lines,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OversizedLineScan {
    FoundNewline(i64),
    IncompleteAtEof,
    BudgetExceeded(i64),
}

/// Stream past a single JSONL line longer than the chunk buffer without allocating the line in RAM.
/// Returns `(outcome, actual_bytes_read)` so callers charge total I/O against their byte budget.
pub(crate) fn scan_past_oversized_line_bounded(
    file: &mut std::fs::File,
    start_offset: i64,
    max_scan_bytes: Option<usize>,
    deadline: Option<std::time::Instant>,
) -> std::io::Result<(OversizedLineScan, usize)> {
    use std::io::Read;
    let mut scanned = 0usize;
    let mut scratch = [0u8; 64 * 1024];
    loop {
        if max_scan_bytes.is_some_and(|cap| scanned >= cap)
            || deadline.is_some_and(|dl| std::time::Instant::now() >= dl)
        {
            return Ok((
                OversizedLineScan::BudgetExceeded(start_offset + scanned as i64),
                scanned,
            ));
        }
        let to_read = max_scan_bytes
            .map(|cap| scratch.len().min(cap - scanned))
            .unwrap_or(scratch.len());
        let n = file.read(&mut scratch[..to_read])?;
        if n == 0 {
            return Ok((OversizedLineScan::IncompleteAtEof, scanned));
        }
        if let Some(pos) = scratch[..n].iter().position(|&b| b == b'\n') {
            return Ok((
                OversizedLineScan::FoundNewline(start_offset + scanned as i64 + pos as i64 + 1),
                scanned + n,
            ));
        }
        scanned += n;
    }
}

const DELTA_WINDOW_BYTES: usize = 512 * 1024;
const MAX_DELTA_SCAN_BYTES: usize = 16 * 1024 * 1024;
const MAX_DELTA_SCAN_TIME_MS: u64 = 50;

fn accumulate_delta_window(
    complete_bytes: &[u8],
    format: &mut TranscriptHostFormat,
    custom_signal_cues: Option<&SignalCuesConfig>,
    added_chars: &mut i64,
    saw_user_turn: &mut bool,
    saw_retraction: &mut bool,
) {
    let text = String::from_utf8_lossy(complete_bytes);
    let raw_lines: Vec<&str> = text.lines().collect();
    let parsed = parse_transcript_lines(ParseTranscriptInput {
        lines: &raw_lines,
        format: *format,
        session_id: "delta",
        workstream_id: None,
        start_line_no: 0,
        start_turn_index: 0,
        max_turn_chars: 16_000,
        secret_guard: None,
        custom_signal_cues,
    });
    if *format == TranscriptHostFormat::Auto && parsed.detected_host != "generic" {
        *format = TranscriptHostFormat::parse(&parsed.detected_host);
    }
    *added_chars += parsed.turns.iter().map(|t| t.char_len).sum::<i64>();
    *saw_user_turn |= parsed.turns.iter().any(|t| t.role == "user");
    *saw_retraction |= parsed
        .turns
        .iter()
        .any(|t| t.signal_tags.iter().any(|s| s == "self_retraction"));
}

/// Fast byte-delta dialogue character counter and unpersisted self-retraction detector.
/// Reads newly appended complete JSONL lines since `prev_byte_off`, safely skipping oversized
/// single lines (>512 KiB) under bounded byte and latency caps so Stop-hook cues never wedge
/// (`S3_08`). `saw_unpersisted_retraction` is true only when BOTH a user prompt AND an assistant
/// explicit self-retraction occurred after `prev_byte_off`.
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
    use std::time::{Duration, Instant};

    let Ok(mut f) = std::fs::File::open(path) else {
        return (0, prev_byte_off.max(0), false);
    };
    let file_len = f.metadata().map(|m| m.len() as i64).unwrap_or(0);
    let mut cursor = if prev_byte_off < 0 || prev_byte_off > file_len {
        0
    } else {
        prev_byte_off
    };
    if file_len == cursor {
        return (0, file_len, false);
    }

    let deadline = Instant::now() + Duration::from_millis(MAX_DELTA_SCAN_TIME_MS);
    let mut budget_remaining = MAX_DELTA_SCAN_BYTES;
    let mut added_chars = 0i64;
    let mut saw_user_turn = false;
    let mut saw_retraction = false;
    let mut format = TranscriptHostFormat::Auto;

    while cursor < file_len && budget_remaining >= DELTA_WINDOW_BYTES && Instant::now() < deadline {
        if f.seek(SeekFrom::Start(cursor as u64)).is_err() {
            break;
        }
        let mut buf = Vec::new();
        let read_ok = (&mut f).take(DELTA_WINDOW_BYTES as u64).read_to_end(&mut buf).is_ok();
        if !read_ok || buf.is_empty() {
            break;
        }
        budget_remaining = budget_remaining.saturating_sub(buf.len());
        if let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
            let complete_len = last_nl + 1;
            accumulate_delta_window(
                &buf[..complete_len],
                &mut format,
                custom_signal_cues,
                &mut added_chars,
                &mut saw_user_turn,
                &mut saw_retraction,
            );
            cursor += complete_len as i64;
            if buf.len() < DELTA_WINDOW_BYTES {
                break;
            }
            continue;
        }
        if buf.len() < DELTA_WINDOW_BYTES {
            break;
        }
        let scan_start = cursor + buf.len() as i64;
        match scan_past_oversized_line_bounded(
            &mut f,
            scan_start,
            Some(budget_remaining),
            Some(deadline),
        ) {
            Ok((OversizedLineScan::FoundNewline(next_off), bytes_read)) => {
                budget_remaining = budget_remaining.saturating_sub(bytes_read);
                cursor = next_off;
            }
            Ok((OversizedLineScan::BudgetExceeded(next_off), _)) => {
                cursor = next_off;
                break;
            }
            Ok((OversizedLineScan::IncompleteAtEof, _)) | Err(_) => break,
        }
    }
    (added_chars, cursor, saw_user_turn && saw_retraction)
}

pub fn measure_transcript_dialogue_delta(
    path: &std::path::Path,
    prev_byte_off: i64,
) -> (i64, i64) {
    let (added, next_off, _) = inspect_transcript_dialogue_delta(path, prev_byte_off);
    (added, next_off)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_past_oversized_line_bounded_respects_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.jsonl");
        let payload = vec![b'A'; 200 * 1024];
        std::fs::write(&path, &payload).unwrap();
        let mut f = std::fs::File::open(&path).unwrap();
        let (res, _) = scan_past_oversized_line_bounded(&mut f, 0, Some(64 * 1024), None).unwrap();
        assert_eq!(res, OversizedLineScan::BudgetExceeded(64 * 1024));
        let expired = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(1))
            .unwrap_or_else(std::time::Instant::now);
        let (res_dl, _) = scan_past_oversized_line_bounded(&mut f, 0, None, Some(expired)).unwrap();
        assert_eq!(res_dl, OversizedLineScan::BudgetExceeded(0));
    }
}
