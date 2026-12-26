mod commit;
mod materialize;
mod queries;
mod resolve;
mod runtime;
mod uri;
mod workstream;

pub use materialize::{
    materialize_data_artifact_version, materialize_data_artifact_version_with_mime,
};
pub(crate) use materialize::{
    existing_local_artifact_path, is_artifact_locally_available,
    resolve_artifact_publication_identity,
};
pub(crate) use queries::resolve_single_put_precondition;
pub(crate) use runtime::DaemonDatasetRuntime;
pub(crate) use uri::resolve_context_workstream;
pub use uri::{parse_data_uri, ParsedDataUri};
pub use workstream::{
    format_artifact_summary, list_workstream_linked_assets, list_workstream_structured_artifacts,
};

use crate::handlers::{cwd_from_headers, err_resp, resolve_read_scope};
use crate::state::SpaceState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::Json;
use kernel_app::dataset::PutDatasetItem;
use serde::Deserialize;
use std::path::Path;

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
    pub derived_from: Vec<String>,
    pub workstream: Option<String>,
    #[serde(default)]
    pub encrypt: bool,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
    pub role: Option<String>,
    pub expected_revision: Option<String>,
    pub expected_version: Option<String>,
    #[serde(default)]
    pub resolve_conflicts: Vec<String>,
}

impl DataPutItemReq {
    pub(super) fn to_app_item(&self) -> PutDatasetItem {
        PutDatasetItem {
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
            scope: self.scope.clone(),
            role: self.role.clone(),
            expected_revision: self.expected_revision.clone(),
            expected_version: self.expected_version.clone(),
            resolve_conflicts: self.resolve_conflicts.clone(),
        }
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
    pub derived_from: Vec<String>,
    pub workstream: Option<String>,
    pub version: Option<String>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub encrypt: bool,
    #[serde(alias = "scope_id")]
    pub scope: Option<String>,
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
    headers: HeaderMap,
    Json(req): Json<DataManageBody>,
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
            scope_filter = state.store.resolve_scope_filter(
                kernel_core::scope::build_scope_filter(
                    &active_scope,
                    state.store.live_config().scope_mode,
                    None,
                ),
            );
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
        "ls" | "list" => queries::handle_ls(&state, &req, bound_slug, &scope_filter),
        "put" => queries::handle_put(&state, &headers, req, bound_slug).await,
        "put_batch" => queries::handle_put_batch(&state, &headers, &req, bound_slug).await,
        "resolve" => resolve::handle_resolve(&state, &headers, req, bound_slug).await,
        "stat" => queries::handle_stat(&state, &req, bound_slug),
        "head" => queries::handle_head(&state, &req, bound_slug).await,
        "get" | "materialize" => queries::handle_get(&state, &req, bound_slug).await,
        "diff" => queries::handle_diff(&state, &req, bound_slug).await,
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown data action: {}", other),
        ),
    }
}
