use super::runtime::DaemonDatasetRuntime;
use super::DataManageBody;
use crate::dataset_errors::dataset_error_to_response;
use crate::handlers::DaemonRequestContext;
use crate::state::AppState;
use crate::view_handlers::apply_post_commit_view_status_updates;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::CallerReadCap;
use kernel_app::dataset::{resolve_dataset, ResolveDatasetInput};
use serde_json::json;

pub(super) async fn handle_resolve(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: DataManageBody,
    bound_slug: Option<&str>,
    read_cap: CallerReadCap,
) -> Response {
    let precond = match req_ctx.resolve_precondition(req.expected_revision.as_deref()) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let _put_guard = state.data_put_lock.lock().await;
    let runtime = DaemonDatasetRuntime::with_read_cap(state, read_cap);
    let input = ResolveDatasetInput {
        target: req.target,
        bound_slug: bound_slug.map(ToString::to_string),
        precondition: precond,
        keep: req.keep,
        note: req.note,
        resolve_conflicts: req.resolve_conflicts,
    };
    let out = match resolve_dataset(
        &state.store,
        &runtime,
        req_ctx.actor("api"),
        input,
    )
    .await
    {
        Ok(o) => o,
        Err(err) => return dataset_error_to_response(err),
    };
    req_ctx.mark_persisted(state);
    state.emit("asset_registered", &out.asset_id, None, Some(out.revision.clone()));
    if !out.view_status_updates.is_empty() {
        apply_post_commit_view_status_updates(state, out.workstream_id, out.view_status_updates);
    }
    Json(json!({
        "status": "ok",
        "asset_id": out.asset_id,
        "uri": out.uri,
        "version": out.version,
        "revision": out.revision,
        "head_publication_id": out.head_publication_id,
        "kept_publication_id": out.kept_publication_id,
        "resolved_conflict_ids": out.resolved_conflict_ids,
        "remaining_conflicts": 0,
    }))
    .into_response()
}
