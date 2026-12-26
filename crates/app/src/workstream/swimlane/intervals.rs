//! Pure timestamp parsing and interval algebra for Workstream Swimlane duration math.

use chrono::{DateTime, TimeZone, Utc};

const PULSE_GAP_MS: i64 = 15 * 60 * 1000;
const ACTIVE_BURST_GAP_MS: i64 = 20 * 60 * 1000;
const MIN_PULSE_MS: i64 = 5 * 60 * 1000;
pub(super) const MIN_SESSION_ACTIVE_MS: i64 = 60 * 1000;
/// Sessions spanning longer than 90 minutes (e.g., multi-day IDE conversations) are split
/// into fine-grained active bursts using turn/chunk + timeline timestamps so overnight idle
/// gaps are never counted as 100% active work.
pub(super) const LONG_SESSION_SPLIT_THRESHOLD_MS: i64 = 90 * 60 * 1000;

pub(super) fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

pub(super) fn format_ms_rfc3339(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub(super) fn merge_intervals(mut raw: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    raw.retain(|&(s, e)| e > s);
    if raw.is_empty() {
        return raw;
    }
    raw.sort_unstable_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 {
                if e > last.1 {
                    last.1 = e;
                }
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

pub(super) fn clip_intervals(start_ms: i64, end_ms: i64, merged: &[(i64, i64)]) -> Vec<(i64, i64)> {
    if end_ms <= start_ms {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &(s, e) in merged {
        if e <= start_ms {
            continue;
        }
        if s >= end_ms {
            break;
        }
        let cs = s.max(start_ms);
        let ce = e.min(end_ms);
        if ce > cs {
            out.push((cs, ce));
        }
    }
    out
}

pub(super) fn intersect_duration_ms(start_ms: i64, end_ms: i64, merged: &[(i64, i64)]) -> i64 {
    if end_ms <= start_ms {
        return 0;
    }
    let mut total = 0i64;
    for &(s, e) in merged {
        if e <= start_ms {
            continue;
        }
        if s >= end_ms {
            break;
        }
        let overlap = e.min(end_ms) - s.max(start_ms);
        if overlap > 0 {
            total = total.saturating_add(overlap);
        }
    }
    total.min(end_ms - start_ms)
}

/// Cluster sorted activity timestamps into active work bursts separated by `gap_ms`.
pub(super) fn cluster_activity_timestamps(
    timestamps: &[i64],
    window_start: i64,
    window_end: i64,
    gap_ms: i64,
) -> Vec<(i64, i64)> {
    if timestamps.is_empty() || window_end <= window_start {
        return Vec::new();
    }
    let mut sorted: Vec<i64> = timestamps
        .iter()
        .copied()
        .filter(|&t| t >= window_start && t <= window_end)
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_unstable();
    let mut raw = Vec::new();
    let mut cluster_start = sorted[0];
    let mut cluster_end = sorted[0];
    for &ts in &sorted[1..] {
        if ts - cluster_end <= gap_ms {
            cluster_end = ts;
        } else {
            raw.push((cluster_start, (cluster_end + MIN_PULSE_MS).min(window_end)));
            cluster_start = ts;
            cluster_end = ts;
        }
    }
    raw.push((cluster_start, (cluster_end + MIN_PULSE_MS).min(window_end)));
    clip_intervals(window_start, window_end, &merge_intervals(raw))
}

/// Build fallback active work clusters from timeline timestamps when no Layer-0
/// transcript sessions are recorded for a workstream.
pub(super) fn build_timeline_pulse_intervals(
    event_times: &[i64],
    window_start: i64,
    window_end: i64,
) -> Vec<(i64, i64)> {
    cluster_activity_timestamps(event_times, window_start, window_end, PULSE_GAP_MS)
}

/// Split a long multi-hour/multi-day session into true active work bursts (breaking at >20m idle gaps).
pub(super) fn build_active_burst_intervals(
    activity_times: &[i64],
    window_start: i64,
    window_end: i64,
) -> Vec<(i64, i64)> {
    cluster_activity_timestamps(activity_times, window_start, window_end, ACTIVE_BURST_GAP_MS)
}

pub(super) fn normalize_stage_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.chars().take(64).collect()
}

pub(super) fn default_stage_for_status(status: &str) -> String {
    match status {
        "planned" => "Planned".to_string(),
        "active" => "Active".to_string(),
        "in_progress" => "In Progress".to_string(),
        "blocked" => "Blocked".to_string(),
        "done" | "completed" => "Done".to_string(),
        "cancelled" => "Cancelled".to_string(),
        "archived" => "Archived".to_string(),
        "inbox" => "Inbox".to_string(),
        "next" => "Queued".to_string(),
        other if !other.is_empty() => {
            let mut chars = other.chars();
            match chars.next() {
                Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
                None => "Active".to_string(),
            }
        }
        _ => "Active".to_string(),
    }
}

pub(super) fn effective_ws_status(status: &str, has_blockers: bool) -> String {
    if has_blockers && !kernel_core::models::is_closed_workstream_status(status) && status != "planned" {
        "blocked".to_string()
    } else {
        status.to_string()
    }
}
