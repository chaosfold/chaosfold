use super::hints::view_shorthand_from_uri;
use super::ViewManageBody;
use crate::handlers::{actor_from_headers, control_plane_err_resp, mark_persisted_from_headers};
use crate::state::AppState;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::recipe::{classify_views, ViewClassifyMode};
use serde_json::{json, Value};

pub(super) fn handle_classify(
    state: &AppState,
    headers: &HeaderMap,
    req: &ViewManageBody,
    bound_slug: Option<&str>,
) -> Response {
    let mode = if let Some(rc) = req.rename_category.as_ref() {
        ViewClassifyMode::RenameCategory {
            from: rc.from.clone(),
            to: rc.to.clone(),
        }
    } else if !req.items.is_empty() {
        ViewClassifyMode::BatchItems(
            req.items
                .iter()
                .map(|it| (it.target.clone(), it.category.clone()))
                .collect(),
        )
    } else {
        ViewClassifyMode::Single {
            target: req.target.clone(),
            category: req.category.clone(),
            workstream: req.workstream.clone(),
        }
    };
    let outcome = match classify_views(
        &state.store,
        actor_from_headers(headers, "api"),
        &mode,
        bound_slug,
    ) {
        Ok(v) => v,
        Err(err) => return control_plane_err_resp(err),
    };
    let mut updated_items: Vec<Value> = Vec::with_capacity(outcome.items.len());
    if !outcome.items.is_empty() {
        mark_persisted_from_headers(state, headers);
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
