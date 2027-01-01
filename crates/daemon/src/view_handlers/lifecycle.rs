use super::commands::ViewLifecycleCommand;
use super::resolve::{eval_saved_view_spec_with_observed_checks, execute_saved_view_with_checks};
use super::taxonomy::{is_report_archivable, resolve_existing_view};
use super::HandlerResult;
use crate::handlers::{control_plane_err_resp, err_resp, DaemonRequestContext};
use crate::security::VerifiedBrowserUiRequest;
use crate::state::AppState;
use axum::http::{Extensions, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::CallerReadCap;
use kernel_app::recipe::{commit_view_lifecycle, ViewLifecycleAction, ViewLifecycleInput};
use kernel_core::view::{validate_view_spec_str, ViewMount};
use kernel_store::RevisionCheck;
use serde_json::json;

async fn verify_archive_broken_read_set(
    state: &AppState,
    view: &kernel_core::models::RecipeRecord,
    caller_cap: &CallerReadCap,
) -> HandlerResult<Vec<RevisionCheck>> {
    if view.verification_status == "archived" {
        return Ok(Vec::new());
    }
    let default_mount = if view.uri.starts_with("view://ws/") {
        ViewMount::Ws
    } else {
        ViewMount::Nav
    };
    let spec = match validate_view_spec_str(&view.body, default_mount) {
        Ok((spec, _)) => spec,
        Err(rep) if is_report_archivable(&rep) => return Ok(Vec::new()),
        Err(_) => {
            return Err(Box::new(err_resp(
                StatusCode::CONFLICT,
                format!(
                    "Cannot archive view '{}' due to a transient error. Reload the view instead.",
                    view.uri
                ),
            )));
        }
    };
    match eval_saved_view_spec_with_observed_checks(state, view, &spec, Some(caller_cap)).await {
        Ok((snap, _)) if snap.passed => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "Cannot archive view '{}': it is now passing validation. Reload the view instead.",
                view.uri
            ),
        ))),
        Ok((_, checks)) => Ok(checks),
        Err(err_box) if is_report_archivable(&err_box.0) => Ok(err_box.1),
        Err(_) => Err(Box::new(err_resp(
            StatusCode::CONFLICT,
            format!(
                "Cannot archive view '{}' due to a transient store or hydration failure. Retry loading the view instead.",
                view.uri
            ),
        ))),
    }
}

async fn verify_lifecycle_read_set(
    state: &AppState,
    view: &kernel_core::models::RecipeRecord,
    action: ViewLifecycleAction,
    caller_cap: &CallerReadCap,
) -> Result<Vec<RevisionCheck>, Box<Response>> {
    if action == ViewLifecycleAction::ArchiveBroken {
        return verify_archive_broken_read_set(state, view, caller_cap).await;
    }
    let is_enable = action == ViewLifecycleAction::Enable;
    let verified = execute_saved_view_with_checks(state, view, is_enable, Some(caller_cap))
        .await
        .ok()
        .filter(|(snap, _, _)| snap.passed)
        .map(|(_, _, checks)| checks);
    match verified {
        Some(checks) => Ok(checks),
        None => {
            let message = if is_enable {
                format!(
                    "Cannot enable view '{}': its underlying datasets or assertions currently fail validation. Fix the data/SQL first.",
                    view.uri
                )
            } else {
                let act = match action {
                    ViewLifecycleAction::Disable => "disable",
                    ViewLifecycleAction::Deprecate => "deprecate",
                    ViewLifecycleAction::Enable | ViewLifecycleAction::ArchiveBroken => "update",
                };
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
    req_ctx: &DaemonRequestContext,
    extensions: &Extensions,
    cmd: &ViewLifecycleCommand,
    bound_slug: Option<&str>,
    caller_cap: &CallerReadCap,
) -> Response {
    if cmd.action == ViewLifecycleAction::ArchiveBroken
        && extensions.get::<VerifiedBrowserUiRequest>().is_none()
    {
        return err_resp(
            StatusCode::FORBIDDEN,
            "archive_broken is restricted to human clicks in the Workbench browser UI (CLI/API callers must fix failing assertions or data)",
        );
    }
    let view = match resolve_existing_view(&state.store, cmd.target.as_deref(), bound_slug) {
        Ok(v) => v,
        Err(resp) => return *resp,
    };
    let canon_view_scope = state.store.resolve_canonical_scope(&view.scope_id);
    if !caller_cap.matches(&canon_view_scope) {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!(
                "view '{}' owned by scope '{}' is outside caller scope",
                view.uri, canon_view_scope
            ),
        );
    }
    if let Err(mm) = cmd.precondition.check_revision(Some(&view.revision)) {
        return control_plane_err_resp(kernel_app::common::ControlPlaneError::RevisionConflict {
            expected: mm.expected,
            actual: mm.actual,
            current: json!(view),
        });
    }
    let expected_revision = cmd.precondition.to_optional_revision();
    let input_rev_checks =
        match verify_lifecycle_read_set(state, &view, cmd.action, caller_cap).await {
        Ok(checks) => checks,
        Err(resp) => return *resp,
    };

    let input = ViewLifecycleInput {
        action: cmd.action,
        reason: cmd.reason.clone(),
        replaced_by: cmd.replaced_by.clone(),
        expected_revision,
        input_rev_checks,
    };
    let outcome = match commit_view_lifecycle(&state.store, req_ctx.actor("api"), &view, input) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    if outcome.changed {
        req_ctx.mark_persisted(state);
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
