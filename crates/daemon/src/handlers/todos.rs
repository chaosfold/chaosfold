use super::request_ctx::{
    control_plane_err_resp, err_resp, session_bound_workstream_id, DaemonRequestContext,
};
use crate::state::{AppState, SpaceState};
use axum::extract::{Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use kernel_app::common::{CallerReadCap, ScopePreset};
pub use kernel_app::todo::TodoManageBody;
use kernel_app::todo::{delete_todo_with_cap, upsert_todo_with_cap};
use kernel_app::workstream::WorkstreamWritePermit;
pub use kernel_core::limits::MAX_TODO_IMAGE_BYTES;
use kernel_core::models::{detect_image_mime, TodoAttachment};
use kernel_core::scope::ScopeFilter;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;

pub async fn list_todos(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let ws = q.get("workstream_id").map(|s| s.as_str());
    let status = q.get("status").map(|s| s.as_str());
    let limit = q.get("limit").and_then(|s| s.parse().ok()).unwrap_or(100);
    let cap = match req_ctx
        .resolve_scope_cap(
            &state,
            ScopePreset::CollectionRead,
            q.get("scope").map(|s| s.as_str()),
        )
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let scope_filter = cap.read_filter();
    match state.store.list_todos(ws, status, limit, &scope_filter) {
        Ok(todos) => Json(json!({ "todos": todos })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn todo_action_list(
    state: &AppState,
    req: &TodoManageBody,
    scope_filter: &ScopeFilter,
) -> Response {
    let resolved_ws = match req.workstream_id.as_deref() {
        Some(raw) => match state.store.get_workstream_by_id_or_slug(raw) {
            Ok(Some(w)) => Some(w.id),
            Ok(None) => Some(raw.to_string()),
            Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        },
        None => None,
    };
    match state
        .store
        .list_todos(resolved_ws.as_deref(), req.status.as_deref(), 100, scope_filter)
    {
        Ok(list) => Json(json!({ "todos": list })).into_response(),
        Err(e) => err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

fn todo_action_get(
    state: &AppState,
    req: &TodoManageBody,
    eff_cap: &CallerReadCap,
) -> Response {
    let Some(id) = req.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return err_resp(StatusCode::BAD_REQUEST, "id is required for get");
    };
    let todo = match state.store.get_todo(id) {
        Ok(Some(t)) => t,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, format!("todo not found: {}", id)),
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Err(err) = eff_cap.ensure_entity_in_scope(&state.store, "todo", &todo.id, &todo.scope_id) {
        return control_plane_err_resp(err);
    }
    let workstream_slug = todo
        .workstream_id
        .as_deref()
        .and_then(|wid| state.store.get_workstream_by_id_or_slug(wid).ok().flatten())
        .filter(|w| eff_cap.matches(&state.store.resolve_canonical_scope(&w.scope_id)))
        .map(|w| w.slug);
    Json(json!({ "todo": todo, "workstream_slug": workstream_slug })).into_response()
}

async fn push_committed_todo_attachments(
    store: &kernel_store::Store,
    attachments: &[TodoAttachment],
) {
    let mut seen = std::collections::HashSet::new();
    for att in attachments {
        if !seen.insert(att.blob_file.as_str()) {
            continue;
        }
        let Some((path, _)) = store.todo_image_blob_path(&att.blob_file) else {
            continue;
        };
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if blake3::hash(&bytes).to_hex().as_str() != &att.blob_file[..64] {
            continue;
        }
        crate::data_plane::push_todo_image_if_configured(store, &att.blob_file, &bytes).await;
    }
}

async fn todo_action_upsert(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: TodoManageBody,
    sess_ws: Option<String>,
    active_scope: &str,
    auth_cap: &CallerReadCap,
) -> Response {
    let facts = req_ctx.request_facts("api");
    // Serialize Todo writes with Workstream cascade/reopen writes AND drop ws_write_lock
    // before pushing committed attachment blobs over the network.
    let result = {
        let ws_write_guard = state.lock_ws_write().await;
        let permit = WorkstreamWritePermit::from_guard(&ws_write_guard);
        upsert_todo_with_cap(&state.store, permit, &facts, req, sess_ws, active_scope, auth_cap)
    };
    match result {
        Ok(res) => {
            req_ctx.mark_persisted(state);
            state.emit(
                "todo_updated",
                &res.id,
                res.workstream_id,
                res.todo.as_ref().map(|t| t.revision.clone()),
            );
            if let Some(ref rw_id) = res.reopened_workstream_id {
                state.emit("workstream_updated", rw_id, Some(rw_id.clone()), None);
            }
            if !res.committed_attachments.is_empty() {
                push_committed_todo_attachments(&state.store, &res.committed_attachments).await;
            }
            Json(json!({
                "todo": res.todo,
                "reopened_workstream": res.reopened_workstream_id.is_some(),
            }))
            .into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}

async fn todo_action_delete(
    state: &AppState,
    req_ctx: &DaemonRequestContext,
    req: TodoManageBody,
    auth_cap: &CallerReadCap,
) -> Response {
    let facts = req_ctx.request_facts("api");
    let result = {
        let ws_write_guard = state.lock_ws_write().await;
        let permit = WorkstreamWritePermit::from_guard(&ws_write_guard);
        delete_todo_with_cap(&state.store, permit, &facts, req, auth_cap)
    };
    match result {
        Ok(res) => {
            if res.deleted {
                req_ctx.mark_persisted(state);
                state.emit("todo_deleted", &res.id, res.workstream_id, None);
            }
            Json(json!({ "ok": true, "deleted": res.id })).into_response()
        }
        Err(err) => control_plane_err_resp(err),
    }
}

pub async fn todo_manage(
    SpaceState(state): SpaceState,
    req_ctx: DaemonRequestContext,
    Json(req): Json<TodoManageBody>,
) -> Response {
    let cap = match req_ctx
        .resolve_scope_cap(&state, ScopePreset::ScopedAction, req.scope.as_deref())
        .await
    {
        Ok(c) => c,
        Err(resp) => return *resp,
    };
    let sess_ambient = match cap.ambient_read_cap(&state.store, false) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let eff_cap = match cap.effective_authority_cap(&state.store) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let write_ambient = match cap.ambient_read_cap(&state.store, true) {
        Ok(c) => c,
        Err(err) => return control_plane_err_resp(err),
    };
    let active_scope = cap.active_scope();
    let cwd = req_ctx.cwd();
    let (sid, explicit_sid) = req_ctx.resolve_effective_session_id(&state, cwd, active_scope);
    let sess_ws = session_bound_workstream_id(&state, &sid, explicit_sid, cwd, &sess_ambient);

    match req.action.as_str() {
        "list" => todo_action_list(&state, &req, eff_cap.filter()),
        "get" => todo_action_get(&state, &req, &eff_cap),
        "create" | "update" => {
            todo_action_upsert(&state, &req_ctx, req, sess_ws, active_scope, &write_ambient).await
        }
        "delete" => todo_action_delete(&state, &req_ctx, req, &eff_cap).await,
        other => err_resp(
            StatusCode::BAD_REQUEST,
            format!("unknown todo action: {}", other),
        ),
    }
}

#[derive(Deserialize)]
pub struct UploadTodoImageBody {
    #[serde(default)]
    pub filename: String,
    pub data_base64: String,
}

pub async fn upload_todo_image(
    SpaceState(state): SpaceState,
    Json(req): Json<UploadTodoImageBody>,
) -> Response {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;

    let raw_b64 = match req.data_base64.trim().split_once(";base64,") {
        Some((_, payload)) => payload,
        None => req.data_base64.trim(),
    };
    let Ok(bytes) = STANDARD.decode(raw_b64) else {
        return err_resp(StatusCode::BAD_REQUEST, "invalid base64 image payload");
    };
    if bytes.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "image payload cannot be empty");
    }
    if bytes.len() > MAX_TODO_IMAGE_BYTES {
        return err_resp(StatusCode::PAYLOAD_TOO_LARGE, "image exceeds 10 MiB limit");
    }
    let Some((mime_type, ext)) = detect_image_mime(&bytes) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "unsupported image format; expected PNG, JPEG, WebP, or GIF",
        );
    };
    let (blob_file, full_path) = match state.store.write_todo_image_blob(&bytes, ext) {
        Ok(pair) => pair,
        Err(e) => return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let clean_name = req.filename.trim();
    let filename = if clean_name.is_empty() {
        format!("image.{}", ext)
    } else {
        clean_name.to_string()
    };
    let attachment = TodoAttachment {
        blob_file,
        filename,
        mime_type: mime_type.to_string(),
        byte_size: bytes.len() as i64,
        local_path: full_path.to_string_lossy().to_string(),
    };
    Json(json!({ "attachment": attachment })).into_response()
}

pub async fn get_todo_image(
    SpaceState(state): SpaceState,
    Path(blob_file): Path<String>,
) -> Response {
    let Some((path, mime)) = state.store.todo_image_blob_path(&blob_file) else {
        return err_resp(StatusCode::BAD_REQUEST, "invalid image blob filename");
    };
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            match crate::data_plane::hydrate_todo_image_on_demand(&state.store, &blob_file).await {
                Some(b) => b,
                None => return err_resp(StatusCode::NOT_FOUND, "todo image blob not found"),
            }
        }
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "private, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response()
}
