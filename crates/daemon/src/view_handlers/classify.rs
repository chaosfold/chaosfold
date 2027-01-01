use super::commands::ViewClassifyCommand;
use super::hints::view_shorthand_from_uri;
use crate::handlers::{control_plane_err_resp, DaemonRequestContext};
use crate::state::AppState;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::CallerReadCap;
use kernel_app::recipe::{classify_views, ViewClassifyMode};
use serde_json::{json, Value};

pub(super) fn handle_classify(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    cmd: &ViewClassifyCommand,
    bound_slug: Option<&str>,
    caller_cap: &CallerReadCap,
) -> Response {
    let mode = if cmd.rename_category.is_some() || !cmd.items.is_empty() {
        let rename_category = cmd
            .rename_category
            .as_ref()
            .map(|rc| (rc.from.clone(), rc.to.clone()));
        let items: Vec<(String, String)> = cmd
            .items
            .iter()
            .map(|it| (it.target.clone(), it.category.clone()))
            .collect();
        match (rename_category, items.is_empty()) {
            (Some((from, to)), true) => ViewClassifyMode::RenameCategory { from, to },
            (None, false) => ViewClassifyMode::BatchItems(items),
            (rename_category, _) => ViewClassifyMode::Plan {
                rename_category,
                items,
            },
        }
    } else {
        ViewClassifyMode::Single {
            target: cmd.target.clone(),
            category: cmd.category.clone(),
            workstream: cmd.workstream.clone(),
        }
    };
    let outcome = match classify_views(
        &state.store,
        req_ctx.actor("api"),
        &mode,
        bound_slug,
        caller_cap.filter(),
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    let mut updated_items: Vec<Value> = Vec::with_capacity(outcome.items.len());
    if !outcome.items.is_empty() {
        req_ctx.mark_persisted(state);
        for item in outcome.items {
            state.emit("view_updated", &item.id, item.workstream_id, None);
            updated_items.push(json!({
                "id": item.id,
                "uri": item.uri,
                "shorthand": view_shorthand_from_uri(&item.uri),
                "category": item.category,
                "workstream_slug": item.workstream_slug,
            }));
        }
    }
    Json(json!({
        "status": "ok",
        "updated": updated_items.len(),
        "items": updated_items,
    }))
    .into_response()
}
