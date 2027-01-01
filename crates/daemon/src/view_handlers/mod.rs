mod classify;
mod commands;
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
    apply_post_commit_view_status_updates, build_data_put_view_hint,
    check_active_head_views_for_dataset, data_shorthand_from_uri, filter_unlinked_dataset_uris,
    format_unlinked_dataset_view_nudge,
};
pub use resolve::{run_view_by_id, run_view_query};
pub use taxonomy::{
    build_view_taxonomy_snapshot, collect_view_category_counts, effective_view_category,
    list_active_nav_views, list_workstream_active_views,
};

use crate::data_handlers::resolve_context_workstream;
use crate::handlers::{control_plane_err_resp, reconcile_scope_aliases, DaemonRequestContext};
use crate::state::SpaceState;
use axum::http::Extensions;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::ScopePreset;
use kernel_core::view::view_v1_schema_doc;
use serde::Deserialize;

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
    pub expected_revision: Option<String>,
    pub workstream: Option<String>,
    pub scope: Option<String>,
    pub scope_id: Option<String>,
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
    #[serde(default)]
    pub scope_id: Option<String>,
}

pub async fn view_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    extensions: Extensions,
    Json(req): Json<ViewManageBody>,
) -> Response {
    let req_scope = match reconcile_scope_aliases(req.scope.clone(), req.scope_id.clone()) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req_scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let ambient_cap = match cap.ambient_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let active_scope = cap.active_scope();
    let scope_filter = cap.read_filter();
    let ctx_ws = resolve_context_workstream(
        &state,
        &req_ctx,
        req.workstream.as_deref(),
        active_scope,
        ambient_cap.filter(),
    );
    let bound_slug = ctx_ws.as_ref().map(|w| w.slug.as_str());
    let cmd = match req.into_command(&req_ctx, req_scope) {
        Ok(c) => c,
        Err(resp) => return *resp,
    };

    match cmd {
        commands::ViewCommand::Schema { example } => Json(view_v1_schema_doc(example)).into_response(),
        commands::ViewCommand::Scaffold(c) => {
            read_actions::handle_scaffold(&state, &c, bound_slug, active_scope, scope_filter)
                .await
        }
        commands::ViewCommand::List(c) => {
            read_actions::handle_ls(&state, &c, bound_slug, scope_filter)
        }
        commands::ViewCommand::Get(c) => {
            read_actions::handle_get(&state, &c, bound_slug, scope_filter)
        }
        commands::ViewCommand::Check(c) => {
            let check_cap = if matches!(&c, commands::ViewCheckCommand::Draft(_)) {
                &ambient_cap
            } else {
                cap.read_cap()
            };
            read_actions::handle_check(
                &state, &c, ctx_ws.as_ref(), bound_slug, active_scope, check_cap,
            )
            .await
        }
        commands::ViewCommand::Put(c) => {
            put::handle_put(&state, &req_ctx, &c, ctx_ws.as_ref(), bound_slug, &ambient_cap).await
        }
        commands::ViewCommand::Classify(c) => {
            let classify_cap = match cap.monotonic_mutation_read_cap(&state.store, true) {
                Ok(c) => c,
                Err(err) => return control_plane_err_resp(err),
            };
            classify::handle_classify(&state, &req_ctx, &c, bound_slug, &classify_cap)
        }
        commands::ViewCommand::Lifecycle(c) => {
            lifecycle::handle_lifecycle(&state, &req_ctx, &extensions, &c, bound_slug, &ambient_cap)
                .await
        }
    }
}
