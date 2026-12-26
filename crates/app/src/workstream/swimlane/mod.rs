//! Workstream Timeline Swimlane domain service (`L1-application`).
//!
//! Single Semantic Authority for stage-duration aggregation across a Workstream,
//! its direct child Workstreams, its linked Todos, and Layer-0 transcript activity.

mod intervals;
mod lanes;
mod phases;
pub mod transitions;

pub use transitions::{
    build_todo_transition_op, build_ws_transition_op, extract_ws_stage, write_ws_stage_provenance,
    TodoTransitionSpec, WsTransitionSpec, STAGE_TRANSITION_KIND,
};

use intervals::{format_ms_rfc3339, parse_rfc3339_ms};
use kernel_core::models::{is_closed_workstream_status, TimelineEvent, Todo, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use lanes::{
    aggregate_stage_totals, build_markers, build_todo_lane, build_ws_lane,
    collect_active_window_data,
};
use serde::{Deserialize, Serialize};

const MAX_TODO_LANES: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneSpan {
    pub id: String,
    pub stage: String,
    pub status: String,
    pub started_at: String,
    pub ended_at: String,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub wall_ms: i64,
    pub active_ms: i64,
    pub blocked_ms: i64,
    pub ongoing: bool,
    pub event_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneActivitySegment {
    pub started_at: String,
    pub ended_at: String,
    pub started_ms: i64,
    pub ended_ms: i64,
    pub duration_ms: i64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneLane {
    pub id: String,
    pub lane_kind: String, // "workstream" | "child_workstream" | "todo"
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    pub status: String,
    pub wall_ms: i64,
    pub active_ms: i64,
    pub blocked_ms: i64,
    pub spans: Vec<SwimlaneSpan>,
    pub activity_segments: Vec<SwimlaneActivitySegment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneStageTotal {
    pub stage: String,
    pub status: String,
    pub wall_ms: i64,
    pub active_ms: i64,
    pub blocked_ms: i64,
    pub span_count: usize,
    pub share_of_wall: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneMarker {
    pub id: String,
    pub timestamp: String,
    pub timestamp_ms: i64,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    pub summary: String,
    pub lane_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SwimlaneSummary {
    pub total_wall_ms: i64,
    pub total_active_ms: i64,
    pub total_blocked_ms: i64,
    pub efficiency_ratio: f64,
    pub stage_count: usize,
    pub session_count: usize,
    pub transition_count: usize,
    pub active_source: String,
    pub has_explicit_transitions: bool,
    pub truncated_todo_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkstreamSwimlane {
    pub workstream_id: String,
    pub workstream_slug: String,
    pub window_start: String,
    pub window_end: String,
    pub window_start_ms: i64,
    pub window_end_ms: i64,
    pub summary: SwimlaneSummary,
    pub stage_totals: Vec<SwimlaneStageTotal>,
    pub lanes: Vec<SwimlaneLane>,
    pub markers: Vec<SwimlaneMarker>,
}

fn sorted_events(raw: &[TimelineEvent]) -> Vec<(i64, &TimelineEvent)> {
    let mut parsed: Vec<(i64, &TimelineEvent)> = raw
        .iter()
        .filter_map(|ev| parse_rfc3339_ms(&ev.timestamp).map(|ts| (ts, ev)))
        .collect();
    parsed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.id.cmp(&b.1.id)));
    parsed
}

fn workstream_bounds_ms(ws: &Workstream, events: &[(i64, &TimelineEvent)], now_ms: i64) -> (i64, i64) {
    let created = parse_rfc3339_ms(&ws.created_at).unwrap_or(now_ms);
    let updated = parse_rfc3339_ms(&ws.updated_at).unwrap_or(created);
    let first_ev = events.first().map(|&(t, _)| t).unwrap_or(created);
    let last_ev = events.last().map(|&(t, _)| t).unwrap_or(updated);
    let start_ms = created.min(first_ev);
    let end_ms = if is_closed_workstream_status(&ws.status) {
        updated.max(last_ev).max(start_ms)
    } else {
        now_ms.max(updated).max(last_ev).max(start_ms)
    };
    (start_ms, end_ms)
}

fn todo_priority_rank(todo: &Todo) -> (u8, &str) {
    let tier = match todo.status.as_str() {
        "in_progress" => 0,
        "blocked" => 1,
        "done" => 2,
        "next" => 3,
        "inbox" => 4,
        _ => 5,
    };
    (tier, todo.created_at.as_str())
}

struct SecondaryLanesAcc {
    lanes: Vec<SwimlaneLane>,
    win_start: i64,
    win_end: i64,
    total_sessions: usize,
    total_transitions: usize,
}

fn append_child_and_todo_lanes(
    store: &Store,
    ws_id: &str,
    primary_events: &[(i64, &TimelineEvent)],
    primary_active_intervals: &[(i64, i64)],
    now_ms: i64,
    acc: &mut SecondaryLanesAcc,
) -> usize {
    let mut children: Vec<Workstream> = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| w.parent_workstream_id.as_deref() == Some(ws_id))
        .collect();
    children.sort_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| a.slug.cmp(&b.slug)));

    for child in &children {
        let child_raw = store
            .list_timeline(Some(&child.id), 200, &ScopeFilter::All)
            .unwrap_or_default();
        let child_events = sorted_events(&child_raw);
        let (cs, ce) = workstream_bounds_ms(child, &child_events, now_ms);
        acc.win_start = acc.win_start.min(cs);
        acc.win_end = acc.win_end.max(ce);
        let child_active = collect_active_window_data(store, &child.id, &child_events, cs, ce);
        acc.total_sessions += child_active.session_count;
        let (child_lane, child_tx, _) =
            build_ws_lane("child_workstream", child, &child_events, &child_active, cs, ce);
        acc.total_transitions += child_tx;
        acc.lanes.push(child_lane);
    }

    let mut todos = store
        .list_todos(Some(ws_id), None, 200, &ScopeFilter::All)
        .unwrap_or_default();
    todos.sort_by(|a, b| todo_priority_rank(a).cmp(&todo_priority_rank(b)));
    let truncated = todos.len().saturating_sub(MAX_TODO_LANES);
    todos.truncate(MAX_TODO_LANES);
    for todo in &todos {
        let (todo_lane, todo_tx) = build_todo_lane(todo, primary_events, primary_active_intervals, now_ms);
        acc.total_transitions += todo_tx;
        if let (Some(first), Some(last)) = (todo_lane.spans.first(), todo_lane.spans.last()) {
            acc.win_start = acc.win_start.min(first.started_ms);
            acc.win_end = acc.win_end.max(last.ended_ms);
        }
        acc.lanes.push(todo_lane);
    }
    truncated
}

/// Build a deterministic, zero-IO stage-duration swimlane projection for `ws` at `now_ms`.
pub fn build_workstream_swimlane(
    store: &Store,
    ws: &Workstream,
    now_ms: i64,
) -> WorkstreamSwimlane {
    let primary_raw = store
        .list_timeline(Some(&ws.id), 500, &ScopeFilter::All)
        .unwrap_or_default();
    let primary_events = sorted_events(&primary_raw);
    let (ws_start_ms, ws_end_ms) = workstream_bounds_ms(ws, &primary_events, now_ms);

    let primary_active =
        collect_active_window_data(store, &ws.id, &primary_events, ws_start_ms, ws_end_ms);
    let (primary_lane, primary_tx, has_explicit) =
        build_ws_lane("workstream", ws, &primary_events, &primary_active, ws_start_ms, ws_end_ms);

    let mut acc = SecondaryLanesAcc {
        lanes: vec![primary_lane],
        win_start: ws_start_ms,
        win_end: ws_end_ms,
        total_sessions: primary_active.session_count,
        total_transitions: primary_tx,
    };
    let truncated_todo_count = append_child_and_todo_lanes(
        store,
        &ws.id,
        &primary_events,
        &primary_active.merged_intervals,
        now_ms,
        &mut acc,
    );

    acc.win_end = acc.win_end.max(acc.win_start + 1000);
    let primary = &acc.lanes[0];
    let stage_totals = aggregate_stage_totals(&primary.spans);
    let total_wall_ms = primary.wall_ms;
    let total_active_ms = primary.active_ms.min(total_wall_ms);
    let total_blocked_ms = primary.blocked_ms.min(total_wall_ms);
    let efficiency_ratio = if total_wall_ms > 0 {
        (total_active_ms as f64 / total_wall_ms as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let markers = build_markers(&primary_events, acc.win_start, acc.win_end);

    WorkstreamSwimlane {
        workstream_id: ws.id.clone(),
        workstream_slug: ws.slug.clone(),
        window_start: format_ms_rfc3339(acc.win_start),
        window_end: format_ms_rfc3339(acc.win_end),
        window_start_ms: acc.win_start,
        window_end_ms: acc.win_end,
        summary: SwimlaneSummary {
            total_wall_ms,
            total_active_ms,
            total_blocked_ms,
            efficiency_ratio,
            stage_count: stage_totals.len(),
            session_count: acc.total_sessions,
            transition_count: acc.total_transitions,
            active_source: primary_active.active_source,
            has_explicit_transitions: has_explicit,
            truncated_todo_count,
        },
        stage_totals,
        lanes: acc.lanes,
        markers,
    }
}
