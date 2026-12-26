use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseRecord {
    pub id: String,
    pub scope_id: String,
    pub case_id: String,
    pub suite: String,
    pub case_type: String,
    pub status: String,
    pub description: String,
    pub question: String,
    pub active_answer_id: String,
    pub current_answer: Value,
    pub answer_history: Value,
    pub evidence: Value,
    pub diagnostics: Value,
    pub tags: Vec<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallTraceRecord {
    pub trace_id: String,
    pub session_id: Option<String>,
    pub question: String,
    pub steps: Vec<Value>,
    pub outcome: String,
    pub notes: String,
    pub missing_target: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectionProposal {
    pub id: String,
    pub scope_id: String,
    pub kind: String, // add_alias | add_edge | update_description | promote_learning | merge_memory | fix_stale | supersede_memory | prune_memory
    pub status: String, // pending | applied | rejected
    pub title: String,
    pub rationale: String,
    pub target_memory_key: String,
    pub payload: Value,
    pub source_trace_ids: Vec<String>,
    pub source_learning_ids: Vec<String>,
    #[serde(default)]
    pub source_turn_refs: Vec<String>,
    #[serde(default)]
    pub dream_run_id: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactToolCall {
    pub name: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptTurn {
    pub turn_id: String,
    pub session_id: String,
    pub workstream_id: Option<String>,
    pub host: String,
    pub turn_index: i64,
    pub source_seq: i64,
    pub role: String,  // user | assistant
    pub phase: String, // "" | commentary | final_answer
    pub timestamp: String,
    pub content: String,
    #[serde(default)]
    pub tool_calls: Vec<CompactToolCall>,
    #[serde(default)]
    pub signal_tags: Vec<String>,
    #[serde(default)]
    pub redacted: bool,
    pub char_len: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSessionSummary {
    pub session_id: String,
    pub scope_id: String,
    pub host: String,
    pub cwd: String,
    pub repo_root: String,
    pub workstream_id: Option<String>,
    pub turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    pub dreamed_up_to_turn: i64,
    pub first_ts: String,
    pub last_ts: String,
    pub purged: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DreamRun {
    pub run_id: String,
    pub scope_id: String,
    pub mode: String,     // cpu_only | host_cli | cli | direct_llm
    pub status: String,   // running | completed | aborted
    pub executor: String, // antigravity | codex | claude-code | cpu
    pub lease_expires_at: String,
    pub sessions_covered: Vec<String>,
    #[serde(default)]
    pub session_watermarks: BTreeMap<String, i64>,
    pub turns_scanned: i64,
    pub proposals_created: i64,
    pub notes: String,
    pub started_at: String,
    pub completed_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session_id: String,
    pub client_name: String,
    #[serde(default)]
    pub scope_id: String,
    pub cwd: String,
    pub repo_root: String,
    pub bound_workstream_id: Option<String>,
    #[serde(default)]
    pub transcript_path: String,
    pub touched_files: Vec<String>,
    #[serde(default)]
    pub exploration_count: i64,
    #[serde(default)]
    pub chat_turns_since_persist: i64,
    #[serde(default)]
    pub chat_chars_since_persist: i64,
    #[serde(default)]
    pub chat_total_turns: i64,
    #[serde(default)]
    pub chat_nudge_cooldown_until: i64,
    #[serde(default)]
    pub chat_transcript_byte_off: i64,
    #[serde(default)]
    pub unbound_nudge_sent: bool,
    #[serde(default)]
    pub last_reminded_touch_count: i64,
    #[serde(default)]
    pub recalled_conceptual_keys: Vec<String>,
    pub last_persisted_at: Option<String>,
    pub started_at: String,
    pub last_seen_at: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScopeSummary {
    pub scope_id: String,
    pub memory_count: i64,
    pub workstream_count: i64,
    pub todo_count: i64,
    pub learning_count: i64,
    pub eval_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEvent {
    pub event_type: String,
    pub entity_id: String,
    pub workstream_id: Option<String>,
    pub revision: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyNote {
    pub date: String,
    #[serde(default)]
    pub scope_id: String,
    pub headline: String,
    pub summary: String,
    pub user_notes: String,
    #[serde(default)]
    pub highlights: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub revision: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyEventItem {
    pub id: String,
    pub source_type: String, // timeline | workstream | workstream_ref | todo | learning | memory | asset | session
    pub kind: String,
    pub timestamp: String,
    pub local_date: String,
    pub local_time: String,
    pub title: String,
    pub summary: String,
    pub entity_ref: String,
    pub workstream_id: Option<String>,
    pub workstream_slug: String,
    #[serde(default)]
    pub scope_id: String,
    pub status: String,
    pub is_imported: bool,
    #[serde(default)]
    pub meta: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyWorkstreamGroup {
    pub workstream_id: String,
    pub workstream_slug: String,
    pub workstream_title: String,
    pub scope_id: String,
    pub item_count: usize,
    pub items: Vec<DailyEventItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailySessionSummary {
    pub session_id: String,
    pub host: String,
    pub scope_id: String,
    pub cwd: String,
    pub repo_root: String,
    pub workstream_id: Option<String>,
    pub workstream_slug: String,
    pub turn_count: i64,
    #[serde(default)]
    pub session_turn_count: i64,
    pub user_turn_count: i64,
    pub signal_count: i64,
    #[serde(default)]
    pub total_chars: i64,
    #[serde(default)]
    pub deep_discussion: bool,
    #[serde(default)]
    pub first_turn_index: i64,
    #[serde(default)]
    pub last_turn_index: i64,
    pub first_ts: String,
    pub last_ts: String,
    pub local_time: String,
    pub preview: String,
    #[serde(default)]
    pub latest_preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyDaySummary {
    pub date: String,
    pub weekday: String,
    pub headline: String,
    pub has_note: bool,
    pub total_events: usize,
    pub imported_events: usize,
    pub session_count: usize,
    pub counts: BTreeMap<String, usize>,
    pub workstreams: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailyDetailResponse {
    pub from_date: String,
    pub to_date: String,
    pub weekday: String,
    pub tz_offset_minutes: i32,
    pub note: Option<DailyNote>,
    pub total_events: usize,
    pub imported_events_hidden: usize,
    pub counts: BTreeMap<String, usize>,
    pub workstream_groups: Vec<DailyWorkstreamGroup>,
    pub unassigned_items: Vec<DailyEventItem>,
    pub sessions: Vec<DailySessionSummary>,
    pub items: Vec<DailyEventItem>,
}

/// Maximum hex-encoded turn-offset bitmap size (16 KiB binary = 131,072 turns per chunk).
const MAX_TURN_BITMAP_BYTES: usize = 16 * 1024;

/// Encode a set of logical `turn_index` positions relative to `start_turn_index` into a
/// compact, canonical lowercase hex bitset (trailing zero bytes trimmed; empty string if empty).
pub fn encode_turn_offset_bitmap(start_turn_index: i64, turn_indices: &[i64]) -> String {
    let mut max_off: Option<usize> = None;
    for &idx in turn_indices {
        let Some(diff) = idx.checked_sub(start_turn_index) else {
            continue;
        };
        if diff < 0 {
            continue;
        }
        let Ok(off) = usize::try_from(diff) else {
            continue;
        };
        if off / 8 >= MAX_TURN_BITMAP_BYTES {
            continue;
        }
        max_off = Some(max_off.map_or(off, |m| m.max(off)));
    }
    let Some(max_bit) = max_off else {
        return String::new();
    };
    let mut bytes = vec![0u8; (max_bit / 8) + 1];
    for &idx in turn_indices {
        if let Some(diff) = idx.checked_sub(start_turn_index) {
            if diff >= 0 {
                if let Ok(off) = usize::try_from(diff) {
                    if off / 8 < bytes.len() {
                        bytes[off / 8] |= 1u8 << (off % 8);
                    }
                }
            }
        }
    }
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    let mut hex = String::with_capacity(bytes.len() * 2);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for b in bytes {
        hex.push(HEX[(b >> 4) as usize] as char);
        hex.push(HEX[(b & 0x0f) as usize] as char);
    }
    hex
}

/// Decode a lowercase/uppercase hex bitset encoded by `encode_turn_offset_bitmap` back into
/// sorted logical `turn_index` values relative to `start_turn_index`. Returns `None` on empty or invalid input.
pub fn decode_turn_offset_bitmap(start_turn_index: i64, hex: &str) -> Option<Vec<i64>> {
    let s = hex.trim();
    if s.is_empty() || s.len() % 2 != 0 || s.len() / 2 > MAX_TURN_BITMAP_BYTES {
        return None;
    }
    let raw = s.as_bytes();
    let mut out = Vec::new();
    for byte_idx in 0..(raw.len() / 2) {
        let hi = decode_hex_nibble(raw[byte_idx * 2])?;
        let lo = decode_hex_nibble(raw[byte_idx * 2 + 1])?;
        let mut val = (hi << 4) | lo;
        while val != 0 {
            let bit = val.trailing_zeros() as usize;
            let off = byte_idx * 8 + bit;
            if let Ok(off_i64) = i64::try_from(off) {
                if let Some(turn_idx) = start_turn_index.checked_add(off_i64) {
                    out.push(turn_idx);
                }
            }
            val &= val - 1;
        }
    }
    Some(out)
}

fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod bitmap_tests {
    use super::*;

    #[test]
    fn turn_offset_bitmap_roundtrips_and_rejects_malformed() {
        assert_eq!(encode_turn_offset_bitmap(10, &[]), "");
        assert_eq!(decode_turn_offset_bitmap(10, ""), None);
        assert_eq!(decode_turn_offset_bitmap(10, "0"), None);
        assert_eq!(decode_turn_offset_bitmap(10, "zz"), None);

        let hex = encode_turn_offset_bitmap(10, &[10, 12, 19, 12]);
        assert_eq!(hex, "0502");
        assert_eq!(decode_turn_offset_bitmap(10, &hex), Some(vec![10, 12, 19]));
        assert_eq!(decode_turn_offset_bitmap(10, "0502"), Some(vec![10, 12, 19]));
    }
}
