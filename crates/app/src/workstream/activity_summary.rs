//! Read-side chunk-attributed activity summary for Workstreams.
//!
//! Computes honest active burst duration from chunk-attributed transcript turns
//! (20m gap, zero terminal padding, never inflated by `now_ms`), reporting count-only
//! unhydrated chunks when turns are not locally hydrated, and falling back to
//! non-`stage_transition` timeline pulses (15m gap, zero padding) only when no
//! transcript evidence exists.

use anyhow::Result;
use chrono::DateTime;
use kernel_core::models::Workstream;
use kernel_store::{Store, WorkstreamActivityEvidence, WorkstreamTimelineStats};
use serde::{Deserialize, Serialize};

const ACTIVE_BURST_GAP_MS: i64 = 20 * 60 * 1000;
const TIMELINE_PULSE_GAP_MS: i64 = 15 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkstreamActivitySummary {
    pub workstream_id: String,
    pub workstream_slug: String,
    pub active_ms: i64,
    pub active_source: String,
    pub session_count: usize,
    pub unhydrated_chunk_count: usize,
    pub event_count: usize,
    pub milestone_count: usize,
    pub decision_count: usize,
    pub first_event_at: Option<String>,
    pub last_event_at: Option<String>,
}

fn parse_ts_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// Cluster parsed epoch-ms timestamps into `[start, end]` bursts where consecutive events
/// separated by `<= gap_ms` stay in the same burst. Uses ZERO terminal padding so
/// singleton timestamps contribute `0 ms` and open workstreams never inflate with `now_ms`.
fn cluster_ms_zero_pad(mut ts: Vec<i64>, gap_ms: i64) -> Vec<(i64, i64)> {
    if ts.is_empty() {
        return Vec::new();
    }
    ts.sort_unstable();
    let mut intervals = Vec::new();
    let mut start = ts[0];
    let mut end = ts[0];
    for &t in &ts[1..] {
        if t.saturating_sub(end) <= gap_ms {
            end = t;
        } else {
            if end > start {
                intervals.push((start, end));
            }
            start = t;
            end = t;
        }
    }
    if end > start {
        intervals.push((start, end));
    }
    intervals
}

/// Merge overlapping or adjacent `[start, end]` intervals and sum total duration in ms.
fn union_interval_duration_ms(mut intervals: Vec<(i64, i64)>) -> i64 {
    if intervals.is_empty() {
        return 0;
    }
    intervals.sort_unstable();
    let mut total: i64 = 0;
    let mut cur_start = intervals[0].0;
    let mut cur_end = intervals[0].1;
    for (s, e) in intervals.into_iter().skip(1) {
        if s <= cur_end {
            cur_end = cur_end.max(e);
        } else {
            total = total.saturating_add(cur_end.saturating_sub(cur_start));
            cur_start = s;
            cur_end = e;
        }
    }
    total.saturating_add(cur_end.saturating_sub(cur_start))
}

pub fn build_workstream_activity_summary_from_parts(
    ws: &Workstream,
    evidence: &WorkstreamActivityEvidence,
    tl_stats: &WorkstreamTimelineStats,
    pulse_timestamps: &[String],
) -> WorkstreamActivitySummary {
    let parsed_runs: Vec<Vec<i64>> = if !evidence.session_turn_runs.is_empty() {
        evidence
            .session_turn_runs
            .values()
            .flat_map(|runs| runs.iter())
            .map(|raws| raws.iter().filter_map(|s| parse_ts_ms(s)).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .collect()
    } else {
        evidence
            .session_turn_timestamps
            .values()
            .map(|raws| raws.iter().filter_map(|s| parse_ts_ms(s)).collect::<Vec<_>>())
            .filter(|v| !v.is_empty())
            .collect()
    };

    let (active_ms, active_source) = if !parsed_runs.is_empty() {
        let mut all_intervals = Vec::new();
        for ts in parsed_runs {
            all_intervals.extend(cluster_ms_zero_pad(ts, ACTIVE_BURST_GAP_MS));
        }
        (
            union_interval_duration_ms(all_intervals),
            "transcript_turns".to_string(),
        )
    } else if evidence.unhydrated_chunk_count > 0 {
        (0, "unhydrated_chunks".to_string())
    } else if tl_stats.has_valid_timestamp {
        let parsed_pulse: Vec<i64> = pulse_timestamps
            .iter()
            .filter_map(|s| parse_ts_ms(s))
            .collect();
        let intervals = cluster_ms_zero_pad(parsed_pulse, TIMELINE_PULSE_GAP_MS);
        (
            union_interval_duration_ms(intervals),
            "timeline_pulse".to_string(),
        )
    } else {
        (0, "none".to_string())
    };

    WorkstreamActivitySummary {
        workstream_id: ws.id.clone(),
        workstream_slug: ws.slug.clone(),
        active_ms,
        active_source,
        session_count: evidence.session_count,
        unhydrated_chunk_count: evidence.unhydrated_chunk_count,
        event_count: tl_stats.event_count,
        milestone_count: tl_stats.milestone_count,
        decision_count: tl_stats.decision_count,
        first_event_at: tl_stats.first_event_at.clone(),
        last_event_at: tl_stats.last_event_at.clone(),
    }
}

pub fn build_workstream_activity_summary(
    store: &Store,
    ws: &Workstream,
) -> Result<WorkstreamActivitySummary> {
    let (tl_stats, evidence, pulse_ts) = store.workstream_activity_snapshot(&ws.id)?;
    Ok(build_workstream_activity_summary_from_parts(
        ws,
        &evidence,
        &tl_stats,
        &pulse_ts,
    ))
}
