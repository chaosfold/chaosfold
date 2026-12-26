use super::resolve::execute_saved_view_with_checks;
use super::taxonomy::resolve_existing_view;
use super::ViewManageBody;
use crate::handlers::{
    actor_from_headers, control_plane_err_resp, err_resp, mark_persisted_from_headers,
};
use crate::security::VerifiedBrowserUiRequest;
use crate::state::AppState;
use axum::http::{Extensions, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::recipe::{commit_view_lifecycle, ViewLifecycleAction, ViewLifecycleInput};
use serde_json::json;

async fn verify_lifecycle_read_set(
    state: &AppState,
    view: &kernel_core::models::RecipeRecord,
    act: &str,
) -> Result<Vec<kernel_store::RevisionCheck>, Box<Response>> {
    if !matches!(act, "deprecate" | "disable" | "enable") {
        return Ok(Vec::new());
    }
    let verified = execute_saved_view_with_checks(state, view, act == "enable")
        .await
        .ok()
        .filter(|(snap, _, _)| snap.passed)
        .map(|(_, _, checks)| checks);
    match verified {
        Some(checks) => Ok(checks),
        None => {
            let message = if act == "enable" {
                format!(
                    "Cannot enable view '{}': its underlying datasets or assertions currently fail validation. Fix the data/SQL first.",
                    view.uri
                )
            } else {
                format!(
                    "Cannot {} failing view '{}' from CLI (Red-Flip Ban). Fix the broken data/SQL first, or ask the human user to click 'Archive Broken View' in the Workbench browser UI.",
                    act, view.uri
                )
            };
            Err(Box::new(
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({
                        "ok": false, "error": "view_currently_failing", "code": "VIEW_CURRENTLY_FAILING",
                        "uri": view.uri,
                        "message": message,
                    })),
                )
                    .into_response(),
            ))
        }
    }
}

pub(super) async fn handle_lifecycle(
    state: &AppState,
    headers: &HeaderMap,
    extensions: &Extensions,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let act = req.action.as_str();
    if act == "archive_broken" && extensions.get::<VerifiedBrowserUiRequest>().is_none() {
        return err_resp(
            StatusCode::FORBIDDEN,
            "archive_broken is restricted to human clicks in the Workbench browser UI (CLI/API callers must fix failing assertions or data)",
        );
    }
    let view = match resolve_existing_view(&state.store, req.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let input_rev_checks = match verify_lifecycle_read_set(state, &view, act).await {
        Ok(checks) => checks,
        Err(resp) => return *resp,
    };

    let input = ViewLifecycleInput {
        action: ViewLifecycleAction::from_action_str(act),
        reason: req.reason.clone(),
        replaced_by: req.replaced_by.clone(),
        input_rev_checks,
    };
    let outcome = match commit_view_lifecycle(
        &state.store,
        actor_from_headers(headers, "api"),
        &view,
        input,
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    if outcome.changed {
        mark_persisted_from_headers(state, headers);
        state.emit("view_updated", &outcome.id, outcome.workstream_id, None);
    }
    Json(json!({
        "status": "ok",
        "changed": outcome.changed,
        "id": outcome.id,
        "uri": outcome.uri,
        "verification_status": outcome.verification_status,
        "archived_snapshot_uri": outcome.archived_snapshot_uri,
    }))
    .into_response()
}
