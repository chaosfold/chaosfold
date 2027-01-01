use super::request_ctx::{control_plane_err_resp, DaemonRequestContext};
use crate::state::AppState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::workstream::{
    upsert_workstream, WorkstreamActionContext, WorkstreamManageBody, WorkstreamWritePermit,
    WorkstreamWriteResult,
};
use serde_json::json;

fn emit_ws_upsert_events(state: &AppState, res: &WorkstreamWriteResult) {
    state.emit(
        "workstream_updated",
        &res.ws_id,
        Some(res.ws_id.clone()),
        res.workstream.as_ref().map(|w| w.revision.clone()),
    );
    let mut notified_parents = std::collections::BTreeSet::new();
    for pid in res
        .parent_workstream_id
        .iter()
        .chain(res.previous_parent_workstream_id.iter())
    {
        if pid != &res.ws_id && notified_parents.insert(pid.as_str()) {
            state.emit("workstream_updated", pid, Some(pid.clone()), None);
        }
    }
    for ct in &res.changed_todos {
        state.emit(
            "todo_updated",
            &ct.id,
            ct.workstream_id.clone(),
            Some(ct.revision.clone()),
        );
    }
}

pub(super) async fn ws_action_upsert(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    ctx: &WorkstreamActionContext,
    req: WorkstreamManageBody,
) -> Response {
    let facts = req_ctx.request_facts("api");
    // Serialize workstream create/update read -> DAG validation -> CAS commit so concurrent
    // requests or background sync cannot introduce cycles or silently drop edits (`P1-06`).
    let result = {
        let ws_write_guard = state.lock_ws_write().await;
        let permit = WorkstreamWritePermit::from_guard(&ws_write_guard);
        upsert_workstream(&state.store, permit, &facts, ctx, req)
    };
    match result {
        Ok(res) => {
            req_ctx.mark_persisted(state);
            emit_ws_upsert_events(state, &res);
            Json(json!({
                "workstream": res.workstream,
                "session_id": res.session_id,
                "completed_todos_count": res.completed_todos_count,
                "cancelled_todos_count": res.cancelled_todos_count,
                "migrated_todos_count": res.migrated_todos_count,
                "synced_parent_todo": res.synced_parent_todo,
                "unblocked_workstreams": res.unblocked_workstreams,
                "parent_all_children_done": res.parent_all_children_done,
                "next_hint": res.next_hint,
                "warnings": res.warnings,
            }))
            .into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}
