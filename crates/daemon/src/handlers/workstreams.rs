use super::request_ctx::{err_resp, resolve_read_scope};
use crate::state::{AppState, SpaceState};
use crate::workstream_dag::WorkstreamRoadmapContext;
use axum::extract::{Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::workstream::{
    build_workstream_swimlane, collect_workstream_caution_lines as app_collect_caution_lines,
    pending_correction_summaries,
};
use kernel_core::models::{TimelineEvent, Todo, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::store::WorkstreamRefMeta;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_workstreams(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let (_, scope_filter) =
        resolve_read_scope(&state, &headers, q.get("scope").map(|s| s.as_str()), true);
    match state
        .store
        .list_workstream_summaries(status, &scope_filter)
    {
        Ok(list) => Json(json!({ "workstreams": list })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub(super) fn collect_workstream_caution_lines(state: &AppState, ws: &Workstream) -> Vec<String> {
    app_collect_caution_lines(&state.store, ws)
}

fn latest_timestamp<'a>(base: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    candidates
        .into_iter()
        .fold(base, |best, ts| best.max(ts))
        .to_string()
}

fn compute_workstream_effective_updated_at(
    ws: &Workstream,
    roadmap: &WorkstreamRoadmapContext,
    todos: &[Todo],
    timeline: &[TimelineEvent],
    refs_preview: &[WorkstreamRefMeta],
    active_views: &[Value],
) -> String {
    let child_timestamps: Vec<String> = roadmap
        .sub_workstreams_dag
        .as_ref()
        .and_then(|d| d.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|n| {
            n.get("updated_at")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    latest_timestamp(
        &ws.updated_at,
        todos
            .iter()
            .map(|t| t.updated_at.as_str())
            .chain(timeline.iter().map(|e| e.timestamp.as_str()))
            .chain(refs_preview.iter().map(|r| r.updated_at.as_str()))
            .chain(
                active_views
                    .iter()
                    .filter_map(|v| v.get("updated_at").and_then(Value::as_str)),
            )
            .chain(child_timestamps.iter().map(String::as_str)),
    )
}

pub async fn get_workstream_detail(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
) -> Response {
    let Some(mut ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", id_or_slug),
        );
    };
    let (refs_preview, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 30, 0)
        .unwrap_or_default();
    let todos = state
        .store
        .list_todos(Some(&ws.id), None, 100, &ScopeFilter::All)
        .unwrap_or_default();
    let (learnings, learnings_total, _) = state
        .store
        .search_learnings(
            &kernel_store::LearningSearchFilter { query: None, status: None, learning_type: None, source_slug: Some(&ws.slug), limit: 30, offset: 0 },
            &ScopeFilter::All,
        )
        .unwrap_or_default();
    let timeline = state
        .store
        .list_timeline(Some(&ws.id), 100, &ScopeFilter::All)
        .unwrap_or_default();
    let pending_corrections = pending_correction_summaries(&state.store, &ws);
    let structured_artifacts =
        crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
    let linked_assets = crate::data_handlers::list_workstream_linked_assets(&state.store, &ws);
    let active_views = crate::view_handlers::list_workstream_active_views(&state.store, &ws);
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    let swimlane = build_workstream_swimlane(&state.store, &ws, chrono::Utc::now().timestamp_millis());
    ws.updated_at = compute_workstream_effective_updated_at(
        &ws,
        &roadmap,
        &todos,
        &timeline,
        &refs_preview,
        &active_views,
    );
    Json(json!({
        "workstream": ws,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
        "sub_workstreams_dag": roadmap.sub_workstreams_dag,
        "pending_corrections": pending_corrections,
        "structured_artifacts": structured_artifacts,
        "linked_assets": linked_assets,
        "active_views": active_views,
        "refs_total": refs_total,
        "refs_preview": refs_preview,
        "todos": todos,
        "learnings": learnings,
        "learnings_total": learnings_total,
        "timeline": timeline,
        "swimlane": swimlane,
    }))
    .into_response()
}

pub async fn get_workstream_swimlane(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", id_or_slug),
        );
    };
    let swimlane = build_workstream_swimlane(&state.store, &ws, chrono::Utc::now().timestamp_millis());
    Json(json!({
        "workstream": ws,
        "swimlane": swimlane,
    }))
    .into_response()
}

pub async fn get_workstream_dag(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", id_or_slug),
        );
    };
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    Json(json!({
        "workstream": ws,
        "dag": roadmap.sub_workstreams_dag,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
    }))
    .into_response()
}

pub async fn list_workstream_refs(
    SpaceState(state): SpaceState,
    Path(id_or_slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(StatusCode::NOT_FOUND, "workstream not found");
    };
    let query = q.get("q").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(50);
    let offset = q.get("offset").and_then(|s| s.parse().ok()).unwrap_or(0);
    match state
        .store
        .search_workstream_refs(&ws.id, query, limit, offset)
    {
        Ok((refs, total)) => Json(json!({ "refs": refs, "total": total })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn get_workstream_ref(
    SpaceState(state): SpaceState,
    Path((id_or_slug, ref_id)): Path<(String, String)>,
) -> Response {
    let Some(ws) = state
        .store
        .get_workstream_by_id_or_slug(&id_or_slug)
        .ok()
        .flatten()
    else {
        return err_resp(StatusCode::NOT_FOUND, "workstream not found");
    };
    match state.store.get_workstream_ref(&ws.id, &ref_id) {
        Ok(Some(r)) => Json(json!({ "ref": r })).into_response(),
        Ok(None) => err_resp(StatusCode::NOT_FOUND, "reference not found"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
