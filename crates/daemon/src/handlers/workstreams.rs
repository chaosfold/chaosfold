use super::request_ctx::{control_plane_err_resp, err_resp, reconcile_query_scope, DaemonRequestContext};
use crate::state::{AppState, SpaceState};
use crate::workstream_dag::WorkstreamRoadmapContext;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopePreset};
use kernel_app::workstream::{
    build_workstream_activity_summary_from_parts,
    collect_workstream_caution_lines as app_collect_caution_lines,
    pending_correction_summaries_scoped,
};
use kernel_core::models::{TimelineEvent, Todo, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::store::WorkstreamRefMeta;
use serde_json::{json, Value};
use std::collections::HashMap;

pub async fn list_workstreams(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let status = q.get("status").map(|s| s.as_str());
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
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

struct WorkstreamDetailCore {
    refs_preview: Vec<WorkstreamRefMeta>,
    refs_total: usize,
    todos: Vec<Todo>,
    learnings: Vec<kernel_core::models::LearningRecord>,
    learnings_total: usize,
    timeline: Vec<TimelineEvent>,
    activity_summary: kernel_app::workstream::WorkstreamActivitySummary,
}

fn load_workstream_detail_core(
    store: &kernel_store::Store,
    ws: &Workstream,
    scope_filter: &ScopeFilter,
) -> anyhow::Result<WorkstreamDetailCore> {
    let (refs_preview, refs_total) = store.search_workstream_refs(&ws.id, None, 30, 0)?;
    let todos = store.list_todos(Some(&ws.id), None, 100, scope_filter)?;
    let (learnings, learnings_total, _) = store.search_learnings(
        &kernel_store::LearningSearchFilter {
            query: None,
            status: None,
            learning_type: None,
            source_slug: Some(&ws.slug),
            limit: 30,
            offset: 0,
        },
        scope_filter,
    )?;
    let (timeline, tl_stats, evidence, pulse_ts) =
        store.workstream_timeline_and_activity_scoped(&ws.id, 100, scope_filter)?;
    let activity_summary =
        build_workstream_activity_summary_from_parts(ws, &evidence, &tl_stats, &pulse_ts);
    Ok(WorkstreamDetailCore {
        refs_preview,
        refs_total,
        todos,
        learnings,
        learnings_total,
        timeline,
        activity_summary,
    })
}

async fn resolve_ws_entity_read_cap(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    q: &HashMap<String, String>,
) -> Result<CallerReadCap, Box<Response>> {
    let req_scope = reconcile_query_scope(q)?;
    let cap = req_ctx
        .resolve_scope_cap(state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await?;
    cap.effective_authority_cap(&state.store)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

async fn load_authorized_workstream(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    id_or_slug: &str,
    q: &HashMap<String, String>,
) -> Result<(Workstream, CallerReadCap), Box<Response>> {
    let eff_cap = resolve_ws_entity_read_cap(state, req_ctx, q).await?;
    let ws = match state.store.get_workstream_by_id_or_slug(id_or_slug) {
        Ok(Some(ws)) => ws,
        Ok(None) => {
            return Err(Box::new(err_resp(
                StatusCode::NOT_FOUND,
                format!("workstream not found: {}", id_or_slug),
            )));
        }
        Err(e) => return Err(Box::new(err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))),
    };
    eff_cap
        .ensure_entity_in_scope(&state.store, "workstream", id_or_slug, &ws.scope_id)
        .map_err(|e| Box::new(control_plane_err_resp(e)))?;
    Ok((ws, eff_cap))
}

pub async fn get_workstream_detail(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id_or_slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (mut ws, eff_cap) = match load_authorized_workstream(&state, &req_ctx, &id_or_slug, &q).await
    {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let scope_filter = eff_cap.filter();
    let core = match load_workstream_detail_core(&state.store, &ws, scope_filter) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let pending_corrections = pending_correction_summaries_scoped(&state.store, &ws, scope_filter);
    let structured_artifacts =
        crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws, scope_filter);
    let linked_assets =
        crate::data_handlers::list_workstream_linked_assets(&state.store, &ws, scope_filter);
    let active_views =
        crate::view_handlers::list_workstream_active_views(&state.store, &ws, scope_filter);
    crate::data_handlers::filter_workstream_linked_asset_uris(
        &state.store,
        &mut ws,
        scope_filter,
    );
    let roadmap =
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, &ws, scope_filter);
    ws.updated_at = compute_workstream_effective_updated_at(
        &ws,
        &roadmap,
        &core.todos,
        &core.timeline,
        &core.refs_preview,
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
        "refs_total": core.refs_total,
        "refs_preview": core.refs_preview,
        "todos": core.todos,
        "learnings": core.learnings,
        "learnings_total": core.learnings_total,
        "timeline": core.timeline,
        "activity_summary": core.activity_summary,
    }))
    .into_response()
}

pub async fn get_workstream_dag(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Path(id_or_slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (mut ws, eff_cap) = match load_authorized_workstream(&state, &req_ctx, &id_or_slug, &q).await
    {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let scope_filter = eff_cap.filter();
    crate::data_handlers::filter_workstream_linked_asset_uris(&state.store, &mut ws, scope_filter);
    let roadmap =
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, &ws, scope_filter);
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
    req_ctx: DaemonRequestContext,
    Path(id_or_slug): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (ws, _eff_cap) = match load_authorized_workstream(&state, &req_ctx, &id_or_slug, &q).await {
        Ok(v) => v,
        Err(resp) => return *resp,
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
    req_ctx: DaemonRequestContext,
    Path((id_or_slug, ref_id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let (ws, _eff_cap) = match load_authorized_workstream(&state, &req_ctx, &id_or_slug, &q).await {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    match state.store.get_workstream_ref(&ws.id, &ref_id) {
        Ok(Some(r)) => Json(json!({ "ref": r })).into_response(),
        Ok(None) => err_resp(StatusCode::NOT_FOUND, "reference not found"),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}
