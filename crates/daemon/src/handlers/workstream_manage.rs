use super::request_ctx::{
    control_plane_err_resp, cwd_from_headers, err_resp, extract_request_facts,
};
use super::workstream_refs::ws_action_ref_or_compact;
use super::workstream_upsert::ws_action_upsert;
use crate::state::{AppState, SpaceState};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::workstream::{
    bind_workstream_session, build_workstream_swimlane, compute_status_drift_warnings,
    pending_correction_summaries, resolve_bound_and_cwd_hint, resolve_status_hint,
    resolve_workstream_action_ctx, WorkstreamActionContext,
};
pub use kernel_app::workstream::WorkstreamManageBody;
use kernel_core::scope::ScopeFilter;
use serde_json::json;

fn ws_action_get(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let target_key = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for get",
        );
    };
    let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        );
    };
    let (refs, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 40, 0)
        .unwrap_or_default();
    let open_todos = state
        .store
        .list_todos(Some(&ws.id), Some("open"), 25, &ScopeFilter::All)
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
        .list_timeline(Some(&ws.id), 50, &ScopeFilter::All)
        .unwrap_or_default();
    let pending_corrections = pending_correction_summaries(&state.store, &ws);
    let structured_artifacts =
        crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
    let linked_assets = crate::data_handlers::list_workstream_linked_assets(&state.store, &ws);
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    Json(json!({
        "read_only": true,
        "session_id": ctx.sid,
        "active_scope": ctx.active_scope,
        "workstream": ws,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
        "sub_workstreams_dag": roadmap.sub_workstreams_dag,
        "pending_corrections": pending_corrections,
        "structured_artifacts": structured_artifacts,
        "linked_assets": linked_assets,
        "refs": refs,
        "refs_total": refs_total,
        "open_todos": open_todos,
        "learnings": learnings,
        "learnings_total": learnings_total,
        "timeline": timeline,
    }))
    .into_response()
}

fn ws_action_dag(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let target_key = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for dag",
        );
    };
    let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        );
    };
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    Json(json!({
        "read_only": true,
        "session_id": ctx.sid,
        "workstream": ws,
        "dag": roadmap.sub_workstreams_dag,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
    }))
    .into_response()
}

fn ws_action_swimlane(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let target_key = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for swimlane",
        );
    };
    let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        );
    };
    let swimlane = build_workstream_swimlane(&state.store, &ws, chrono::Utc::now().timestamp_millis());
    Json(json!({
        "read_only": true,
        "session_id": ctx.sid,
        "workstream": ws,
        "swimlane": swimlane,
    }))
    .into_response()
}

fn ws_action_status_slug(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    slug: &str,
) -> Response {
    let Some(ws) = state.store.get_workstream_by_id_or_slug(slug).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", slug),
        );
    };
    let (refs, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 25, 0)
        .unwrap_or_default();
    let open_todos = state
        .store
        .list_todos(Some(&ws.id), Some("open"), 15, &ScopeFilter::All)
        .unwrap_or_default();
    let timeline = state
        .store
        .list_timeline(Some(&ws.id), 30, &ScopeFilter::All)
        .unwrap_or_default();
    let pending_corrections = pending_correction_summaries(&state.store, &ws);
    let structured_artifacts =
        crate::data_handlers::list_workstream_structured_artifacts(&state.store, &ws);
    let active_views = crate::view_handlers::list_workstream_active_views(&state.store, &ws);
    let nav_views = crate::view_handlers::list_active_nav_views(&state.store, &ctx.scope_filter);
    let roadmap = crate::workstream_dag::build_roadmap_context(&state.store, &ws);
    Json(json!({
        "read_only": true,
        "session_id": ctx.sid,
        "active_scope": ctx.active_scope,
        "workstream": ws,
        "parent_workstream": roadmap.parent_workstream,
        "inherited_cautions": roadmap.inherited_cautions,
        "upstream_dependencies": roadmap.upstream_dependencies,
        "downstream_dependents": roadmap.downstream_dependents,
        "sub_workstreams_dag": roadmap.sub_workstreams_dag,
        "pending_corrections": pending_corrections,
        "structured_artifacts": structured_artifacts,
        "active_views": active_views,
        "nav_views": nav_views,
        "refs": refs,
        "refs_total": refs_total,
        "open_todos": open_todos,
        "timeline": timeline,
        "next_hint": "Read-only inspection for requested slug (session binding unchanged). Run `chaosfold ws bind <slug>` to switch the active session workstream.",
    }))
    .into_response()
}

fn ws_action_status(
    state: &AppState,
    headers: &HeaderMap,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    if let Some(slug) = req.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return ws_action_status_slug(state, ctx, slug);
    }
    let (bound, cwd_hint) = resolve_bound_and_cwd_hint(&state.store, ctx);
    let (refs, refs_total) = bound
        .as_ref()
        .and_then(|w| state.store.search_workstream_refs(&w.id, None, 25, 0).ok())
        .unwrap_or_default();
    let open_todos = bound
        .as_ref()
        .and_then(|w| {
            state
                .store
                .list_todos(Some(&w.id), Some("open"), 15, &ScopeFilter::All)
                .ok()
        })
        .unwrap_or_default();
    let drift_warnings =
        compute_status_drift_warnings(&state.store, bound.as_ref(), &ctx.active_scope);
    let hint = resolve_status_hint(bound.as_ref(), cwd_hint.as_ref());
    let pending_corrections = bound
        .as_ref()
        .map(|w| pending_correction_summaries(&state.store, w))
        .unwrap_or_default();
    let primary_ws = bound.as_ref().or(cwd_hint.as_ref());
    let structured_artifacts = primary_ws
        .map(|w| crate::data_handlers::list_workstream_structured_artifacts(&state.store, w))
        .unwrap_or_default();
    let active_views = primary_ws
        .map(|w| crate::view_handlers::list_workstream_active_views(&state.store, w))
        .unwrap_or_default();
    let nav_views = crate::view_handlers::list_active_nav_views(&state.store, &ctx.scope_filter);
    let raw_unlinked = state
        .store
        .list_session_unlinked_datasets(Some(&ctx.sid), cwd_from_headers(headers).as_deref())
        .unwrap_or_default();
    let unlinked_session_datasets =
        crate::view_handlers::filter_unlinked_dataset_uris(&state.store, raw_unlinked);
    let roadmap = bound
        .as_ref()
        .map(|w| crate::workstream_dag::build_roadmap_context(&state.store, w));
    Json(json!({
        "session_id": ctx.sid,
        "active_scope": ctx.active_scope,
        "bound_workstream": bound,
        "parent_workstream": roadmap.as_ref().and_then(|r| r.parent_workstream.clone()),
        "inherited_cautions": roadmap.as_ref().map(|r| r.inherited_cautions.clone()).unwrap_or_default(),
        "upstream_dependencies": roadmap.as_ref().map(|r| r.upstream_dependencies.clone()).unwrap_or_default(),
        "downstream_dependents": roadmap.as_ref().map(|r| r.downstream_dependents.clone()).unwrap_or_default(),
        "sub_workstreams_dag": roadmap.and_then(|r| r.sub_workstreams_dag),
        "pending_corrections": pending_corrections,
        "structured_artifacts": structured_artifacts,
        "unlinked_session_datasets": unlinked_session_datasets,
        "active_views": active_views,
        "nav_views": nav_views,
        "refs": refs,
        "refs_total": refs_total,
        "open_todos": open_todos,
        "cwd_hint": cwd_hint,
        "drift_warnings": drift_warnings,
        "next_hint": hint,
    }))
    .into_response()
}

fn ws_action_bind(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    match bind_workstream_session(&state.store, ctx, req.slug.as_deref()) {
        Ok(res) => {
            state.emit(
                "session_bound",
                &res.session_id,
                Some(res.workstream.id.clone()),
                Some(res.workstream.revision.clone()),
            );
            Json(json!({
                "session_id": res.session_id,
                "bound_workstream": res.workstream,
                "pending_corrections": res.pending_corrections,
                "refs": res.refs,
                "refs_total": res.refs_total,
            }))
            .into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}

fn ws_action_search_refs(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let target_key = req
        .slug
        .clone()
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for search_refs",
        );
    };
    let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        );
    };
    match state
        .store
        .search_workstream_refs(&ws.id, req.query.as_deref(), 40, 0)
    {
        Ok((refs, total)) => {
            Json(json!({ "workstream_slug": ws.slug, "refs": refs, "total": total }))
                .into_response()
        }
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn ws_action_get_ref(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let Some(ref_key) = req.ref_name.as_deref().filter(|s| !s.is_empty()) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "ref_name (or ref_id) is required for get_ref",
        );
    };
    let explicit_slug = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if explicit_slug.is_none() {
        if let Ok(Some((ws_slug, r))) = state.store.get_workstream_ref_by_id(ref_key) {
            return Json(json!({ "workstream_slug": ws_slug, "ref": r })).into_response();
        }
    }
    let target_key = explicit_slug
        .map(ToString::to_string)
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for get_ref",
        );
    };
    let Some(ws) = state.store.get_workstream_by_id_or_slug(&key).ok().flatten() else {
        return err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        );
    };
    match state.store.get_workstream_ref(&ws.id, ref_key) {
        Ok(Some(r)) => Json(json!({ "workstream_slug": ws.slug, "ref": r })).into_response(),
        Ok(None) => err_resp(
            StatusCode::NOT_FOUND,
            format!("reference not found: {}", ref_key),
        ),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

pub async fn workstream_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    Json(req): Json<WorkstreamManageBody>,
) -> Response {
    let facts = extract_request_facts(&headers, "api");
    let ctx = resolve_workstream_action_ctx(&state.store, &facts, &req);
    match req.action.as_str() {
        "get" => ws_action_get(&state, &ctx, &req),
        "dag" => ws_action_dag(&state, &ctx, &req),
        "swimlane" => ws_action_swimlane(&state, &ctx, &req),
        "status" => ws_action_status(&state, &headers, &ctx, &req),
        "list" => {
            let list = state
                .store
                .list_workstream_summaries(req.status.as_deref(), &ctx.scope_filter)
                .unwrap_or_default();
            Json(json!({ "workstreams": list, "active_scope": ctx.active_scope })).into_response()
        }
        "bind" => ws_action_bind(&state, &ctx, &req),
        "search_refs" => ws_action_search_refs(&state, &ctx, &req),
        "get_ref" => ws_action_get_ref(&state, &ctx, &req),
        "create" | "update" | "pin" | "unpin" => {
            ws_action_upsert(&state, &headers, &ctx, req).await
        }
        "add_ref" | "compact" => ws_action_ref_or_compact(&state, &headers, &ctx, req).await,
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown workstream action: {}", other),
        ),
    }
}
