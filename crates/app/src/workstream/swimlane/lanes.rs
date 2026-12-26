//! Pure lane, span, activity-overlay, and stage-total derivation for Workstream Swimlanes.

use super::intervals::{
    build_active_burst_intervals, build_timeline_pulse_intervals, clip_intervals,
    default_stage_for_status, effective_ws_status, format_ms_rfc3339, intersect_duration_ms,
    merge_intervals, normalize_stage_label, parse_rfc3339_ms, LONG_SESSION_SPLIT_THRESHOLD_MS,
    MIN_SESSION_ACTIVE_MS,
};
use super::phases::{coalesce_implicit_spans, infer_milestone_phase_label};
use super::transitions::{extract_ws_stage, STAGE_TRANSITION_KIND};
use super::{
    SwimlaneActivitySegment, SwimlaneLane, SwimlaneMarker, SwimlaneSpan, SwimlaneStageTotal,
};
use kernel_core::models::{
    is_closed_workstream_status, TimelineEvent, Todo, TranscriptSessionSummary, Workstream,
};
use kernel_store::Store;
use std::collections::BTreeMap;

const MAX_MARKERS: usize = 60;

pub(super) struct ActiveWindowData {
    pub merged_intervals: Vec<(i64, i64)>,
    pub segments: Vec<SwimlaneActivitySegment>,
    pub session_count: usize,
    pub active_source: String,
}

struct SpanSpec {
    id: String,
    stage: String,
    status: String,
    start_ms: i64,
    end_ms: i64,
    ongoing: bool,
    event_count: usize,
}

fn intervals_to_segments(merged: &[(i64, i64)], source: &str) -> Vec<SwimlaneActivitySegment> {
    merged
        .iter()
        .map(|&(s, e)| SwimlaneActivitySegment {
            started_at: format_ms_rfc3339(s),
            ended_at: format_ms_rfc3339(e),
            started_ms: s,
            ended_ms: e,
            duration_ms: e - s,
            source: source.to_string(),
        })
        .collect()
}

fn collect_long_session_burst_times(
    store: &Store,
    ws_id: &str,
    events: &[(i64, &TimelineEvent)],
    long_sessions: &[(i64, i64)],
) -> Vec<i64> {
    let mut times: Vec<i64> = store
        .list_transcript_activity_timestamps_for_workstream(ws_id, 4000)
        .unwrap_or_default()
        .iter()
        .filter_map(|raw| parse_rfc3339_ms(raw))
        .collect();
    times.extend(events.iter().map(|&(t, _)| t));
    for &(s, e) in long_sessions {
        times.push(s);
        times.push(e);
    }
    times
}

fn partition_session_spans(sessions: &[TranscriptSessionSummary]) -> (Vec<(i64, i64)>, Vec<(i64, i64)>) {
    let mut short = Vec::new();
    let mut long = Vec::new();
    for s in sessions {
        let Some(first_ms) = parse_rfc3339_ms(&s.first_ts) else {
            continue;
        };
        let last_ms = parse_rfc3339_ms(&s.last_ts).unwrap_or(first_ms);
        let end_ms = if last_ms > first_ms {
            last_ms
        } else {
            first_ms.saturating_add(MIN_SESSION_ACTIVE_MS)
        };
        if end_ms - first_ms > LONG_SESSION_SPLIT_THRESHOLD_MS {
            long.push((first_ms, end_ms));
        } else {
            short.push((first_ms, end_ms));
        }
    }
    (short, long)
}

pub(super) fn collect_active_window_data(
    store: &Store,
    ws_id: &str,
    events: &[(i64, &TimelineEvent)],
    win_start: i64,
    win_end: i64,
) -> ActiveWindowData {
    let (sessions, _) = store
        .list_transcript_sessions(None, Some(ws_id), false, 200, 0)
        .unwrap_or_default();
    let (mut raw_active, long_sessions) = partition_session_spans(&sessions);

    if !long_sessions.is_empty() {
        let fine_times = collect_long_session_burst_times(store, ws_id, events, &long_sessions);
        raw_active.extend(build_active_burst_intervals(&fine_times, win_start, win_end));
    }

    if !raw_active.is_empty() {
        let merged = clip_intervals(win_start, win_end, &merge_intervals(raw_active));
        let segments = intervals_to_segments(&merged, "transcript_session");
        return ActiveWindowData {
            merged_intervals: merged,
            segments,
            session_count: sessions.len(),
            active_source: "transcript_session".into(),
        };
    }

    let event_times: Vec<i64> = events.iter().map(|&(t, _)| t).collect();
    let merged = build_timeline_pulse_intervals(&event_times, win_start, win_end);
    let segments = intervals_to_segments(&merged, "timeline_pulse");
    let active_source = if segments.is_empty() {
        "none".into()
    } else {
        "timeline_pulse".into()
    };
    ActiveWindowData {
        merged_intervals: merged,
        segments,
        session_count: 0,
        active_source,
    }
}

struct StagePoint {
    ts: i64,
    from_stage: Option<String>,
    stage: String,
    from_status: Option<String>,
    to_status: String,
    event_id: String,
}

fn extract_ws_stage_points(events: &[(i64, &TimelineEvent)]) -> Vec<StagePoint> {
    let mut points = Vec::new();
    for &(ts, ev) in events {
        if ev.todo_id.is_some() || ev.metadata.get("entity").and_then(|v| v.as_str()) == Some("todo") {
            continue;
        }
        let meta_stage = ev
            .metadata
            .get("stage")
            .and_then(|v| v.as_str())
            .map(normalize_stage_label)
            .filter(|s| !s.is_empty());
        if ev.kind != STAGE_TRANSITION_KIND && meta_stage.is_none() {
            continue;
        }
        let from_stage = ev
            .metadata
            .get("from_stage")
            .and_then(|v| v.as_str())
            .map(normalize_stage_label)
            .filter(|s| !s.is_empty());
        let to_status = ev
            .metadata
            .get("to_status")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("active")
            .to_string();
        let from_status = ev
            .metadata
            .get("from_status")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let stage = meta_stage.unwrap_or_else(|| default_stage_for_status(&to_status));
        points.push(StagePoint {
            ts,
            from_stage,
            stage,
            from_status,
            to_status,
            event_id: ev.id.clone(),
        });
    }
    points
}

fn make_span(spec: SpanSpec, active_intervals: &[(i64, i64)]) -> SwimlaneSpan {
    let e = spec.end_ms.max(spec.start_ms);
    let wall_ms = e - spec.start_ms;
    let active_ms = intersect_duration_ms(spec.start_ms, e, active_intervals);
    let blocked_ms = if spec.status == "blocked" { wall_ms } else { 0 };
    SwimlaneSpan {
        id: spec.id,
        stage: spec.stage,
        status: spec.status,
        started_at: format_ms_rfc3339(spec.start_ms),
        ended_at: format_ms_rfc3339(e),
        started_ms: spec.start_ms,
        ended_ms: e,
        wall_ms,
        active_ms,
        blocked_ms,
        ongoing: spec.ongoing,
        event_count: spec.event_count,
    }
}

fn count_events_in_span(events: &[(i64, &TimelineEvent)], start_ms: i64, end_ms: i64) -> usize {
    events
        .iter()
        .filter(|&&(t, ev)| {
            (ev.kind != STAGE_TRANSITION_KIND || ev.todo_id.is_none())
                && t >= start_ms
                && t <= end_ms
        })
        .count()
}

fn resolve_tail_stage_label(ws: &Workstream, closed: bool) -> String {
    extract_ws_stage(&ws.provenance).unwrap_or_else(|| {
        if closed {
            default_stage_for_status(&ws.status)
        } else if !ws.blockers.is_empty() {
            "Blocked".into()
        } else {
            "Current Stage".into()
        }
    })
}

fn collect_ws_milestones<'a>(events: &[(i64, &'a TimelineEvent)]) -> Vec<(i64, &'a TimelineEvent)> {
    events
        .iter()
        .copied()
        .filter(|&(_, ev)| {
            ev.kind != STAGE_TRANSITION_KIND
                && matches!(ev.kind.as_str(), "milestone" | "decision" | "commit")
        })
        .collect()
}

fn derive_implicit_milestone_spans(
    ws: &Workstream,
    events: &[(i64, &TimelineEvent)],
    active_intervals: &[(i64, i64)],
    ws_start_ms: i64,
    ws_end_ms: i64,
) -> Vec<SwimlaneSpan> {
    let selected = collect_ws_milestones(events);
    let closed = is_closed_workstream_status(&ws.status);
    let eff_status = effective_ws_status(&ws.status, !ws.blockers.is_empty());
    if selected.is_empty() {
        let stage = extract_ws_stage(&ws.provenance)
            .unwrap_or_else(|| default_stage_for_status(&eff_status));
        return vec![make_span(
            SpanSpec {
                id: format!("{}:s0", ws.id),
                stage,
                status: eff_status,
                start_ms: ws_start_ms,
                end_ms: ws_end_ms,
                ongoing: !closed,
                event_count: count_events_in_span(events, ws_start_ms, ws_end_ms),
            },
            active_intervals,
        )];
    }

    let mut spans = Vec::new();
    let mut cursor = ws_start_ms;
    for (idx, &(ts, ev)) in selected.iter().enumerate() {
        let clamped_ts = ts.clamp(cursor, ws_end_ms);
        if clamped_ts > cursor || spans.is_empty() {
            let status = if closed && idx + 1 == selected.len() && clamped_ts == ws_end_ms {
                ws.status.clone()
            } else {
                "active".into()
            };
            spans.push(make_span(
                SpanSpec {
                    id: format!("{}:m{}", ws.id, idx),
                    stage: infer_milestone_phase_label(&ev.summary, idx),
                    status,
                    start_ms: cursor,
                    end_ms: clamped_ts,
                    ongoing: false,
                    event_count: count_events_in_span(events, cursor, clamped_ts),
                },
                active_intervals,
            ));
            cursor = clamped_ts;
        }
    }
    if ws_end_ms > cursor {
        spans.push(make_span(
            SpanSpec {
                id: format!("{}:tail", ws.id),
                stage: resolve_tail_stage_label(ws, closed),
                status: eff_status,
                start_ms: cursor,
                end_ms: ws_end_ms,
                ongoing: !closed,
                event_count: count_events_in_span(events, cursor, ws_end_ms),
            },
            active_intervals,
        ));
    }
    coalesce_implicit_spans(spans)
}

pub(super) fn derive_ws_spans(
    ws: &Workstream,
    events: &[(i64, &TimelineEvent)],
    active_intervals: &[(i64, i64)],
    ws_start_ms: i64,
    ws_end_ms: i64,
) -> (Vec<SwimlaneSpan>, usize, bool) {
    let points = extract_ws_stage_points(events);
    if points.is_empty() {
        let spans =
            derive_implicit_milestone_spans(ws, events, active_intervals, ws_start_ms, ws_end_ms);
        return (spans, 0, false);
    }

    let closed = is_closed_workstream_status(&ws.status);
    let mut spans = Vec::new();
    let mut cursor = ws_start_ms;
    let first_status = points[0]
        .from_status
        .clone()
        .unwrap_or_else(|| "active".into());
    let first_ts = points[0].ts.clamp(cursor, ws_end_ms);
    if first_ts > cursor {
        let init_stage = points[0]
            .from_stage
            .clone()
            .unwrap_or_else(|| default_stage_for_status(&first_status));
        spans.push(make_span(
            SpanSpec {
                id: format!("{}:init", ws.id),
                stage: init_stage,
                status: first_status,
                start_ms: cursor,
                end_ms: first_ts,
                ongoing: false,
                event_count: count_events_in_span(events, cursor, first_ts),
            },
            active_intervals,
        ));
        cursor = first_ts;
    }

    for (idx, pt) in points.iter().enumerate() {
        let seg_start = pt.ts.clamp(cursor, ws_end_ms);
        let seg_end = points
            .get(idx + 1)
            .map(|n| n.ts.clamp(seg_start, ws_end_ms))
            .unwrap_or(ws_end_ms);
        let is_last = idx + 1 == points.len();
        if seg_end > seg_start || is_last {
            spans.push(make_span(
                SpanSpec {
                    id: format!("{}:{}", ws.id, pt.event_id),
                    stage: pt.stage.clone(),
                    status: pt.to_status.clone(),
                    start_ms: seg_start,
                    end_ms: seg_end,
                    ongoing: is_last && !closed,
                    event_count: count_events_in_span(events, seg_start, seg_end),
                },
                active_intervals,
            ));
            cursor = seg_end;
        }
    }

    (spans, points.len(), true)
}

pub(super) fn build_ws_lane(
    lane_kind: &str,
    ws: &Workstream,
    events: &[(i64, &TimelineEvent)],
    active: &ActiveWindowData,
    ws_start_ms: i64,
    ws_end_ms: i64,
) -> (SwimlaneLane, usize, bool) {
    let (spans, transition_count, has_explicit) =
        derive_ws_spans(ws, events, &active.merged_intervals, ws_start_ms, ws_end_ms);
    let wall_ms: i64 = spans.iter().map(|s| s.wall_ms).sum();
    let active_ms: i64 = spans.iter().map(|s| s.active_ms).sum();
    let blocked_ms: i64 = spans.iter().map(|s| s.blocked_ms).sum();
    let lane = SwimlaneLane {
        id: ws.id.clone(),
        lane_kind: lane_kind.to_string(),
        label: ws.title.clone(),
        slug: Some(ws.slug.clone()),
        status: effective_ws_status(&ws.status, !ws.blockers.is_empty()),
        wall_ms,
        active_ms,
        blocked_ms,
        spans,
        activity_segments: active.segments.clone(),
    };
    (lane, transition_count, has_explicit)
}

fn derive_todo_spans(
    todo: &Todo,
    transitions: &[(i64, &TimelineEvent)],
    parent_active: &[(i64, i64)],
    created_ms: i64,
    end_ms: i64,
    is_closed: bool,
) -> Vec<SwimlaneSpan> {
    if transitions.is_empty() {
        return vec![make_span(
            SpanSpec {
                id: format!("{}:s0", todo.id),
                stage: default_stage_for_status(&todo.status),
                status: todo.status.clone(),
                start_ms: created_ms,
                end_ms,
                ongoing: !is_closed,
                event_count: 0,
            },
            parent_active,
        )];
    }

    let mut spans = Vec::new();
    let mut cursor = created_ms;
    let init_status = transitions[0]
        .1
        .metadata
        .get("from_status")
        .and_then(|v| v.as_str())
        .unwrap_or("inbox")
        .to_string();
    let first_ts = transitions[0].0.clamp(cursor, end_ms);
    if first_ts > cursor {
        spans.push(make_span(
            SpanSpec {
                id: format!("{}:init", todo.id),
                stage: default_stage_for_status(&init_status),
                status: init_status,
                start_ms: cursor,
                end_ms: first_ts,
                ongoing: false,
                event_count: 0,
            },
            parent_active,
        ));
        cursor = first_ts;
    }
    for (idx, &(ts, ev)) in transitions.iter().enumerate() {
        let seg_start = ts.clamp(cursor, end_ms);
        let seg_end = transitions
            .get(idx + 1)
            .map(|&(nts, _)| nts.clamp(seg_start, end_ms))
            .unwrap_or(end_ms);
        let to_st = ev
            .metadata
            .get("to_status")
            .and_then(|v| v.as_str())
            .unwrap_or(&todo.status)
            .to_string();
        let is_last = idx + 1 == transitions.len();
        if seg_end > seg_start || is_last {
            spans.push(make_span(
                SpanSpec {
                    id: format!("{}:{}", todo.id, ev.id),
                    stage: default_stage_for_status(&to_st),
                    status: to_st,
                    start_ms: seg_start,
                    end_ms: seg_end,
                    ongoing: is_last && !is_closed,
                    event_count: 1,
                },
                parent_active,
            ));
            cursor = seg_end;
        }
    }
    spans
}

pub(super) fn build_todo_lane(
    todo: &Todo,
    all_events: &[(i64, &TimelineEvent)],
    parent_active: &[(i64, i64)],
    now_ms: i64,
) -> (SwimlaneLane, usize) {
    let created_ms = parse_rfc3339_ms(&todo.created_at).unwrap_or(now_ms);
    let updated_ms = parse_rfc3339_ms(&todo.updated_at).unwrap_or(created_ms);
    let is_closed = matches!(todo.status.as_str(), "done" | "cancelled");
    let end_ms = if is_closed {
        updated_ms.max(created_ms)
    } else {
        now_ms.max(updated_ms).max(created_ms)
    };
    let todo_transitions: Vec<(i64, &TimelineEvent)> = all_events
        .iter()
        .copied()
        .filter(|&(_, ev)| {
            ev.kind == STAGE_TRANSITION_KIND && ev.todo_id.as_deref() == Some(todo.id.as_str())
        })
        .collect();

    let spans = derive_todo_spans(todo, &todo_transitions, parent_active, created_ms, end_ms, is_closed);
    let wall_ms: i64 = spans.iter().map(|s| s.wall_ms).sum();
    let active_ms: i64 = spans.iter().map(|s| s.active_ms).sum();
    let blocked_ms: i64 = spans.iter().map(|s| s.blocked_ms).sum();
    let lane = SwimlaneLane {
        id: todo.id.clone(),
        lane_kind: "todo".into(),
        label: todo.title.clone(),
        slug: None,
        status: todo.status.clone(),
        wall_ms,
        active_ms,
        blocked_ms,
        spans,
        activity_segments: Vec::new(),
    };
    (lane, todo_transitions.len())
}

pub(super) fn build_markers(
    events: &[(i64, &TimelineEvent)],
    win_start: i64,
    win_end: i64,
) -> Vec<SwimlaneMarker> {
    let relevant: Vec<(i64, &TimelineEvent)> = events
        .iter()
        .copied()
        .filter(|&(ts, ev)| {
            ts >= win_start
                && ts <= win_end
                && (ev.kind != STAGE_TRANSITION_KIND || ev.todo_id.is_none())
        })
        .collect();
    let step = relevant.len().div_ceil(MAX_MARKERS).max(1);
    relevant
        .into_iter()
        .enumerate()
        .filter(|(i, _)| i % step == 0)
        .take(MAX_MARKERS)
        .map(|(_, (ts, ev))| SwimlaneMarker {
            id: ev.id.clone(),
            timestamp: ev.timestamp.clone(),
            timestamp_ms: ts,
            kind: ev.kind.clone(),
            stage: ev
                .metadata
                .get("stage")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            summary: ev.summary.clone(),
            lane_id: ev.workstream_id.clone().unwrap_or_default(),
        })
        .collect()
}

pub(super) fn aggregate_stage_totals(primary_spans: &[SwimlaneSpan]) -> Vec<SwimlaneStageTotal> {
    let total_wall: i64 = primary_spans.iter().map(|s| s.wall_ms).sum();
    let mut order: Vec<(String, String)> = Vec::new();
    let mut buckets: BTreeMap<(String, String), (i64, i64, i64, usize)> = BTreeMap::new();
    for sp in primary_spans {
        let key = (sp.stage.clone(), sp.status.clone());
        if !buckets.contains_key(&key) {
            order.push(key.clone());
        }
        let e = buckets.entry(key).or_insert((0, 0, 0, 0));
        e.0 = e.0.saturating_add(sp.wall_ms);
        e.1 = e.1.saturating_add(sp.active_ms);
        e.2 = e.2.saturating_add(sp.blocked_ms);
        e.3 += 1;
    }
    order
        .into_iter()
        .filter_map(|key| {
            let (wall_ms, active_ms, blocked_ms, span_count) = buckets.remove(&key)?;
            let share_of_wall = if total_wall > 0 {
                (wall_ms as f64 / total_wall as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            Some(SwimlaneStageTotal {
                stage: key.0,
                status: key.1,
                wall_ms,
                active_ms,
                blocked_ms,
                span_count,
                share_of_wall,
            })
        })
        .collect()
}
