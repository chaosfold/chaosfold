mod commit;
mod materialize;
mod queries;
mod resolve;
mod runtime;
mod uri;
mod workstream;

pub use materialize::materialize_data_artifact_version;
pub(crate) use materialize::{
    existing_local_artifact_path, is_artifact_locally_available, is_managed_versioned_dataset,
    materialize_data_artifact_version_resolved, resolve_artifact_publication_identity,
};
pub(crate) use runtime::DaemonDatasetRuntime;
pub(crate) use uri::resolve_context_workstream;
pub use uri::{parse_data_uri, ParsedDataUri};
pub use workstream::{
    filter_workstream_linked_asset_uris, format_artifact_summary, list_workstream_linked_assets,
    list_workstream_structured_artifacts,
};

use crate::handlers::{
    control_plane_err_resp, err_resp, reconcile_scope_aliases, DaemonRequestContext,
};
use crate::state::SpaceState;
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use kernel_app::common::ScopePreset;
use kernel_app::dataset::PutDatasetItem;
use serde::Deserialize;

pub(super) type HandlerResult<T> = std::result::Result<T, Box<Response>>;

#[derive(Debug, Deserialize, Default, Clone)]
pub struct DataPutItemReq {
    pub target: Option<String>,
    #[serde(alias = "file")]
    pub path: Option<String>,
    pub content: Option<String>,
    pub content_base64: Option<String>,
    pub sql: Option<String>,
    pub format: Option<String>,
    #[serde(default)]
    pub pk: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub derived_from: Option<Vec<String>>,
    pub workstream: Option<String>,
    #[serde(default)]
    pub encrypt: bool,
    pub scope: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub role: Option<String>,
    pub expected_revision: Option<String>,
    pub expected_version: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
}

impl DataPutItemReq {
    pub(super) fn to_app_item(&self) -> HandlerResult<PutDatasetItem> {
        let scope = reconcile_scope_aliases(self.scope.clone(), self.scope_id.clone())?;
        Ok(PutDatasetItem {
            target: self.target.clone(),
            path: self.path.clone(),
            content: self.content.clone(),
            content_base64: self.content_base64.clone(),
            sql: self.sql.clone(),
            format: self.format.clone(),
            pk: self.pk.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            note: self.note.clone(),
            derived_from: self.derived_from.clone(),
            workstream: self.workstream.clone(),
            encrypt: self.encrypt,
            scope,
            role: self.role.clone(),
            expected_revision: self.expected_revision.clone(),
            expected_version: self.expected_version.clone(),
            resolve_conflicts: self.resolve_conflicts.clone(),
        })
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct DataManageBody {
    pub action: String, // put | put_batch | resolve | ls | stat | head | get | diff
    pub target: Option<String>,
    pub right_target: Option<String>,
    pub path: Option<String>,
    pub content: Option<String>,
    pub content_base64: Option<String>,
    pub sql: Option<String>,
    pub format: Option<String>,
    #[serde(default)]
    pub pk: Vec<String>,
    #[serde(default)]
    pub on: Vec<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub derived_from: Option<Vec<String>>,
    pub workstream: Option<String>,
    pub version: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub encrypt: bool,
    pub scope: Option<String>,
    #[serde(default)]
    pub scope_id: Option<String>,
    pub role: Option<String>,
    pub expected_revision: Option<String>,
    pub expected_version: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
    pub keep: Option<String>,
    #[serde(default)]
    pub items: Vec<DataPutItemReq>,
}

pub async fn data_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(mut req): Json<DataManageBody>,
) -> Response {
    let req_scope = match reconcile_scope_aliases(req.scope.take(), req.scope_id.take()) {
        Ok(s) => s,
        Err(resp) => return *resp,
    };
    req.scope = req_scope;
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::CollectionRead, req.scope.as_deref())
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

    match req.action.as_str() {
        "ls" | "list" => queries::handle_ls(&state, &req, bound_slug, scope_filter),
        "put" => queries::handle_put(&state, &req_ctx, req, bound_slug, ambient_cap).await,
        "put_batch" => {
            queries::handle_put_batch(&state, &req_ctx, &req, bound_slug, ambient_cap).await
        }
        "resolve" => {
            let resolve_cap = match cap.monotonic_mutation_read_cap(&state.store, true) {
                Ok(c) => c,
                Err(err) => return control_plane_err_resp(err),
            };
            resolve::handle_resolve(&state, &req_ctx, req, bound_slug, resolve_cap).await
        }
        "stat" => queries::handle_stat(&state, &req, bound_slug, scope_filter),
        "head" => queries::handle_head(&state, &req, bound_slug, scope_filter).await,
        "get" | "materialize" => queries::handle_get(&state, &req, bound_slug, scope_filter).await,
        "diff" => queries::handle_diff(&state, &req, bound_slug, scope_filter).await,
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown data action: {}", other),
        ),
    }
}
