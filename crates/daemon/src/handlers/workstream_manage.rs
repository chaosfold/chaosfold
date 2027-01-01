use super::request_ctx::{control_plane_err_resp, err_resp, DaemonRequestContext};
use super::workstream_refs::ws_action_ref_or_compact;
use super::workstream_upsert::ws_action_upsert;
use crate::state::{AppState, SpaceState};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
use kernel_app::workstream::{
    bind_workstream_session, compute_status_drift_warnings, pending_correction_summaries_scoped,
    resolve_bound_and_cwd_hint, resolve_status_hint, resolve_workstream_action_ctx_from_cap,
    WorkstreamActionContext,
};
pub use kernel_app::workstream::WorkstreamManageBody;
use serde_json::json;

fn load_workstream_or_resp(
    state: &AppState,
    key: &str,
) -> std::result::Result<kernel_core::models::Workstream, Box<Response>> {
    match state.store.get_workstream_by_id_or_slug(key) {
        Ok(Some(ws)) => Ok(ws),
        Ok(None) => Err(Box::new(err_resp(
            StatusCode::NOT_FOUND,
            format!("workstream not found: {}", key),
        ))),
        Err(e) => Err(Box::new(err_resp(
            StatusCode::INTERNAL_SERVER_ERROR,
            e.to_string(),
        ))),
    }
}

fn ensure_workstream_visible(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    ws: &kernel_core::models::Workstream,
) -> std::result::Result<(), Box<Response>> {
    ctx.read_cap
        .ensure_entity_in_scope(&state.store, "workstream", &ws.slug, &ws.scope_id)
        .map_err(|e| Box::new(control_plane_err_resp(e)))
}

fn resolve_visible_ws_for_get(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Result<kernel_core::models::Workstream, Box<Response>> {
    let target_key = req
        .slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| ctx.sess.as_ref().and_then(|s| s.bound_workstream_id.clone()));
    let Some(key) = target_key else {
        return Err(Box::new(err_resp(
            StatusCode::BAD_REQUEST,
            "slug or bound workstream required for get",
        )));
    };
    let ws = load_workstream_or_resp(state, &key)?;
    ensure_workstream_visible(state, ctx, &ws)?;
    Ok(ws)
}

fn ws_action_get(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    let mut ws = match resolve_visible_ws_for_get(state, ctx, req) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    let (refs, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 40, 0)
        .unwrap_or_default();
    let open_todos = state
        .store
        .list_todos(Some(&ws.id), Some("open"), 25, &ctx.scope_filter)
        .unwrap_or_default();
    let (learnings, learnings_total, _) = state
        .store
        .search_learnings(
            &kernel_store::LearningSearchFilter { query: None, status: None, learning_type: None, source_slug: Some(&ws.slug), limit: 30, offset: 0 },
            &ctx.scope_filter,
        )
        .unwrap_or_default();
    let timeline = state
        .store
        .list_timeline(Some(&ws.id), 50, &ctx.scope_filter)
        .unwrap_or_default();
    let pending_corrections =
        pending_correction_summaries_scoped(&state.store, &ws, &ctx.scope_filter);
    let structured_artifacts = crate::data_handlers::list_workstream_structured_artifacts(
        &state.store,
        &ws,
        &ctx.scope_filter,
    );
    let linked_assets =
        crate::data_handlers::list_workstream_linked_assets(&state.store, &ws, &ctx.scope_filter);
    crate::data_handlers::filter_workstream_linked_asset_uris(
        &state.store,
        &mut ws,
        &ctx.scope_filter,
    );
    let roadmap =
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, &ws, &ctx.scope_filter);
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
    let mut ws = match load_workstream_or_resp(state, &key) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    if let Err(resp) = ensure_workstream_visible(state, ctx, &ws) {
        return *resp;
    }
    crate::data_handlers::filter_workstream_linked_asset_uris(&state.store, &mut ws, &ctx.scope_filter);
    let roadmap =
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, &ws, &ctx.scope_filter);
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

fn ws_action_status_slug(
    state: &AppState,
    ctx: &WorkstreamActionContext,
    slug: &str,
) -> Response {
    let mut ws = match load_workstream_or_resp(state, slug) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    if let Err(resp) = ensure_workstream_visible(state, ctx, &ws) {
        return *resp;
    }
    let (refs, refs_total) = state
        .store
        .search_workstream_refs(&ws.id, None, 25, 0)
        .unwrap_or_default();
    let open_todos = state
        .store
        .list_todos(Some(&ws.id), Some("open"), 15, &ctx.scope_filter)
        .unwrap_or_default();
    let timeline = state
        .store
        .list_timeline(Some(&ws.id), 30, &ctx.scope_filter)
        .unwrap_or_default();
    let pending_corrections =
        pending_correction_summaries_scoped(&state.store, &ws, &ctx.scope_filter);
    let structured_artifacts = crate::data_handlers::list_workstream_structured_artifacts(
        &state.store,
        &ws,
        &ctx.scope_filter,
    );
    let active_views =
        crate::view_handlers::list_workstream_active_views(&state.store, &ws, &ctx.scope_filter);
    let nav_views = crate::view_handlers::list_active_nav_views(&state.store, &ctx.scope_filter);
    crate::data_handlers::filter_workstream_linked_asset_uris(&state.store, &mut ws, &ctx.scope_filter);
    let roadmap =
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, &ws, &ctx.scope_filter);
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

fn collect_primary_ws_artifacts_and_views(
    store: &kernel_store::Store,
    primary_ws: Option<&kernel_core::models::Workstream>,
    scope_filter: &kernel_core::scope::ScopeFilter,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let Some(ws) = primary_ws else {
        return (Vec::new(), Vec::new());
    };
    (
        crate::data_handlers::list_workstream_structured_artifacts(store, ws, scope_filter),
        crate::view_handlers::list_workstream_active_views(store, ws, scope_filter),
    )
}

fn ws_action_status(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    if let Some(slug) = req.slug.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return ws_action_status_slug(state, ctx, slug);
    }
    let (mut bound, mut cwd_hint) = resolve_bound_and_cwd_hint(&state.store, ctx);
    for ws in [&mut bound, &mut cwd_hint].into_iter().flatten() {
        crate::data_handlers::filter_workstream_linked_asset_uris(&state.store, ws, &ctx.scope_filter);
    }
    let (refs, refs_total) = bound
        .as_ref()
        .and_then(|w| state.store.search_workstream_refs(&w.id, None, 25, 0).ok())
        .unwrap_or_default();
    let open_todos = bound
        .as_ref()
        .and_then(|w| {
            state
                .store
                .list_todos(Some(&w.id), Some("open"), 15, &ctx.scope_filter)
                .ok()
        })
        .unwrap_or_default();
    let drift_warnings =
        compute_status_drift_warnings(&state.store, bound.as_ref(), &ctx.active_scope);
    let hint = resolve_status_hint(bound.as_ref(), cwd_hint.as_ref());
    let pending_corrections = bound
        .as_ref()
        .map(|w| pending_correction_summaries_scoped(&state.store, w, &ctx.scope_filter))
        .unwrap_or_default();
    let primary_ws = bound.as_ref().or(cwd_hint.as_ref());
    let (structured_artifacts, active_views) =
        collect_primary_ws_artifacts_and_views(&state.store, primary_ws, &ctx.scope_filter);
    let nav_views = crate::view_handlers::list_active_nav_views(&state.store, &ctx.scope_filter);
    let raw_unlinked = state
        .store
        .list_session_unlinked_datasets(Some(&ctx.sid), req_ctx.cwd())
        .unwrap_or_default();
    let unlinked_session_datasets =
        crate::view_handlers::filter_unlinked_dataset_uris(&state.store, raw_unlinked);
    let roadmap = bound.as_ref().map(|w| {
        crate::workstream_dag::build_roadmap_context_scoped(&state.store, w, &ctx.scope_filter)
    });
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
    req_ctx: &DaemonRequestContext,
    ctx: &WorkstreamActionContext,
    req: &WorkstreamManageBody,
) -> Response {
    if let Err(r) = req_ctx.reject_explicit_precondition(
        req.expected_revision.as_deref(),
        "expected_revision / If-Match is not supported on workstream bind",
    ) {
        return *r;
    }
    match bind_workstream_session(&state.store, ctx, req.slug.as_deref()) {
        Ok(mut res) => {
            crate::data_handlers::filter_workstream_linked_asset_uris(
                &state.store,
                &mut res.workstream,
                &ctx.scope_filter,
            );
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
    let ws = match load_workstream_or_resp(state, &key) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    if let Err(resp) = ensure_workstream_visible(state, ctx, &ws) {
        return *resp;
    }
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
        match state.store.get_workstream_ref_by_id(ref_key) {
            Ok(Some((ws_slug, r))) => {
                match state.store.get_workstream_by_id_or_slug(&ws_slug) {
                    Ok(Some(ws)) => {
                        if let Err(resp) = ensure_workstream_visible(state, ctx, &ws) {
                            return *resp;
                        }
                    }
                    Ok(None) => {
                        return err_resp(
                            StatusCode::NOT_FOUND,
                            format!("reference not found: {}", ref_key),
                        );
                    }
                    Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
                }
                return Json(json!({ "workstream_slug": ws_slug, "ref": r })).into_response();
            }
            Ok(None) => {}
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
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
    let ws = match load_workstream_or_resp(state, &key) {
        Ok(w) => w,
        Err(resp) => return *resp,
    };
    if let Err(resp) = ensure_workstream_visible(state, ctx, &ws) {
        return *resp;
    }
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
    req_ctx: DaemonRequestContext,
    Json(req): Json<WorkstreamManageBody>,
) -> Response {
    let facts = req_ctx.request_facts("api");
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::WorkstreamAction {
                body_cwd: req.cwd.as_deref(),
            },
            req.scope.as_deref(),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ctx = match resolve_workstream_action_ctx_from_cap(&state.store, &facts, cap) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    match req.action.as_str() {
        "get" => ws_action_get(&state, &ctx, &req),
        "dag" => ws_action_dag(&state, &ctx, &req),
        "status" => ws_action_status(&state, &req_ctx, &ctx, &req),
        "list" => match state
            .store
            .list_workstream_summaries(req.status.as_deref(), &ctx.scope_filter)
        {
            Ok(list) => Json(json!({ "workstreams": list, "active_scope": ctx.active_scope }))
                .into_response(),
            Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        },
        "bind" => ws_action_bind(&state, &req_ctx, &ctx, &req),
        "search_refs" => ws_action_search_refs(&state, &ctx, &req),
        "get_ref" => ws_action_get_ref(&state, &ctx, &req),
        "create" | "update" | "pin" | "unpin" => {
            ws_action_upsert(&state, &req_ctx, &ctx, req).await
        }
        "add_ref" | "compact" => ws_action_ref_or_compact(&state, &req_ctx, &ctx, req).await,
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown workstream action: {}", other),
        ),
    }
}
