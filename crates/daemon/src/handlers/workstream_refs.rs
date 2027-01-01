use super::request_ctx::{control_plane_err_resp, DaemonRequestContext};
use crate::state::AppState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::workstream::{
    add_ref_or_compact_workstream, WorkstreamActionContext, WorkstreamManageBody,
    WorkstreamWritePermit,
};
use serde_json::json;

pub(super) async fn ws_action_ref_or_compact(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    ctx: &WorkstreamActionContext,
    req: WorkstreamManageBody,
) -> Response {
    let facts = req_ctx.request_facts("api");
    let result = {
        let ws_write_guard = state.lock_ws_write().await;
        let permit = WorkstreamWritePermit::from_guard(&ws_write_guard);
        add_ref_or_compact_workstream(&state.store, permit, &facts, ctx, req, |ws| {
            !crate::data_handlers::list_workstream_structured_artifacts(
                &state.store,
                ws,
                &ctx.scope_filter,
            )
            .is_empty()
        })
    };
    match result {
        Ok(res) => {
            if res.changed {
                req_ctx.mark_persisted(state);
                state.emit(
                    "workstream_updated",
                    &res.ws_id,
                    Some(res.ws_id.clone()),
                    res.workstream.as_ref().map(|w| w.revision.clone()),
                );
            }
            let mut resp_json = json!({
                "workstream": res.workstream,
                "refs": res.refs,
                "refs_total": res.refs_total,
            });
            if !res.warnings.is_empty() {
                resp_json["warnings"] = json!(res.warnings);
            }
            Json(resp_json).into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}
