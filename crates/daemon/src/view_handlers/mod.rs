mod classify;
mod gate;
mod hints;
mod lifecycle;
mod put;
mod read_actions;
mod resolve;
mod taxonomy;
#[cfg(test)]
mod tests;

pub(crate) use gate::pre_commit_data_put_batch_gate_err;
pub use gate::{
    pre_commit_data_put_batch_gate, InMemoryDatasetCandidate, PreCommitViewGateOutcome,
};
pub use hints::{
    apply_post_commit_view_status_updates, build_data_put_view_hint, data_shorthand_from_uri,
    filter_unlinked_dataset_uris, format_unlinked_dataset_view_nudge,
    has_active_views_referencing_dataset,
};
pub use resolve::{run_view_by_id, run_view_query};
pub use taxonomy::{
    build_view_taxonomy_snapshot, collect_view_category_counts, effective_view_category,
    list_active_nav_views, list_workstream_active_views,
};

use crate::data_handlers::resolve_context_workstream;
use crate::handlers::{cwd_from_headers, err_resp, resolve_read_scope};
use crate::state::SpaceState;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_core::scope::build_scope_filter;
use kernel_core::view::view_v1_schema_doc;
use serde::Deserialize;
use std::path::Path;

pub(super) type HandlerResult<T> = std::result::Result<T, Box<Response>>;

#[derive(Debug, Deserialize, Default, Clone)]
pub struct ViewClassifyItemReq {
    pub target: String,
    pub category: String,
}

#[derive(Debug, Deserialize, Default, Clone)]
pub struct RenameViewCategoryReq {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct ViewManageBody {
    pub action: String, // schema | scaffold | ls | list | get | check | put | classify | disable | enable | deprecate | archive_broken
    pub target: Option<String>,
    #[serde(default)]
    pub targets: Vec<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub items: Vec<ViewClassifyItemReq>,
    pub rename_category: Option<RenameViewCategoryReq>,
    pub mount: Option<String>,
    pub reason: Option<String>,
    pub replaced_by: Option<String>,
    pub workstream: Option<String>,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
    #[serde(default)]
    pub example: bool,
    #[serde(default)]
    pub include_inactive: bool,
}

#[derive(Debug, Deserialize, Default)]
pub struct RunViewQueryParams {
    pub target: Option<String>,
    pub workstream: Option<String>,
    pub scope: Option<String>,
}

pub async fn view_manage(
    SpaceState(state): SpaceState,
    headers: HeaderMap,
    extensions: Extensions,
    Json(req): Json<ViewManageBody>,
) -> Response {
    let (mut active_scope, mut scope_filter) =
        resolve_read_scope(&state, &headers, req.scope.as_deref(), false);
    if req
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        if let Some(cwd_str) = cwd_from_headers(&headers) {
            let raw_scope =
                kernel_core::scope::resolve_project_scope(Path::new(&cwd_str), None).scope_id;
            active_scope = state.store.resolve_canonical_scope(&raw_scope);
            scope_filter = state.store.resolve_scope_filter(build_scope_filter(
                &active_scope,
                state.store.live_config().scope_mode,
                None,
            ));
        }
    }
    let ctx_ws = resolve_context_workstream(
        &state,
        &headers,
        req.workstream.as_deref(),
        &active_scope,
        &scope_filter,
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());

    match req.action.as_str() {
        "schema" => Json(view_v1_schema_doc(req.example)).into_response(),
        "scaffold" => {
            read_actions::handle_scaffold(&state, &req, bound_slug, &active_scope, &scope_filter)
                .await
        }
        "ls" | "list" => read_actions::handle_ls(&state, &req, bound_slug, &scope_filter),
        "get" | "inspect" => read_actions::handle_get(&state, &req, bound_slug),
        "check" => read_actions::handle_check(&state, &req, bound_slug, &active_scope).await,
        "put" => put::handle_put(&state, &headers, &req, ctx_ws.as_ref(), bound_slug).await,
        "classify" => classify::handle_classify(&state, &headers, &req, bound_slug),
        "disable" | "enable" | "deprecate" | "archive_broken" => {
            lifecycle::handle_lifecycle(&state, &headers, &extensions, &req, bound_slug).await
        }
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown view action '{}'", other),
        ),
    }
}
